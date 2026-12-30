//! Boundary displacement only: the list keeps its clamped logical position.

use crate::overscroll::Overscroll;
use crate::{OngoingScrollExt as _, ScrollbarHandle};
use gpui::{
    AnyElement, App, Bounds, ContentMask, DispatchPhase, Element, ElementId, EntityId, Global,
    GlobalElementId, Hitbox, HitboxBehavior, HitboxId, InspectorElementId, IntoElement, LayoutId,
    OngoingScroll, Pixels, Point, ScrollDelta, ScrollEvent, TouchPhase, Window, WindowId, point,
    px,
};
#[cfg(not(target_family = "wasm"))]
use std::time::Instant;
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
    time::Duration,
};
#[cfg(target_family = "wasm")]
use web_time::Instant;

/// Motion tokens for [`ScrollBounce`]: how far a drag stretches the viewport
/// past an edge, and how quickly a released edge returns.
///
/// Base plays the stretch and the return; the feel belongs to the caller.
/// The default is tuned to feel like a `UIScrollView` bounce on iOS and
/// Android, and like an `NSScrollView` bounce elsewhere.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollBounceMotion {
    tracking: f32,
    response: Duration,
    max_stretch: Option<f32>,
}

impl Default for ScrollBounceMotion {
    /// Tuned to feel like a `UIScrollView` bounce on touch platforms; these
    /// are not UIKit constants. Elsewhere the input is a trackpad, whose
    /// accelerated deltas run far past a finger's travel, so the default is
    /// fitted to an `NSScrollView` measured on macOS: the stretch follows
    /// about 0.075 of the travel, the return decays at 12.5 per second, and
    /// the edge stops 36 px out. AppKit stretches by the unaccelerated
    /// travel, which GPUI does not report; the limit keeps a hard swipe as
    /// short as Finder's.
    fn default() -> Self {
        if cfg!(any(target_os = "ios", target_os = "android")) {
            Self {
                tracking: 0.55,
                response: Duration::from_millis(524),
                max_stretch: None,
            }
        } else {
            Self {
                tracking: 0.075,
                // 2π / 12.5
                response: Duration::from_micros(502_655),
                max_stretch: Some(36.),
            }
        }
    }
}

impl ScrollBounceMotion {
    /// Fraction of finger travel the stretched edge follows at first.
    ///
    /// The edge follows less and less as it approaches the viewport height,
    /// which it never reaches. Tracking is independent of the return, so
    /// slowing the return does not change how the finger feels.
    ///
    /// # Panics
    ///
    /// Panics when `tracking` is not finite or not positive.
    pub fn with_tracking(mut self, tracking: f32) -> Self {
        assert!(
            tracking.is_finite() && tracking > 0.,
            "scroll bounce tracking must be finite and positive"
        );
        self.tracking = tracking;
        self
    }

    /// Time scale of the return once the finger lifts.
    ///
    /// Read the way [`crate::Spring::new`] reads its response: the period one
    /// full oscillation would take without damping, which is the scale the
    /// return is felt at rather than the moment it stops. The return is
    /// critically damped, so it never crosses the edge. A zero response snaps
    /// the edge back on the spot.
    pub fn with_response(mut self, response: Duration) -> Self {
        self.response = response;
        self
    }

    /// The farthest the edge goes past its end, in pixels, whether stretched
    /// or thrown by a fling. The stretch eases into it rather than stopping
    /// at it.
    ///
    /// # Panics
    ///
    /// Panics when `max_stretch` is not finite or not positive.
    pub fn with_max_stretch(mut self, max_stretch: f32) -> Self {
        assert!(
            max_stretch.is_finite() && max_stretch > 0.,
            "scroll bounce max stretch must be finite and positive"
        );
        self.max_stretch = Some(max_stretch);
        self
    }

    /// Fraction of finger travel the stretched edge follows at first.
    pub fn tracking(&self) -> f32 {
        self.tracking
    }

    /// Time scale of the return once the finger lifts.
    pub fn response(&self) -> Duration {
        self.response
    }

    /// The farthest the edge goes past its end, or `None` when only the
    /// viewport height bounds it.
    pub fn max_stretch(&self) -> Option<f32> {
        self.max_stretch
    }

    /// Undamped angular frequency of the return, or `None` when it snaps.
    fn omega(&self) -> Option<f32> {
        let seconds = self.response.as_secs_f32();
        (seconds > 0.).then(|| std::f32::consts::TAU / seconds)
    }
}

/// Adds vertical touch overscroll to an existing scroll viewport.
///
/// The child owns layout, content, and ordinary scrolling; `handle` must be the
/// child's scroll handle. Only unused vertical deltas stretch the viewport.
/// The stable `id` owns gesture and spring state. Change it when replacing the
/// document. Put fixed chrome (scrollbars, toolbars) outside this wrapper.
///
/// Enabled by default where the platform's own scroll views bounce: iOS,
/// Android and macOS. Reduced motion disables displacement. Keyboard and
/// focus remain owned by the child. No colors, padding, or dimensions are
/// imposed.
///
/// A fresh gesture goes to the innermost area that can scroll in its
/// direction. At an edge it can reach an area around it. Once a bouncing
/// area acquires movement, it keeps the gesture through its release and
/// momentum, stretching at its ends instead of handing the remainder away.
/// A disabled `ScrollBounce` still scrolls its child, but does not stretch
/// or retain a gesture at an edge.
pub struct ScrollBounce {
    id: ElementId,
    handle: Rc<dyn ScrollbarHandle>,
    /// The [`ScrollKey`] of a handle that identifies its area.
    key: Option<ScrollKey>,
    child: AnyElement,
    enabled: bool,
    scroll_wheel: bool,
    motion: ScrollBounceMotion,
    on_scroll: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
}

impl ScrollBounce {
    pub fn new<H: ScrollbarHandle + Clone>(
        id: impl Into<ElementId>,
        handle: &H,
        child: impl IntoElement,
    ) -> Self {
        let key = (handle as &dyn std::any::Any)
            .downcast_ref::<crate::VirtualListScrollHandle>()
            .map(|handle| handle.scroll_key());
        Self {
            id: id.into(),
            handle: Rc::new(handle.clone()),
            key,
            child: child.into_any_element(),
            enabled: Self::enabled_by_default(),
            scroll_wheel: true,
            motion: ScrollBounceMotion::default(),
            on_scroll: None,
        }
    }

    /// Whether scroll areas bounce on this platform unless told otherwise:
    /// on iOS, Android and macOS, whose own scroll views do.
    pub const fn enabled_by_default() -> bool {
        cfg!(any(
            target_os = "ios",
            target_os = "android",
            target_os = "macos"
        ))
    }

    /// Turn the bounce on or off. Defaults to [`Self::enabled_by_default`].
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Own vertical scrolling using the shared input overscroll engine.
    /// Precise pixel input can bounce; discrete wheel input only scrolls and
    /// cancels any existing displacement. Keep fixed chrome outside it.
    ///
    /// On by default. Turned off, the child scrolls itself and only its
    /// unused deltas stretch the edge; that needs input that emits `Ended`
    /// at finger release, before momentum, as touch does.
    pub fn scroll_wheel(mut self, enabled: bool) -> Self {
        self.scroll_wheel = enabled;
        self
    }

    /// Set how far a drag stretches past an edge and how the edge returns.
    pub fn motion(mut self, motion: ScrollBounceMotion) -> Self {
        self.motion = motion;
        self
    }

    /// Observe a logical scroll performed when a reverse drag leaves the stretched
    /// region. Runs after the handle update, with no internal state borrowed.
    /// Ordinary child scrolling continues to use the child's own notifications.
    pub fn on_scroll(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_scroll = Some(Rc::new(handler));
        self
    }
}

#[derive(Default)]
struct State {
    physics: Physics,
    overscroll: Overscroll,
    sampled_at: Option<Instant>,
    ongoing_scroll: OngoingScroll,
    short_drag_distance: Option<f32>,
    last_wheel_at: Option<Instant>,
    /// Sign of the stream being suppressed, when it is known to be momentum
    /// that cannot reverse. `None` suppresses both directions.
    suppressed_direction: Option<f32>,
    wheel_hold: WheelHold,
}

impl State {
    /// A terminal consumed elsewhere still releases this area's acquired drag.
    fn finish_wheel_end(&mut self, extent: f32) -> bool {
        if let Some((phase, at)) = self.wheel_hold.take_end()
            && self.overscroll.is_dragging()
        {
            let changed = self.overscroll.packet(0., phase, extent, at, |_| 0.);
            if !self.overscroll.is_dragging() {
                self.wheel_hold.note_release(at);
            }
            changed
        } else {
            false
        }
    }

    /// Release the edge. A stretch made outside a gesture is momentum (or a
    /// phaseless wheel) hitting the edge; that stream only pushes outward,
    /// so an inward packet is a new scroll and ends the suppression. After a
    /// gesture's own release the suppressed momentum may point either way.
    fn release(&mut self, from_rest: bool) {
        self.physics.release();
        self.suppressed_direction =
            (from_rest && self.physics.suppress_momentum).then(|| self.physics.offset().signum());
    }
}

// GPUI starts a normal touch pan only after its 8 px touch slop, but a touch
// catching a fling starts at zero displacement. A short catch should stop the
// old fling rather than turn a few fast pixels into a new one.
const CATCH_DRAG_SLOP: f32 = 8.;

// Momentum arrives once per frame until it stops, so a longer silence means
// the suppressed stream has ended. Smooth-scrolling mouse drivers on macOS
// send precise deltas with no phase: they never send the `Started` that
// otherwise ends suppression, and would stay locked after one bounce.
const MOMENTUM_GAP: Duration = Duration::from_millis(250);

/// A bouncing area's acquired gesture and its bounded momentum hold.
/// The weak shared signal preserves starts and releases even when another
/// area or an interactive child finishes dispatch before this owner.
#[derive(Default)]
pub(crate) struct WheelHold {
    at: Option<Instant>,
    signal: Rc<WheelSignal>,
}

#[derive(Default)]
struct WheelSignal {
    interrupted: Cell<Option<Instant>>,
    end: Cell<Option<(TouchPhase, Instant)>>,
}

impl WheelHold {
    pub(crate) fn begin(&mut self, event: &ScrollEvent) {
        if event.touch_phase == TouchPhase::Started {
            self.at = None;
        }
    }

    /// Consume retirement before claiming or painting, using its actual time.
    pub(crate) fn take_interruption(&mut self) -> Option<Instant> {
        let at = self.signal.interrupted.take();
        if at.is_some() {
            self.at = None;
        }
        at
    }

    /// A real consumer clears this before applying its original packet.
    /// Otherwise prepaint or the next nonterminal packet finishes the release.
    pub(crate) fn take_end(&mut self) -> Option<(TouchPhase, Instant)> {
        self.signal.end.take()
    }

    pub(crate) fn is_current(&self) -> bool {
        self.at.is_some() && self.signal.interrupted.get().is_none()
    }

    /// A release starts the bounded momentum hold without acquiring again.
    pub(crate) fn note_release(&mut self, now: Instant) {
        if self.is_current() {
            self.at = Some(now);
        }
    }

    /// Movement acquires the gesture; a lift preserves its momentum hold.
    pub(crate) fn hold(
        &mut self,
        bounces: bool,
        moved: bool,
        now: Instant,
        window: &Window,
        view: EntityId,
        cx: &mut App,
    ) {
        self.at = (bounces && (moved || self.at.is_some())).then_some(now);
        let token = Rc::downgrade(&self.signal);
        if self.at.is_none() {
            let owner = cx.default_global::<ScrollOwner>();
            if owner
                .held
                .as_ref()
                .is_some_and(|held| held.token.ptr_eq(&token))
            {
                owner.held = None;
            }
            return;
        }
        self.signal.interrupted.set(None);
        let previous = cx.default_global::<ScrollOwner>().held.replace(HeldScroll {
            token: token.clone(),
            window: window.window_handle().window_id(),
            view,
        });
        if let Some(previous) = previous
            && !previous.token.ptr_eq(&token)
        {
            previous.interrupt(now, cx);
        }
    }

    pub(crate) fn holds(&self, event: &ScrollEvent, now: Instant) -> bool {
        event.touch_phase != TouchPhase::Started
            && self.is_current()
            && self
                .at
                .is_some_and(|at| now.saturating_duration_since(at) < MOMENTUM_GAP)
    }
}

#[derive(Clone)]
struct HeldScroll {
    token: Weak<WheelSignal>,
    window: WindowId,
    view: EntityId,
}

impl HeldScroll {
    fn interrupt(self, now: Instant, cx: &mut App) {
        if let Some(signal) = self.token.upgrade() {
            if signal.interrupted.get().is_none() {
                signal.interrupted.set(Some(now));
            }
            cx.notify(self.view);
        }
    }

    fn note_end(&self, phase: TouchPhase, now: Instant, cx: &mut App) {
        if let Some(signal) = self.token.upgrade() {
            let pending = signal.end.get();
            // A real lift supersedes a queued zero rest packet; a later rest
            // packet must never hide a physical release.
            if pending.is_none()
                || (phase != TouchPhase::Moved
                    && pending.is_some_and(|(phase, _)| phase == TouchPhase::Moved))
            {
                signal.end.set(Some((phase, now)));
                cx.notify(self.view);
            }
        }
    }
}

/// The current dispatch's claim, a physical start not yet acquired by
/// movement, and a weak record of its acquired owner. The start belongs to
/// the active window, not to whichever nested area received its zero packet.
#[derive(Default)]
struct ScrollOwner {
    claim: Option<ScrollClaim>,
    pending_start: Option<WindowId>,
    held: Option<HeldScroll>,
    taken: TakenScrolls,
}

/// The scrolls that areas made in the capture phase, which end the dispatch
/// before a scrollbar painted above the area sees the event.
#[derive(Default)]
struct TakenScrolls {
    count: u64,
    /// The last scroll of each area, oldest first. One frame can hold the
    /// scrolls of several areas, so the last one alone is not enough.
    recent: VecDeque<TakenScroll>,
}

struct TakenScroll {
    count: u64,
    window: WindowId,
    viewport: Bounds<Pixels>,
}

/// More areas than one frame's events reach.
const RECENT_TAKEN_SCROLLS: usize = 8;

/// Tell the scrollbar of `handle` that the user scrolled it in the capture
/// phase, or with a key, which it reads in its next prepaint
/// ([`scroll_taken_since`]).
pub(crate) fn note_taken_scroll(handle: &dyn ScrollbarHandle, window: &Window, cx: &mut App) {
    note_taken_scroll_in(handle.viewport_bounds(), window, cx);
}

/// [`note_taken_scroll`] for the scrollbar of the area with this viewport.
pub(crate) fn note_taken_scroll_in(viewport: Bounds<Pixels>, window: &Window, cx: &mut App) {
    let window = window.window_handle().window_id();
    let taken = &mut cx.default_global::<ScrollOwner>().taken;
    taken.count += 1;
    taken
        .recent
        .retain(|scroll| scroll.window != window || scroll.viewport != viewport);
    if taken.recent.len() == RECENT_TAKEN_SCROLLS {
        taken.recent.pop_front();
    }
    taken.recent.push_back(TakenScroll {
        count: taken.count,
        window,
        viewport,
    });
}

/// Drop the notes of the first `count` scrolls, for a key that scrolled
/// nothing: no frame may have come to read its note.
pub(crate) fn forget_taken_scrolls(count: u64, cx: &mut App) {
    cx.default_global::<ScrollOwner>()
        .taken
        .recent
        .retain(|scroll| scroll.count > count);
}

/// How many scrolls areas have made in the capture phase.
pub(crate) fn taken_scroll_count(cx: &App) -> u64 {
    cx.try_global::<ScrollOwner>()
        .map_or(0, |owner| owner.taken.count)
}

/// Whether an area with this viewport in `window` made a scroll in the
/// capture phase after the first `count` ones.
pub(crate) fn scroll_taken_since(
    count: u64,
    viewport: Bounds<Pixels>,
    window: &Window,
    cx: &App,
) -> bool {
    let window = window.window_handle().window_id();
    cx.try_global::<ScrollOwner>().is_some_and(|owner| {
        owner.taken.recent.iter().any(|scroll| {
            scroll.count > count && scroll.window == window && scroll.viewport == viewport
        })
    })
}

#[derive(Clone, Copy)]
struct ScrollClaim {
    hitbox: HitboxId,
    window: WindowId,
    key: Option<ScrollKey>,
    held: bool,
    start: bool,
}

/// Identifies the scroll state an area scrolls, so that an area can tell
/// a [`ScrollBounce`] around it that scrolls the area itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScrollKey(pub(crate) *const ());

impl Global for ScrollOwner {}

/// Observe phases before hit testing, so a release elsewhere in the window
/// also clears an unacquired start. Repeated observations during capture are
/// idempotent. A nonzero terminal carries its start in the selected claim;
/// bubble clears it if no area claimed the packet.
pub(crate) fn observe_scroll(
    event: &ScrollEvent,
    phase: DispatchPhase,
    window: &Window,
    cx: &mut App,
) {
    let id = window.window_handle().window_id();
    let previous = {
        let owner = cx.default_global::<ScrollOwner>();
        if phase.capture()
            && (event.touch_phase == TouchPhase::Started
                || owner.held.as_ref().is_some_and(|held| held.window != id))
        {
            owner.held.take()
        } else {
            None
        }
    };
    if let Some(previous) = previous {
        previous.interrupt(cx.background_executor().now(), cx);
    }
    if phase.capture()
        && (matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled)
            || (event.touch_phase == TouchPhase::Moved
                && event.delta.pixel_delta(px(1.)) == Point::default()))
    {
        // Keep the acquired owner's phase even when the pointer left its
        // viewport or a child consumes the packet. The real consumer still
        // applies its delta once; a skipped owner applies only the zero phase.
        let held = cx.default_global::<ScrollOwner>().held.clone();
        if let Some(held) = held {
            held.note_end(event.touch_phase, cx.background_executor().now(), cx);
        }
    }
    let owner = cx.default_global::<ScrollOwner>();
    if owner.claim.is_some_and(|claim| claim.window != id) {
        owner.claim = None;
    }
    if owner.pending_start.is_some_and(|window| window != id) {
        owner.pending_start = None;
    }
    let terminal = matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled);
    let moved = event.delta.pixel_delta(px(1.)) != Point::default();
    if phase.capture() {
        if event.touch_phase == TouchPhase::Started {
            owner.pending_start = Some(id);
        } else if !moved {
            // GPUI also represents an unmoved trackpad cancellation as
            // Moved(0). It must not turn a later mouse stream into a drag.
            owner.pending_start = None;
        }
    } else if terminal {
        owner.pending_start = None;
    }
}

/// Snapshot a pending start for an Input frame hit outside its text hitbox.
/// Its bubble fallback can run after the unclaimed-terminal cleanup.
pub(crate) fn scroll_start_pending(event: &ScrollEvent, window: &Window, cx: &App) -> bool {
    event.touch_phase != TouchPhase::Started
        && event.delta.pixel_delta(px(1.)) != Point::default()
        && cx.try_global::<ScrollOwner>().is_some_and(|owner| {
            owner.pending_start == Some(window.window_handle().window_id())
                || owner.claim.is_some_and(|claim| {
                    claim.window == window.window_handle().window_id() && claim.start
                })
        })
}

/// Take a physical start only when an area acquires a nonzero packet.
pub(crate) fn take_scroll_start(event: &ScrollEvent, window: &Window, cx: &mut App) -> bool {
    if event.delta.pixel_delta(px(1.)) == Point::default() {
        return false;
    }
    let pending = cx.default_global::<ScrollOwner>().pending_start.take();
    pending == Some(window.window_handle().window_id()) && event.touch_phase != TouchPhase::Started
}

/// Claim in capture, before children paint. An acquired gesture outranks
/// an idle descendant, including on a zero-distance release. A replacement
/// claim inherits the physical start already taken by its ancestor.
pub(crate) fn claim_scroll(
    hitbox: HitboxId,
    key: Option<ScrollKey>,
    held: bool,
    event: &ScrollEvent,
    window: &Window,
    cx: &mut App,
) -> bool {
    let previous = cx.default_global::<ScrollOwner>().claim;
    if previous.is_some_and(|claim| claim.held) && !held {
        return false;
    }
    let start = take_scroll_start(event, window, cx) || previous.is_some_and(|claim| claim.start);
    cx.default_global::<ScrollOwner>().claim = Some(ScrollClaim {
        hitbox,
        window: window.window_handle().window_id(),
        key,
        held,
        start,
    });
    true
}

/// Finish the selected claim before its consumer can stop propagation or
/// return early. A zero start remains pending until movement acquires it.
pub(crate) fn take_scroll(hitbox: HitboxId, event: &ScrollEvent, cx: &mut App) -> Option<bool> {
    let owner = cx.default_global::<ScrollOwner>();
    if !owner.claim.is_some_and(|claim| claim.hitbox == hitbox) {
        return None;
    }
    let claim = owner.claim.take().unwrap();
    if event.delta.pixel_delta(px(1.)) != Point::default()
        || matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled)
    {
        owner.pending_start = None;
    }
    Some(claim.start)
}

fn release_scroll(hitbox: HitboxId, cx: &mut App) {
    let owner = cx.default_global::<ScrollOwner>();
    if owner.claim.is_some_and(|claim| claim.hitbox == hitbox) {
        owner.claim = None;
    }
}

/// Whether a scroll area around `hitbox` claimed this dispatch. Consumers
/// finish their claims; clearing this area's own claim is also defensive
/// against a child that interrupted the previous dispatch.
pub(crate) fn claimed_around(hitbox: HitboxId, window: &Window, cx: &mut App) -> bool {
    release_scroll(hitbox, cx);
    cx.default_global::<ScrollOwner>()
        .claim
        .is_some_and(|claim| claim.hitbox.should_handle_scroll(window))
}

/// Whether the current owner scrolls the state `key` identifies: a
/// [`ScrollBounce`] on an area's own handle scrolls that area, and keeps
/// the wheel.
pub(crate) fn owner_scrolls(key: ScrollKey, cx: &App) -> bool {
    cx.try_global::<ScrollOwner>()
        .is_some_and(|owner| owner.claim.is_some_and(|claim| claim.key == Some(key)))
}

/// `ScrollbarHandle` has no `max_offset`; recover it from the definition
/// `content_size = viewport + max_offset`. Both dispatch phases clamp against
/// this bound and must agree on it.
fn max_scroll_extent(handle: &dyn ScrollbarHandle) -> Pixels {
    (handle.content_size().height - handle.viewport_bounds().size.height).max(px(0.))
}

/// Whether a scroll wheel area at `offset_y`, with `max` to scroll, takes a
/// wheel event moving by `delta`.
///
/// It does while it has room to move that way; at an edge the wheel goes on
/// to a scroll area around it, as nested scroll views do on the web and on
/// macOS. A bouncing area keeps its stretched edge and the rest of a gesture
/// it has taken, so that the gesture bounces at the edge rather than
/// spilling over. It also takes the wheel to stretch an edge when it
/// `may_stretch`: it bounces and no area around it takes the wheel.
fn takes_wheel(
    state: &State,
    event: &ScrollEvent,
    delta: Point<Pixels>,
    offset_y: Pixels,
    max: Pixels,
    may_stretch: bool,
    now: Instant,
) -> bool {
    if max <= px(0.) {
        return false;
    }
    if state.overscroll.offset() != 0.
        || (event.touch_phase != TouchPhase::Started
            && state.wheel_hold.is_current()
            && state.overscroll.is_dragging())
        || state.wheel_hold.holds(event, now)
    {
        return true;
    }
    if delta.x.abs() > delta.y.abs() {
        return false;
    }
    // A packet that moves on neither axis, such as a gesture's start or
    // end, goes to the innermost area that can scroll, which tracks the
    // gesture.
    if delta.y == px(0.) {
        return true;
    }
    let precise = matches!(event.delta, ScrollDelta::Pixels(_));
    (delta.y < px(0.) && offset_y > -max)
        || (delta.y > px(0.) && offset_y < px(0.))
        || (may_stretch && precise)
}

#[doc(hidden)]
pub struct ScrollBouncePrepaintState {
    state: Rc<RefCell<State>>,
    hitbox: Hitbox,
}

impl Element for ScrollBounce {
    type RequestLayoutState = ();
    type PrepaintState = ScrollBouncePrepaintState;

    fn id(&self) -> Option<ElementId> {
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
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let state = window.with_element_state(
            id.expect("ScrollBounce has an id"),
            |state: Option<Rc<RefCell<State>>>, _| {
                let state = state.unwrap_or_default();
                (state.clone(), state)
            },
        );
        let offset = {
            let mut state = state.borrow_mut();
            if !self.enabled || cx.reduce_motion() {
                *state = State::default();
            }
            if self.scroll_wheel {
                let interrupted = state.wheel_hold.take_interruption();
                state.finish_wheel_end(bounds.size.height.as_f32());
                if let Some(at) = interrupted {
                    state.overscroll.interrupt_drag(at);
                }
                state.overscroll.set_motion(self.motion);
                if max_scroll_extent(self.handle.as_ref()) <= px(0.) {
                    state.overscroll.reset();
                }
                if state.overscroll.step(cx.background_executor().now()) {
                    window.request_animation_frame();
                }
                state.overscroll.offset()
            } else {
                state.physics.motion = self.motion;
                let now = Instant::now();
                let elapsed = state
                    .sampled_at
                    .replace(now)
                    .map_or(0., |at| now.duration_since(at).as_secs_f32());
                if state.physics.step(elapsed) {
                    window.request_animation_frame();
                }
                state.physics.offset()
            }
        };
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.with_element_offset(point(px(0.), px(offset)), |window| {
                self.child.prepaint(window, cx);
            });
        });
        // The child's fresh metrics can remove overflow during a drag.
        // Reset against those metrics as well, and repaint any displaced frame.
        if self.scroll_wheel && max_scroll_extent(self.handle.as_ref()) <= px(0.) {
            let mut state = state.borrow_mut();
            let displaced = state.overscroll.offset() != 0.;
            state.overscroll.reset();
            if displaced {
                window.request_animation_frame();
            }
        }
        ScrollBouncePrepaintState { state, hitbox }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.scroll_wheel {
            let state = prepaint.state.clone();
            let hitbox = prepaint.hitbox.id;
            let handle = self.handle.clone();
            let key = self.key;
            let bounces = self.enabled && !cx.reduce_motion();
            let view = window.current_view();
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                observe_scroll(event, phase, window, cx);
                if phase != DispatchPhase::Capture {
                    return;
                }
                let released = {
                    let mut state = state.borrow_mut();
                    let interrupted = state.wheel_hold.take_interruption();
                    let terminal =
                        matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled);
                    let mut changed = false;
                    if !terminal || interrupted.is_some() {
                        changed |= state.finish_wheel_end(bounds.size.height.as_f32());
                    }
                    state.wheel_hold.begin(event);
                    if let Some(at) = interrupted.or_else(|| {
                        (event.touch_phase == TouchPhase::Started)
                            .then(|| cx.background_executor().now())
                    }) {
                        changed |= state.overscroll.interrupt_drag(at);
                    }
                    changed
                };
                if released {
                    cx.notify(view);
                }
                if !hitbox.should_handle_scroll(window) {
                    return;
                }
                let claimed_around = claimed_around(hitbox, window, cx);
                let state = state.borrow();
                let takes = takes_wheel(
                    &state,
                    event,
                    crate::event::wheel_pixels(event.delta, window.line_height(), bounds.size),
                    handle.offset().y,
                    max_scroll_extent(handle.as_ref()),
                    bounces && !claimed_around,
                    cx.background_executor().now(),
                );
                let held = event.touch_phase != TouchPhase::Started
                    && ((state.wheel_hold.is_current() && state.overscroll.is_dragging())
                        || state
                            .wheel_hold
                            .holds(event, cx.background_executor().now()));
                drop(state);
                if takes {
                    claim_scroll(hitbox, key, held, event, window, cx);
                }
            });
        }
        if self.enabled && !self.scroll_wheel && !cx.reduce_motion() {
            let state = prepaint.state.clone();
            let hitbox = prepaint.hitbox.id;
            let handle = self.handle.clone();
            let view = window.current_view();
            let on_scroll = self.on_scroll.clone();
            let mut before = 0.;
            let mut allow_end_bounce = false;
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                let ScrollDelta::Pixels(mut delta) = event.delta else {
                    if phase == DispatchPhase::Capture && hitbox.should_handle_scroll(window) {
                        let mut state = state.borrow_mut();
                        let displaced = state.physics.offset() != 0.;
                        *state = State::default();
                        drop(state);
                        if displaced {
                            cx.notify(view);
                        }
                    }
                    return;
                };
                if !hitbox.should_handle_scroll(window) {
                    return;
                }
                let mut state = state.borrow_mut();
                // Lock the gesture to the axis it started on, so a diagonal
                // swipe cannot wobble out of the stretch from one packet to
                // the next. Both dispatch phases see the same packet, and the
                // lock gives both the same answer.
                state
                    .ongoing_scroll
                    .lock_axis(&mut delta, event.touch_phase);
                if delta.x.abs() > delta.y.abs() {
                    return;
                }
                let ended = matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled);
                let mut scrolled = false;
                let mut changed = false;
                if phase == DispatchPhase::Capture {
                    before = handle.offset().y.as_f32();
                    if event.touch_phase == TouchPhase::Started {
                        state.short_drag_distance = (delta.y == px(0.)).then_some(0.);
                        state.physics.begin(bounds.size.height.as_f32());
                    } else if let Some(distance) = state.short_drag_distance.as_mut() {
                        *distance += delta.y.as_f32().abs();
                        if *distance > CATCH_DRAG_SLOP {
                            state.short_drag_distance = None;
                        }
                    }
                    let suppress_short_drag_momentum = if ended {
                        state.short_drag_distance.take().is_some()
                            && event.touch_phase == TouchPhase::Ended
                    } else {
                        false
                    };
                    // The current Ended packet may still cross an edge; only
                    // momentum packets after it should be suppressed.
                    allow_end_bounce = suppress_short_drag_momentum;
                    let now = cx.background_executor().now();
                    let paused = state
                        .last_wheel_at
                        .replace(now)
                        .is_some_and(|at| now.saturating_duration_since(at) >= MOMENTUM_GAP);
                    let reversed = state.suppressed_direction.is_some_and(|direction| {
                        delta.y != px(0.) && delta.y.as_f32().signum() != direction
                    });
                    if paused || reversed {
                        state.physics.suppress_momentum = false;
                    }
                    if state.physics.suppress_momentum {
                        cx.stop_propagation();
                        return;
                    }
                    if state.physics.offset() != 0. {
                        // Outside a gesture (a phaseless wheel once suppression
                        // lifts) a packet grabs the returning edge and lets it
                        // go again, as it would at rest.
                        let from_rest = !state.physics.dragging;
                        if from_rest {
                            state.physics.begin(bounds.size.height.as_f32());
                        }
                        let remainder = state.physics.pull(delta.y.as_f32());
                        if remainder != 0. {
                            let max = max_scroll_extent(handle.as_ref());
                            let mut offset = handle.offset();
                            offset.y = px(before + remainder).clamp(-max, px(0.));
                            handle.set_offset(offset);
                            scrolled = true;
                        }
                        if ended || from_rest {
                            state.release(from_rest);
                        }
                        changed = true;
                        cx.stop_propagation();
                    } else if ended {
                        state.physics.release();
                    }
                    if suppress_short_drag_momentum {
                        state.physics.suppress_momentum = true;
                        state.suppressed_direction = None;
                    }
                } else {
                    // Div applies deltas immediately but clamps during its next
                    // prepaint. Clamp here so that boundary deltas are not
                    // mistaken for consumed scrolling (ListState clamps eagerly).
                    let mut offset = handle.offset();
                    let max = max_scroll_extent(handle.as_ref());
                    let clamped = offset.y.clamp(-max, px(0.));
                    if clamped != offset.y {
                        offset.y = clamped;
                        handle.set_offset(offset);
                    }
                    let after = offset.y.as_f32();
                    let requested = delta.y.as_f32();
                    // A List can coalesce several packets against one painted
                    // scroll position. Their offset difference alone does not
                    // prove overscroll, especially after direction changes or
                    // a zero-delta Ended packet from a trackpad.
                    let at_outward_edge = (requested > 0. && offset.y == px(0.))
                        || (requested < 0. && offset.y == -max);
                    let residual =
                        (requested - (after - before)).clamp(requested.min(0.), requested.max(0.));
                    if at_outward_edge
                        && residual.abs() > 0.01
                        && (!state.physics.suppress_momentum || allow_end_bounce)
                    {
                        let dragging = state.physics.dragging;
                        if !dragging {
                            state.physics.begin(bounds.size.height.as_f32());
                        }
                        state.physics.pull(residual);
                        if !dragging || ended {
                            state.release(!dragging);
                        }
                        changed = true;
                    }
                }
                if changed {
                    state.sampled_at = Some(Instant::now());
                }
                drop(state);
                if changed {
                    cx.notify(view);
                }
                if scrolled {
                    note_taken_scroll(handle.as_ref(), window, cx);
                    if let Some(handler) = &on_scroll {
                        handler(window, cx);
                    }
                }
            });
        }
        if let Some(axis) = crate::reveal_tab_focus::scroll_axes(&mut self.child) {
            crate::reveal_tab_focus::viewport(window, self.handle.clone(), axis);
        }
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            self.child.paint(window, cx)
        });
        // After the children, so that the areas inside act first.
        if self.scroll_wheel {
            let bounces = self.enabled && !cx.reduce_motion();
            let state = prepaint.state.clone();
            let hitbox = prepaint.hitbox.id;
            let handle = self.handle.clone();
            let view = window.current_view();
            let on_scroll = self.on_scroll.clone();
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
                    return;
                }
                let Some(start) = take_scroll(hitbox, event, cx) else {
                    return;
                };
                let mut delta =
                    crate::event::wheel_pixels(event.delta, window.line_height(), bounds.size);
                let precise = event.delta.precise();
                let mut state = state.borrow_mut();
                // This selected consumer applies the original phase and delta.
                let _ = state.wheel_hold.take_end();
                // Page steps are independent of any preceding trackpad gesture.
                if precise || matches!(event.delta, ScrollDelta::Lines(_)) {
                    if start {
                        state
                            .ongoing_scroll
                            .lock_axis(&mut delta, TouchPhase::Started);
                    }
                    state
                        .ongoing_scroll
                        .lock_axis(&mut delta, event.touch_phase);
                }
                let max = max_scroll_extent(handle.as_ref());
                if max <= px(0.) {
                    state.overscroll.reset();
                    return;
                }
                // A terminal can drift sideways after the axis lock clears.
                // Its final vertical delta and release still belong here.
                if delta.x.abs() > delta.y.abs()
                    && !matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled)
                {
                    state
                        .overscroll
                        .touch_phase(event.touch_phase, cx.background_executor().now());
                    return;
                }
                let now = cx.background_executor().now();
                let before = handle.offset();
                let changed = if !bounces || !precise {
                    let displaced = state.overscroll.offset() != 0.;
                    state.overscroll.reset();
                    let mut offset = before;
                    offset.y = (before.y + delta.y).clamp(-max, px(0.));
                    handle.set_offset(offset);
                    displaced
                } else if event.touch_phase == TouchPhase::Started
                    && delta.y == px(0.)
                    && state.overscroll.offset() == 0.
                {
                    // Merely observing a touch does not acquire its movement.
                    // The eventual owner receives Started when it takes it.
                    state.overscroll.reset();
                    false
                } else {
                    if start {
                        state.overscroll.packet(
                            0.,
                            TouchPhase::Started,
                            bounds.size.height.as_f32(),
                            now,
                            |_| 0.,
                        );
                    }
                    state.overscroll.packet(
                        delta.y.as_f32(),
                        event.touch_phase,
                        bounds.size.height.as_f32(),
                        now,
                        |dy| {
                            let before = handle.offset();
                            let mut offset = before;
                            let requested = before.y + px(dy);
                            offset.y = requested.clamp(-max, px(0.));
                            handle.set_offset(offset);
                            // Only clamping leaves unused input; subtraction
                            // can leave a rounding residue inside the list.
                            if offset.y == requested {
                                dy
                            } else {
                                (offset.y - before.y).as_f32()
                            }
                        },
                    )
                };
                let acquired = delta.y != px(0.) || state.overscroll.is_dragging();
                state
                    .wheel_hold
                    .hold(bounces && precise, acquired, now, window, view, cx);
                let scrolled = handle.offset() != before;
                drop(state);
                cx.stop_propagation();
                if changed || scrolled {
                    cx.notify(view);
                }
                if scrolled {
                    note_taken_scroll(handle.as_ref(), window, cx);
                    if let Some(handler) = &on_scroll {
                        handler(window, cx);
                    }
                }
            });
        }
    }
}

/// The largest outward speed, at most `speed`, that lets an edge at
/// `position` go no farther out than `max`.
///
/// The edge then follows `(position + speed * t) * e^(-ωt)`, which peaks at
/// `speed / ω * e^(ω * position / speed - 1)` when the speed is enough to
/// carry it outward at all.
fn limit_throw(position: f32, speed: f32, omega: f32, max: f32) -> f32 {
    let peak = |speed: f32| {
        if speed <= omega * position {
            position
        } else {
            speed / omega * (omega * position / speed - 1.).exp()
        }
    };
    if peak(speed) <= max {
        return speed;
    }
    let (mut low, mut high) = (0., speed);
    for _ in 0..24 {
        let mid = (low + high) / 2.;
        if peak(mid) <= max {
            low = mid;
        } else {
            high = mid;
        }
    }
    low
}

/// The stretch past an edge and its return, shared with the input's own
/// scrolling.
#[derive(Default)]
pub(crate) struct Physics {
    position: f32,
    velocity: f32,
    dragging: bool,
    suppress_momentum: bool,
    extent: f32,
    motion: ScrollBounceMotion,
}

impl Physics {
    pub(crate) fn set_motion(&mut self, motion: ScrollBounceMotion) {
        self.motion = motion;
    }

    pub(crate) fn reset(&mut self) {
        *self = Self {
            motion: self.motion,
            ..Self::default()
        };
    }
    pub(crate) fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// Whether a released edge is still on its way.
    pub(crate) fn is_moving(&self) -> bool {
        !self.dragging && (self.position != 0. || self.velocity != 0.)
    }

    pub(crate) fn offset(&self) -> f32 {
        if self.dragging {
            let d = self.extent.max(1.);
            let tracking = self.motion.tracking;
            let stretch = self.position * tracking / (1. + tracking * self.position.abs() / d);
            match self.motion.max_stretch {
                // Follows the stretch closely at first, then eases into the limit.
                Some(max) => max * (stretch / max).tanh(),
                None => stretch,
            }
        } else {
            self.position
        }
    }

    pub(crate) fn begin(&mut self, extent: f32) {
        let offset = self.offset();
        // A displaced edge keeps the extent it was stretched under. The
        // rubber-band curve saturates at the extent, so re-reading a viewport
        // that shrank mid-return (rotation, keyboard) could not place the
        // finger where the edge is: it would snap, then need a long pull back.
        if offset == 0. || self.extent <= 0. {
            self.extent = extent.max(1.);
        }
        // Invert the curves so grabbing a returning edge is continuous.
        let stretch = match self.motion.max_stretch {
            Some(max) => max * (offset / max).clamp(-0.999, 0.999).atanh(),
            None => offset,
        };
        let tracking = self.motion.tracking;
        self.position = stretch / (tracking * (1. - stretch.abs() / self.extent).max(0.01));
        self.velocity = 0.;
        self.dragging = true;
        self.suppress_momentum = false;
    }

    /// Apply finger displacement. Return the part that crosses back into the list.
    pub(crate) fn pull(&mut self, delta: f32) -> f32 {
        let previous = self.position;
        let next = previous + delta;
        if previous != 0. && previous.signum() != next.signum() {
            self.position = 0.;
            next
        } else {
            self.position = next;
            0.
        }
    }

    pub(crate) fn release(&mut self) {
        self.position = self.offset();
        self.dragging = false;
        if self.position != 0. {
            self.suppress_momentum = true;
        }
    }

    /// Let go of the edge the way AppKit does: from wherever it is, it
    /// returns at full speed, and it carries `velocity` outward on the way.
    /// Its path is `(x + velocity * t) * e^(-ωt)`, so an edge at rest is
    /// thrown out and back, and an edge let go while still being pushed
    /// returns a little later. It never crosses the boundary: velocity
    /// pointing back inward is dropped.
    pub(crate) fn let_go(&mut self, velocity: f32) {
        self.position = self.offset();
        self.dragging = false;
        let Some(omega) = self.motion.omega() else {
            self.position = 0.;
            self.velocity = 0.;
            return;
        };
        let mut outward = if self.position * velocity >= 0. {
            velocity
        } else {
            0.
        };
        if let Some(max) = self.motion.max_stretch {
            outward =
                outward.signum() * limit_throw(self.position.abs(), outward.abs(), omega, max);
        }
        self.velocity = outward - omega * self.position;
    }

    /// Exact critically damped spring integration, independent of refresh rate.
    pub(crate) fn step(&mut self, seconds: f32) -> bool {
        if self.dragging || (self.position == 0. && self.velocity == 0.) {
            return false;
        }
        let Some(omega) = self.motion.omega() else {
            self.position = 0.;
            self.velocity = 0.;
            return false;
        };
        let decay = (-omega * seconds).exp();
        let c = self.velocity + omega * self.position;
        self.position = (self.position + c * seconds) * decay;
        self.velocity = (self.velocity - omega * c * seconds) * decay;
        if self.position.abs() < 0.1 && self.velocity.abs() < 1. {
            self.position = 0.;
            self.velocity = 0.;
            false
        } else {
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, InteractiveElement as _, ParentElement as _, Render, ScrollHandle,
        StatefulInteractiveElement as _, Styled as _, TestAppContext, VisualTestContext, div,
    };

    struct ScrollTest {
        handle: ScrollHandle,
        enabled: bool,
    }

    impl Render for ScrollTest {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().p(px(20.)).child(
                ScrollBounce::new(
                    "bounce",
                    &self.handle,
                    div()
                        .id("viewport")
                        .w(px(200.))
                        .h(px(200.))
                        .overflow_y_scroll()
                        .track_scroll(&self.handle)
                        .child(div().h(px(600.)).w_full()),
                )
                .enabled(self.enabled)
                .scroll_wheel(false),
            )
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn scroll(cx: &mut VisualTestContext, delta: f32, phase: TouchPhase) {
        cx.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
            touch_phase: phase,
            ..Default::default()
        });
    }

    struct WheelViewport(ScrollHandle, Pixels);

    impl Render for WheelViewport {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            ScrollBounce::new(
                "wheel-bounce",
                &self.0,
                div()
                    .id("wheel-viewport")
                    .w(px(200.))
                    .h(px(200.))
                    .overflow_y_scroll()
                    .track_scroll(&self.0)
                    .child(div().h(self.1).w_full()),
            )
            .enabled(true)
            .scroll_wheel(true)
        }
    }

    #[gpui::test]
    fn fractional_wheel_input_keeps_scrolling_deep_in_a_long_list(cx: &mut TestAppContext) {
        for delta in [-0.09_f32, 0.09] {
            let mut app = cx.new_app();
            let handle = ScrollHandle::new();
            let (_, cx) = app.add_window_view({
                let handle = handle.clone();
                move |_, _| WheelViewport(handle, px(2_000_000.))
            });
            draw(cx);
            handle.set_offset(point(px(0.), px(-1_000_000.)));
            draw(cx);
            let origin = handle.bounds().origin;
            scroll(cx, delta, TouchPhase::Started);
            scroll(cx, delta.signum() * 20., TouchPhase::Moved);
            scroll(cx, 0., TouchPhase::Ended);
            cx.executor().advance_clock(Duration::from_millis(16));
            draw(cx);
            scroll(cx, delta, TouchPhase::Moved);
            scroll(cx, 0., TouchPhase::Started);
            scroll(cx, delta.signum() * 20., TouchPhase::Moved);
            draw(cx);
            // Here each 0.09px delta rounds to 0.0625px in the stored offset.
            let expected = -1_000_000. + delta.signum() * 40.125;
            assert!((handle.offset().y.as_f32() - expected).abs() < 0.001);
            assert_eq!(handle.bounds().origin, origin);
        }
    }

    #[gpui::test]
    fn ordinary_mouse_wheel_keeps_the_shared_viewport_undisplaced(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| WheelViewport(handle, px(600.))
        });
        draw(cx);
        let origin = handle.bounds().origin;
        cx.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Lines(point(0., -100.)),
            ..Default::default()
        });
        draw(cx);
        cx.executor().advance_clock(Duration::from_millis(16));
        draw(cx);
        assert_eq!(handle.offset().y, -handle.max_offset().y);
        assert_eq!(handle.bounds().origin, origin);
    }

    #[gpui::test]
    fn wheel_scrolling_interrupts_the_shared_return(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| WheelViewport(handle, px(600.))
        });
        draw(cx);
        let wheel = |cx: &mut VisualTestContext, dy| {
            cx.simulate_event(ScrollEvent {
                position: point(px(100.), px(100.)),
                delta: ScrollDelta::Lines(point(0., dy)),
                ..Default::default()
            });
        };
        scroll(cx, -1000., TouchPhase::Started);
        scroll(cx, 0., TouchPhase::Ended);
        draw(cx);
        assert_eq!(handle.offset().y, -handle.max_offset().y);
        cx.executor().advance_clock(Duration::from_millis(200));
        draw(cx);
        let end = handle.offset().y;
        wheel(cx, 2.);
        assert!(
            handle.offset().y > end,
            "the new wheel input scrolls before the next frame"
        );
        draw(cx);
    }

    /// A scroll area with a shorter one inside it, 100 px down.
    struct Nested {
        outer: ScrollHandle,
        inner: ScrollHandle,
        inner_enabled: bool,
    }

    impl Render for Nested {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            ScrollBounce::new(
                "outer",
                &self.outer,
                div()
                    .id("outer-viewport")
                    .w(px(200.))
                    .h(px(300.))
                    .overflow_y_scroll()
                    .track_scroll(&self.outer)
                    .child(div().h(px(100.)).w_full())
                    .child(
                        ScrollBounce::new(
                            "inner",
                            &self.inner,
                            div()
                                .id("inner-viewport")
                                .w(px(200.))
                                .h(px(100.))
                                .overflow_y_scroll()
                                .track_scroll(&self.inner)
                                .child(div().h(px(400.)).w_full()),
                        )
                        .enabled(self.inner_enabled),
                    )
                    .child(div().h(px(600.)).w_full()),
            )
            .enabled(true)
        }
    }

    fn nested(cx: &mut TestAppContext, inner_enabled: bool) -> (Nested, &mut VisualTestContext) {
        let (outer, inner) = (ScrollHandle::new(), ScrollHandle::new());
        let (_, cx) = cx.add_window_view({
            let (outer, inner) = (outer.clone(), inner.clone());
            move |_, _| Nested {
                outer,
                inner,
                inner_enabled,
            }
        });
        draw(cx);
        (
            Nested {
                outer,
                inner,
                inner_enabled,
            },
            cx,
        )
    }

    fn scroll_at(cx: &mut VisualTestContext, y: f32, delta: f32, phase: TouchPhase) {
        cx.simulate_event(ScrollEvent {
            position: point(px(100.), px(y)),
            delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
            touch_phase: phase,
            ..Default::default()
        });
        draw(cx);
    }

    #[gpui::test]
    fn the_innermost_area_takes_the_whole_gesture(cx: &mut TestAppContext) {
        let (areas, cx) = nested(cx, true);
        let inner_origin = areas.inner.bounds().origin.y;
        scroll_at(cx, 150., 0., TouchPhase::Started);
        scroll_at(cx, 150., -200., TouchPhase::Moved);
        assert_eq!(areas.inner.offset().y, px(-200.), "the inner area scrolls");
        assert_eq!(areas.outer.offset().y, px(0.), "the outer one does not");
        // At its end the inner area stretches instead of handing over.
        scroll_at(cx, 150., -200., TouchPhase::Moved);
        assert_eq!(areas.inner.offset().y, px(-300.));
        assert_eq!(areas.outer.offset().y, px(0.));
        assert!(areas.inner.bounds().origin.y < inner_origin);
        // Outside the inner area, the outer one scrolls.
        scroll_at(cx, 150., 0., TouchPhase::Ended);
        scroll_at(cx, 20., -50., TouchPhase::Moved);
        assert_eq!(areas.outer.offset().y, px(-50.));
    }

    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn page_wheel_uses_the_viewport_of_each_nested_scroll_owner(cx: &mut TestAppContext) {
        let (areas, cx) = nested(cx, true);
        let inner_origin = areas.inner.bounds().origin;
        let page_down = |cx: &mut VisualTestContext| {
            cx.simulate_event(ScrollEvent {
                position: point(px(100.), px(150.)),
                delta: ScrollDelta::Pages(point(0., -1.)),
                ..Default::default()
            });
            draw(cx);
        };

        for offset in [-100., -200., -300.] {
            page_down(cx);
            assert_eq!(areas.inner.offset().y, px(offset));
            assert_eq!(areas.outer.offset().y, px(0.));
            assert_eq!(areas.inner.bounds().origin, inner_origin);
        }

        page_down(cx);
        assert_eq!(areas.inner.offset().y, px(-300.));
        assert_eq!(areas.outer.offset().y, px(-300.));
    }

    #[gpui::test]
    fn a_disabled_inner_area_still_keeps_its_scroll(cx: &mut TestAppContext) {
        let (areas, cx) = nested(cx, false);
        let inner_origin = areas.inner.bounds().origin.y;
        scroll_at(cx, 150., -50., TouchPhase::Moved);
        assert_eq!(areas.inner.offset().y, px(-50.), "the inner area scrolls");
        assert_eq!(areas.outer.offset().y, px(0.), "the outer one does not");
        // At its end it stops without stretching.
        scroll_at(cx, 150., -500., TouchPhase::Moved);
        assert_eq!(areas.inner.offset().y, px(-300.));
        assert_eq!(areas.inner.bounds().origin.y, inner_origin);
        assert_eq!(areas.outer.offset().y, px(0.));
    }

    struct ListTest(gpui::ListState);

    impl Render for ListTest {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            ScrollBounce::new(
                "bounce-list",
                &self.0,
                gpui::list(self.0.clone(), |_, _, _| {
                    div().h(px(40.)).into_any_element()
                })
                .w(px(200.))
                .h(px(200.)),
            )
            .enabled(true)
            .scroll_wheel(false)
        }
    }

    #[gpui::test]
    fn list_reverse_drag_preserves_events_before_the_next_frame(cx: &mut TestAppContext) {
        let handle = gpui::ListState::new(30, gpui::ListAlignment::Top, px(0.)).measure_all();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ListTest(handle)
        });
        draw(cx);
        scroll(cx, 100., TouchPhase::Started);
        scroll(cx, -140., TouchPhase::Moved);
        assert_eq!(handle.offset().y, px(-40.));
        scroll(cx, -10., TouchPhase::Moved);
        draw(cx);
        assert_eq!(handle.offset().y, px(-50.));
    }

    #[gpui::test]
    fn trackpad_release_between_frames_does_not_bounce_in_the_middle(cx: &mut TestAppContext) {
        let handle = gpui::ListState::new(30, gpui::ListAlignment::Top, px(0.)).measure_all();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ListTest(handle)
        });
        draw(cx);
        handle.set_offset(point(px(0.), px(-400.)));
        draw(cx);
        let origin = handle.viewport_bounds().origin.y;
        // Unlike simulate_event (which may draw after each event), dispatch
        // both packets within one update to exercise native input coalescing.
        cx.update(|window, cx| {
            for (delta, phase) in [(-30., TouchPhase::Started), (0., TouchPhase::Ended)] {
                window.dispatch_event(
                    gpui::PlatformInput::Scroll(ScrollEvent {
                        position: point(px(100.), px(100.)),
                        delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
                        touch_phase: phase,
                        ..Default::default()
                    }),
                    cx,
                );
            }
        });
        draw(cx);
        assert_eq!(handle.viewport_bounds().origin.y, origin);
        assert!(handle.offset().y < px(-300.) && handle.offset().y > px(-500.));
    }

    #[gpui::test]
    fn trackpad_direction_change_between_frames_does_not_bounce_in_the_middle(
        cx: &mut TestAppContext,
    ) {
        let handle = gpui::ListState::new(30, gpui::ListAlignment::Top, px(0.)).measure_all();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ListTest(handle)
        });
        draw(cx);
        handle.set_offset(point(px(0.), px(-400.)));
        draw(cx);
        let origin = handle.viewport_bounds().origin.y;
        cx.update(|window, cx| {
            for (delta, phase) in [(-30., TouchPhase::Started), (5., TouchPhase::Moved)] {
                window.dispatch_event(
                    gpui::PlatformInput::Scroll(ScrollEvent {
                        position: point(px(100.), px(100.)),
                        delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
                        touch_phase: phase,
                        ..Default::default()
                    }),
                    cx,
                );
            }
        });
        draw(cx);
        assert!(handle.offset().y < px(-300.) && handle.offset().y > px(-500.));
        assert_eq!(handle.viewport_bounds().origin.y, origin);
    }

    #[gpui::test]
    fn list_stretches_only_the_distance_past_either_edge(cx: &mut TestAppContext) {
        for (start, delta, end) in [(-30., 50., 0.), (-970., -50., -1000.)] {
            let mut app = cx.new_app();
            let handle = gpui::ListState::new(30, gpui::ListAlignment::Top, px(0.)).measure_all();
            let (_, cx) = app.add_window_view({
                let handle = handle.clone();
                move |_, _| ListTest(handle)
            });
            draw(cx);
            handle.set_offset(point(px(0.), px(start)));
            draw(cx);
            let origin = handle.viewport_bounds().origin.y;
            scroll(cx, delta, TouchPhase::Started);
            draw(cx);
            assert_eq!(handle.offset().y, px(end));
            let stretch = (handle.viewport_bounds().origin.y - origin).as_f32();
            assert_eq!(stretch.signum(), delta.signum());
            // Of the 50 px input, 30 px is ordinary scrolling. Only the
            // remaining 20 px may be rubber-banded (resistance reduces it).
            assert!(stretch.abs() > 0. && stretch.abs() < 20.);
        }
    }

    #[gpui::test]
    fn reverse_drag_consumes_stretch_before_scrolling_content(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollTest {
                handle,
                enabled: true,
            }
        });
        draw(cx);
        let origin = handle.bounds().origin.y;
        assert_eq!(origin, px(20.));
        scroll(cx, 100., TouchPhase::Started);
        draw(cx);
        assert_eq!(handle.offset().y, px(0.));
        assert!(handle.bounds().origin.y > origin);
        scroll(cx, -140., TouchPhase::Moved);
        draw(cx);
        assert_eq!(handle.offset().y, px(-40.));
        assert_eq!(handle.bounds().origin.y, origin);
    }

    #[gpui::test]
    fn touch_release_ignores_momentum_until_a_new_touch_takes_over(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollTest {
                handle,
                enabled: true,
            }
        });
        draw(cx);
        let origin = handle.bounds().origin.y;
        scroll(cx, 100., TouchPhase::Started);
        draw(cx);
        assert!(handle.bounds().origin.y > origin);
        scroll(cx, 0., TouchPhase::Ended);
        draw(cx);
        let released = handle.bounds().origin.y;
        // The iOS backend emits Moved packets for momentum after finger-up.
        // Even a large inward packet must not move the logical list while
        // the returning edge owns this gesture.
        scroll(cx, -400., TouchPhase::Moved);
        draw(cx);
        assert_eq!(handle.offset().y, px(0.));
        assert!(handle.bounds().origin.y <= released);
        // A new finger-down must end suppression and take over immediately.
        scroll(cx, 0., TouchPhase::Started);
        scroll(cx, -250., TouchPhase::Moved);
        draw(cx);
        assert!(handle.offset().y < px(0.));
        assert_eq!(handle.bounds().origin.y, origin);
    }

    #[gpui::test]
    fn phaseless_wheel_scrolls_back_right_after_bouncing(cx: &mut TestAppContext) {
        let handle = gpui::ListState::new(30, gpui::ListAlignment::Top, px(0.)).measure_all();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ListTest(handle)
        });
        draw(cx);
        handle.set_offset(point(px(0.), px(-1000.)));
        draw(cx);
        let origin = handle.viewport_bounds().origin.y;
        // Smooth-scrolling mouse drivers on macOS: precise deltas, no phase.
        scroll(cx, -50., TouchPhase::Moved);
        draw(cx);
        assert!(handle.viewport_bounds().origin.y < origin);
        scroll(cx, 200., TouchPhase::Moved);
        draw(cx);
        assert!(handle.offset().y > px(-1000.));
        assert_eq!(handle.viewport_bounds().origin.y, origin);
    }

    #[gpui::test]
    fn phaseless_wheel_bounces_again_only_after_a_pause(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollTest {
                handle,
                enabled: true,
            }
        });
        draw(cx);
        scroll(cx, 50., TouchPhase::Moved);
        draw(cx);
        let bounced = handle.bounds().origin.y;
        // Momentum after an edge hit keeps pushing outward; it must not
        // stretch further.
        scroll(cx, 50., TouchPhase::Moved);
        draw(cx);
        assert!(handle.bounds().origin.y <= bounced);
        cx.executor().advance_clock(MOMENTUM_GAP);
        scroll(cx, 50., TouchPhase::Moved);
        draw(cx);
        assert!(handle.bounds().origin.y > bounced);
        assert_eq!(handle.offset().y, px(0.));
    }

    #[gpui::test]
    fn tiny_drag_catching_momentum_does_not_start_a_reverse_fling(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollTest {
                handle,
                enabled: true,
            }
        });
        draw(cx);
        handle.set_offset(point(px(0.), px(-200.)));
        draw(cx);

        // GPUI ends the old momentum stream, then starts a drag at zero
        // displacement when a finger catches the moving content.
        scroll(cx, -60., TouchPhase::Started);
        scroll(cx, 0., TouchPhase::Ended);
        draw(cx);
        scroll(cx, -100., TouchPhase::Moved);
        draw(cx);
        scroll(cx, 0., TouchPhase::Ended);
        draw(cx);
        let before_catch = handle.offset().y;
        assert!(before_catch < px(0.));
        scroll(cx, 0., TouchPhase::Started);
        scroll(cx, 8., TouchPhase::Moved);
        scroll(cx, 0., TouchPhase::Ended);
        draw(cx);
        let stopped = handle.offset().y;
        assert_eq!(stopped, before_catch + px(8.));

        // The recognizer can synthesize a large reverse momentum packet from
        // that 8 px movement. It must not move the logical viewport.
        scroll(cx, 100., TouchPhase::Moved);
        draw(cx);
        assert_eq!(handle.offset().y, stopped);

        // A fresh gesture restores ordinary scrolling and momentum.
        scroll(cx, -20., TouchPhase::Started);
        scroll(cx, 0., TouchPhase::Ended);
        scroll(cx, -10., TouchPhase::Moved);
        draw(cx);
        assert_eq!(handle.offset().y, stopped - px(30.));
    }

    #[gpui::test]
    fn deliberate_drag_after_catching_momentum_can_fling(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollTest {
                handle,
                enabled: true,
            }
        });
        draw(cx);
        handle.set_offset(point(px(0.), px(-200.)));
        draw(cx);

        scroll(cx, 0., TouchPhase::Started);
        scroll(cx, 24., TouchPhase::Moved);
        scroll(cx, 0., TouchPhase::Ended);
        draw(cx);
        assert_eq!(handle.offset().y, px(-176.));
        scroll(cx, 40., TouchPhase::Moved);
        draw(cx);
        assert_eq!(handle.offset().y, px(-136.));
    }

    #[gpui::test]
    fn short_catch_release_still_stretches_past_the_edge(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollTest {
                handle,
                enabled: true,
            }
        });
        draw(cx);
        handle.set_offset(point(px(0.), px(-4.)));
        draw(cx);
        let origin = handle.bounds().origin.y;

        scroll(cx, 0., TouchPhase::Started);
        scroll(cx, 8., TouchPhase::Ended);
        draw(cx);
        assert_eq!(handle.offset().y, px(0.));
        assert!(handle.bounds().origin.y > origin);
    }

    #[gpui::test]
    fn disabled_and_reduced_motion_leave_the_viewport_fixed(cx: &mut TestAppContext) {
        for enabled in [false, true] {
            let mut app = cx.new_app();
            if enabled {
                app.update(|cx| cx.set_reduce_motion(true));
            }
            let handle = ScrollHandle::new();
            let (_, cx) = app.add_window_view({
                let handle = handle.clone();
                move |_, _| ScrollTest { handle, enabled }
            });
            draw(cx);
            let origin = handle.bounds().origin.y;
            scroll(cx, 100., TouchPhase::Started);
            draw(cx);
            assert_eq!(handle.bounds().origin.y, origin);
            scroll(cx, -40., TouchPhase::Moved);
            draw(cx);
            assert_eq!(handle.offset().y, px(-40.));
        }
    }

    #[test]
    fn resistance_and_reverse_preserve_unconsumed_distance() {
        let mut scroll = Physics::default();
        scroll.begin(600.);
        assert_eq!(scroll.pull(100.), 0.);
        assert!(scroll.offset() > 0. && scroll.offset() < 55.);
        assert_eq!(scroll.pull(-130.), -30.);
        assert_eq!(scroll.offset(), 0.);
    }

    #[gpui::test]
    fn diagonal_wobble_stays_with_the_stretch(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollTest {
                handle,
                enabled: true,
            }
        });
        draw(cx);
        let origin = handle.bounds().origin.y;
        scroll(cx, 100., TouchPhase::Started);
        draw(cx);
        let stretched = handle.bounds().origin.y;
        assert!(stretched > origin);
        // A trackpad swipe that started vertical wobbles horizontal-dominant
        // for a packet. Dispatch within one update so the packets stay within
        // the axis lock's gesture separation.
        cx.update(|window, cx| {
            for delta in [point(px(30.), px(-20.)), point(px(0.), px(-20.))] {
                window.dispatch_event(
                    gpui::PlatformInput::Scroll(ScrollEvent {
                        position: point(px(100.), px(100.)),
                        delta: ScrollDelta::Pixels(delta),
                        touch_phase: TouchPhase::Moved,
                        ..Default::default()
                    }),
                    cx,
                );
            }
        });
        draw(cx);
        // Both packets shrink the stretch; neither scrolls the list.
        assert!(handle.bounds().origin.y < stretched);
        assert!(handle.bounds().origin.y > origin);
        assert_eq!(handle.offset(), point(px(0.), px(0.)));
    }

    #[test]
    fn motion_builder_configures_tracking_and_response() {
        let motion = ScrollBounceMotion::default()
            .with_tracking(0.4)
            .with_response(Duration::from_millis(300))
            .with_max_stretch(24.);
        assert_eq!(motion.tracking(), 0.4);
        assert_eq!(motion.response(), Duration::from_millis(300));
        assert_eq!(motion.max_stretch(), Some(24.));
    }

    #[test]
    fn tracking_scales_the_first_stretch() {
        let stretch = |tracking: f32| {
            let mut scroll = Physics {
                motion: ScrollBounceMotion::default().with_tracking(tracking),
                ..Physics::default()
            };
            scroll.begin(600.);
            scroll.pull(100.);
            scroll.offset()
        };
        assert!(stretch(0.3) < stretch(0.55));
        assert!(stretch(0.55) < stretch(0.8));
    }

    #[test]
    fn response_scales_the_return_and_zero_snaps() {
        let remaining = |response: Duration| {
            let mut scroll = Physics {
                motion: ScrollBounceMotion::default().with_response(response),
                ..Physics::default()
            };
            scroll.begin(600.);
            scroll.pull(180.);
            scroll.release();
            scroll.step(0.25);
            scroll.offset()
        };
        assert!(remaining(Duration::from_secs(1)) > remaining(Duration::from_millis(524)));
        assert!(remaining(Duration::from_millis(524)) > remaining(Duration::from_millis(200)));
        assert_eq!(remaining(Duration::ZERO), 0.);
    }

    #[test]
    fn regrabbing_a_displaced_edge_keeps_its_extent() {
        let mut scroll = Physics::default();
        scroll.begin(600.);
        scroll.pull(-150.);
        scroll.release();
        scroll.step(0.08);
        let before = scroll.offset();
        // The viewport shrank below the displacement while the edge was
        // returning. The finger still lands on the edge where it is.
        scroll.begin(40.);
        assert!((scroll.offset() - before).abs() < 0.001);
        // And a short pull inward moves the edge right away.
        scroll.pull(10.);
        assert!(scroll.offset() > before);
        assert!(scroll.offset() < before + 10.);
    }

    #[test]
    fn a_gesture_from_rest_adopts_the_current_extent() {
        let mut scroll = Physics::default();
        scroll.begin(600.);
        scroll.begin(40.);
        scroll.pull(-100.);
        // The stretch saturates below the 40 px viewport, not the 600 px one.
        assert!(scroll.offset() > -40.);
    }

    #[test]
    fn grabbing_the_spring_does_not_jump() {
        let mut scroll = Physics::default();
        scroll.begin(600.);
        scroll.pull(-150.);
        scroll.release();
        scroll.step(0.08);
        let before = scroll.offset();
        scroll.begin(600.);
        assert!((scroll.offset() - before).abs() < 0.001);
        let held = scroll.offset();
        assert!(!scroll.step(0.1));
        assert_eq!(scroll.offset(), held);
    }

    #[test]
    fn spring_has_the_same_trajectory_at_60_and_120_hz() {
        let at = |hz: usize| {
            let mut scroll = Physics::default();
            scroll.begin(600.);
            scroll.pull(180.);
            scroll.release();
            for _ in 0..hz / 4 {
                scroll.step(1. / hz as f32);
            }
            scroll.offset()
        };
        assert!((at(60) - at(120)).abs() < 0.001);
    }

    #[test]
    fn return_keeps_a_visible_tail_after_a_quarter_second() {
        let mut scroll = Physics {
            position: 100.,
            ..Physics::default()
        };
        assert!(scroll.step(0.25));
        // A 100 px release should still have a visible, decelerating tail
        // after 250 ms instead of snapping almost completely back by then.
        assert!(scroll.offset() > 10. && scroll.offset() < 30.);
        assert!(scroll.velocity < 0.);
    }

    #[test]
    fn spring_settles_without_crossing_the_boundary() {
        let mut scroll = Physics::default();
        scroll.begin(600.);
        scroll.pull(-200.);
        scroll.release();
        let mut previous = scroll.offset();
        for _ in 0..120 {
            scroll.step(1. / 120.);
            assert!(scroll.offset() >= previous && scroll.offset() <= 0.);
            previous = scroll.offset();
        }
        assert_eq!(scroll.offset(), 0.);
        assert!(scroll.suppress_momentum);
        scroll.begin(600.);
        assert!(!scroll.suppress_momentum);
    }

    mod wheel_lifecycle {
        use super::{Nested, nested};
        use crate::{
            ScrollBounce, ScrollbarHandle as _, VirtualListScrollHandle, input::TextareaState,
        };
        use gpui::{
            AppContext as _, Axis, Context, Entity, InteractiveElement as _, IntoElement,
            ParentElement as _, Pixels, PlatformInput, Render, ScrollDelta, ScrollEvent,
            ScrollHandle, StatefulInteractiveElement as _, Styled as _, TestAppContext, TouchPhase,
            VisualTestContext, Window, div, point, px, size,
        };
        use std::{rc::Rc, time::Duration};

        fn paint(cx: &mut VisualTestContext) {
            cx.update(|window, cx| {
                // Fast may retain a drawn view unless the test invalidates it.
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }

        fn packets(cx: &mut VisualTestContext, y: f32, packets: &[(f32, TouchPhase)]) {
            // A single update guarantees no intervening paint. simulate_event may
            // draw after each event and would hide stale claims within a frame.
            cx.update(|window, cx| {
                for &(delta, touch_phase) in packets {
                    window.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: point(px(50.), px(y)),
                            delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
                            touch_phase,
                            ..Default::default()
                        }),
                        cx,
                    );
                }
            });
        }

        fn swipe(cx: &mut VisualTestContext, delta: f32, phase: TouchPhase) {
            packets(cx, 150., &[(delta, phase)]);
            paint(cx);
        }

        fn settle(cx: &mut VisualTestContext) {
            for _ in 0..120 {
                cx.executor().advance_clock(Duration::from_millis(16));
                paint(cx);
            }
        }

        fn assert_outer_stretch(areas: &Nested, outer_origin: Pixels, relative_origin: Pixels) {
            assert_eq!(areas.outer.offset().y, px(0.));
            assert_eq!(areas.inner.offset().y, px(0.));
            assert!(areas.outer.bounds().origin.y > outer_origin);
            assert_eq!(
                areas.inner.bounds().origin.y - areas.outer.bounds().origin.y,
                relative_origin,
                "the inner viewport follows its parent without stretching separately"
            );
        }

        #[gpui::test]
        fn fresh_edge_gestures_choose_the_same_owner_across_paints(cx: &mut TestAppContext) {
            struct Case {
                name: &'static str,
                first_delta: f32,
                second_phase: TouchPhase,
                paint_after_start: bool,
            }
            for case in [
                Case {
                    name: "nonzero start control",
                    first_delta: 30.,
                    second_phase: TouchPhase::Moved,
                    paint_after_start: true,
                },
                Case {
                    name: "zero start then move with paint",
                    first_delta: 0.,
                    second_phase: TouchPhase::Moved,
                    paint_after_start: true,
                },
                Case {
                    name: "zero start then move before paint",
                    first_delta: 0.,
                    second_phase: TouchPhase::Moved,
                    paint_after_start: false,
                },
                Case {
                    name: "MayBegin then Began with paint",
                    first_delta: 0.,
                    second_phase: TouchPhase::Started,
                    paint_after_start: true,
                },
                Case {
                    name: "MayBegin then Began before paint",
                    first_delta: 0.,
                    second_phase: TouchPhase::Started,
                    paint_after_start: false,
                },
            ] {
                eprintln!("case: {}", case.name);
                let mut app = cx.new_app();
                let (areas, cx) = nested(&mut app, true);
                paint(cx);
                let outer_origin = areas.outer.bounds().origin.y;
                let relative_origin = areas.inner.bounds().origin.y - outer_origin;
                if case.paint_after_start {
                    swipe(cx, case.first_delta, TouchPhase::Started);
                    swipe(cx, 30., case.second_phase);
                } else {
                    packets(
                        cx,
                        150.,
                        &[
                            (case.first_delta, TouchPhase::Started),
                            (30., case.second_phase),
                        ],
                    );
                    paint(cx);
                }
                assert_outer_stretch(&areas, outer_origin, relative_origin);
                swipe(cx, 30., TouchPhase::Moved);
                assert_outer_stretch(&areas, outer_origin, relative_origin);
            }
        }

        #[gpui::test]
        fn an_unmoved_touch_outlives_the_momentum_gap(cx: &mut TestAppContext) {
            let (areas, cx) = nested(cx, true);
            paint(cx);
            let outer_origin = areas.outer.bounds().origin.y;
            let relative_origin = areas.inner.bounds().origin.y - outer_origin;
            swipe(cx, 0., TouchPhase::Started);
            cx.executor().advance_clock(Duration::from_millis(300));
            paint(cx);
            swipe(cx, 30., TouchPhase::Moved);
            assert_outer_stretch(&areas, outer_origin, relative_origin);
        }

        #[gpui::test]
        fn terminal_packets_release_the_viewport_that_acquired_the_gesture(
            cx: &mut TestAppContext,
        ) {
            for outer_owns in [true, false] {
                for terminal in [TouchPhase::Ended, TouchPhase::Cancelled] {
                    for rest_millis in [0, 300] {
                        eprintln!(
                            "outer_owns={outer_owns}, terminal={terminal:?}, rest_millis={rest_millis}"
                        );
                        let mut app = cx.new_app();
                        let (areas, cx) = nested(&mut app, true);
                        paint(cx);
                        let outer_origin = areas.outer.bounds().origin.y;
                        let inner_origin = areas.inner.bounds().origin.y;
                        if outer_owns {
                            swipe(cx, 30., TouchPhase::Started);
                            assert!(areas.outer.bounds().origin.y > outer_origin);
                        } else {
                            swipe(cx, -200., TouchPhase::Started);
                            swipe(cx, -200., TouchPhase::Moved);
                            assert_eq!(areas.inner.offset().y, -areas.inner.max_offset().y);
                            assert!(areas.inner.bounds().origin.y < inner_origin);
                        }
                        let held_outer = areas.outer.bounds().origin.y;
                        let held_inner = areas.inner.bounds().origin.y;
                        let logical_inner = areas.inner.offset();
                        // A zero Moved after real movement is rest, not cancellation.
                        swipe(cx, 0., TouchPhase::Moved);
                        cx.executor()
                            .advance_clock(Duration::from_millis(rest_millis));
                        paint(cx);
                        assert_eq!(areas.outer.bounds().origin.y, held_outer);
                        assert_eq!(areas.inner.bounds().origin.y, held_inner);
                        swipe(cx, 0., terminal);
                        settle(cx);
                        assert_eq!(areas.outer.bounds().origin.y, outer_origin);
                        assert_eq!(areas.inner.bounds().origin.y, inner_origin);
                        assert_eq!(areas.outer.offset().y, px(0.));
                        assert_eq!(areas.inner.offset(), logical_inner);
                    }
                }
            }
        }

        #[gpui::test]
        fn sideways_terminal_packets_release_an_acquired_vertical_edge(cx: &mut TestAppContext) {
            for outer_owns in [true, false] {
                for terminal in [TouchPhase::Ended, TouchPhase::Cancelled] {
                    eprintln!("outer_owns={outer_owns}, sideways terminal={terminal:?}");
                    let mut app = cx.new_app();
                    let (areas, cx) = nested(&mut app, true);
                    paint(cx);
                    let outer_origin = areas.outer.bounds().origin.y;
                    let inner_origin = areas.inner.bounds().origin.y;
                    if outer_owns {
                        swipe(cx, 30., TouchPhase::Started);
                        assert!(areas.outer.bounds().origin.y > outer_origin);
                    } else {
                        swipe(cx, -200., TouchPhase::Started);
                        swipe(cx, -200., TouchPhase::Moved);
                        assert!(areas.inner.bounds().origin.y < inner_origin);
                    }
                    let logical_inner = areas.inner.offset();
                    cx.update(|window, cx| {
                        window.dispatch_event(
                            PlatformInput::Scroll(ScrollEvent {
                                position: point(px(50.), px(150.)),
                                delta: ScrollDelta::Pixels(point(px(30.), px(0.))),
                                touch_phase: terminal,
                                ..Default::default()
                            }),
                            cx,
                        );
                    });
                    paint(cx);
                    settle(cx);
                    assert_eq!(areas.outer.bounds().origin.y, outer_origin);
                    assert_eq!(areas.inner.bounds().origin.y, inner_origin);
                    assert_eq!(areas.outer.offset().y, px(0.));
                    assert_eq!(areas.inner.offset(), logical_inner);
                }
            }
        }

        #[gpui::test]
        fn an_acquired_outer_gesture_keeps_its_inward_reversal(cx: &mut TestAppContext) {
            let (areas, cx) = nested(cx, true);
            paint(cx);
            let outer_origin = areas.outer.bounds().origin.y;
            swipe(cx, 30., TouchPhase::Started);
            assert!(areas.outer.bounds().origin.y > outer_origin);
            swipe(cx, -40., TouchPhase::Moved);
            assert!(
                areas.outer.offset().y < px(0.),
                "the acquired outer gesture scrolls back from its edge"
            );
            assert_eq!(
                areas.inner.offset().y,
                px(0.),
                "the child does not steal the reversal"
            );
            assert_eq!(areas.outer.bounds().origin.y, outer_origin);
            let outer_offset = areas.outer.offset();
            swipe(cx, -20., TouchPhase::Started);
            assert_eq!(
                areas.inner.offset().y,
                px(-20.),
                "a fresh gesture can choose the inner area"
            );
            assert_eq!(areas.outer.offset(), outer_offset);
            swipe(cx, 0., TouchPhase::Ended);
            cx.executor().advance_clock(Duration::from_millis(300));
            paint(cx);
            swipe(cx, -10., TouchPhase::Moved);
            assert_eq!(areas.outer.offset(), outer_offset);
            assert_eq!(areas.inner.offset().y, px(-30.));
        }

        #[gpui::test]
        fn a_new_child_gesture_releases_the_previous_outer_edge(cx: &mut TestAppContext) {
            let (areas, cx) = nested(cx, true);
            paint(cx);
            let outer_origin = areas.outer.bounds().origin.y;
            swipe(cx, 30., TouchPhase::Started);
            assert!(areas.outer.bounds().origin.y > outer_origin);
            swipe(cx, -20., TouchPhase::Started);
            assert_eq!(areas.inner.offset().y, px(-20.));
            swipe(cx, 0., TouchPhase::Ended);
            settle(cx);
            assert_eq!(areas.outer.bounds().origin.y, outer_origin);
            assert_eq!(areas.outer.offset().y, px(0.));
            assert_eq!(areas.inner.offset().y, px(-20.));
        }

        #[gpui::test]
        fn zero_starts_catch_selected_held_and_returning_edges(cx: &mut TestAppContext) {
            for returning in [false, true] {
                eprintln!("returning={returning}");
                let mut app = cx.new_app();
                let (areas, cx) = nested(&mut app, true);
                paint(cx);
                let origin = areas.outer.bounds().origin.y;
                packets(cx, 20., &[(30., TouchPhase::Started)]);
                paint(cx);
                if returning {
                    packets(cx, 20., &[(0., TouchPhase::Ended)]);
                    cx.executor().advance_clock(Duration::from_millis(64));
                    paint(cx);
                }
                let caught = areas.outer.bounds().origin.y;
                assert!(caught > origin);
                packets(cx, 20., &[(0., TouchPhase::Started)]);
                paint(cx);
                assert!((areas.outer.bounds().origin.y - caught).abs() < px(0.01));
                cx.executor().advance_clock(Duration::from_millis(300));
                paint(cx);
                assert!((areas.outer.bounds().origin.y - caught).abs() < px(0.01));
                packets(cx, 20., &[(0., TouchPhase::Ended)]);
                settle(cx);
                assert_eq!(areas.outer.bounds().origin.y, origin);
                assert_eq!(areas.outer.offset().y, px(0.));
                assert_eq!(areas.inner.offset().y, px(0.));
            }
        }

        #[gpui::test]
        fn an_unmoved_start_can_finish_with_one_nonzero_terminal_delta(cx: &mut TestAppContext) {
            for outer_owns in [true, false] {
                for terminal in [TouchPhase::Ended, TouchPhase::Cancelled] {
                    for paint_after_start in [true, false] {
                        eprintln!(
                            "outer_owns={outer_owns}, terminal={terminal:?}, paint_after_start={paint_after_start}"
                        );
                        let mut app = cx.new_app();
                        let (areas, cx) = nested(&mut app, true);
                        if outer_owns {
                            areas
                                .inner
                                .set_offset(point(px(0.), -areas.inner.max_offset().y));
                        }
                        paint(cx);
                        let inner_before = areas.inner.offset().y;
                        let outer_origin = areas.outer.bounds().origin.y;
                        let relative_origin = areas.inner.bounds().origin.y - outer_origin;
                        if paint_after_start {
                            swipe(cx, 0., TouchPhase::Started);
                            swipe(cx, -30., terminal);
                        } else {
                            packets(cx, 150., &[(0., TouchPhase::Started), (-30., terminal)]);
                            paint(cx);
                        }
                        let expected_outer = if outer_owns { px(-30.) } else { px(0.) };
                        let expected_inner = if outer_owns { inner_before } else { px(-30.) };
                        assert_eq!(areas.outer.offset().y, expected_outer);
                        assert_eq!(areas.inner.offset().y, expected_inner);
                        settle(cx);
                        assert_eq!(areas.outer.offset().y, expected_outer);
                        assert_eq!(areas.inner.offset().y, expected_inner);
                        assert_eq!(areas.outer.bounds().origin.y, outer_origin);
                        assert_eq!(
                            areas.inner.bounds().origin.y - outer_origin,
                            relative_origin + expected_outer
                        );
                        #[cfg(target_os = "macos")]
                        {
                            // A pending start must not replace the terminal phase
                            // and leave an invisible held drag in the middle.
                            packets(
                                cx,
                                if outer_owns { 20. } else { 150. },
                                &[(60., TouchPhase::Moved)],
                            );
                            paint(cx);
                            cx.executor().advance_clock(Duration::from_millis(16));
                            paint(cx);
                            assert_eq!(areas.outer.offset().y, px(0.));
                            assert_eq!(
                                areas.inner.offset().y,
                                if outer_owns { inner_before } else { px(0.) }
                            );
                            assert_eq!(areas.outer.bounds().origin.y, outer_origin);
                            assert_eq!(
                                areas.inner.bounds().origin.y - outer_origin,
                                relative_origin
                            );
                        }
                    }
                }
            }
        }

        #[gpui::test]
        fn a_terminal_delta_scrolls_its_owner_once_before_releasing(cx: &mut TestAppContext) {
            for outer_owns in [true, false] {
                for terminal in [TouchPhase::Ended, TouchPhase::Cancelled] {
                    eprintln!("outer_owns={outer_owns}, terminal={terminal:?}");
                    let mut app = cx.new_app();
                    let (areas, cx) = nested(&mut app, true);
                    if outer_owns {
                        areas
                            .inner
                            .set_offset(point(px(0.), -areas.inner.max_offset().y));
                    }
                    paint(cx);
                    let inner_before = areas.inner.offset().y;
                    packets(cx, 150., &[(-20., TouchPhase::Started), (-30., terminal)]);
                    paint(cx);
                    let expected_outer = if outer_owns { px(-50.) } else { px(0.) };
                    let expected_inner = if outer_owns { inner_before } else { px(-50.) };
                    assert_eq!(areas.outer.offset().y, expected_outer);
                    assert_eq!(areas.inner.offset().y, expected_inner);
                    settle(cx);
                    assert_eq!(areas.outer.offset().y, expected_outer);
                    assert_eq!(areas.inner.offset().y, expected_inner);
                }
            }
        }

        #[cfg(target_os = "macos")]
        #[gpui::test]
        fn cancelled_unmoved_touches_do_not_turn_later_mouse_packets_into_drags(
            cx: &mut TestAppContext,
        ) {
            for terminal in [TouchPhase::Moved, TouchPhase::Ended, TouchPhase::Cancelled] {
                for terminal_y in [150., 20.] {
                    eprintln!("terminal={terminal:?}, terminal_y={terminal_y}");
                    let mut app = cx.new_app();
                    let (areas, cx) = nested(&mut app, true);
                    paint(cx);
                    let outer_origin = areas.outer.bounds().origin;
                    let inner_origin = areas.inner.bounds().origin;
                    swipe(cx, 0., TouchPhase::Started);
                    // Pinned macOS backends represent an unmoved native Cancelled
                    // as Moved(0). Also terminate outside the original child.
                    packets(cx, terminal_y, &[(0., terminal)]);
                    paint(cx);
                    cx.executor().advance_clock(Duration::from_millis(300));
                    paint(cx);
                    swipe(cx, 30., TouchPhase::Moved);
                    swipe(cx, 30., TouchPhase::Moved);
                    cx.executor().advance_clock(Duration::from_millis(16));
                    paint(cx);
                    assert_eq!(areas.outer.offset().y, px(0.));
                    assert_eq!(areas.inner.offset().y, px(0.));
                    assert_eq!(areas.outer.bounds().origin, outer_origin);
                    assert_eq!(areas.inner.bounds().origin, inner_origin);
                }
            }
        }

        #[derive(Clone, Copy, Debug)]
        enum Participant {
            Input,
            List,
            WrappedList,
        }

        #[derive(Clone)]
        enum Child {
            Input(Entity<TextareaState>),
            List(VirtualListScrollHandle, bool),
        }

        struct Page {
            outer: ScrollHandle,
            child: Child,
        }

        impl Render for Page {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let child = match &self.child {
                    Child::Input(state) => {
                        div().h(px(120.)).child(state.clone()).into_any_element()
                    }
                    Child::List(handle, wrapped) => {
                        let list = crate::virtual_list(
                            cx.entity(),
                            "nested-list",
                            Axis::Vertical,
                            Rc::new(vec![size(px(20.), px(20.)); 40]),
                            |_, range, _, _| {
                                range
                                    .map(|_| div().w(px(20.)).h(px(20.)))
                                    .collect::<Vec<_>>()
                            },
                        )
                        .track_scroll(handle)
                        .w(px(200.))
                        .h(px(100.));
                        if *wrapped {
                            ScrollBounce::new("list-bounce", handle, list)
                                .enabled(true)
                                .into_any_element()
                        } else {
                            list.into_any_element()
                        }
                    }
                };
                ScrollBounce::new(
                    "page-bounce",
                    &self.outer,
                    div()
                        .id("page")
                        .w(px(200.))
                        .h(px(300.))
                        .overflow_y_scroll()
                        .track_scroll(&self.outer)
                        .child(div().h(px(100.)))
                        .child(child)
                        .child(div().h(px(600.))),
                )
                .enabled(true)
            }
        }

        fn participant(
            cx: &mut TestAppContext,
            kind: Participant,
        ) -> (ScrollHandle, Child, &mut VisualTestContext) {
            cx.update(crate::init);
            let outer = ScrollHandle::new();
            let (view, cx) = cx.add_window_view({
                let outer = outer.clone();
                move |window, cx| {
                    let child = match kind {
                        Participant::Input => {
                            let text = (1..=40)
                                .map(|line| format!("line {line}"))
                                .collect::<Vec<_>>()
                                .join("\n");
                            Child::Input(cx.new(|cx| {
                                TextareaState::new(window, cx)
                                    .scroll_bounce(true)
                                    .default_value(text)
                            }))
                        }
                        Participant::List | Participant::WrappedList => Child::List(
                            VirtualListScrollHandle::new(),
                            matches!(kind, Participant::WrappedList),
                        ),
                    };
                    Page { outer, child }
                }
            });
            paint(cx);
            let child = view.read_with(cx, |view, _| view.child.clone());
            assert!(outer.max_offset().y > px(0.));
            cx.update(|_, cx| {
                let bounds = match &child {
                    Child::Input(state) => {
                        let state = state.read(cx);
                        assert!(
                            state.content_height_f64()
                                > f64::from(state.input_bounds().size.height.as_f32())
                        );
                        state.input_bounds()
                    }
                    Child::List(handle, _) => {
                        assert!(handle.max_offset().y > px(0.));
                        handle.viewport_bounds()
                    }
                };
                assert!(
                    bounds.contains(&point(px(50.), px(150.))),
                    "the packet must hit the intended participant"
                );
            });
            (outer, child, cx)
        }

        fn child_geometry(child: &Child, cx: &mut VisualTestContext) -> (Pixels, Pixels, Pixels) {
            cx.update(|_, cx| match child {
                Child::Input(state) => {
                    let state = state.read(cx);
                    let viewport = state.input_bounds();
                    let text = state.text_bounds().expect("rendered textarea");
                    (
                        state.scroll_offset().y,
                        viewport.origin.y,
                        text.origin.y - viewport.origin.y,
                    )
                }
                Child::List(handle, _) => {
                    (handle.offset().y, handle.viewport_bounds().origin.y, px(0.))
                }
            })
        }

        #[gpui::test]
        fn input_and_list_claims_do_not_leak_into_the_next_dispatch(cx: &mut TestAppContext) {
            for kind in [
                Participant::Input,
                Participant::List,
                Participant::WrappedList,
            ] {
                eprintln!("participant: {kind:?}");
                let mut app = cx.new_app();
                let (outer, child, cx) = participant(&mut app, kind);
                let outer_origin = outer.bounds().origin.y;
                let (_, child_origin, stretch) = child_geometry(&child, cx);
                assert_eq!(stretch, px(0.));
                packets(
                    cx,
                    150.,
                    &[(0., TouchPhase::Started), (30., TouchPhase::Moved)],
                );
                paint(cx);
                let (offset, child_top, stretch) = child_geometry(&child, cx);
                assert_eq!(outer.offset().y, px(0.));
                assert_eq!(offset, px(0.));
                assert!(outer.bounds().origin.y > outer_origin);
                assert_eq!(
                    child_top - outer.bounds().origin.y,
                    child_origin - outer_origin
                );
                assert_eq!(stretch, px(0.));
            }
        }

        #[gpui::test]
        fn input_and_list_deliver_terminal_packets_to_the_outer_owner(cx: &mut TestAppContext) {
            for kind in [
                Participant::Input,
                Participant::List,
                Participant::WrappedList,
            ] {
                for terminal in [TouchPhase::Ended, TouchPhase::Cancelled] {
                    eprintln!("participant: {kind:?}, terminal={terminal:?}");
                    let mut app = cx.new_app();
                    let (outer, child, cx) = participant(&mut app, kind);
                    let outer_origin = outer.bounds().origin.y;
                    let (_, child_origin, _) = child_geometry(&child, cx);
                    swipe(cx, 30., TouchPhase::Started);
                    assert!(outer.bounds().origin.y > outer_origin);
                    swipe(cx, 0., terminal);
                    settle(cx);
                    let (offset, child_top, stretch) = child_geometry(&child, cx);
                    assert_eq!(outer.bounds().origin.y, outer_origin);
                    assert_eq!(outer.offset().y, px(0.));
                    assert_eq!(child_top, child_origin);
                    assert_eq!(offset, px(0.));
                    assert_eq!(stretch, px(0.));
                }
            }
        }

        #[gpui::test]
        fn a_list_and_its_wrapper_consume_terminal_deltas_once(cx: &mut TestAppContext) {
            for terminal in [TouchPhase::Ended, TouchPhase::Cancelled] {
                eprintln!("terminal={terminal:?}");
                let mut app = cx.new_app();
                let (outer, child, cx) = participant(&mut app, Participant::WrappedList);
                packets(cx, 150., &[(-20., TouchPhase::Started), (-30., terminal)]);
                paint(cx);
                assert_eq!(outer.offset().y, px(0.));
                let (offset, _, stretch) = child_geometry(&child, cx);
                assert_eq!(offset, px(-50.));
                assert_eq!(stretch, px(0.));
                settle(cx);
                assert_eq!(child_geometry(&child, cx).0, px(-50.));
                assert_eq!(outer.offset().y, px(0.));
            }
        }

        fn exercise_terminal_over_the_page(
            cx: &mut TestAppContext,
            terminal: TouchPhase,
            visible_edge: bool,
            unclaimed_terminal: bool,
        ) {
            let (areas, cx) = nested(cx, true);
            paint(cx);
            let bottom = -areas.inner.max_offset().y;
            assert!(bottom < px(-20.));
            assert!(areas.outer.max_offset().y > px(10.));
            areas.inner.set_offset(point(px(0.), bottom + px(20.)));
            paint(cx);
            let outer_origin = areas.outer.bounds().origin.y;
            let inner_origin = areas.inner.bounds().origin.y;
            let inner = point(px(50.), areas.inner.bounds().center().y);
            let release = point(
                px(50.),
                if unclaimed_terminal {
                    areas.outer.bounds().bottom() + px(20.)
                } else {
                    outer_origin + px(20.)
                },
            );
            let viewport_size = cx.update(|window, _| window.viewport_size());
            let window_bounds = gpui::Bounds::new(point(px(0.), px(0.)), viewport_size);
            assert!(
                window_bounds.contains(&release),
                "the terminal is inside the test window"
            );
            assert!(areas.inner.bounds().contains(&inner));
            assert!(areas.outer.bounds().contains(&inner));
            assert_eq!(
                areas.outer.bounds().contains(&release),
                !unclaimed_terminal,
                "the terminal either hits page body or misses every scroll viewport"
            );
            assert!(
                !areas.inner.bounds().contains(&release),
                "the terminal must miss the acquired inner viewport"
            );
            assert_eq!(areas.outer.offset().y, px(0.));
            assert_eq!(areas.inner.offset().y, bottom + px(20.));

            let start_delta = if visible_edge { -30. } else { -20. };
            packets(cx, inner.y.as_f32(), &[(start_delta, TouchPhase::Started)]);
            paint(cx);
            assert_eq!(areas.outer.offset().y, px(0.));
            assert_eq!(areas.inner.offset().y, bottom);
            assert_eq!(areas.outer.bounds().origin.y, outer_origin);
            if visible_edge {
                assert!(areas.inner.bounds().origin.y < inner_origin);
            } else {
                assert_eq!(areas.inner.bounds().origin.y, inner_origin);
            }

            packets(cx, release.y.as_f32(), &[(0., terminal)]);
            paint(cx);
            assert_eq!(
                areas.outer.offset().y,
                px(0.),
                "a zero terminal moves no content"
            );
            assert_eq!(areas.inner.offset().y, bottom);
            if visible_edge {
                // No later input: the old owner's notified prepaint must release it.
                settle(cx);
                assert_eq!(areas.outer.offset().y, px(0.));
                assert_eq!(areas.inner.offset().y, bottom);
                assert_eq!(areas.outer.bounds().origin.y, outer_origin);
                assert_eq!(
                    areas.inner.bounds().origin.y,
                    inner_origin,
                    "a terminal outside its viewport must release the old visible edge"
                );
            } else {
                cx.executor().advance_clock(Duration::from_millis(300));
                paint(cx);
                packets(cx, inner.y.as_f32(), &[(-10., TouchPhase::Moved)]);
                paint(cx);
                assert_eq!(
                    areas.outer.offset().y,
                    px(-10.),
                    "a released inner drag must yield a fresh outward wheel to its parent"
                );
                assert_eq!(areas.inner.offset().y, bottom);
                assert_eq!(areas.outer.bounds().origin.y, outer_origin);
                assert_eq!(
                    areas.inner.bounds().origin.y,
                    inner_origin - px(10.),
                    "the inner viewport follows only its parent's logical scrolling"
                );
            }
        }

        #[gpui::test]
        fn a_terminal_over_the_page_retires_an_inner_drag_at_its_exact_boundary(
            cx: &mut TestAppContext,
        ) {
            for terminal in [TouchPhase::Ended, TouchPhase::Cancelled] {
                for unclaimed_terminal in [false, true] {
                    eprintln!("terminal={terminal:?}, unclaimed_terminal={unclaimed_terminal}");
                    let mut app = cx.new_app();
                    exercise_terminal_over_the_page(&mut app, terminal, false, unclaimed_terminal);
                }
            }
        }

        #[gpui::test]
        fn a_terminal_over_the_page_releases_the_inner_edge_without_more_input(
            cx: &mut TestAppContext,
        ) {
            for terminal in [TouchPhase::Ended, TouchPhase::Cancelled] {
                for unclaimed_terminal in [false, true] {
                    eprintln!("terminal={terminal:?}, unclaimed_terminal={unclaimed_terminal}");
                    let mut app = cx.new_app();
                    exercise_terminal_over_the_page(&mut app, terminal, true, unclaimed_terminal);
                }
            }
        }
    }

    mod wheel_sibling_interruption {
        use crate::ScrollBounce;
        use gpui::{
            Context, InteractiveElement as _, IntoElement, ParentElement as _, PlatformInput,
            Render, ScrollDelta, ScrollEvent, ScrollHandle, StatefulInteractiveElement as _,
            Styled as _, TestAppContext, TouchPhase, VisualTestContext, Window, div, point, px,
        };
        use std::time::Duration;

        #[derive(Clone)]
        struct Siblings {
            outer: ScrollHandle,
            earlier: ScrollHandle,
            later: ScrollHandle,
        }

        impl Render for Siblings {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                ScrollBounce::new(
                    "sibling-lifecycle-page-bounce",
                    &self.outer,
                    div()
                        .id("sibling-lifecycle-page")
                        .w(px(200.))
                        .h(px(300.))
                        .overflow_y_scroll()
                        .track_scroll(&self.outer)
                        .child(
                            ScrollBounce::new(
                                "sibling-lifecycle-earlier-bounce",
                                &self.earlier,
                                div()
                                    .id("sibling-lifecycle-earlier")
                                    .w(px(200.))
                                    .h(px(100.))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.earlier)
                                    .child(div().h(px(400.)).w_full()),
                            )
                            .enabled(true),
                        )
                        .child(
                            ScrollBounce::new(
                                "sibling-lifecycle-later-bounce",
                                &self.later,
                                div()
                                    .id("sibling-lifecycle-later")
                                    .w(px(200.))
                                    .h(px(100.))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.later)
                                    .child(div().h(px(400.)).w_full()),
                            )
                            .enabled(true),
                        )
                        .child(div().h(px(600.)).w_full()),
                )
                .enabled(true)
            }
        }

        fn draw(cx: &mut VisualTestContext) {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }

        fn siblings(cx: &mut TestAppContext) -> (Siblings, &mut VisualTestContext) {
            cx.update(crate::init);
            let areas = Siblings {
                outer: ScrollHandle::new(),
                earlier: ScrollHandle::new(),
                later: ScrollHandle::new(),
            };
            let render_areas = areas.clone();
            let (_, cx) = cx.add_window_view(move |_, _| render_areas);
            draw(cx);
            areas.later.set_offset(point(px(0.), px(-250.)));
            draw(cx);
            assert_eq!(areas.outer.bounds().origin.y, px(0.));
            assert_eq!(areas.earlier.bounds().origin.y, px(0.));
            assert_eq!(areas.later.bounds().origin.y, px(100.));
            assert_eq!(areas.outer.max_offset().y, px(500.));
            assert_eq!(areas.earlier.max_offset().y, px(300.));
            assert_eq!(areas.later.max_offset().y, px(300.));
            assert!(areas.earlier.bounds().contains(&point(px(100.), px(50.))));
            assert!(areas.later.bounds().contains(&point(px(100.), px(150.))));
            assert_eq!(areas.outer.offset().y, px(0.));
            assert_eq!(areas.earlier.offset().y, px(0.));
            assert_eq!(areas.later.offset().y, px(-250.));
            (areas, cx)
        }

        fn packets(events: &[(f32, f32, TouchPhase)], cx: &mut VisualTestContext) {
            cx.update(|window, cx| {
                for &(y, dy, touch_phase) in events {
                    window.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: point(px(100.), px(y)),
                            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                            touch_phase,
                            ..Default::default()
                        }),
                        cx,
                    );
                }
            });
        }

        fn trace(stage: &str, areas: &Siblings) {
            eprintln!(
                "{stage}: offsets outer={:?} earlier={:?} later={:?}; viewport_y outer={:?} earlier={:?} later={:?}",
                areas.outer.offset().y,
                areas.earlier.offset().y,
                areas.later.offset().y,
                areas.outer.bounds().origin.y,
                areas.earlier.bounds().origin.y,
                areas.later.bounds().origin.y,
            );
        }

        fn exercise_interruption(
            initial_delta: f32,
            visible_stretch: bool,
            cx: &mut TestAppContext,
        ) {
            let (areas, cx) = siblings(cx);
            let outer_origin = areas.outer.bounds().origin.y;
            let earlier_relative = areas.earlier.bounds().origin.y - outer_origin;
            let later_relative = areas.later.bounds().origin.y - outer_origin;

            packets(&[(150., initial_delta, TouchPhase::Started)], cx);
            draw(cx);
            trace("later gesture acquired", &areas);
            assert_eq!(areas.outer.offset().y, px(0.));
            assert_eq!(areas.earlier.offset().y, px(0.));
            assert_eq!(areas.later.offset().y, px(-300.));
            let later_displacement =
                areas.later.bounds().origin.y - areas.outer.bounds().origin.y - later_relative;
            if visible_stretch {
                assert!(
                    later_displacement < px(0.),
                    "the old gesture visibly stretched"
                );
            } else {
                assert_eq!(
                    later_displacement,
                    px(0.),
                    "the old gesture ended exactly at its boundary"
                );
            }

            // Both new events are consumed by the earlier sibling, before the later
            // sibling's ordinary capture listeners can observe them. No paint intervenes.
            packets(
                &[
                    (50., -20., TouchPhase::Started),
                    (50., 0., TouchPhase::Ended),
                ],
                cx,
            );
            draw(cx);
            trace("earlier gesture ended", &areas);
            assert_eq!(areas.outer.offset().y, px(0.));
            assert_eq!(areas.earlier.offset().y, px(-20.));
            assert_eq!(areas.later.offset().y, px(-300.));

            for _ in 0..120 {
                cx.executor().advance_clock(Duration::from_millis(16));
                draw(cx);
            }
            trace("after 1920 ms of refreshed frames", &areas);
            assert_eq!(areas.outer.offset().y, px(0.));
            assert_eq!(areas.earlier.offset().y, px(-20.));
            assert_eq!(areas.later.offset().y, px(-300.));
            assert_eq!(areas.outer.bounds().origin.y, outer_origin);
            assert_eq!(
                areas.earlier.bounds().origin.y - outer_origin,
                earlier_relative
            );
            assert_eq!(
                areas.later.bounds().origin.y - outer_origin,
                later_relative,
                "a sibling's fresh start must release the old visible stretch"
            );

            // No Started: after the momentum gap this packet must use fresh edge
            // routing, rather than the later area's interrupted physical drag.
            packets(&[(150., -10., TouchPhase::Moved)], cx);
            draw(cx);
            trace("later phaseless packet", &areas);
            assert_eq!(
                areas.outer.offset().y,
                px(-10.),
                "the parent has room and takes the wheel"
            );
            assert_eq!(areas.earlier.offset().y, px(-20.));
            assert_eq!(areas.later.offset().y, px(-300.));
            assert_eq!(areas.outer.bounds().origin.y, outer_origin);
            assert_eq!(
                areas.earlier.bounds().origin.y - outer_origin,
                earlier_relative + px(-10.)
            );
            assert_eq!(
                areas.later.bounds().origin.y - outer_origin,
                later_relative + px(-10.),
                "the later viewport follows parent scrolling without its own stretch"
            );
        }

        #[gpui::test]
        fn earlier_sibling_retires_later_drag_at_exact_boundary(cx: &mut TestAppContext) {
            exercise_interruption(-50., false, cx);
        }

        #[gpui::test]
        fn earlier_sibling_releases_later_visible_stretch(cx: &mut TestAppContext) {
            exercise_interruption(-60., true, cx);
        }
        #[gpui::test]
        fn a_sibling_terminal_outweighs_a_queued_zero_rest_packet(cx: &mut TestAppContext) {
            for terminal in [TouchPhase::Ended, TouchPhase::Cancelled] {
                for visible_stretch in [false, true] {
                    eprintln!("terminal={terminal:?}, visible_stretch={visible_stretch}");
                    let mut app = cx.new_app();
                    let (areas, cx) = siblings(&mut app);
                    let outer_origin = areas.outer.bounds().origin.y;
                    let earlier_relative = areas.earlier.bounds().origin.y - outer_origin;
                    let later_relative = areas.later.bounds().origin.y - outer_origin;
                    let initial_delta = if visible_stretch { -60. } else { -50. };
                    packets(&[(150., initial_delta, TouchPhase::Started)], cx);
                    draw(cx);
                    assert_eq!(areas.outer.offset().y, px(0.));
                    assert_eq!(areas.earlier.offset().y, px(0.));
                    assert_eq!(areas.later.offset().y, px(-300.));
                    let displacement =
                        areas.later.bounds().origin.y - outer_origin - later_relative;
                    if visible_stretch {
                        assert!(displacement < px(0.), "the later owner visibly stretched");
                    } else {
                        assert_eq!(
                            displacement,
                            px(0.),
                            "the later owner reached its exact edge"
                        );
                    }

                    // No new Started and no paint between these packets. The earlier
                    // sibling consumes Capture before the later owner's listeners.
                    // A rest packet from an acquired drag must not hide its release.
                    packets(&[(50., 0., TouchPhase::Moved), (50., 0., terminal)], cx);
                    assert_eq!(areas.outer.offset().y, px(0.));
                    assert_eq!(areas.earlier.offset().y, px(0.));
                    assert_eq!(areas.later.offset().y, px(-300.));
                    draw(cx);
                    for _ in 0..120 {
                        cx.executor().advance_clock(Duration::from_millis(16));
                        draw(cx);
                    }
                    trace(
                        "after rest and terminal consumed by the earlier sibling",
                        &areas,
                    );
                    assert_eq!(areas.outer.offset().y, px(0.));
                    assert_eq!(areas.earlier.offset().y, px(0.));
                    assert_eq!(areas.later.offset().y, px(-300.));
                    assert_eq!(areas.outer.bounds().origin.y, outer_origin);
                    assert_eq!(
                        areas.earlier.bounds().origin.y - outer_origin,
                        earlier_relative
                    );
                    assert_eq!(
                        areas.later.bounds().origin.y - outer_origin,
                        later_relative,
                        "the real terminal must release the edge without another input event"
                    );

                    packets(&[(150., -10., TouchPhase::Moved)], cx);
                    draw(cx);
                    assert_eq!(
                        areas.outer.offset().y,
                        px(-10.),
                        "the released later owner must yield a fresh outward wheel"
                    );
                    assert_eq!(areas.earlier.offset().y, px(0.));
                    assert_eq!(areas.later.offset().y, px(-300.));
                    assert_eq!(areas.outer.bounds().origin.y, outer_origin);
                    assert_eq!(
                        areas.earlier.bounds().origin.y - outer_origin,
                        earlier_relative - px(10.)
                    );
                    assert_eq!(
                        areas.later.bounds().origin.y - outer_origin,
                        later_relative - px(10.),
                        "both viewports follow only the parent's logical scrolling"
                    );
                }
            }
        }
    }
}
