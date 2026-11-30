//! Headless frame-cost benchmark for `CandlestickChart`.
//!
//! Measures `Window::draw` time and heap allocations per frame for a chart of
//! 1,000 and 10,000 candles, in three frames an application draws:
//!
//! - `redraw`: the chart's view is notified, as when new data arrives, and
//!   renders the chart again with the pointer off it.
//! - `hover`: the pointer moves onto another candle, and the move asks for the
//!   frame: the chart finds the candle under the pointer and builds its tooltip.
//! - `unchanged`: another view in the window updates, and the chart's cached
//!   view is drawn again unchanged.
//!
//! Each timed draw is the frame its change asks for. The tests are ignored by
//! default; run them in release mode:
//!
//! ```sh
//! cargo test --release -p gpui-component --test candlestick_bench -- --ignored --nocapture --test-threads=1
//! cargo test --release -p gpui-component --features gpui-fast --test candlestick_bench -- --ignored --nocapture --test-threads=1
//! ```
//!
//! This binary installs a counting global allocator, so it is kept apart from
//! the integration test binary.

#[cfg(feature = "gpui-fast")]
extern crate gpui_fast as gpui;

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, InputEvent as _, IntoElement,
    Modifiers, MouseMoveEvent, ParentElement as _, Pixels, Point, Render, SharedString,
    StyleRefinement, Styled as _, TestAppContext, Window, div, point, px, size,
};
use gpui_component::chart::CandlestickChart;

struct CountingAlloc;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

/// Tooltip titles built, to tell a hovered frame from a redraw.
static TOOLTIPS: AtomicU64 = AtomicU64::new(0);

const CHART_WIDTH: f32 = 1000.;
const CHART_HEIGHT: f32 = 500.;
const STATUS_HEIGHT: f32 = 20.;
const WARMUP: usize = 20;
const FRAMES: usize = 300;

#[derive(Clone)]
struct Candle {
    date: SharedString,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
}

fn candles(len: usize) -> Vec<Candle> {
    (0..len)
        .map(|i| {
            let open = 100. + (i as f64 * 0.17).sin() * 8.;
            Candle {
                date: format!(
                    "{:04}-{:02}-{:02}",
                    2000 + i / 336,
                    i / 28 % 12 + 1,
                    i % 28 + 1
                )
                .into(),
                open,
                high: open + 2.,
                low: open - 2.,
                close: open + if i % 2 == 0 { 0.75 } else { -0.75 },
            }
        })
        .collect()
}

/// The chart as an application draws it: the data cloned into a new chart on
/// every render, with about ten date labels along the axis.
struct ChartView {
    candles: Vec<Candle>,
}

impl Render for ChartView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let tick_margin = (self.candles.len() / 10).max(1);
        CandlestickChart::new(self.candles.clone())
            .appear(false)
            .x(|c: &Candle| c.date.clone())
            .open(|c| c.open)
            .high(|c| c.high)
            .low(|c| c.low)
            .close(|c| c.close)
            .tick_margin(tick_margin)
            .tooltip_title(|c| {
                TOOLTIPS.fetch_add(1, Ordering::Relaxed);
                c.date.clone()
            })
    }
}

/// A line of text under the chart that something else keeps updating.
struct StatusLine {
    updates: usize,
}

impl Render for StatusLine {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .h(px(STATUS_HEIGHT))
            .child(format!("Updated {} times", self.updates))
    }
}

/// The window: the chart in a cached view of its own, over a status line, so
/// a status update leaves the chart's view as it was.
struct Dashboard {
    chart: Entity<ChartView>,
    status: Entity<StatusLine>,
}

impl Render for Dashboard {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(
                self.chart.clone().cached(
                    StyleRefinement::default()
                        .w(px(CHART_WIDTH))
                        .h(px(CHART_HEIGHT)),
                ),
            )
            .child(self.status.clone())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Redraw,
    Hover,
    Unchanged,
}

impl Scenario {
    fn name(self) -> &'static str {
        match self {
            Self::Redraw => "redraw",
            Self::Hover => "hover",
            Self::Unchanged => "unchanged",
        }
    }
}

struct Stats {
    median: Duration,
    p95: Duration,
    allocs: u64,
    bytes: u64,
    tooltips: u64,
}

fn move_pointer(position: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let event = MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers: Modifiers::default(),
    };
    window.dispatch_event(event.to_platform_input(), cx);
}

fn measure(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    mut before_frame: impl FnMut(usize, &mut Window, &mut App),
) -> Stats {
    let mut times = Vec::with_capacity(FRAMES);
    let mut allocs = 0;
    let mut bytes = 0;
    let mut tooltips = 0;
    for frame in 0..WARMUP + FRAMES {
        // The change and the draw share one update: returning from an update
        // with the window dirty would draw it untimed, and the timed draw would
        // find nothing left to do.
        cx.update_window(window, |_, window, cx| {
            // A platform frame runs these before it draws; a window driven by
            // hand has to, or they pile up from frame to frame.
            window.simulate_next_frame(cx);
            before_frame(frame, window, cx);
            let a0 = ALLOCS.load(Ordering::Relaxed);
            let b0 = ALLOC_BYTES.load(Ordering::Relaxed);
            let t0 = TOOLTIPS.load(Ordering::Relaxed);
            let start = Instant::now();
            window.draw(cx).clear(cx);
            let elapsed = start.elapsed();
            if frame >= WARMUP {
                times.push(elapsed);
                allocs += ALLOCS.load(Ordering::Relaxed) - a0;
                bytes += ALLOC_BYTES.load(Ordering::Relaxed) - b0;
                tooltips += TOOLTIPS.load(Ordering::Relaxed) - t0;
            }
        })
        .unwrap();
    }
    times.sort();
    Stats {
        median: times[times.len() / 2],
        p95: times[times.len() * 95 / 100],
        allocs: allocs / FRAMES as u64,
        bytes: bytes / FRAMES as u64,
        tooltips,
    }
}

fn bench_chart(cx: &mut TestAppContext, len: usize, scenario: Scenario) {
    let window = cx.add_window(move |_, cx| Dashboard {
        chart: cx.new(|_| ChartView {
            candles: candles(len),
        }),
        status: cx.new(|_| StatusLine { updates: 0 }),
    });
    let (chart, status) = window
        .update(cx, |dashboard, _, _| {
            (dashboard.chart.clone(), dashboard.status.clone())
        })
        .unwrap();
    cx.simulate_window_resize(
        window.into(),
        size(px(CHART_WIDTH), px(CHART_HEIGHT + STATUS_HEIGHT)),
    );
    // The test window starts with the pointer at its origin, over the chart.
    window
        .update(cx, |_, window, cx| {
            move_pointer(point(px(-20.), px(-20.)), window, cx)
        })
        .unwrap();
    cx.run_until_parked();

    let stats = measure(cx, window.into(), |frame, window, cx| match scenario {
        Scenario::Redraw => chart.update(cx, |_, cx| cx.notify()),
        Scenario::Hover => {
            let x = 20. + (frame * 7 % 960) as f32;
            move_pointer(point(px(x), px(CHART_HEIGHT / 2.)), window, cx);
        }
        Scenario::Unchanged => status.update(cx, |status, cx| {
            status.updates += 1;
            cx.notify();
        }),
    });

    // Every hovered frame shows a tooltip and no other frame does, so each
    // row measures what it says.
    if scenario == Scenario::Hover {
        assert!(
            stats.tooltips >= FRAMES as u64,
            "only {} of {FRAMES} hovered frames built a tooltip",
            stats.tooltips
        );
    } else {
        assert_eq!(
            stats.tooltips,
            0,
            "a {} frame built a tooltip",
            scenario.name()
        );
    }

    println!(
        "| {len} | {} | {:.1} | {:.1} | {} | {:.1} |",
        scenario.name(),
        stats.median.as_secs_f64() * 1e6,
        stats.p95.as_secs_f64() * 1e6,
        stats.allocs,
        stats.bytes as f64 / 1024.,
    );
}

#[gpui::test]
#[ignore = "benchmark; run with --release --ignored --nocapture"]
fn bench_candlestick_frames(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    println!("| candles | scenario | median us | p95 us | allocs/frame | KiB/frame |");
    println!("|---|---|---|---|---|---|");
    for len in [1_000, 10_000] {
        for scenario in [Scenario::Redraw, Scenario::Hover, Scenario::Unchanged] {
            bench_chart(cx, len, scenario);
        }
    }
}
