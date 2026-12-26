use gpui::{AppContext, Context, ListOffset, TestAppContext, px};

use super::{
    DiffFile, DiffLinePosition, DiffLineRange, DiffMode, DiffSide, DiffState,
    state::{DisplayRow, FoldExpansion},
};

fn numbered(count: usize) -> String {
    (1..=count).map(|line| format!("line {line}\n")).collect()
}

fn range(start: usize, end: usize) -> DiffLineRange {
    DiffLineRange::new("a.txt", DiffSide::Modified, start, end)
}

fn line(line: usize) -> DiffLinePosition {
    DiffLinePosition::new("a.txt", DiffSide::Modified, line)
}

fn hidden(state: &DiffState) -> Vec<std::ops::Range<usize>> {
    let rows = state.rows().iter();
    rows.filter_map(|row| match row {
        DisplayRow::Fold { pairs, .. } => Some(pairs.clone()),
        _ => None,
    })
    .collect()
}

fn folded(state: &DiffState) -> Vec<(usize, usize)> {
    let ranges = state.folded_ranges();
    ranges.map(|range| (range.start(), range.end())).collect()
}

fn open(state: &mut DiffState, pairs: std::ops::Range<usize>, cx: &mut Context<DiffState>) {
    state.expand_fold(0, pairs, FoldExpansion::Unfold, cx);
}

#[gpui::test]
fn folds_nest_and_open_from_the_outside(cx: &mut TestAppContext) {
    let file = DiffFile::unchanged("a.txt", &numbered(20));
    let state = cx.new(|cx| DiffState::new([file], cx));
    state.update(cx, |state, cx| {
        assert!(hidden(state).is_empty());
        // Beyond the file, a range is clipped or, with no line left, ignored.
        state.set_folded([range(4, 5), range(2, 10), range(15, 99)], true, cx);
        state.set_folded([range(50, 60)], true, cx);
        assert_eq!(hidden(state), [1..10, 14..20]);
        assert_eq!(folded(state), [(2, 10), (4, 5), (15, 20)]);

        open(state, 1..10, cx);
        assert_eq!(hidden(state), [3..5, 14..20]);
        open(state, 3..5, cx);
        assert_eq!(folded(state), [(15, 20)]);

        // A line may be folded again after it was opened.
        state.set_folded([range(4, 4)], true, cx);
        assert_eq!(hidden(state), [3..4, 14..20]);
        state.set_folded([range(4, 4), range(15, 20)], false, cx);
        assert!(hidden(state).is_empty());

        state.set_folded([range(2, 10)], true, cx);
        state.set_files([DiffFile::unchanged("a.txt", "one\ntwo\n")], cx);
        assert_eq!(folded(state), []);
    });
}

#[gpui::test]
fn folding_below_the_top_keeps_the_scroll_position(cx: &mut TestAppContext) {
    let file = DiffFile::unchanged("a.txt", &numbered(200));
    let state = cx.new(|cx| DiffState::new([file], cx));
    state.update(cx, |state, cx| {
        let top = |state: &DiffState| {
            let top = state.list().logical_scroll_top();
            (top.item_ix, top.offset_in_item)
        };
        assert_eq!(top(state), (0, px(0.)));
        state.set_folded([range(2, 10)], true, cx);
        assert_eq!(top(state), (0, px(0.)), "the header stays in view");

        state.list().scroll_to(ListOffset {
            item_ix: 5,
            offset_in_item: px(3.),
        });
        state.set_folded([range(50, 60)], true, cx);
        assert_eq!(top(state), (5, px(3.)));
        // Folding what is at the top leaves the fold there.
        state.set_folded([range(12, 20)], true, cx);
        let (row, _) = top(state);
        assert!(matches!(state.rows()[row], DisplayRow::Fold { .. }));
    });
}

#[gpui::test]
fn going_to_a_line_opens_only_the_folds_around_it(cx: &mut TestAppContext) {
    let file = DiffFile::unchanged("a.txt", &numbered(20));
    let state = cx.new(|cx| DiffState::new([file], cx));
    state.update(cx, |state, cx| {
        state.set_folded([range(2, 10), range(4, 5), range(7, 8)], true, cx);
        state.set_selected_lines(Some(range(1, 3)), cx);
        assert_eq!(state.selected_text(cx), "line 1\nline 2\nline 3\n");
        assert!(state.has_line(&line(5)));

        state.scroll_to_line(line(5), cx);
        assert_eq!(hidden(state), [6..8]);
        assert_eq!(state.selected_lines(), Some(range(1, 3)));
    });
}

#[gpui::test]
fn a_fold_hides_both_sides_of_a_change(cx: &mut TestAppContext) {
    let original = numbered(12);
    let modified = original
        .replace("line 6\n", "six\nmore\n")
        .replace("line 7\n", "seven\n");
    let changed = |state: &DiffState| {
        let rows = state.rows().iter();
        rows.filter(|row| matches!(row, DisplayRow::Code { changed: true, .. }))
            .count()
    };
    for mode in [DiffMode::Split, DiffMode::Unified] {
        let file = super::document::fixture::modified("a.txt", &original, &modified);
        let state = cx.new(|cx| {
            DiffState::new([file], cx)
                .with_mode(mode)
                .with_context_lines(None)
        });
        state.update(cx, |state, cx| {
            let shown = changed(state);
            state.set_folded([range(3, 10)], true, cx);
            assert_eq!(hidden(state), [2..10], "{mode:?}");
            assert_eq!(changed(state), 0);
            // The fold is where the change is now.
            state.next_change(cx);
            let top = state.list().logical_scroll_top().item_ix;
            assert!(matches!(state.rows()[top], DisplayRow::Fold { .. }));

            let old = DiffLinePosition::new("a.txt", DiffSide::Original, 6);
            state.scroll_to_line(old, cx);
            assert_eq!(changed(state), shown);

            // Part of a change can fold too.
            state.set_folded([range(8, 8)], true, cx);
            assert_eq!(hidden(state).len(), 1);
            assert!((1..shown).contains(&changed(state)));
        });
    }
}

#[gpui::test]
fn a_fold_is_apart_from_the_collapsed_context_around_it(cx: &mut TestAppContext) {
    let original = numbered(60);
    let modified = original.replace("line 30\n", "thirty\n");
    let file = super::document::fixture::modified("a.txt", &original, &modified);
    let state = cx.new(|cx| DiffState::new([file], cx).with_context_lines(Some(2)));
    state.update(cx, |state, cx| {
        assert_eq!(hidden(state), [0..27, 32..60]);
        state.set_folded([range(29, 40)], true, cx);
        assert_eq!(hidden(state), [0..27, 28..40, 40..60]);
        // Unfolding restores the collapsed context; opening reveals it.
        state.set_folded([range(29, 40)], false, cx);
        assert_eq!(hidden(state), [0..27, 32..60]);
        state.set_folded([range(29, 40)], true, cx);
        open(state, 28..40, cx);
        assert_eq!(hidden(state), [0..27, 40..60]);

        // A fold in collapsed context shows once that context does.
        state.set_folded([range(5, 9)], true, cx);
        assert_eq!(hidden(state), [0..27, 40..60]);
        state.expand_fold(0, 0..27, FoldExpansion::All, cx);
        assert_eq!(hidden(state), [4..9, 40..60]);
    });
}

#[gpui::test]
fn conflicts_show_inside_a_fold(cx: &mut TestAppContext) {
    let text = "a\nb\n<<<<<<< ours\nc\n=======\nd\n>>>>>>> theirs\ne\nf\n";
    let file = DiffFile::parse_conflicts("a.txt", text).unwrap();
    let state = cx.new(|cx| DiffState::new([file], cx));
    state.update(cx, |state, cx| {
        let conflict = |state: &DiffState| {
            let rows = state.rows().iter();
            rows.filter(|row| matches!(row, DisplayRow::Conflict { .. }))
                .count()
        };
        let shown = conflict(state);
        assert!(shown > 0);
        state.set_folded([range(2, 9)], true, cx);
        assert_eq!(hidden(state).len(), 2, "above and below the conflict");
        assert_eq!(conflict(state), shown);
    });
}
