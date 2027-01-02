//! Selecting the other places where the selected text occurs.

use gpui::{Context, Window};
use std::{iter, ops::Range};

use super::{
    EditorMode, InputBaseState, RopeExt as _, SelectAllOccurrences, SelectNextOccurrence,
    cursor::CursorSelection, search::has_whole_word_boundaries, state::ScrollPadding,
};

impl InputBaseState<EditorMode> {
    /// Selects the word at each caret, or else adds the next match of the
    /// selected text, starting over at the top of the text.
    pub(super) fn on_action_select_next_occurrence(
        &mut self,
        _: &SelectNextOccurrence,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.select_words_at_carets(cx) {
            return;
        }
        let matches = self.other_occurrences();
        // The selection added last is where the search goes on.
        let last_end = self
            .selections
            .iter()
            .last()
            .map_or(0, |selection| selection.end);
        let next = matches
            .iter()
            .find(|range| range.start >= last_end)
            .or(matches.first())
            .cloned();
        if let Some(added) = self.add_occurrences(next, cx) {
            self.scroll_to_with_padding(added, None, ScrollPadding::SurroundingLines, cx);
        }
    }

    /// Selects every match of the selected text, or of the word at the caret.
    pub(super) fn on_action_select_all_occurrences(
        &mut self,
        _: &SelectAllOccurrences,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_words_at_carets(cx);
        let matches = self.other_occurrences();
        if self.add_occurrences(matches, cx).is_some() {
            // The view stays where the user is, also when a fold above opened.
            self.scroll_to(self.cursor(), None, cx);
        }
    }

    /// Turns each caret in a word into a selection of the word. Returns whether
    /// there was any.
    fn select_words_at_carets(&mut self, cx: &mut Context<Self>) -> bool {
        // Shift-click can leave the active selection over the others.
        self.selections.merge_overlapping();
        let mut found = false;
        let selections = self
            .selections
            .iter()
            .map(|selection| {
                let mut selection = *selection;
                if selection.is_empty()
                    && let Some(word) = self.word_range_at_caret(selection.start)
                {
                    selection.start = word.start;
                    selection.end = word.end;
                    selection.column_anchor = None;
                    found = true;
                }
                selection
            })
            .collect();
        if !found {
            return false;
        }

        self.begin_occurrence_selection(cx);
        self.selections.replace_all(selections);
        self.selections.merge_overlapping();
        self.extras.selected_words = self.selected_ranges_sorted();
        self.scroll_to(self.cursor(), None, cx);
        cx.notify();
        true
    }

    /// The word around `offset`, or the one that ends there.
    fn word_range_at_caret(&self, offset: usize) -> Option<Range<usize>> {
        self.text.word_range(offset).or_else(|| {
            let before = self.previous_boundary(offset);
            self.text
                .word_range(before)
                .filter(|word| word.end == offset)
        })
    }

    /// The matches of the selected text outside the selections, in order. None
    /// when the selections hold different texts.
    ///
    /// The search starts over after each selection, so one right after it is
    /// found where the text repeats itself, as in `aaa`. Selections that started
    /// as the words at the carets match whole words.
    fn other_occurrences(&self) -> Vec<Range<usize>> {
        let selected = self.selected_ranges_sorted();
        let query = self.text.slice(selected[0].clone()).to_string();
        let is_same = |range: &Range<usize>| self.text.slice(range.clone()) == query.as_str();
        if query.is_empty() || !selected.iter().all(is_same) {
            return Vec::new();
        }

        let whole_words = selected == self.extras.selected_words;
        let text = self.text.to_string();
        let starts = iter::once(0).chain(selected.iter().map(|range| range.end));
        let ends = selected.iter().map(|range| range.start);
        starts
            .zip(ends.chain(iter::once(text.len())))
            .flat_map(|(start, end)| {
                text[start..end]
                    .match_indices(query.as_str())
                    .map(move |(ix, found)| start + ix..start + ix + found.len())
            })
            .filter(|range| !whole_words || has_whole_word_boundaries(&text, range))
            .collect()
    }

    /// Adds `ranges` as selections with the caret on the side of the first one,
    /// and returns the caret of the last one.
    fn add_occurrences(
        &mut self,
        ranges: impl IntoIterator<Item = Range<usize>>,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let are_words = self.selected_ranges_sorted() == self.extras.selected_words;
        let reversed = self.active_selection().reversed;
        let mut added = None;
        for range in ranges {
            // A folded match would be edited unseen.
            self.unfold_at(self.text.offset_to_position(range.start), cx);
            let id = self.selections.generate_id();
            let selection = CursorSelection {
                reversed,
                ..CursorSelection::new(id, range.start, range.end)
            };
            added = Some(selection.cursor_offset());
            self.selections.add(selection);
        }
        added?;

        self.begin_occurrence_selection(cx);
        if are_words {
            self.extras.selected_words = self.selected_ranges_sorted();
        }
        cx.notify();
        added
    }

    fn begin_occurrence_selection(&mut self, cx: &mut Context<Self>) {
        self.undo_manager.break_transaction_coalescing();
        self.selected_unit = None;
        self.pause_blink_cursor(cx);
        <EditorMode as super::InputModeKind>::hide_context_menu(self, cx);
        <EditorMode as super::InputModeKind>::clear_inline_completion(self, cx);
    }

    fn selected_ranges_sorted(&self) -> Vec<Range<usize>> {
        let mut ranges: Vec<Range<usize>> = self
            .selections
            .iter()
            .map(|selection| (*selection).into())
            .collect();
        ranges.sort_by_key(|range| range.start);
        ranges
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Backspace, EditorState, Paste, Redo, Undo};
    use gpui::{ClipboardItem, Entity, EntityInputHandler as _, TestAppContext, VisualTestContext};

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

    fn editor(cx: &mut TestAppContext) -> (Entity<EditorState>, &mut VisualTestContext) {
        cx.update(crate::init);
        cx.add_window_view(|window, cx| EditorState::new(window, cx).folding(true))
    }

    /// Selects as in the first of `steps`, and compares with the others after
    /// each `run`.
    #[track_caller]
    fn check(
        editor: &Entity<EditorState>,
        cx: &mut VisualTestContext,
        run: impl Fn(&mut EditorState, &mut Window, &mut Context<EditorState>),
        steps: &[&str],
    ) {
        editor.update_in(cx, |editor, window, cx| {
            let (text, selections) = unmark(steps[0]);
            editor.set_value(text, window, cx);
            let selections = selections
                .into_iter()
                .map(|range| {
                    let id = editor.selections.generate_id();
                    CursorSelection::new(id, range.start, range.end)
                })
                .collect();
            editor.selections.replace_all(selections);
            let active = editor.cursor();
            for step in &steps[1..] {
                run(editor, window, cx);
                assert_eq!(mark(editor), *step, "from {:?}", steps[0]);
            }
            assert!(editor.selected_range().contains(&active) || editor.cursor() == active);
        });
    }

    fn next(editor: &mut EditorState, window: &mut Window, cx: &mut Context<EditorState>) {
        editor.on_action_select_next_occurrence(&SelectNextOccurrence, window, cx);
    }

    fn all(editor: &mut EditorState, window: &mut Window, cx: &mut Context<EditorState>) {
        editor.on_action_select_all_occurrences(&SelectAllOccurrences, window, cx);
    }

    #[gpui::test]
    fn next_goes_from_the_word_at_the_caret_to_its_matches(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        let mut check = |steps: &[&str]| check(&editor, cx, next, steps);

        // Only whole words, down to the end and then from the top.
        check(&[
            "id ids\ni|d (id) grid Id",
            "id ids\n«id» (id) grid Id",
            "id ids\n«id» («id») grid Id",
            "«id» ids\n«id» («id») grid Id",
            "«id» ids\n«id» («id») grid Id",
        ]);
        // A selection matches anywhere, in the same case.
        check(&[
            "«id» ids Id grid",
            "«id» «id»s Id grid",
            "«id» «id»s Id gr«id»",
            "«id» «id»s Id gr«id»",
        ]);
        check(&["«ab»abab", "«ab»«ab»ab", "«ab»«ab»«ab»"]);
        check(&["a«a\nb»\na\nb", "a«a\nb»\n«a\nb»"]);
        // The search goes on from the end of the selection.
        check(&["aaa«aa»aa", "aaa«aa»«aa»", "«aa»a«aa»«aa»", "«aa»a«aa»«aa»"]);
        check(&["é_1| é_1 é", "«é_1» é_1 é", "«é_1» «é_1» é"]);
        // The caret can be at either end of the word.
        check(&["a |b", "a «b»"]);
        check(&["a b|", "a «b»"]);
        check(&["a| ", "«a» "]);
        // Nothing to select.
        check(&["a | b", "a | b"]);
        check(&["|", "|"]);
    }

    #[gpui::test]
    fn next_works_on_all_selections(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        let mut check = |steps: &[&str]| check(&editor, cx, next, steps);

        check(&["a| b| a", "«a» «b» a", "«a» «b» a"]);
        check(&["a| a| a", "«a» «a» a", "«a» «a» «a»"]);
        check(&["«a» |a a", "«a» «a» a", "«a» «a» «a»"]);
        check(&["w|or|d word", "«word» word", "«word» «word»"]);
    }

    /// Shift-click moves the end of one selection and leaves the others, which
    /// it can come to lie over.
    #[gpui::test]
    fn selections_that_overlap_are_merged_before_the_search(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        editor.update_in(cx, |editor, window, cx| {
            for command in [next, all] {
                let mut check = |shift_click, after| {
                    editor.set_value("abababab", window, cx);
                    editor.set_selected_range(4..6, cx);
                    all(editor, window, cx);
                    assert_eq!(mark(editor), "«ab»«ab»«ab»«ab»");
                    editor.select_to(shift_click, cx);
                    command(editor, window, cx);
                    assert_eq!(mark(editor), after, "shift-click at {shift_click}");
                };

                // On the match before it, which is there twice then.
                check(2, "«ab»«ab»«ab»«ab»");
                // The selections are over each other, or hold other texts.
                check(0, "«abab»ab«ab»");
                check(8, "«ab»«ab»«abab»");
                check(5, "«ab»«ab»«a»b«ab»");
            }
        });
    }

    #[gpui::test]
    fn all_selects_every_match(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        let mut check = |steps: &[&str]| check(&editor, cx, all, steps);

        check(&["id ids\ni|d (id)", "«id» ids\n«id» («id»)"]);
        check(&["ca|fe cafe\u{301} cafe", "«cafe» cafe\u{301} «cafe»"]);
        check(&["«id» ids grid", "«id» «id»s gr«id»"]);
        check(&["«a» «b» a", "«a» «b» a"]);
        // Matches never overlap a selection.
        check(&["a«aa»aa", "a«aa»«aa»"]);
        check(&["a«aa»a", "a«aa»a"]);
        check(&["| a", "| a"]);
    }

    #[gpui::test]
    fn whole_words_only_while_the_selections_are_the_words(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.set_value("id id ids", window, cx);
            next(editor, window, cx);
            assert_eq!(mark(editor), "«id» id ids");
            // The same text, selected by hand after something else.
            editor.set_selected_range(3..5, cx);
            all(editor, window, cx);
            assert_eq!(mark(editor), "«id» «id» «id»s");

            // Also when it is the word that was selected last.
            editor.set_selected_range(1..1, cx);
            next(editor, window, cx);
            assert_eq!(mark(editor), "«id» id ids");
            editor.set_selected_range(0..2, cx);
            all(editor, window, cx);
            assert_eq!(mark(editor), "«id» «id» «id»s");
        });
    }

    #[gpui::test]
    fn an_edit_reaches_each_of_the_matches_that_touch(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        editor.update_in(cx, |editor, window, cx| {
            let mut check =
                |edit: &dyn Fn(&mut EditorState, &mut Window, &mut Context<EditorState>),
                 after: &str| {
                    editor.set_value("ababab", window, cx);
                    editor.set_selected_range(0..2, cx);
                    all(editor, window, cx);
                    assert_eq!(mark(editor), "«ab»«ab»«ab»");
                    edit(editor, window, cx);
                    assert_eq!(mark(editor), after);
                    editor.undo(&Undo, window, cx);
                    assert_eq!(mark(editor), "«ab»«ab»«ab»", "undone");
                    editor.redo(&Redo, window, cx);
                    assert_eq!(mark(editor), after, "redone");
                };

            check(
                &|editor, window, cx| editor.replace_text_in_range(None, "x", window, cx),
                "x|x|x|",
            );
            check(
                &|editor, window, cx| editor.backspace(&Backspace, window, cx),
                "|",
            );
            check(
                &|editor, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string("1\n2\n3".into()));
                    editor.paste(&Paste, window, cx);
                },
                "1|2|3|",
            );
        });
    }

    #[gpui::test]
    fn added_selections_face_the_same_way(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.set_value("ab ab", window, cx);
            editor.set_selected_range_with_direction(0..2, true, cx);
            next(editor, window, cx);
            let carets: Vec<_> = editor
                .selections
                .iter()
                .map(CursorSelection::cursor_offset)
                .collect();
            assert_eq!(carets, [0, 3]);
        });
    }

    #[gpui::test]
    fn a_match_in_a_fold_opens_it(cx: &mut TestAppContext) {
        use crate::input::FoldRange;

        let (editor, cx) = editor(cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.set_value("x\n{\nx\n}\n{\ny\n}", window, cx);
            let folds = vec![FoldRange::new(1, 3), FoldRange::new(4, 6)];
            editor.apply_highlighter_fold_candidates(folds, cx);
            editor.display_map.set_folded(1, true);
            editor.display_map.set_folded(4, true);
            all(editor, window, cx);
            assert_eq!(mark(editor), "«x»\n{\n«x»\n}\n{\ny\n}");
            assert!(!editor.display_map.is_folded_at(1));
            assert!(editor.display_map.is_folded_at(4));
        });
    }

    #[gpui::test]
    fn all_matches_leave_the_view_where_it_is(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx);
        let text = format!("ab{}ab", "\n".repeat(500));
        editor.update_in(cx, |editor, window, cx| editor.set_value(text, window, cx));

        for scrolls in [false, true] {
            editor.update_in(cx, |editor, window, cx| {
                editor.set_selected_range_with_direction(0..2, false, cx);
                if scrolls {
                    next(editor, window, cx);
                } else {
                    all(editor, window, cx);
                }
                assert_eq!(editor.selections.iter().count(), 2);
            });
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.scroll_handle.offset().y < gpui::px(0.), scrolls);
            });
        }
    }
}
