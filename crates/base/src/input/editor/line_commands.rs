//! Commands that move, copy and delete whole lines.

use gpui::{Context, Window};
use ropey::Rope;
use std::ops::Range;
use sum_tree::Bias;

use super::{
    CopyLineDown, CopyLineUp, DeleteLine, EditorMode, FoldRange, InputBaseState, MoveLineDown,
    MoveLineUp, Point, RopeExt as _,
    cursor::CursorSelection,
    rope_ext::{next_grapheme_boundary, previous_grapheme_boundary},
};

/// Lines that a command puts in another place as one.
struct MovedRows {
    rows: Range<usize>,
    /// How many rows the lines and their selections go down, or up when negative.
    by: isize,
    /// The same for a copy of the lines, which their selections don't go to.
    copy_by: Option<isize>,
}

impl InputBaseState<EditorMode> {
    pub(super) fn on_action_move_line_up(
        &mut self,
        _: &MoveLineUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_lines(false, window, cx);
    }

    pub(super) fn on_action_move_line_down(
        &mut self,
        _: &MoveLineDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_lines(true, window, cx);
    }

    pub(super) fn on_action_copy_line_up(
        &mut self,
        _: &CopyLineUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.copy_lines(false, window, cx);
    }

    pub(super) fn on_action_copy_line_down(
        &mut self,
        _: &CopyLineDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.copy_lines(true, window, cx);
    }

    /// Swaps the selected lines with the line above or below them. Lines next
    /// to each other move as one, and stay where they are at the edge.
    fn move_lines(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editable() {
            cx.propagate();
            return;
        }

        let folds = self.display_map.folded_ranges();
        // A folded range moves as one, and so does one that the lines pass.
        let whole = |rows| extend_over_folds(rows, folds, |fold, rows| fold.end_line >= rows.start);
        let blocks = self.selected_row_blocks().into_iter().map(whole).collect();

        let mut edits = Vec::new();
        let mut moved = Vec::new();
        for rows in merge_touching(blocks) {
            let (upper, lower) = if down {
                if rows.end >= self.text.lines_len() {
                    continue;
                }
                let below = whole(rows.end..rows.end + 1);
                (rows, below)
            } else {
                let Some(above) = rows.start.checked_sub(1) else {
                    continue;
                };
                (whole(above..above + 1), rows)
            };

            // The passed lines are the ones to edit, so that everything
            // attached to the moved text goes with it.
            let line_break = line_break_after(&self.text, upper.end - 1);
            if down {
                let start = self.text.line_start_offset(upper.start);
                let below = rows_text(&self.text, &lower);
                edits.push((start..start, below + &line_break));
                let end = content_end(&self.text, upper.end - 1);
                edits.push((end..content_end(&self.text, lower.end - 1), String::new()));
            } else {
                let start = self.text.line_start_offset(upper.start);
                let above = rows_text(&self.text, &upper);
                edits.push((
                    start..self.text.line_start_offset(lower.start),
                    String::new(),
                ));
                let end = content_end(&self.text, lower.end - 1);
                edits.push((end..end, line_break + &above));
            }
            let (upper_by, lower_by) = (lower.len() as isize, -(upper.len() as isize));
            moved.push(MovedRows {
                rows: upper,
                by: upper_by,
                copy_by: None,
            });
            moved.push(MovedRows {
                rows: lower,
                by: lower_by,
                copy_by: None,
            });
        }
        self.edit_lines(edits, &moved, window, cx);
    }

    /// Repeats the selected lines below themselves, and selects the copy on the
    /// side the command names.
    fn copy_lines(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editable() {
            cx.propagate();
            return;
        }

        let folds = self.display_map.folded_ranges();
        let mut edits = Vec::new();
        let mut moved = Vec::new();
        let mut copied = 0;
        let blocks = self.selected_row_blocks().into_iter().map(|rows| {
            // The last line of a folded range is still visible on its own.
            extend_over_folds(rows, folds, |fold, rows| fold.end_line > rows.start)
        });
        for rows in merge_overlapping(blocks.collect()) {
            let end = content_end(&self.text, rows.end - 1);
            let line_break = line_break_after(&self.text, rows.end - 1);
            edits.push((end..end, line_break + &rows_text(&self.text, &rows)));

            let (upper, lower) = (copied as isize, (copied + rows.len()) as isize);
            let (by, copy_by) = if down { (lower, upper) } else { (upper, lower) };
            copied += rows.len();
            moved.push(MovedRows {
                rows,
                by,
                copy_by: Some(copy_by),
            });
        }
        self.edit_lines(edits, &moved, window, cx);
    }

    /// Applies `edits` in one undo step, and puts the selections and the folds
    /// where their lines went.
    fn edit_lines(
        &mut self,
        edits: Vec<(Range<usize>, String)>,
        moved: &[MovedRows],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if edits.is_empty() {
            return;
        }
        let moved_by = |row: usize| {
            moved
                .iter()
                .find(|moved| moved.rows.contains(&row))
                .map_or(0, |moved| moved.by)
        };

        let before: Vec<CursorSelection> = self.selections.iter().copied().collect();
        // The end of a selection goes with its start, also when it is at the
        // start of the line after the selected ones.
        let points: Vec<(Point, Point)> = before
            .iter()
            .map(|selection| {
                let start = self.text.offset_to_point(selection.start);
                let end = self.text.offset_to_point(selection.end);
                let by = moved_by(start.row);
                let place = |point: Point| Point {
                    row: point.row.saturating_add_signed(by),
                    ..point
                };
                (place(start), place(end))
            })
            .collect();
        let folded: Vec<usize> = self
            .display_map
            .folded_ranges()
            .iter()
            .flat_map(|fold| {
                let moved = moved
                    .iter()
                    .find(|moved| moved.rows.contains(&fold.start_line));
                moved
                    .into_iter()
                    .flat_map(|moved| [Some(moved.by), moved.copy_by])
                    .flatten()
                    .map(|by| fold.start_line.saturating_add_signed(by))
            })
            .collect();

        self.undo_manager.begin_transaction();
        self.replace_text_in_ranges(&edits, window, cx);
        let after: Vec<CursorSelection> = before
            .iter()
            .zip(points)
            .map(|(selection, (start, end))| CursorSelection {
                start: self.text.point_to_offset(start),
                end: self.text.point_to_offset(end),
                column_anchor: None,
                ..*selection
            })
            .collect();
        self.selections.replace_all(after.clone());
        self.undo_manager.record_selections(before, after);
        self.undo_manager.commit_transaction();
        // The edits open the folds they touch.
        if !folded.is_empty() {
            self.display_map.set_initial_folded_lines(folded);
        }

        self.scroll_to(self.cursor(), None, cx);
        cx.notify();
    }

    /// Deletes the selected lines with their line breaks. The caret stays in
    /// its column, in the line that takes their place.
    pub(super) fn on_action_delete_line(
        &mut self,
        _: &DeleteLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editable() {
            cx.propagate();
            return;
        }

        let folds = self.display_map.folded_ranges();
        let blocks = self.selected_row_blocks().into_iter().map(|rows| {
            // The last line of a folded range is still visible on its own.
            extend_over_folds(rows, folds, |fold, rows| fold.end_line > rows.start)
        });
        let blocks = merge_touching(blocks.collect());
        let edits: Vec<(Range<usize>, String)> = blocks
            .iter()
            .map(|rows| {
                let start = self.text.line_start_offset(rows.start);
                let range = if rows.end < self.text.lines_len() {
                    start..self.text.line_start_offset(rows.end)
                } else if let Some(above) = rows.start.checked_sub(1) {
                    // The last line has no line break of its own.
                    content_end(&self.text, above)..self.text.len()
                } else {
                    start..self.text.len()
                };
                (range, String::new())
            })
            .filter(|(range, _)| !range.is_empty())
            .collect();
        if edits.is_empty() {
            return;
        }

        let before: Vec<CursorSelection> = self.selections.iter().copied().collect();
        let carets: Vec<Point> = before
            .iter()
            .map(|selection| {
                let first = self.text.offset_to_point(selection.start).row;
                let deleted_above = blocks
                    .iter()
                    .take_while(|rows| rows.end <= first)
                    .map(|rows| rows.len())
                    .sum::<usize>();
                let row = blocks
                    .iter()
                    .find(|rows| rows.contains(&first))
                    .map_or(first, |rows| rows.start);
                let caret = self.text.offset_to_point(selection.cursor_offset());
                Point::new(row - deleted_above, caret.column)
            })
            .collect();

        self.undo_manager.begin_transaction();
        self.replace_text_in_ranges(&edits, window, cx);
        let after = before
            .iter()
            .zip(carets)
            .map(|(selection, caret)| {
                let mut selection = *selection;
                selection.place_at(clip_point(&self.text, caret), None);
                selection
            })
            .collect();
        self.selections.replace_all(after);
        // Lines next to each other leave their carets in one place.
        self.selections.merge_overlapping();
        let after = self.selections.iter().copied().collect();
        self.undo_manager.record_selections(before, after);
        self.undo_manager.commit_transaction();

        self.scroll_to(self.cursor(), None, cx);
        cx.notify();
    }
}

/// `rows`, extended to the whole of each fold that starts above their end and
/// that `touches` accepts.
fn extend_over_folds(
    mut rows: Range<usize>,
    folds: &[FoldRange],
    touches: impl Fn(&FoldRange, &Range<usize>) -> bool,
) -> Range<usize> {
    loop {
        let extended = folds
            .iter()
            .filter(|fold| fold.start_line < rows.end && touches(fold, &rows))
            .fold(rows.clone(), |rows, fold| {
                rows.start.min(fold.start_line)..rows.end.max(fold.end_line + 1)
            });
        if extended == rows {
            return rows;
        }
        rows = extended;
    }
}

fn merge_touching(blocks: Vec<Range<usize>>) -> Vec<Range<usize>> {
    merge_blocks(blocks, |last, rows| rows.start <= last.end)
}

fn merge_overlapping(blocks: Vec<Range<usize>>) -> Vec<Range<usize>> {
    merge_blocks(blocks, |last, rows| rows.start < last.end)
}

fn merge_blocks(
    blocks: Vec<Range<usize>>,
    merges: impl Fn(&Range<usize>, &Range<usize>) -> bool,
) -> Vec<Range<usize>> {
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(blocks.len());
    for rows in blocks {
        match merged.last_mut() {
            Some(last) if merges(last, &rows) => {
                last.start = last.start.min(rows.start);
                last.end = last.end.max(rows.end);
            }
            _ => merged.push(rows),
        }
    }
    merged
}

/// Where the text of `row` ends, before its line break.
fn content_end(text: &Rope, row: usize) -> usize {
    let end = text.line_end_offset(row);
    let is_crlf = end > text.line_start_offset(row)
        && text.char_at(end - 1) == Some('\r')
        && text.char_at(end) == Some('\n');
    end - usize::from(is_crlf)
}

fn rows_text(text: &Rope, rows: &Range<usize>) -> String {
    text.slice(text.line_start_offset(rows.start)..content_end(text, rows.end - 1))
        .to_string()
}

/// The line break after `row`. The last line has none, and takes the one above.
fn line_break_after(text: &Rope, row: usize) -> String {
    let row = if row + 1 < text.lines_len() {
        row
    } else if let Some(above) = row.checked_sub(1) {
        above
    } else {
        return "\n".to_string();
    };
    text.slice(content_end(text, row)..text.line_start_offset(row + 1))
        .to_string()
}

/// The offset of `point`, moved into the text and out of any character.
fn clip_point(text: &Rope, point: Point) -> usize {
    let row = point.row.min(text.lines_len() - 1);
    let offset = (text.line_start_offset(row) + point.column).min(content_end(text, row));
    let offset = text.clip_offset(offset, Bias::Left);
    let previous = previous_grapheme_boundary(text, offset);
    if next_grapheme_boundary(text, previous) == offset {
        offset
    } else {
        previous
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{EditorState, Redo, Undo};
    use gpui::{Entity, TestAppContext, VisualTestContext};

    /// Reads `marked`, where `|` is a caret and `«»` a selection.
    fn unmark(marked: &str) -> (String, Vec<Range<usize>>) {
        let mut text = String::new();
        let mut selections = vec![];
        let mut start = 0;
        for ch in marked.chars() {
            match ch {
                '|' => selections.push(text.len()..text.len()),
                '«' => start = text.len(),
                '»' => selections.push(start..text.len()),
                _ => text.push(ch),
            }
        }
        (text, selections)
    }

    /// Writes the text and selections of `editor` as [`unmark`] reads them.
    fn mark(editor: &EditorState) -> String {
        let mut text = editor.text.to_string();
        let mut selections: Vec<_> = editor.selections.iter().collect();
        selections.sort_by_key(|selection| std::cmp::Reverse(selection.start));
        for selection in selections {
            if selection.is_empty() {
                text.insert(selection.start, '|');
            } else {
                text.insert(selection.end, '»');
                text.insert(selection.start, '«');
            }
        }
        text
    }

    #[derive(Debug, Clone, Copy)]
    enum Command {
        MoveUp,
        MoveDown,
        CopyUp,
        CopyDown,
        Delete,
    }
    use Command::*;

    impl Command {
        fn run(self, editor: &mut EditorState, window: &mut Window, cx: &mut Context<EditorState>) {
            match self {
                MoveUp => editor.on_action_move_line_up(&MoveLineUp, window, cx),
                MoveDown => editor.on_action_move_line_down(&MoveLineDown, window, cx),
                CopyUp => editor.on_action_copy_line_up(&CopyLineUp, window, cx),
                CopyDown => editor.on_action_copy_line_down(&CopyLineDown, window, cx),
                Delete => editor.on_action_delete_line(&DeleteLine, window, cx),
            }
        }
    }

    fn editor(cx: &mut TestAppContext) -> (Entity<EditorState>, &mut VisualTestContext) {
        cx.update(crate::init);
        cx.add_window_view(|window, cx| EditorState::new(window, cx).folding(true))
    }

    /// Sets the text and the selections of the editor from `marked`.
    fn set(
        editor: &mut EditorState,
        marked: &str,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let (text, selections) = unmark(marked);
        editor.set_value(text, window, cx);
        let selections = selections
            .into_iter()
            .map(|range| {
                let id = editor.selections.generate_id();
                CursorSelection::new(id, range.start, range.end)
            })
            .collect();
        editor.selections.replace_all(selections);
    }

    /// Runs `command` on `before`, undoes it, and does it again.
    #[track_caller]
    fn check(
        editor: &Entity<EditorState>,
        cx: &mut VisualTestContext,
        command: Command,
        before: &str,
        after: &str,
    ) {
        editor.update_in(cx, |editor, window, cx| {
            set(editor, before, window, cx);
            command.run(editor, window, cx);
            assert_eq!(mark(editor), after, "{command:?} on {before:?}");
            if after != before {
                editor.undo(&Undo, window, cx);
                assert_eq!(mark(editor), before, "undone");
                editor.redo(&Redo, window, cx);
                assert_eq!(mark(editor), after, "redone");
            }
        });
    }

    #[gpui::test]
    fn moves_lines(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        let mut check = |command, before, after| check(&editor, cx, command, before, after);

        check(MoveUp, "a\nb\nc|d\ne", "a\nc|d\nb\ne");
        check(MoveDown, "a|b\nc\nd", "c\na|b\nd");
        // At the edges there is nowhere to go.
        check(MoveUp, "a|\nb", "a|\nb");
        check(MoveDown, "a\nb|", "a\nb|");
        // The last line has no line break, and gets one when it moves up.
        check(MoveUp, "a\nb|", "b|\na");
        check(MoveDown, "|a\nb", "b\n|a");
        check(MoveDown, "a|\n", "\na|");
        check(MoveUp, "a\r\nb|\r\nc", "b|\r\na\r\nc");
        check(MoveDown, "a|\r\nb", "b\r\na|");
        // The lines of a selection move together.
        check(MoveUp, "a\nb«b\nc»c\nd", "b«b\nc»c\na\nd");
        check(MoveDown, "b«b\nc»c\nd\ne", "d\nb«b\nc»c\ne");
        // A selection that ends at the start of a line does not cover it.
        check(MoveUp, "a\n«b\n»c", "«b\n»a\nc");
        check(MoveDown, "«a\n»b\nc", "b\n«a\n»c");
        check(MoveDown, "«a\n»b", "b\n«a»");
    }

    #[gpui::test]
    fn moves_the_lines_of_every_cursor(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        let mut check = |command, before, after| check(&editor, cx, command, before, after);

        check(MoveUp, "a\nb|\nc\nd|\ne", "b|\na\nd|\nc\ne");
        check(MoveDown, "a|\nb\nc|\nd", "b\na|\nd\nc|");
        // Lines next to each other keep their order.
        check(MoveUp, "a\nb|\nc|", "b|\nc|\na");
        check(MoveDown, "a|\n|b|\nc", "c\na|\n|b|");
        // The first lines stay, and the others catch up with them.
        check(MoveUp, "a|\nb\nc|\nd", "a|\nc|\nb\nd");
        check(MoveUp, "a|\nc|\nb", "a|\nc|\nb");
        check(MoveDown, "a|\nb\nc|", "b\na|\nc|");
    }

    #[gpui::test]
    fn copies_lines(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        let mut check = |command, before, after| check(&editor, cx, command, before, after);

        check(CopyDown, "a|b\nc", "ab\na|b\nc");
        check(CopyUp, "a|b\nc", "a|b\nab\nc");
        check(CopyDown, "a|", "a\na|");
        check(CopyUp, "|", "|\n");
        check(CopyDown, "a\r\nb|", "a\r\nb\r\nb|");
        check(CopyDown, "a|\r\nb", "a\r\na|\r\nb");
        check(CopyDown, "a«b\nc»d", "ab\ncd\na«b\nc»d");
        check(CopyUp, "a«b\nc»d", "a«b\nc»d\nab\ncd");
        check(CopyDown, "«a\n»b", "a\n«a\n»b");
        check(CopyUp, "«a\n»b", "«a\n»a\nb");
        // Several cursors copy their own lines, one line only once.
        check(CopyDown, "a|\nb|\nc", "a\na|\nb\nb|\nc");
        check(CopyUp, "a|\nb\nc|", "a|\na\nb\nc|\nc");
        check(CopyDown, "|a|\nb", "a\n|a|\nb");
    }

    #[gpui::test]
    fn deletes_lines(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        let mut check = |command, before, after| check(&editor, cx, command, before, after);

        check(Delete, "ab\nc|d\nef", "ab\ne|f");
        check(Delete, "a\nb|", "a|");
        check(Delete, "a\r\nb|", "a|");
        check(Delete, "a\r\nb|\r\nc", "a\r\nc|");
        check(Delete, "a|", "|");
        check(Delete, "a\n|", "|a");
        check(Delete, "|", "|");
        // The caret keeps its column as far as the line goes.
        check(Delete, "abcd|\nef\n", "ef|\n");
        check(Delete, "abcd|\nef\r\n", "ef|\r\n");
        check(Delete, "ab|\n语", "|语");
        check(Delete, "ab|\ne\u{301}", "|e\u{301}");
        check(Delete, "a\nb«b\nc»c\nd", "a\nd|");
        check(Delete, "a«a\n»b", "|b");
        check(Delete, "a|\nb\nc|\nd|\ne", "b|\ne|");
        check(Delete, "a|\nb|\n", "|");
        check(Delete, "a\nb|\nc|", "a|");
    }

    #[gpui::test]
    fn a_fold_goes_as_one(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        let mut check = |command: Command, before: &str, after: &str, folds: &[usize]| {
            editor.update_in(cx, |editor, window, cx| {
                set(editor, before, window, cx);
                let fold = before
                    .lines()
                    .position(|line| line.contains('{'))
                    .map(|row| FoldRange::new(row, row + 3))
                    .unwrap();
                editor.apply_highlighter_fold_candidates(vec![fold], cx);
                editor.display_map.set_folded(fold.start_line, true);
                command.run(editor, window, cx);
                assert_eq!(mark(editor), after, "{command:?} on {before:?}");

                // The highlighter reports the ranges in the new text.
                let candidates = after
                    .lines()
                    .enumerate()
                    .filter(|(_, line)| line.contains('{'))
                    .map(|(row, _)| FoldRange::new(row, row + 3))
                    .collect();
                editor.apply_highlighter_fold_candidates(candidates, cx);
                let folded: Vec<_> = editor
                    .display_map
                    .folded_ranges()
                    .iter()
                    .map(|fold| fold.start_line)
                    .collect();
                assert_eq!(folded, folds, "{command:?} on {before:?}");
            });
        };

        check(MoveDown, "{|\n1\n2\n}\na", "a\n{|\n1\n2\n}", &[1]);
        check(MoveUp, "a\n{|\n1\n2\n}", "{|\n1\n2\n}\na", &[0]);
        check(MoveUp, "a\n{\n1\n2\n}|", "{\n1\n2\n}|\na", &[0]);
        // A line passes the whole fold.
        check(MoveDown, "a|\n{\n1\n2\n}", "{\n1\n2\n}\na|", &[0]);
        check(MoveUp, "{\n1\n2\n}\na|", "a|\n{\n1\n2\n}", &[1]);
        check(
            CopyDown,
            "{|\n1\n2\n}\na",
            "{\n1\n2\n}\n{|\n1\n2\n}\na",
            &[0, 4],
        );
        check(Delete, "a\n{|\n1\n2\n}\nb", "a\nb|", &[]);
        // Only the last line of the fold is selected, and it is visible.
        check(Delete, "a\n{\n1\n2\n}|\nb", "a\n{\n1\n2\nb|", &[]);
    }

    #[gpui::test]
    fn a_readonly_editor_keeps_its_lines(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        editor.update_in(cx, |editor, window, cx| {
            for command in [MoveUp, MoveDown, CopyUp, CopyDown, Delete] {
                editor.set_readonly(false, cx);
                set(editor, "a\nb|\nc", window, cx);
                editor.set_readonly(true, cx);
                command.run(editor, window, cx);
                assert_eq!(mark(editor), "a\nb|\nc", "{command:?}");
            }
        });
    }
}
