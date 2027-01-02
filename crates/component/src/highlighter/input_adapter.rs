use std::{
    cell::{Cell, RefCell},
    ops::{Range, RangeInclusive},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui::{HighlightStyle, SharedString, Task};
use gpui_base::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit as BaseInputEdit, InputHighlighter,
    InputHighlighterFactory, RopeExt as _, SyntaxContext,
};
use ropey::{LineType, Rope};
use tree_sitter::{InputEdit, ParseOptions, Point};

use super::{
    LanguageRegistry, SyntaxHighlighter,
    highlighter::{INJECTION_PARSE_TIMEOUT, collect_changed_ranges, parse_input_bytes},
};
use crate::input::syntax_context::TreeSitterSyntaxContext;

pub(crate) fn input_highlighter_factory() -> InputHighlighterFactory {
    Rc::new(|language| {
        LanguageRegistry::singleton().has_parser(language).then(|| {
            Box::new(TreeSitterInputHighlighter::new(language)) as Box<dyn InputHighlighter>
        })
    })
}

/// Budget of the synchronous parse while editing: an incremental reparse
/// of valid code costs microseconds, and the cap keeps a pathological parse
/// (error recovery on broken code) from stalling typing for long.
const SYNC_PARSE_TIMEOUT: Duration = Duration::from_millis(2);
/// Budget of a buffer's first synchronous parse, paid once during the
/// first layout rather than per keystroke, so it can be larger: a file
/// parsed within it is highlighted in the first drawn frame, with no
/// flash of unhighlighted text. A retry after a miss is paid per keystroke,
/// so it gets [`SYNC_PARSE_TIMEOUT`].
const FIRST_PARSE_TIMEOUT: Duration = Duration::from_millis(16);
const SYNC_PARSE_MAX_BYTES: usize = 256 * 1024;
const PARSE_DEBOUNCE: Duration = Duration::from_millis(150);

struct TreeSitterInputHighlighter {
    inner: Rc<RefCell<SyntaxHighlighter>>,
    parse_task: Rc<RefCell<Option<Task<()>>>>,
    /// Whether a parse has completed since initialization or a large batch.
    /// The tree itself can be an empty placeholder or have stale nodes
    /// inside a range edited as a whole.
    parsed: Rc<Cell<bool>>,
    /// Whether the buffer has had its first update, which alone gets
    /// [`FIRST_PARSE_TIMEOUT`].
    attempted: bool,
}

impl TreeSitterInputHighlighter {
    fn new(language: &str) -> Self {
        Self {
            inner: Rc::new(RefCell::new(SyntaxHighlighter::new(language))),
            parse_task: Rc::new(RefCell::new(None)),
            parsed: Rc::new(Cell::new(false)),
            attempted: false,
        }
    }

    /// The synchronous parse budget: the larger first-parse budget for the
    /// first update, the small edit budget for every later one.
    fn parse_timeout(&self) -> Option<Duration> {
        Some(if self.attempted {
            SYNC_PARSE_TIMEOUT
        } else {
            FIRST_PARSE_TIMEOUT
        })
    }

    /// Settle after the edits reached the tree: drop a pending background
    /// parse when the synchronous one `completed`, or schedule one for `text`.
    fn finish_update(
        &mut self,
        completed: bool,
        text: &Rope,
        folding: bool,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<EditorState>,
    ) {
        self.attempted = true;
        if completed {
            self.parse_task.borrow_mut().take();
            self.parsed.set(true);
            return;
        }

        let highlighter = self.inner.clone();
        let parse_task = self.parse_task.clone();
        let parsed = self.parsed.clone();
        // A first parse and a large batch are ready to parse straight away.
        // Keep the debounce for successive keystrokes.
        let parse_now = !parsed.get();
        let text = text.clone();
        let text_for_apply = text.clone();
        let cancel = Arc::new(AtomicBool::new(false));

        let task = cx.spawn_in(window, async move |entity, cx| {
            struct CancelOnDrop(Arc<AtomicBool>);
            impl Drop for CancelOnDrop {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Relaxed);
                }
            }
            let _cancel_guard = CancelOnDrop(cancel.clone());
            if !parse_now {
                cx.background_executor().timer(PARSE_DEBOUNCE).await;
            }

            // Capture the host tree and injection snapshot only after the
            // debounce window settles, so rapid keystrokes cancelled before
            // debounce never clone (or drop on the main thread) all syntax trees.
            let (language, old_tree, injection_data) = {
                let inner = highlighter.borrow();
                if !inner.text().eq(&text) {
                    return;
                }
                (
                    inner.language().clone(),
                    inner.tree().cloned(),
                    inner.injection_parse_data(),
                )
            };

            let parse_cancel = cancel.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let (mut parser, grammar) =
                        LanguageRegistry::singleton().parser(&language).ok()?;
                    parser.set_language(&grammar).ok()?;
                    let mut progress = |_: &tree_sitter::ParseState| {
                        if parse_cancel.load(Ordering::Relaxed) {
                            std::ops::ControlFlow::Break(())
                        } else {
                            std::ops::ControlFlow::Continue(())
                        }
                    };
                    let options = ParseOptions::new().progress_callback(&mut progress);
                    let tree = parser.parse_with_options(
                        &mut |offset, _| parse_input_bytes(&text, offset),
                        old_tree.as_ref(),
                        Some(options),
                    )?;
                    if parse_cancel.load(Ordering::Relaxed) {
                        return None;
                    }
                    let host_changed_ranges = old_tree
                        .as_ref()
                        .map(|old| collect_changed_ranges(old, &tree))
                        .unwrap_or_default();
                    // `cancel` only reaches the host parse, so each injection layer
                    // keeps its fixed budget here, as before.
                    // The query is unbounded here: off the main thread it runs to
                    // completion.
                    let injections = injection_data
                        .and_then(|data| {
                            SyntaxHighlighter::compute_injection_layers_with_changed_ranges(
                                data,
                                &tree,
                                &text,
                                &host_changed_ranges,
                                Some(INJECTION_PARSE_TIMEOUT),
                                None,
                            )
                        })
                        .unwrap_or_default();
                    let folds = if folding {
                        extract_fold_ranges(&tree, &text)
                    } else {
                        Vec::new()
                    };
                    Some((tree, injections, folds))
                })
                .await;

            if let Some((tree, injections, folds)) = result {
                highlighter
                    .borrow_mut()
                    .apply_background_tree(tree, &text_for_apply, injections);
                parsed.set(true);
                let _ = entity.update(cx, |state, cx| {
                    state.apply_highlighter_fold_candidates(folds, cx);
                });
            }
        });
        parse_task.borrow_mut().replace(task);
    }
}

impl SyntaxHighlighter {
    pub(crate) fn update_input(
        &mut self,
        edit: Option<BaseInputEdit>,
        text: &Rope,
        timeout: Option<Duration>,
    ) -> bool {
        self.update(edit.map(to_tree_sitter_edit), text, timeout)
    }
}

impl InputHighlighter for TreeSitterInputHighlighter {
    fn language(&self) -> SharedString {
        self.inner.borrow().language().clone()
    }

    fn update(
        &mut self,
        edit: Option<BaseInputEdit>,
        text: &Rope,
        folding: bool,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<EditorState>,
    ) {
        let edit = edit.map(to_tree_sitter_edit);
        let timeout = self.parse_timeout();
        let completed = {
            let mut highlighter = self.inner.borrow_mut();
            if text.len() > SYNC_PARSE_MAX_BYTES {
                highlighter.edit_tree(edit, text);
                false
            } else {
                highlighter.update(edit, text, timeout)
            }
        };
        self.finish_update(completed, text, folding, window, cx);
    }

    fn update_batch(
        &mut self,
        edits: &[(BaseInputEdit, Rope)],
        folding: bool,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<EditorState>,
    ) {
        let Some((_, text)) = edits.last() else {
            return;
        };
        // Each tree edit can visit the rest of the tree. For a large batch
        // describe the changed span once, keeping the prefix and suffix
        // untouched by every edit. The editor still has the individual edits.
        if edits.len() > 32 {
            let edit = covering_edit(self.inner.borrow().text(), text, edits);
            // Try the ordinary edit budget. If it runs out, the old tree
            // cannot supply folds inside the span, so reparse without delay.
            self.parsed.set(false);
            self.update(Some(edit), text, folding, window, cx);
            return;
        }
        let edits: Vec<InputEdit> = edits
            .iter()
            .map(|(edit, _)| to_tree_sitter_edit(*edit))
            .collect();
        let timeout = self.parse_timeout();
        let completed = {
            let mut highlighter = self.inner.borrow_mut();
            if text.len() > SYNC_PARSE_MAX_BYTES {
                for edit in edits {
                    highlighter.edit_tree(Some(edit), text);
                }
                false
            } else {
                highlighter.update_edits(&edits, text, timeout)
            }
        };
        self.finish_update(completed, text, folding, window, cx);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        self.inner.borrow().styles(range, resolver)
    }
    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        self.inner
            .borrow()
            .tree()
            .map(|tree| extract_fold_ranges(tree, text))
            .unwrap_or_default()
    }

    fn fold_ranges_for_edit(&self, range: Range<usize>, text: &Rope) -> Vec<FoldRange> {
        if !self.parsed.get() {
            return Vec::new();
        }
        // `adjust_folds_for_edit` drops every candidate whose lines touch the
        // edit, so the re-extraction covers those lines, not just its bytes.
        let start_row = text.offset_to_point(range.start).row;
        let end_row = text.offset_to_point(range.end.min(text.len())).row;
        self.inner
            .borrow()
            .tree()
            .map(|tree| extract_fold_ranges_in_rows(tree, text, start_row..=end_row))
            .unwrap_or_default()
    }

    /// While a parse is under way, the answer is from the last tree moved along
    /// with the edits.
    fn syntax_contexts(&self, range: &Range<usize>) -> Option<Vec<(Range<usize>, SyntaxContext)>> {
        // The tree before the first parse is an empty placeholder.
        if !self.parsed.get() {
            return None;
        }
        let inner = self.inner.borrow();
        Some(TreeSitterSyntaxContext::contexts_in(inner.tree()?, range))
    }
}

/// Each edit is relative to a different snapshot. A byte at either end
/// survives the entire batch only if it was outside every replacement.
fn covering_edit(old: &Rope, new: &Rope, edits: &[(BaseInputEdit, Rope)]) -> BaseInputEdit {
    let mut start = old.len().min(new.len());
    let mut suffix = start;
    for (edit, after) in edits {
        start = start.min(edit.start_byte);
        suffix = suffix.min(after.len() - edit.new_end_byte);
    }
    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    BaseInputEdit {
        start_byte: start,
        old_end_byte: old_end,
        new_end_byte: new_end,
        start_position: old.offset_to_point(start),
        old_end_position: old.offset_to_point(old_end),
        new_end_position: new.offset_to_point(new_end),
    }
}

fn to_tree_sitter_edit(edit: BaseInputEdit) -> InputEdit {
    InputEdit {
        start_byte: edit.start_byte,
        old_end_byte: edit.old_end_byte,
        new_end_byte: edit.new_end_byte,
        start_position: Point::new(edit.start_position.row, edit.start_position.column),
        old_end_position: Point::new(edit.old_end_position.row, edit.old_end_position.column),
        new_end_position: Point::new(edit.new_end_position.row, edit.new_end_position.column),
    }
}

fn extract_fold_ranges(tree: &tree_sitter::Tree, text: &Rope) -> Vec<FoldRange> {
    extract_fold_ranges_in_rows(tree, text, 0..=usize::MAX)
}

/// Fold ranges of the nodes whose rows intersect `rows`. A fold can end on the row after
/// its node (see [`fold_range_for_node`]), so that row counts as one of the node's.
fn extract_fold_ranges_in_rows(
    tree: &tree_sitter::Tree,
    text: &Rope,
    rows: RangeInclusive<usize>,
) -> Vec<FoldRange> {
    /// Collects from the children of the cursor's node, and leaves the cursor on one of them.
    /// Returns false if the node has none, and the cursor stays.
    fn collect(
        cursor: &mut tree_sitter::TreeCursor,
        text: &Rope,
        rows: &RangeInclusive<usize>,
        ranges: &mut Vec<FoldRange>,
    ) -> bool {
        // A node can have thousands of children, as a file or a JSON array does, so seek the
        // first one that can reach `rows` rather than visit them all on every edit. The seek
        // skips a node that ends at its point, and one ending at the start of the row above
        // `rows` still counts, hence two rows up.
        let row = rows.start().saturating_sub(2);
        let mut rows_back = 0;
        let mut has_child = loop {
            let point = Point::new(row.saturating_sub(rows_back), 0);
            if cursor.goto_first_child_for_point(point).is_some() {
                break true;
            }
            // The seek also finds nothing if the point is in blank lines that end a hidden node,
            // as between two Go functions. A seek from further up starts at an earlier child.
            if rows_back >= row {
                break cursor.goto_first_child();
            }
            rows_back = rows_back * 2 + 1;
        };
        if !has_child {
            return false;
        }
        while has_child {
            let node = cursor.node();
            // Only a named node folds, so do not read the rows of each comma.
            if node.is_named() {
                let start = node.start_position().row;
                let end = node.end_position().row;
                if start > *rows.end() {
                    break;
                }
                // A node on one row has no child that spans two rows.
                if end != start && end + 1 >= *rows.start() {
                    if let Some(range) = fold_range_for_node(node, text) {
                        ranges.push(range);
                    }
                    if collect(cursor, text, rows, ranges) {
                        cursor.goto_parent();
                    }
                }
            }
            has_child = cursor.goto_next_sibling();
        }
        true
    }

    let mut ranges = Vec::new();
    collect(&mut tree.walk(), text, &rows, &mut ranges);
    ranges.sort_by_key(|range| range.start_line);
    ranges.dedup_by_key(|range| range.start_line);
    ranges
}

/// The fold of a multi-row node. The node's last row goes with the fold (hidden), unless it
/// closes a bracket that the first row opens (`FROM (` … `) t;`: the closer stays visible, as
/// VS Code and Zed do) or more code follows the node on that row (`) t; SELECT 1`).
///
/// A node that ends at column 0, such as a Markdown section ending where the next heading
/// starts, has no text on its end row, so its last row is the one before and that end row
/// stays visible.
fn fold_range_for_node(node: tree_sitter::Node, text: &Rope) -> Option<FoldRange> {
    let start = node.start_position().row;
    let end = node.end_position().row;
    if node.end_position().column == 0 {
        return (end - start >= 2).then(|| FoldRange::new(start, end));
    }
    let start_line = text.get_line(start, LineType::LF)?.to_string();
    let end_line = text.get_line(end, LineType::LF)?.to_string();
    let line_start = text.line_to_byte_idx(end, LineType::LF);
    let rest = end_line.get(node.end_byte().checked_sub(line_start)?..)?;
    if closes_opened_bracket(&start_line, &end_line) || has_code_after(rest) {
        (end - start >= 2).then(|| FoldRange::new(start, end))
    } else {
        Some(FoldRange::new(start, end + 1))
    }
}

/// The first row ends with an opening bracket and the last row starts with its closer.
fn closes_opened_bracket(first_row: &str, last_row: &str) -> bool {
    let Some(open) = first_row.trim_end().chars().last() else {
        return false;
    };
    let close = match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        _ => return false,
    };
    last_row.trim_start().starts_with(close)
}

/// Text after a node on its last row is code, not just separators or a trailing comment.
fn has_code_after(rest: &str) -> bool {
    let rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ';' || c == ',');
    !(rest.is_empty() || rest.starts_with("--") || rest.starts_with("//") || rest.starts_with('#'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_syntax_contexts_are_from_the_last_tree_moved_along_with_the_edits() {
        let highlighter = TreeSitterInputHighlighter::new("json");
        let text = Rope::from(r#"["[", 1]"#);
        highlighter.inner.borrow_mut().update(None, &text, None);
        // As while the first parse is under way, when the tree is a placeholder.
        assert_eq!(highlighter.syntax_contexts(&(0..10)), None);
        highlighter.parsed.set(true);
        let contexts = || highlighter.syntax_contexts(&(0..10)).unwrap();
        assert_eq!(contexts(), [(1..4, SyntaxContext::String)]);

        let edit = InputEdit {
            start_byte: 0,
            old_end_byte: 0,
            new_end_byte: 2,
            start_position: Point::new(0, 0),
            old_end_position: Point::new(0, 0),
            new_end_position: Point::new(0, 2),
        };
        let text = Rope::from(r#"  ["[", 1]"#);
        highlighter.inner.borrow_mut().edit_tree(Some(edit), &text);
        assert_eq!(contexts(), [(3..6, SyntaxContext::String)]);
    }

    /// The fold ranges of `source` parsed as `language`, as `(start_line, end_line)`.
    fn fold_spans(language: &str, source: &str) -> Vec<(usize, usize)> {
        let text = Rope::from(source);
        let mut highlighter = SyntaxHighlighter::new(language);
        highlighter.update(None, &text, None);
        let tree = highlighter
            .tree()
            .expect("the highlighter parsed the source");
        extract_fold_ranges(tree, &text)
            .iter()
            .map(|range| (range.start_line, range.end_line))
            .collect()
    }

    #[cfg(feature = "tree-sitter-sql")]
    #[test]
    fn statement_without_brackets_hides_its_last_line() {
        // `WHERE id = 1;` is the last row of the statement and of the WHERE clause,
        // so both folds hide it.
        assert_eq!(
            fold_spans("sql", "SELECT id\nFROM users\nWHERE id = 1;\n"),
            [(0, 3), (1, 3)]
        );
    }

    #[cfg(feature = "tree-sitter-sql")]
    #[test]
    fn statement_ending_on_the_last_text_line_still_folds() {
        assert_eq!(
            fold_spans("sql", "SELECT 1\nFROM t\nWHERE a = 1"),
            [(0, 3), (1, 3)]
        );
    }

    #[test]
    fn closing_bracket_line_stays_visible() {
        assert_eq!(
            fold_spans("json", "{\n  \"a\": 1,\n  \"b\": 2\n}"),
            [(0, 3)]
        );
        #[cfg(feature = "tree-sitter-rust")]
        assert_eq!(
            fold_spans("rust", "fn main() {\n    let x = 1;\n}\n"),
            [(0, 2)]
        );
    }

    #[cfg(feature = "tree-sitter-sql")]
    #[test]
    fn code_after_the_node_on_its_last_line_stays_visible() {
        // The statement ends with `;` on row 2, and `SELECT 3` follows it there.
        assert_eq!(
            fold_spans("sql", "SELECT 1\nFROM t\nWHERE a = 1; SELECT 3\n"),
            [(0, 2)]
        );
    }

    #[cfg(feature = "tree-sitter-sql")]
    #[test]
    fn separators_and_comments_after_the_node_do_not_count_as_code() {
        assert_eq!(
            fold_spans("sql", "SELECT id\nFROM users\nWHERE id = 1; -- done\n"),
            [(0, 3), (1, 3)]
        );
    }

    #[cfg(feature = "tree-sitter-sql")]
    #[test]
    fn two_line_node_folds_its_last_line() {
        assert_eq!(fold_spans("sql", "SELECT id\nFROM users;\n"), [(0, 2)]);
    }

    #[cfg(feature = "tree-sitter-sql")]
    #[test]
    fn one_line_node_is_not_a_fold() {
        assert!(fold_spans("sql", "SELECT 1;\n").is_empty());
    }

    #[cfg(feature = "tree-sitter-markdown")]
    #[test]
    fn section_fold_keeps_the_next_heading_visible() {
        // The `## Test` section ends at column 0 of `## Next Week` (row 4).
        assert_eq!(
            fold_spans(
                "markdown",
                "## Test\n\n### Level 3\n\n## Next Week\n\n### Thursday\n"
            ),
            [(0, 4), (2, 4), (4, 7)]
        );
    }

    /// The fold ranges touching `row` of `source`, as `(start_line, end_line)`.
    fn fold_spans_at(language: &str, source: &str, row: usize) -> Vec<(usize, usize)> {
        let text = Rope::from(source);
        let mut highlighter = SyntaxHighlighter::new(language);
        highlighter.update(None, &text, None);
        extract_fold_ranges_in_rows(highlighter.tree().unwrap(), &text, row..=row)
            .iter()
            .map(|range| (range.start_line, range.end_line))
            .collect()
    }

    #[cfg(feature = "tree-sitter-rust")]
    #[test]
    fn rows_select_the_top_level_nodes_that_touch_them() {
        let source = "fn f() {\n    1;\n}\n".repeat(100);
        assert_eq!(fold_spans_at("rust", &source, 151), vec![(150, 152)]);
        // The row after a node counts as one of the node's.
        assert_eq!(
            fold_spans_at("rust", &source, 150),
            vec![(147, 149), (150, 152)]
        );
    }

    #[test]
    fn rows_select_the_nested_nodes_that_touch_them() {
        let source = format!("[\n{}  0\n]", "  {\n    \"a\": 1\n  },\n".repeat(100));
        // The array, and the object on rows 151 to 153.
        assert_eq!(
            fold_spans_at("json", &source, 152),
            vec![(0, 302), (151, 153)]
        );
        // The row after a node counts as one of the node's.
        assert_eq!(
            fold_spans_at("json", &source, 151),
            vec![(0, 302), (148, 150), (151, 153)]
        );
    }

    #[cfg(feature = "tree-sitter-markdown")]
    #[test]
    fn row_after_a_node_that_ends_at_column_zero_selects_it() {
        // The first section ends at row 3, column 0.
        let source = "# A\n\ntext\n# B\n\ntext\n";
        assert_eq!(fold_spans_at("markdown", source, 4), vec![(0, 3), (3, 6)]);
    }

    #[cfg(feature = "tree-sitter-go")]
    #[test]
    fn row_after_blank_lines_selects_the_node_that_covers_it() {
        let source = "package p\n\n\n\nfunc f() {\n\tx()\n}\n";
        assert_eq!(fold_spans_at("go", source, 4), vec![(4, 6)]);
    }

    #[gpui::test]
    fn a_small_file_keeps_its_highlights_across_the_batch_cutoff(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        for count in [32, 33, 40] {
            check_batch(cx, count, 0);
        }
    }

    #[gpui::test]
    fn a_large_batch_over_the_size_cap_recovers_its_folds_without_a_debounce(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(crate::init);
        check_batch(cx, 40, SYNC_PARSE_MAX_BYTES);
    }

    fn check_batch(cx: &mut gpui::TestAppContext, count: usize, padding: usize) {
        use crate::highlighter::HighlightTheme;
        use gpui::AppContext as _;

        let cx = cx.add_empty_window();
        let state = cx.update(|window, cx| cx.new(|cx| EditorState::new(window, cx)));
        let source = format!(
            "[\n{}0\n]{}",
            "  \"命中\",\n".repeat(count),
            " ".repeat(padding)
        );
        let old = Rope::from_str(&source);
        let mut text = old.clone();
        let mut edits = Vec::new();
        for (start, matched) in source.rmatch_indices("\"命中\"") {
            let end = start + matched.len();
            let before = text.clone();
            let insert = "[1,\n2]";
            text.replace(start..end, insert);
            let new_end = start + insert.len();
            edits.push((
                BaseInputEdit {
                    start_byte: start,
                    old_end_byte: end,
                    new_end_byte: new_end,
                    start_position: before.offset_to_point(start),
                    old_end_position: before.offset_to_point(end),
                    new_end_position: text.offset_to_point(new_end),
                },
                text.clone(),
            ));
        }
        let span = covering_edit(&old, &text, &edits);
        assert_eq!(span.start_byte, source.find('"').unwrap());
        assert_eq!(span.old_end_byte, source.rfind('"').unwrap() + 1);
        assert_eq!(span.new_end_byte, text.len() - padding - ",\n0\n]".len());

        let mut fresh = SyntaxHighlighter::new("json");
        assert!(fresh.update(None, &text, None));
        let theme = HighlightTheme::default_dark();
        let expected = fresh.styles(&(0..text.len()), theme.as_ref());
        let mut adapter = TreeSitterInputHighlighter::new("json");
        cx.update(|window, cx| {
            state.update(cx, |_, cx| {
                adapter.update(None, &old, true, window, cx);
                adapter.update_batch(&edits, true, window, cx);
                if padding == 0 {
                    // Check before a background parse can repair the colors.
                    assert_eq!(adapter.styles(&(0..text.len()), theme.as_ref()), expected);
                } else {
                    assert!(!adapter.parsed.get());
                    assert!(
                        adapter
                            .fold_ranges_for_edit(0..text.len(), &text)
                            .is_empty()
                    );
                }
            });
        });
        cx.run_until_parked();
        assert!(
            adapter.parsed.get(),
            "the batch should not wait for a debounce"
        );
        assert_eq!(adapter.styles(&(0..text.len()), theme.as_ref()), expected);
        let folds = extract_fold_ranges(fresh.tree().unwrap(), &text);
        assert!(!folds.is_empty());
        assert_eq!(adapter.fold_ranges(&text), folds);
    }

    #[cfg(feature = "tree-sitter-rust")]
    #[gpui::test]
    fn only_the_first_update_gets_the_first_parse_budget(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;

        cx.update(crate::init);
        let cx = cx.add_empty_window();
        let state = cx.update(|window, cx| cx.new(|cx| EditorState::new(window, cx)));
        let mut adapter = TreeSitterInputHighlighter::new("rust");
        assert_eq!(adapter.parse_timeout(), Some(FIRST_PARSE_TIMEOUT));

        // Over the size cap, so the first parse always goes to the background,
        // which does not run here.
        let text = Rope::from("// comment\n".repeat(SYNC_PARSE_MAX_BYTES / 10));
        cx.update(|window, cx| {
            state.update(cx, |_, cx| adapter.update(None, &text, false, window, cx))
        });
        assert!(!adapter.parsed.get());
        assert_eq!(adapter.parse_timeout(), Some(SYNC_PARSE_TIMEOUT));
    }

    // The first-parse timings, through the real editor: a harness rendering
    // the component `Editor` (which installs this adapter) on a test window,
    // with fold candidates as the observable — they are read from the syntax
    // tree, so they exist exactly when a parse has landed, synchronously or
    // from the background.
    #[cfg(feature = "tree-sitter-c")]
    mod first_parse {
        use gpui::{
            AppContext as _, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext,
            VisualTestContext, Window, div,
        };

        use crate::input::{Editor, EditorState};

        struct Harness {
            state: Entity<EditorState>,
        }

        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().size_full().child(Editor::new(&self.state))
            }
        }

        /// An editor for `text` with the C grammar and folding on, in a test
        /// window that renders it.
        fn editor<'a>(
            cx: &'a mut TestAppContext,
            text: String,
        ) -> (Entity<EditorState>, &'a mut VisualTestContext) {
            cx.update(crate::init);
            let (harness, cx) = cx.add_window_view(move |window, cx| {
                let state = cx.new(|cx| {
                    EditorState::new(window, cx)
                        .language("c")
                        .folding(true)
                        .default_value(text)
                });
                Harness { state }
            });
            let state = cx.update(|_, cx| harness.read(cx).state.clone());
            (state, cx)
        }

        /// `count` three-line C functions, each one foldable node.  1,100 of
        /// them (~42 KB) parse in ~5 ms, inside the first-parse budget but
        /// past the 2 ms edit budget; 6,300 (~240 KB, under the 256 KB
        /// sync-parse size cap) parse for well past the first-parse budget
        /// even on a fast machine.
        fn functions(count: usize) -> String {
            (0..count)
                .map(|i| format!("int f_{i}(int x) {{\n    return x + {i};\n}}\n"))
                .collect()
        }

        #[gpui::test]
        fn initial_folds_apply_to_small_and_background_parsed_files(cx: &mut TestAppContext) {
            // The larger file exceeds the synchronous parse size cap.
            for count in [3, 10_000] {
                let (editor, cx) = editor(cx, String::new());
                cx.update(|window, cx| {
                    editor.update(cx, |state, cx| {
                        state.set_value(functions(count), window, cx);
                        state.set_initial_folded_lines([3], cx);
                    });
                    window.draw(cx).clear(cx);
                });
                cx.cx.run_until_parked();
                cx.update(|_, cx| {
                    let map = editor.read(cx).display_map();
                    assert!(map.is_folded_at(3));
                    assert!(!map.is_folded_at(0));
                });
            }
        }

        /// A file within the first-parse budget is parsed in the first drawn
        /// frame: its folds are known without any background work, so the
        /// first frame is highlighted and shows no flash of plain text.
        #[gpui::test]
        fn a_file_within_the_first_parse_budget_parses_in_the_first_frame(cx: &mut TestAppContext) {
            let (editor, cx) = editor(cx, functions(1100));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let folds = cx.update(|_, cx| editor.read(cx).fold_candidates().to_vec());
            assert!(
                !folds.is_empty(),
                "the sync parse completed in the first frame"
            );
        }

        /// A file past the budget starts its background parse immediately:
        /// the tree (and the folds) land as soon as the background executor
        /// runs, without waiting out the 150 ms edit debounce.  The clock is
        /// never advanced, so a parse parked on the debounce timer cannot
        /// land and the test fails.
        #[gpui::test]
        fn a_first_background_parse_does_not_wait_for_the_edit_debounce(cx: &mut TestAppContext) {
            let (editor, cx) = editor(cx, functions(6300));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.cx.run_until_parked();

            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.cx.run_until_parked();
            let folds = cx.update(|_, cx| editor.read(cx).fold_candidates().to_vec());
            assert!(
                !folds.is_empty(),
                "the background parse landed without the debounce"
            );
        }
    }

    #[cfg(feature = "tree-sitter-rust")]
    #[gpui::test]
    fn large_file_rapid_edits_coalesce_and_match_fresh_parse_after_debounce(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{AppContext as _, IntoElement, ParentElement, Render, Styled, Window, div};
        use gpui_base::input::Point as BasePoint;

        use crate::highlighter::HighlightTheme;
        use crate::input::Editor;

        struct Harness {
            state: gpui::Entity<EditorState>,
        }
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().size_full().child(Editor::new(&self.state))
            }
        }

        cx.update(crate::init);
        let (harness, cx) = cx.add_window_view(|window, cx| {
            let state = cx.new(|cx| EditorState::new(window, cx));
            Harness { state }
        });
        let state = cx.update(|_, cx| harness.read(cx).state.clone());

        // > 256 KB Rust file with 600+ macros so edits go through `edit_tree` +
        // debounced `finish_update`.
        let mut source = String::from("fn head() { println!(\"before\"); }\n");
        for i in 0..5000 {
            source.push_str(&format!(
                "fn f_{i}(v: usize) {{ println!(\"item {{}} -> {{}}\", {i}, v + {i}); }}\n"
            ));
        }
        assert!(source.len() > SYNC_PARSE_MAX_BYTES);

        let mut adapter = TreeSitterInputHighlighter::new("rust");
        let initial_rope = Rope::from_str(&source);
        cx.update(|window, cx| {
            state.update(cx, |_, cx| {
                adapter.update(None, &initial_rope, false, window, cx);
            });
        });
        cx.cx.run_until_parked();

        // Rapid edits inside the first macro before the debounce window fires.
        for (target, replacement) in [("\"before\"", "\"mid\""), ("\"mid\"", "987654")] {
            let start = source.find(target).unwrap();
            let old_end = start + target.len();
            let new_end = start + replacement.len();
            source.replace_range(start..old_end, replacement);
            let edit = BaseInputEdit {
                start_byte: start,
                old_end_byte: old_end,
                new_end_byte: new_end,
                start_position: BasePoint::new(0, start),
                old_end_position: BasePoint::new(0, old_end),
                new_end_position: BasePoint::new(0, new_end),
            };
            let rope = Rope::from_str(&source);
            cx.update(|window, cx| {
                state.update(cx, |_, cx| {
                    adapter.update(Some(edit), &rope, false, window, cx);
                });
            });
        }

        // Advance past the debounce timer and let the background parse settle.
        cx.background_executor.advance_clock(PARSE_DEBOUNCE);
        cx.cx.run_until_parked();

        let final_rope = Rope::from_str(&source);
        let mut fresh = SyntaxHighlighter::new("rust");
        assert!(fresh.update(None, &final_rope, None));
        let theme = HighlightTheme::default_dark();
        let head_end = source.find('\n').unwrap() + 1;
        assert_eq!(
            adapter.styles(&(0..head_end), theme.as_ref()),
            fresh.styles(&(0..head_end), theme.as_ref()),
            "debounced background parse must highlight the edited macro identically to a fresh parse"
        );
    }
}
