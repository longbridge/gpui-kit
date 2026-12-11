//! Headless frame-cost benchmark for `Command`.
//!
//! Measures `Window::draw` time and heap allocations for opening a palette,
//! typing search queries, resizing the palette width, and parent re-renders
//! when a palette contains a custom `.child(...)` item.
//!
//! Run in release mode:
//!
//! ```sh
//! cargo test --release -p gpui-component --test command_bench -- --ignored --nocapture --test-threads=1
//! ```

#[cfg(feature = "gpui-fast")]
extern crate gpui_fast as gpui;

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use gpui::{
    AppContext as _, Context, Entity, IntoElement, KeyBinding, ParentElement as _, Pixels, Render,
    SharedString, Styled as _, TestAppContext, Window, actions, div, px, size,
};
use gpui_component::{
    IconName,
    command::{Command, CommandEntry, CommandGroup, CommandItem, CommandState},
};

actions!(command_bench, [BenchAction]);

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

struct Stats {
    median: Duration,
    p95: Duration,
    allocs: u64,
    bytes: u64,
}

fn summarize(mut times: Vec<Duration>, allocs: u64, bytes: u64) -> Stats {
    let n = times.len() as u64;
    times.sort();
    Stats {
        median: times[times.len() / 2],
        p95: times[(times.len() * 95 / 100).min(times.len() - 1)],
        allocs: allocs / n,
        bytes: bytes / n,
    }
}

fn report(rows: usize, scenario: &str, stats: Stats) {
    println!(
        "| {rows} | {scenario} | {:.1} | {:.1} | {} | {:.1} |",
        stats.median.as_secs_f64() * 1e6,
        stats.p95.as_secs_f64() * 1e6,
        stats.allocs,
        stats.bytes as f64 / 1024.,
    );
}

fn build_entries(count: usize, with_custom_child: bool) -> Vec<CommandEntry> {
    let labels: Vec<SharedString> = (0..count)
        .map(|ix| SharedString::from(format!("Command Item {ix:05}")))
        .collect();

    let group_size = 50usize;
    let mut entries = Vec::new();
    for (group_ix, chunk) in labels.chunks(group_size).enumerate() {
        if group_ix > 0 {
            entries.push(CommandEntry::Separator);
        }
        let mut group = CommandGroup::new().label(format!("Group {group_ix}"));
        for (offset, label) in chunk.iter().enumerate() {
            let ix = group_ix * group_size + offset;
            let mut item = CommandItem::new()
                .label(label.clone())
                .icon(IconName::Search);
            if ix % 10 == 0 {
                item = item.action(Box::new(BenchAction));
            }
            if with_custom_child && ix == 0 {
                let text = label.clone();
                item = item.child(move |_, _| div().h(px(36.)).child(text.clone()));
            }
            group = group.item(item);
        }
        entries.push(CommandEntry::Group(group));
    }
    entries
}

struct CommandBenchView {
    state: Entity<CommandState>,
    entries: Vec<CommandEntry>,
    width: Pixels,
}

impl Render for CommandBenchView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut command = Command::new(&self.state).max_h(px(320.));
        for entry in self.entries.iter().cloned() {
            command = match entry {
                CommandEntry::Item(item) => command.item(item),
                CommandEntry::Group(group) => command.group(group),
                CommandEntry::Separator => command.separator(),
            };
        }
        div().size_full().child(div().w(self.width).child(command))
    }
}

fn bench_open(cx: &mut TestAppContext, rows: usize, iters: usize) {
    let entries = build_entries(rows, false);
    let mut times = Vec::with_capacity(iters);
    let mut total_allocs = 0;
    let mut total_bytes = 0;

    for iter in 0..iters + 1 {
        let entries_clone = entries.clone();
        let a0 = ALLOCS.load(Ordering::Relaxed);
        let b0 = ALLOC_BYTES.load(Ordering::Relaxed);
        let start = Instant::now();
        let window = cx.add_window(move |window, cx| CommandBenchView {
            state: cx.new(|cx| CommandState::new(window, cx)),
            entries: entries_clone,
            width: px(460.),
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .unwrap();
        let elapsed = start.elapsed();

        if iter > 0 {
            times.push(elapsed);
            total_allocs += ALLOCS.load(Ordering::Relaxed) - a0;
            total_bytes += ALLOC_BYTES.load(Ordering::Relaxed) - b0;
        }
        let _ = cx.update_window(window.into(), |_, window, _| {
            window.remove_window();
        });
    }

    report(
        rows,
        "open (2 frames)",
        summarize(times, total_allocs, total_bytes),
    );
}

fn bench_query(cx: &mut TestAppContext, rows: usize, warmup: usize, frames: usize) {
    let entries = build_entries(rows, false);
    let window = cx.add_window(move |window, cx| CommandBenchView {
        state: cx.new(|cx| CommandState::new(window, cx)),
        entries,
        width: px(460.),
    });
    cx.simulate_window_resize(window.into(), size(px(1280.), px(800.)));
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();

    let state = window.update(cx, |view, _, _| view.state.clone()).unwrap();
    let queries = ["Command", "Command Item"];
    let mut times = Vec::with_capacity(frames);
    let mut total_allocs = 0;
    let mut total_bytes = 0;

    for frame in 0..warmup + frames {
        let query = queries[frame % queries.len()];
        let a0 = ALLOCS.load(Ordering::Relaxed);
        let b0 = ALLOC_BYTES.load(Ordering::Relaxed);
        let start = Instant::now();
        cx.update_window(window.into(), |_, window, cx| {
            state.update(cx, |state, cx| state.set_query(query, window, cx));
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
        let elapsed = start.elapsed();
        if frame >= warmup {
            times.push(elapsed);
            total_allocs += ALLOCS.load(Ordering::Relaxed) - a0;
            total_bytes += ALLOC_BYTES.load(Ordering::Relaxed) - b0;
        }
    }

    let _ = cx.update_window(window.into(), |_, window, _| {
        window.remove_window();
    });
    report(
        rows,
        "query keystroke",
        summarize(times, total_allocs, total_bytes),
    );
}

struct PureCommandStateView {
    state: Entity<CommandState>,
    initial_entries: Option<Vec<CommandEntry>>,
    width: Pixels,
}

impl Render for PureCommandStateView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let child = if let Some(entries) = self.initial_entries.take() {
            let mut command = Command::new(&self.state).max_h(px(320.));
            for entry in entries {
                command = match entry {
                    CommandEntry::Item(item) => command.item(item),
                    CommandEntry::Group(group) => command.group(group),
                    CommandEntry::Separator => command.separator(),
                };
            }
            command.into_any_element()
        } else {
            self.state.clone().into_any_element()
        };
        div().size_full().child(div().w(self.width).child(child))
    }
}

fn bench_pure_query(cx: &mut TestAppContext, rows: usize, warmup: usize, frames: usize) {
    let entries = build_entries(rows, false);
    let window = cx.add_window(move |window, cx| PureCommandStateView {
        state: cx.new(|cx| CommandState::new(window, cx)),
        initial_entries: Some(entries),
        width: px(460.),
    });
    cx.simulate_window_resize(window.into(), size(px(1280.), px(800.)));
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();

    let state = window.update(cx, |view, _, _| view.state.clone()).unwrap();
    let queries = ["Command", "Command Item"];
    let mut times = Vec::with_capacity(frames);
    let mut total_allocs = 0;
    let mut total_bytes = 0;

    for frame in 0..warmup + frames {
        let query = queries[frame % queries.len()];
        let a0 = ALLOCS.load(Ordering::Relaxed);
        let b0 = ALLOC_BYTES.load(Ordering::Relaxed);
        let start = Instant::now();
        cx.update_window(window.into(), |_, window, cx| {
            state.update(cx, |state, cx| state.set_query(query, window, cx));
            window.draw(cx).clear(cx);
        })
        .unwrap();
        let elapsed = start.elapsed();
        if frame >= warmup {
            times.push(elapsed);
            total_allocs += ALLOCS.load(Ordering::Relaxed) - a0;
            total_bytes += ALLOC_BYTES.load(Ordering::Relaxed) - b0;
        }
    }

    let _ = cx.update_window(window.into(), |_, window, _| {
        window.remove_window();
    });
    report(
        rows,
        "query (pure state)",
        summarize(times, total_allocs, total_bytes),
    );
}

fn bench_pure_resize(cx: &mut TestAppContext, rows: usize, warmup: usize, frames: usize) {
    let entries = build_entries(rows, false);
    let window = cx.add_window(move |window, cx| PureCommandStateView {
        state: cx.new(|cx| CommandState::new(window, cx)),
        initial_entries: Some(entries),
        width: px(460.),
    });
    cx.simulate_window_resize(window.into(), size(px(1280.), px(800.)));
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();

    let mut times = Vec::with_capacity(frames);
    let mut total_allocs = 0;
    let mut total_bytes = 0;

    for frame in 0..warmup + frames {
        let width = if frame % 2 == 0 { px(420.) } else { px(480.) };
        let a0 = ALLOCS.load(Ordering::Relaxed);
        let b0 = ALLOC_BYTES.load(Ordering::Relaxed);
        let start = Instant::now();
        cx.update_window(window.into(), |view, window, cx| {
            view.downcast::<PureCommandStateView>()
                .unwrap()
                .update(cx, |view, cx| {
                    view.width = width;
                    cx.notify();
                });
            window.draw(cx).clear(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .unwrap();
        let elapsed = start.elapsed();
        if frame >= warmup {
            times.push(elapsed);
            total_allocs += ALLOCS.load(Ordering::Relaxed) - a0;
            total_bytes += ALLOC_BYTES.load(Ordering::Relaxed) - b0;
        }
    }

    let _ = cx.update_window(window.into(), |_, window, _| {
        window.remove_window();
    });
    report(
        rows,
        "resize (pure state)",
        summarize(times, total_allocs, total_bytes),
    );
}

fn bench_resize(cx: &mut TestAppContext, rows: usize, warmup: usize, frames: usize) {
    let entries = build_entries(rows, false);
    let window = cx.add_window(move |window, cx| CommandBenchView {
        state: cx.new(|cx| CommandState::new(window, cx)),
        entries,
        width: px(460.),
    });
    cx.simulate_window_resize(window.into(), size(px(1280.), px(800.)));
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();

    let mut times = Vec::with_capacity(frames);
    let mut total_allocs = 0;
    let mut total_bytes = 0;

    for frame in 0..warmup + frames {
        let width = if frame % 2 == 0 { px(420.) } else { px(480.) };
        let a0 = ALLOCS.load(Ordering::Relaxed);
        let b0 = ALLOC_BYTES.load(Ordering::Relaxed);
        let start = Instant::now();
        cx.update_window(window.into(), |view, window, cx| {
            view.downcast::<CommandBenchView>()
                .unwrap()
                .update(cx, |view, cx| {
                    view.width = width;
                    cx.notify();
                });
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .unwrap();
        let elapsed = start.elapsed();
        if frame >= warmup {
            times.push(elapsed);
            total_allocs += ALLOCS.load(Ordering::Relaxed) - a0;
            total_bytes += ALLOC_BYTES.load(Ordering::Relaxed) - b0;
        }
    }

    let _ = cx.update_window(window.into(), |_, window, _| {
        window.remove_window();
    });
    report(
        rows,
        "resize (2 frames)",
        summarize(times, total_allocs, total_bytes),
    );
}

fn bench_parent_redraw_with_child(
    cx: &mut TestAppContext,
    rows: usize,
    warmup: usize,
    frames: usize,
) {
    let entries = build_entries(rows, true);
    let window = cx.add_window(move |window, cx| CommandBenchView {
        state: cx.new(|cx| CommandState::new(window, cx)),
        entries,
        width: px(460.),
    });
    cx.simulate_window_resize(window.into(), size(px(1280.), px(800.)));
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();

    let mut times = Vec::with_capacity(frames);
    let mut total_allocs = 0;
    let mut total_bytes = 0;

    for frame in 0..warmup + frames {
        let a0 = ALLOCS.load(Ordering::Relaxed);
        let b0 = ALLOC_BYTES.load(Ordering::Relaxed);
        let start = Instant::now();
        cx.update_window(window.into(), |view, window, cx| {
            view.downcast::<CommandBenchView>()
                .unwrap()
                .update(cx, |_, cx| cx.notify());
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
        let elapsed = start.elapsed();
        if frame >= warmup {
            times.push(elapsed);
            total_allocs += ALLOCS.load(Ordering::Relaxed) - a0;
            total_bytes += ALLOC_BYTES.load(Ordering::Relaxed) - b0;
        }
    }

    let _ = cx.update_window(window.into(), |_, window, _| {
        window.remove_window();
    });
    report(
        rows,
        "parent redraw (.child)",
        summarize(times, total_allocs, total_bytes),
    );
}

#[gpui::test]
#[ignore = "benchmark; run with --release --ignored --nocapture"]
fn bench_command_measure_rows(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        cx.bind_keys([KeyBinding::new("ctrl-k", BenchAction, None)]);
    });

    println!("| rows | scenario | median us | p95 us | allocs/op | KiB/op |");
    println!("|---|---|---|---|---|---|");

    for rows in [500, 2000, 5000] {
        let (iters, warmup, frames) = if rows <= 500 { (5, 2, 10) } else { (3, 1, 5) };
        bench_open(cx, rows, iters);
        bench_query(cx, rows, warmup, frames);
        bench_pure_query(cx, rows, warmup, frames);
        bench_resize(cx, rows, warmup, frames);
        bench_pure_resize(cx, rows, warmup, frames);
        bench_parent_redraw_with_child(cx, rows, warmup, frames);
    }
}
