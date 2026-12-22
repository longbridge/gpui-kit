#[cfg(feature = "gpui-fast")]
extern crate gpui_fast as gpui;

use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use gpui_base::{SelectionKey, SelectionModel, SelectionSource};

const ROWS: usize = 1_000_000;

/// `ROWS` rows keyed by their position.
struct Rows;

impl SelectionSource for Rows {
    fn row_count(&self) -> usize {
        ROWS
    }

    fn row_key(&self, row: usize) -> Option<SelectionKey> {
        Some(SelectionKey::from(row as u64))
    }
}

fn rows() -> Rows {
    Rows
}

fn models() -> [(&'static str, SelectionModel); 2] {
    [
        ("indexes", SelectionModel::new().multiple(true)),
        ("keys", SelectionModel::new().multiple(true).keyed(true)),
    ]
}

fn select_all(c: &mut Criterion) {
    let rows = rows();
    for (name, model) in models() {
        c.bench_function(&format!("select all, 1M rows, {name}"), |b| {
            b.iter_batched_ref(
                || {
                    let mut model = model.clone();
                    model.select_only(5, &rows);
                    model
                },
                |model| black_box(model.select_all(&rows)),
                BatchSize::SmallInput,
            )
        });
    }
}

fn shift_click(c: &mut Criterion) {
    let rows = rows();
    for (name, model) in models() {
        for (label, lead) in [("whole table", ROWS - 1), ("half table", ROWS / 2)] {
            c.bench_function(
                &format!("Shift-click across {label}, 1M rows, {name}"),
                |b| {
                    b.iter_batched_ref(
                        || {
                            let mut model = model.clone();
                            model.select_only(0, &rows);
                            model
                        },
                        |model| black_box(model.extend_to(lead, false, &rows)),
                        BatchSize::LargeInput,
                    )
                },
            );
        }
    }
}

fn shift_arrow(c: &mut Criterion) {
    let rows = rows();
    for (name, mut model) in models() {
        // A 100,000-row range is already selected; each step costs the same.
        model.select_only(0, &rows);
        model.extend_to(100_000, false, &rows);
        c.bench_function(&format!("Shift+Down then Shift+Up, 1M rows, {name}"), |b| {
            b.iter(|| {
                black_box(model.extend_to(100_001, false, &rows));
                black_box(model.extend_to(100_000, false, &rows));
            })
        });
    }
}

fn shift_arrow_after_select_all(c: &mut Criterion) {
    let rows = rows();
    for (name, model) in models() {
        c.bench_function(
            &format!("Shift+Down after select all, 1M rows, {name}"),
            |b| {
                b.iter_batched_ref(
                    || {
                        let mut model = model.clone();
                        model.select_only(500_000, &rows);
                        model.select_all(&rows);
                        model
                    },
                    |model| black_box(model.extend_to(500_001, false, &rows)),
                    BatchSize::SmallInput,
                )
            },
        );
    }
}

fn membership(c: &mut Criterion) {
    let rows = rows();
    for (name, mut model) in models() {
        // 50,000 separate ranges.
        model.select_rows((0..ROWS).step_by(20), &rows);
        let mut row = 0;
        c.bench_function(&format!("is_row_selected, 50k ranges, {name}"), |b| {
            b.iter(|| {
                row = (row + 7_919) % ROWS;
                black_box(model.is_row_selected(row, || Some(SelectionKey::from(row as u64))))
            })
        });
    }
}

fn count_after_data_change(c: &mut Criterion) {
    let rows = rows();
    for (name, model) in models() {
        c.bench_function(
            &format!("first count after a data change, 1M rows, {name}"),
            |b| {
                b.iter_batched_ref(
                    || {
                        let mut model = model.clone();
                        model.select_all(&rows);
                        model.toggle(5, &rows);
                        model.invalidate_rows(ROWS);
                        model
                    },
                    |model| black_box(model.selected_count(&rows)),
                    BatchSize::LargeInput,
                )
            },
        );
    }
}

criterion_group!(
    benches,
    select_all,
    shift_click,
    shift_arrow,
    shift_arrow_after_select_all,
    membership,
    count_after_data_change
);
criterion_main!(benches);
