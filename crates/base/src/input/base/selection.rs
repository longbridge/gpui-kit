use crate::input::InputModeKind;
use std::ops::Range;

use gpui::{Context, Window};
use ropey::Rope;
use sum_tree::Bias;

use super::{InputBaseState, RopeExt as _, cursor::CursorSelection};
use crate::text_boundary::word_range_from_chars;

/// Unique identifier for a cursor/selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub(super) struct CursorId(usize);

impl CursorId {
    pub(super) fn new(id: usize) -> Self {
        Self(id)
    }
}

/// Whether a double or triple click selected a word or a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SelectionUnitKind {
    Word,
    Line,
}

/// The word or line a double or triple click selected. A drag from the click
/// keeps it selected and extends the selection by whole units.
#[derive(Debug, Clone, Copy)]
pub(super) struct SelectionUnit {
    pub(super) range: CursorSelection,
    pub(super) kind: SelectionUnitKind,
    /// The [`InputBaseState::document_revision`] the range belongs to.
    document_revision: u64,
}

impl<M: InputModeKind> InputBaseState<M> {
    /// Select the word at the given offset on double-click.
    ///
    /// The offset is the UTF-8 offset.
    pub(super) fn select_word(&mut self, offset: usize, _: &mut Window, cx: &mut Context<Self>) {
        // A masked value renders as one unbroken run of mask characters, so it
        // has no word boundaries to select by. Take all of it instead, rather
        // than let the selection highlight reveal where the words are.
        let range = if self.masked {
            0..self.text.len()
        } else {
            let Some(range) = TextSelector::word_range(&self.text, offset) else {
                return;
            };
            range
        };

        self.undo_manager.break_transaction_coalescing();
        self.selections.remove_all_but_active();
        self.set_selection(range.start, range.end);
        self.selected_unit = Some(SelectionUnit {
            range: *self.active_selection(),
            kind: SelectionUnitKind::Word,
            document_revision: self.document_revision,
        });
        cx.notify()
    }

    /// Select the line at the given offset on triple-click.
    ///
    /// The offset is the UTF-8 offset.
    pub(super) fn select_line(&mut self, offset: usize, _: &mut Window, cx: &mut Context<Self>) {
        let range = TextSelector::line_range(&self.text, offset);
        self.undo_manager.break_transaction_coalescing();
        self.selections.remove_all_but_active();
        self.set_selection(range.start, range.end);
        self.selected_unit = Some(SelectionUnit {
            range: *self.active_selection(),
            kind: SelectionUnitKind::Line,
            document_revision: self.document_revision,
        });
        cx.notify()
    }

    /// The range of the clicked word or line, unless the text has changed since.
    pub(super) fn selected_unit_range(&self) -> Option<CursorSelection> {
        self.current_selected_unit().map(|selected| selected.range)
    }

    fn current_selected_unit(&self) -> Option<SelectionUnit> {
        self.selected_unit
            .filter(|selected| selected.document_revision == self.document_revision)
    }

    /// Moves `offset` past the unit a double or triple click selected out to
    /// the far edge of the word or line there, so a drag extends by whole units.
    pub(super) fn snap_to_selected_unit(&self, offset: usize) -> usize {
        let Some(selected) = self.current_selected_unit() else {
            return offset;
        };
        let forward = offset > selected.range.end;
        if !forward && offset >= selected.range.start {
            return offset;
        }
        match selected.kind {
            SelectionUnitKind::Word => {
                // Going forward, the pointer has passed the character before it.
                let at = if forward {
                    self.text.clip_offset(offset - 1, Bias::Left)
                } else {
                    offset
                };
                TextSelector::word_range(&self.text, at)
                    .map_or(offset, |word| if forward { word.end } else { word.start })
            }
            SelectionUnitKind::Line => {
                let line = TextSelector::line_range(&self.text, offset);
                if forward { line.end } else { line.start }
            }
        }
    }

    /// The rows each selection covers, in order. Selections that share a row
    /// make one block, so no line is edited twice.
    pub(super) fn selected_row_blocks(&self) -> Vec<Range<usize>> {
        let mut blocks: Vec<Range<usize>> = self
            .selections
            .iter()
            .map(|selection| {
                let start = self.text.offset_to_point(selection.start).row;
                let end = self.text.offset_to_point(selection.end);
                // A selection that ends at the start of a line does not cover it.
                if end.column == 0 && end.row > start {
                    start..end.row
                } else {
                    start..end.row + 1
                }
            })
            .collect();
        blocks.sort_by_key(|rows| rows.start);

        let mut merged: Vec<Range<usize>> = Vec::with_capacity(blocks.len());
        for rows in blocks {
            match merged.last_mut() {
                Some(last) if rows.start < last.end => last.end = last.end.max(rows.end),
                _ => merged.push(rows),
            }
        }
        merged
    }
}

struct TextSelector;
impl TextSelector {
    /// Select a line in the given text at the specified offset.
    ///
    /// The offset is the UTF-8 offset.
    ///
    /// Returns the start and end offsets of the selected line. A CRLF line
    /// ends before its `\r`, so the selection never splits the newline.
    pub(crate) fn line_range(text: &Rope, offset: usize) -> Range<usize> {
        let offset = text.clip_offset(offset, Bias::Left);
        let row = text.offset_to_point(offset).row;
        let start = text.line_start_offset(row);
        let mut end = text.line_end_offset(row);
        if end > start && text.char_at(end - 1) == Some('\r') && text.char_at(end) == Some('\n') {
            end -= 1;
        }

        start..end
    }

    /// Select a word in the given text at the specified offset.
    ///
    /// The offset is the UTF-8 offset.
    ///
    /// Returns the start and end offsets of the selected word.
    pub(crate) fn word_range(text: &Rope, offset: usize) -> Option<Range<usize>> {
        let mut offset = text.clip_offset(offset, Bias::Left);
        if offset == text.len() {
            // A click past the last character, as on a Latin word or number that
            // ends a right-to-left paragraph, selects the word ending there.
            let last = text
                .chars_at(offset)
                .reversed()
                .next()
                .filter(|c| !matches!(c, '\n' | '\r'))?;
            offset -= last.len_utf8();
        }
        let char = text.char_at(offset)?;

        let end = offset + char.len_utf8();
        let prev_chars = text.chars_at(offset).reversed().take(128);
        let next_chars = text.chars_at(end).take(128);
        Some(word_range_from_chars(offset, char, prev_chars, next_chars))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ropey::Rope;

    #[test]
    fn test_word_range() {
        use indoc::indoc;

        let rope = Rope::from(indoc! {
            r#"
            test text:
            abcde 中文🎉 test
            hello[()]
            test_connector ____
            Rope
            rök
            grande île
            "#
        });

        let tests = vec![
            (0, 0, Some("test")),
            (0, 4, Some(" ")),
            (1, 0, Some("abcde")),
            (1, 4, Some("abcde")),
            (1, 5, Some(" ")),
            (1, 6, Some("中")),
            (1, 9, Some("文")),
            (1, 13, Some("🎉")),
            (1, 20, Some("test")),
            (2, 5, Some("[")),
            (2, 6, Some("(")),
            (2, 7, Some(")")),
            (2, 8, Some("]")),
            (3, 5, Some("test_connector")),
            (3, 14, Some(" ")),
            (3, 16, Some("____")),
            (4, 0, Some("Rope")),
            (5, 0, Some("rök")),
            (6, 8, Some("île")),
        ];

        for (line, column, expected) in tests {
            let line_start_offset = rope.line_start_offset(line);
            let offset = line_start_offset + column;
            let range = TextSelector::word_range(&rope, offset);

            let actual = range.map(|r| rope.slice(r).to_string());
            let expect = expected.map(|s| s.to_string());
            assert_eq!(actual, expect, "line {}, column {}", line, column);
        }
    }

    #[test]
    fn test_word_range_rtl() {
        for &(text, clicked, expected) in crate::text_boundary::tests::RTL_WORD_CASES {
            let rope = Rope::from(text);
            let offset = clicked.map_or(text.len(), |clicked| text.find(clicked).unwrap());
            let actual = TextSelector::word_range(&rope, offset).map(|r| rope.slice(r).to_string());
            assert_eq!(actual.as_deref(), expected, "{text:?} at {offset}");
        }
    }

    #[test]
    fn test_line_range() {
        let rope = Rope::from("first line\nsecond line\nthird");
        let tests = vec![
            (0, 0, "first line"),
            (0, 5, "first line"),
            (1, 3, "second line"),
            (2, 1, "third"),
        ];

        for (line, column, expected) in tests {
            let line_start_offset = rope.line_start_offset(line);
            let offset = line_start_offset + column;
            let range = TextSelector::line_range(&rope, offset);

            let actual = rope.slice(range).to_string();
            assert_eq!(actual, expected, "line {}, column {}", line, column);
        }
    }

    #[test]
    fn test_line_range_leaves_the_crlf_out() {
        let rope = Rope::from("first\r\nsecond\r\nthird");
        assert_eq!(TextSelector::line_range(&rope, 2), 0..5);
        assert_eq!(TextSelector::line_range(&rope, 9), 7..13);
        assert_eq!(TextSelector::line_range(&rope, 16), 15..20);
        // A lone `\r` is not a line break, so it stays in the line.
        let rope = Rope::from("a\rb\nc\r");
        assert_eq!(TextSelector::line_range(&rope, 0), 0..3);
        assert_eq!(TextSelector::line_range(&rope, 5), 4..6);
    }
}
