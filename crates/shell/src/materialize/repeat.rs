//! `frames(list, interval)` and `spin(duration)`: repeating motion that is run
//! natively and never re-enters the script.
//!
//! Both read one clock shared by every view, so two spinners in different
//! views turn together, and both cost nothing while their element is not
//! drawn: the next step is requested by drawing the current one.
//!
//! `frames` steps the element's text through a list of strings, one every
//! `interval` (CSS `animation-timing-function: steps()`). A view with frames
//! asks to be drawn again when the next string is due, not on every display
//! frame, so a 80 ms text spinner costs 12 materializes a second, not 60-120.
//!
//! `spin` turns an svg once every `duration`, linearly, forever (SwiftUI
//! `rotationEffect` with `.linear.repeatForever(autoreverses: false)`). In the
//! view a [`crate::ShellRoot`] shows as its content, the view only lays out an
//! empty slot that records where the icon is; ShellRoot paints the icon turned
//! on a thin layer above its cached content and wakes only itself. GPUI
//! rebuilds everything under a cached view that changed, so a spinner that
//! woke its own view would cost that view's whole materialize, layout and
//! paint per step; this way a step costs ShellRoot's own layers.
//!
//! Painted above the whole view, a spinner would show through whatever the
//! view draws over it, and keeps the opacity it was built with. So a view
//! that has something that may cover it (a popover, a select and the like) or
//! an opacity that changes on hover, press or focus keeps its spinners inline:
//! the svg is rotated in place and its view is woken per step. Nested views
//! and views showing an error banner are always inline.
//!
//! Originally from herdr's fork of gpui-shell (`HERDR: looping animation`,
//! herdrdev/herdr-app c88c20a), by Ogulcan Celik.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    f32::consts::TAU,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, Bounds, ContentMask, EntityId, Hsla, IntoElement, Pixels, Refineable,
    SharedString, StyleRefinement, Styled, TransformationMatrix, Window, canvas, radians,
};

/// How often a spinner is turned: 30 steps a second. A small icon turning at
/// a display's full rate looks the same and costs two to four times as much.
pub(crate) const SPIN_STEP: Duration = Duration::from_millis(33);

/// The shortest `frames` interval the script accepts, mirrored here so a
/// description built by hand cannot ask for a wake every millisecond.
pub(crate) const MIN_FRAMES_INTERVAL: Duration = Duration::from_millis(16);

/// The shortest `spin` duration, for the same reason.
pub(crate) const MIN_SPIN_DURATION: Duration = Duration::from_millis(100);

#[derive(Clone)]
struct Spin {
    bounds: Bounds<Pixels>,
    mask: ContentMask<Pixels>,
    path: SharedString,
    color: Hsla,
    duration: Duration,
}

thread_local! {
    /// The shared clock's zero, taken from the executor so a test clock drives it.
    static EPOCH: Cell<Option<Instant>> = const { Cell::new(None) };
    /// The wake each view has pending, so many elements asking schedule one.
    static WAKES: RefCell<HashMap<EntityId, Instant>> = RefCell::new(HashMap::new());
    /// Spinners a view left to its ShellRoot, as laid out on its last build.
    static SPINS: RefCell<HashMap<EntityId, Vec<Spin>>> = RefCell::new(HashMap::new());
    /// Views a ShellRoot shows as its content.
    static SHOWN: RefCell<HashSet<EntityId>> = RefCell::new(HashSet::new());
    /// Views whose last build had something that may cover a spinner.
    static INLINE: RefCell<HashSet<EntityId>> = RefCell::new(HashSet::new());
    /// Whether the view being built leaves its spinners to its ShellRoot.
    static HOSTED: Cell<bool> = const { Cell::new(false) };
    static KEEP_INLINE: Cell<bool> = const { Cell::new(false) };
    /// A source check builds elements once and must not schedule frames.
    static CHECKING: Cell<bool> = const { Cell::new(false) };
    /// The opacity the node being built is painted with (its ancestors' and its own).
    static FADE: Cell<f32> = const { Cell::new(1.0) };
}

fn elapsed(cx: &App) -> Duration {
    let now = cx.background_executor().now();
    let epoch = EPOCH.with(|epoch| match epoch.get() {
        Some(epoch) => epoch,
        None => {
            epoch.set(Some(now));
            now
        }
    });
    now.saturating_duration_since(epoch)
}

/// Runs a source check's single build without scheduling any frames.
pub(crate) fn checking<T>(build: impl FnOnce() -> T) -> T {
    let previous = CHECKING.with(|checking| checking.replace(true));
    let built = build();
    CHECKING.with(|checking| checking.set(previous));
    built
}

/// Which of `count` frames shows now, asking for the view to be drawn again
/// when the next one is due.
pub(crate) fn frame_index(
    count: usize,
    interval: Duration,
    window: &Window,
    cx: &mut App,
) -> usize {
    let interval = interval.max(MIN_FRAMES_INTERVAL).as_nanos();
    let now = elapsed(cx).as_nanos();
    let index = now / interval;
    // Whole nanoseconds, so the wake lands exactly on the next step rather
    // than a rounding error before it (which would draw the same string twice).
    let next = (index + 1) * interval - now;
    wake_after(Duration::from_nanos(next as u64), window, cx);
    (index % count.max(1) as u128) as usize
}

fn turn(duration: Duration, cx: &App) -> f32 {
    let duration = duration.max(MIN_SPIN_DURATION).as_secs_f64();
    ((elapsed(cx).as_secs_f64() % duration) / duration) as f32 * TAU
}

/// An svg's spin, rotated in place: the angle for now, waking its view for the
/// next step.
pub(crate) fn inline_turn(duration: Duration, window: &Window, cx: &mut App) -> gpui::Radians {
    wake_after(SPIN_STEP, window, cx);
    radians(turn(duration, cx))
}

/// Whether a spinner being built now is left to the ShellRoot.
pub(crate) fn hosted() -> bool {
    HOSTED.with(Cell::get) && !CHECKING.with(Cell::get)
}

/// A ShellRoot shows `view` as its content and draws its spinners.
pub(crate) fn show_spins_of(view: EntityId) {
    SHOWN.with(|shown| shown.borrow_mut().insert(view));
}

/// Forgets everything recorded for `view`.
pub(crate) fn forget_spins(view: EntityId) {
    SPINS.with(|spins| spins.borrow_mut().remove(&view));
    SHOWN.with(|shown| shown.borrow_mut().remove(&view));
    INLINE.with(|inline| inline.borrow_mut().remove(&view));
}

/// Builds `view`. `may_host`: its spinners may be left to its ShellRoot.
/// Returns true when it must be built again at once: something that may cover
/// a spinner appeared in a hosted build, so they go back inline (see
/// [`wake_now`]).
pub(crate) fn build_view<T>(
    view: EntityId,
    may_host: bool,
    build: impl FnOnce() -> T,
) -> (T, bool) {
    let hosted = may_host
        && SHOWN.with(|shown| shown.borrow().contains(&view))
        && !INLINE.with(|inline| inline.borrow().contains(&view));
    SPINS.with(|spins| spins.borrow_mut().remove(&view));
    let previous_hosted = HOSTED.with(|cell| cell.replace(hosted));
    let previous_keep = KEEP_INLINE.with(|cell| cell.replace(false));
    let previous_fade = FADE.with(|cell| cell.replace(1.0));
    let built = build();
    HOSTED.with(|cell| cell.set(previous_hosted));
    FADE.with(|cell| cell.set(previous_fade));
    let inline = KEEP_INLINE.with(|cell| cell.replace(previous_keep));
    INLINE.with(|set| {
        if inline {
            set.borrow_mut().insert(view);
        } else {
            set.borrow_mut().remove(&view);
        }
    });
    (built, hosted && inline)
}

/// Draws the view being rendered again on the next frame.
pub(crate) fn wake_now(window: &Window, cx: &mut App) {
    wake_after(Duration::ZERO, window, cx);
}

/// Marks the view being built as one whose spinners must stay inline.
pub(crate) fn keep_inline() {
    KEEP_INLINE.with(|cell| cell.set(true));
}

/// While a node is built: the opacity it is painted with, for a spinner in it.
pub(crate) struct Fade(f32);

impl Fade {
    pub(crate) fn enter(
        refinement: &StyleRefinement,
        states: [Option<&StyleRefinement>; 3],
    ) -> Self {
        // Something placed over its siblings (a pinned header, a plain-div
        // menu or overlay) may cover a spinner painted above the view.
        if refinement.position == Some(gpui::Position::Absolute) {
            keep_inline();
        }
        if states
            .iter()
            .flatten()
            .any(|state| state.opacity.is_some() || state.visibility.is_some())
        {
            keep_inline();
        }
        let own = if refinement.visibility == Some(gpui::Visibility::Hidden) {
            0.0
        } else {
            refinement.opacity.unwrap_or(1.0)
        };
        Fade(FADE.with(|fade| fade.replace(fade.get() * own)))
    }
}

impl Drop for Fade {
    fn drop(&mut self) {
        FADE.with(|fade| fade.set(self.0));
    }
}

/// The empty slot a hosted spinner lays out in its view, recording where it
/// was placed for the ShellRoot layer.
pub(crate) fn spin_slot(
    view: EntityId,
    path: SharedString,
    color: Hsla,
    duration: Duration,
    refinement: &StyleRefinement,
) -> AnyElement {
    let color = color.opacity(FADE.with(Cell::get));
    let mut slot = canvas(
        move |bounds, window, _| {
            let spin = Spin {
                bounds,
                mask: window.content_mask(),
                path,
                color,
                duration,
            };
            SPINS.with(|spins| spins.borrow_mut().entry(view).or_default().push(spin));
        },
        |_, _, _, _| {},
    );
    slot.style().refine(refinement);
    slot.into_any_element()
}

/// `view`'s hosted spinners, turned to now. While there are any, the view this
/// is drawn in (the ShellRoot) is woken for the next step.
pub(crate) fn spin_layer(view: EntityId) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |_, _, window, cx| {
            let spins = SPINS.with(|spins| spins.borrow().get(&view).cloned());
            let Some(spins) = spins.filter(|spins| !spins.is_empty()) else {
                return;
            };
            // A build that just went back inline still recorded its slots;
            // painting them this once avoids a frame with no spinner.
            let scale = window.scale_factor();
            for spin in spins {
                let center = spin.bounds.center();
                let matrix = TransformationMatrix::unit()
                    .translate(center.scale(scale))
                    .rotate(radians(turn(spin.duration, cx)))
                    .translate(center.scale(-scale));
                window.with_content_mask(Some(spin.mask), |window| {
                    let _ = window.paint_svg(spin.bounds, spin.path, None, matrix, spin.color, cx);
                });
            }
            wake_after(SPIN_STEP, window, cx);
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}

/// Draws the view being rendered again after `delay`, once, however many of
/// its elements ask.
fn wake_after(delay: Duration, window: &Window, cx: &mut App) {
    if CHECKING.with(Cell::get) {
        return;
    }
    let view = window.current_view();
    let now = cx.background_executor().now();
    let at = now + delay;
    let schedule = WAKES.with(|wakes| {
        let mut wakes = wakes.borrow_mut();
        match wakes.get(&view) {
            Some(pending) if *pending >= now && *pending <= at => false,
            _ => {
                wakes.insert(view, at);
                true
            }
        }
    });
    if !schedule {
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(delay).await;
        WAKES.with(|wakes| {
            let mut wakes = wakes.borrow_mut();
            if wakes.get(&view) == Some(&at) {
                wakes.remove(&view);
            }
        });
        cx.update(|cx| cx.notify(view));
    })
    .detach();
}
