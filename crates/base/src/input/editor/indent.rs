use crate::input::{EditorLineNumberRenderer, InputModeKind};
use crate::input::{
    Indent, IndentInline, InputBaseState, Outdent, OutdentInline, RopeExt, cursor::CursorSelection,
    element::TextElement, layout::LastLayout, mode::LayoutMode,
};
use gpui::{
    Bounds, Context, Hsla, Path, PathBuilder, Pixels, SharedString, TextRun, TextStyle, Window,
    point, px,
};
use ropey::RopeSlice;

use crate::input::indent_guides::{CONTEXT_SCAN_LINES, row_guides};
use crate::input::undo_manager::EditIntent;

#[derive(Debug, Copy, Clone)]
pub struct TabSize {
    /// Default is 2
    pub tab_size: usize,
    /// Set true to use `\t` as tab indent, default is false
    pub hard_tabs: bool,
}

impl Default for TabSize {
    fn default() -> Self {
        Self {
            tab_size: 2,
            hard_tabs: false,
        }
    }
}

impl TabSize {
    pub(super) fn to_string(&self) -> SharedString {
        if self.hard_tabs {
            "\t".into()
        } else {
            " ".repeat(self.tab_size).into()
        }
    }

    /// The length in bytes of the indent one outdent removes from a line
    /// starting with `line`: a leading tab, or up to `tab_size` leading spaces.
    pub(super) fn outdent_len(&self, mut line: impl Iterator<Item = char>) -> usize {
        match line.next() {
            Some('\t') => 1,
            Some(' ') => {
                1 + line
                    .take(self.tab_size.saturating_sub(1))
                    .take_while(|ch| *ch == ' ')
                    .count()
            }
            _ => 0,
        }
    }

    /// Count the indent size of the line in spaces.
    pub fn indent_count(&self, line: &RopeSlice) -> usize {
        let mut count = 0;
        for ch in line.chars() {
            match ch {
                '\t' => {
                    if self.tab_size > 0 {
                        count += self.tab_size - count % self.tab_size;
                    }
                }
                ' ' => count += 1,
                _ => break,
            }
        }
        count
    }
}

impl LayoutMode {
    /// Whether this layout indents blocks.
    ///
    /// Callers gate this on the input being multi-line: indenting a one-line
    /// text field has nothing to indent.
    #[inline]
    pub(super) fn is_indentable(&self) -> bool {
        matches!(
            self,
            LayoutMode::PlainText { .. } | LayoutMode::CodeEditor { .. }
        )
    }

    #[inline]
    pub(super) fn has_indent_guides(&self) -> bool {
        match self {
            LayoutMode::CodeEditor { indent_guides, .. } => *indent_guides,
            _ => false,
        }
    }

    #[inline]
    pub(super) fn tab_size(&self) -> TabSize {
        match self {
            LayoutMode::PlainText { tab, .. } => *tab,
            LayoutMode::CodeEditor { tab, .. } => *tab,
            _ => TabSize::default(),
        }
    }
}

impl<M: InputModeKind, R: EditorLineNumberRenderer> TextElement<M, R> {
    /// Measure the indent width in pixels for given column count.
    fn measure_indent_width(&self, style: &TextStyle, column: usize, window: &Window) -> Pixels {
        let font_size = style.font_size.to_pixels(window.rem_size());
        let layout = window.text_system().shape_line(
            SharedString::from(" ".repeat(column)),
            font_size,
            &[TextRun {
                len: column,
                font: style.font(),
                color: Hsla::default(),
                background_color: None,
                strikethrough: None,
                underline: None,
            }],
            None,
        );

        layout.width
    }

    /// The indent guides of the visible rows, split into the normal guides
    /// and the guide of the block that holds the cursor.
    ///
    /// Blank lines (empty, or only spaces, tabs and `\r`) take their guides
    /// from the lines around them, also beyond the viewport's edges, and a
    /// wrapped line draws its guides over all of its rows.
    pub(super) fn layout_indent_guides(
        &self,
        state: &InputBaseState<M>,
        bounds: &Bounds<Pixels>,
        last_layout: &LastLayout,
        text_style: &TextStyle,
        window: &mut Window,
    ) -> Option<IndentGuidePaths> {
        if !state.is_multi_line() || !state.mode.has_indent_guides() {
            return None;
        }

        let tab_size = state.mode.tab_size();
        let width = tab_size.tab_size;
        let (Some(&first), Some(&last)) = (
            last_layout.visible_buffer_lines.first(),
            last_layout.visible_buffer_lines.last(),
        ) else {
            return None;
        };
        if width == 0 {
            return None;
        }
        let indent_width = self.measure_indent_width(text_style, width, window);

        let indent_of = |row: usize| -> Option<usize> {
            let line = state.text.slice_line(row);
            if line.chars().all(|ch| matches!(ch, ' ' | '\t' | '\r')) {
                None
            } else {
                Some(tab_size.indent_count(&line))
            }
        };
        let rows: Vec<Option<usize>> = last_layout
            .visible_buffer_lines
            .iter()
            .map(|&row| indent_of(row))
            .collect();
        let above = (first.saturating_sub(CONTEXT_SCAN_LINES)..first)
            .rev()
            .find_map(&indent_of);
        let below = (last + 1..state.text.lines_len().min(last + 1 + CONTEXT_SCAN_LINES))
            .find_map(&indent_of);
        let cursor_row = state.text.offset_to_point(state.cursor()).row;
        let cursor = last_layout
            .visible_buffer_lines
            .iter()
            .position(|&row| row == cursor_row);
        let guides = row_guides(&rows, above, below, width, cursor);

        let line_height = last_layout.line_height;
        let mut normal = PathBuilder::stroke(px(1.));
        let mut active = PathBuilder::stroke(px(1.));
        let mut has_active = false;
        let mut offset_y = last_layout.visible_top;
        for (ix, (row, line_layout)) in guides.iter().zip(last_layout.lines.iter()).enumerate() {
            let (spacer_above, spacer_below) = last_layout.spacers(ix);
            offset_y += spacer_above;
            let height = line_layout.wrapped_lines.len().max(1) * line_height;
            for level in 0..row.count {
                let x = last_layout.text_origin_x + indent_width * level as f32;
                let builder = if row.active == Some(level) {
                    has_active = true;
                    &mut active
                } else {
                    &mut normal
                };
                builder.move_to(point(x, offset_y));
                builder.line_to(point(x, offset_y + height));
            }
            offset_y += height + spacer_below;
        }

        normal.translate(bounds.origin);
        active.translate(bounds.origin);
        Some(IndentGuidePaths {
            normal: normal.build().ok(),
            active: has_active.then(|| active.build().ok()).flatten(),
        })
    }
}

/// The laid-out indent guides of one frame.
pub(crate) struct IndentGuidePaths {
    pub(crate) normal: Option<Path>,
    /// The guide of the block that holds the cursor, drawn stronger.
    pub(crate) active: Option<Path>,
}

/// Indent guides are a code-editor affordance.
impl InputBaseState<crate::input::EditorMode> {
    /// Set whether to show indent guides, default is true.
    #[doc(hidden)]
    pub fn indent_guides(mut self, indent_guides: bool) -> Self {
        if let LayoutMode::CodeEditor {
            indent_guides: l, ..
        } = &mut self.mode
        {
            *l = indent_guides;
        }
        self
    }

    /// Set indent guides at runtime.
    pub fn set_indent_guides(
        &mut self,
        indent_guides: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let LayoutMode::CodeEditor {
            indent_guides: l, ..
        } = &mut self.mode
        {
            *l = indent_guides;
        }
        cx.notify();
    }
}

impl<M: InputModeKind> InputBaseState<M> {
    pub(super) fn indent_inline(
        &mut self,
        _: &IndentInline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Tab takes the item selected in an open completion menu, as Enter
        // does, then a pending inline completion, then goes to the next tab
        // stop of a snippet; otherwise it indents.
        if M::accept_completion_menu(self, window, cx) {
            return;
        }
        if M::accept_inline_completion(self, window, cx) {
            return;
        }
        if M::move_to_snippet_stop(self, true, cx) {
            return;
        }
        if !self.accepts_tab {
            cx.propagate();
            return;
        }
        if !self.indent_with_tab {
            if !self.is_editable() {
                cx.propagate();
                return;
            }
            // A literal tab goes in at every cursor, as indenting does,
            // instead of only at the active one.
            self.undo_manager.set_pending_intent(EditIntent::Atomic);
            self.replace_text_in_range_silent(None, "\t", window, cx);
            return;
        }
        self.indent(false, window, cx);
    }

    pub(super) fn indent_block(&mut self, _: &Indent, window: &mut Window, cx: &mut Context<Self>) {
        self.indent(true, window, cx);
    }

    pub(super) fn outdent_inline(
        &mut self,
        _: &OutdentInline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if M::move_to_snippet_stop(self, false, cx) {
            return;
        }
        if !self.accepts_tab {
            cx.propagate();
            return;
        }
        self.outdent(false, window, cx);
    }

    pub(super) fn outdent_block(
        &mut self,
        _: &Outdent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.outdent(true, window, cx);
    }

    pub(super) fn indent(&mut self, block: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_indent(IndentDirection::Indent, block, window, cx);
    }

    pub(super) fn outdent(&mut self, block: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_indent(IndentDirection::Outdent, block, window, cx);
    }

    /// Apply an indent or outdent across all selections as one batch edit.
    ///
    /// A batch keeps the whole operation a single undo transaction (instead of
    /// one push per line) and restores the correct multi-selection extents on
    /// undo/redo.
    fn apply_indent(
        &mut self,
        direction: IndentDirection,
        block: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editable() || !self.is_multi_line() || !self.mode.is_indentable() {
            cx.propagate();
            return;
        }

        let tab_indent = self.mode.tab_size().to_string();
        let tab_len = tab_indent.len();

        // Non-collapsed selections and explicit block operations indent whole lines.
        let has_non_collapsed = self.selections.iter().any(|sel| !sel.is_collapsed());
        let use_block = has_non_collapsed || block;

        let before: Vec<CursorSelection> = self.selections.iter().copied().collect();

        let (edits, new_selections) = if use_block {
            self.compute_block_indent(direction, &tab_indent, tab_len)
        } else {
            self.compute_inline_indent(direction, tab_len)
        };

        if edits.is_empty() {
            return;
        }

        self.undo_manager.begin_transaction();
        self.replace_text_in_ranges(&edits, window, cx);
        self.selections.replace_all(new_selections);
        let after: Vec<CursorSelection> = self.selections.iter().copied().collect();
        self.undo_manager.record_selections(before, after);
        self.undo_manager.commit_transaction();

        self.scroll_to(self.cursor(), None, cx);
        cx.notify();
    }

    /// Build the per-line edits and resulting selections for a block
    /// indent/outdent across every selection.
    fn compute_block_indent(
        &self,
        direction: IndentDirection,
        tab_indent: &str,
        tab_len: usize,
    ) -> (Vec<(std::ops::Range<usize>, String)>, Vec<CursorSelection>) {
        let tab = self.mode.tab_size();
        let mut rows: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for sel in self.selections.iter() {
            let start_row = self.text.offset_to_point(sel.start).row;
            let end = self.text.offset_to_point(sel.end);
            // A selection that ends at the start of a line does not cover that line.
            let end_row = if end.column == 0 && end.row > start_row {
                end.row - 1
            } else {
                end.row
            };
            for row in start_row..=end_row {
                // Indenting the empty lines inside a selection would only leave
                // trailing whitespace on them.
                if direction == IndentDirection::Indent
                    && start_row != end_row
                    && self.is_empty_row(row)
                {
                    continue;
                }
                rows.insert(row);
            }
        }

        let mut rows: Vec<usize> = rows.into_iter().collect();
        rows.sort_unstable();

        let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
        for row in rows {
            let line_start = self.text.line_start_offset(row);
            match direction {
                IndentDirection::Indent => {
                    edits.push((line_start..line_start, tab_indent.to_string()));
                }
                IndentDirection::Outdent => {
                    let len = tab.outdent_len(self.text.slice(line_start..).chars());
                    if len > 0 {
                        edits.push((line_start..line_start + len, String::new()));
                    }
                }
            }
        }

        // Map both endpoints through every earlier edit, including edits belonging
        // to other cursors. A point inside removed indentation stays on its line.
        let map_offset = |offset: usize| match direction {
            IndentDirection::Indent => {
                offset + edits.partition_point(|(range, _)| range.start <= offset) * tab_len
            }
            IndentDirection::Outdent => {
                let removed: usize = edits
                    .iter()
                    .map(|(range, _)| range.end.min(offset) - range.start.min(offset))
                    .sum();
                offset - removed
            }
        };
        let new_selections = self
            .selections
            .iter()
            .map(|sel| {
                let mut selection = *sel;
                selection.start = map_offset(sel.start);
                selection.end = map_offset(sel.end);
                selection.column_anchor = None;
                selection
            })
            .collect();

        (edits, new_selections)
    }

    fn is_empty_row(&self, row: usize) -> bool {
        let start = self.text.line_start_offset(row);
        matches!(
            self.text.slice(start..).chars().next(),
            None | Some('\n' | '\r')
        )
    }

    /// Build the per-cursor edits and resulting cursors for a collapsed inline
    /// indent/outdent.
    fn compute_inline_indent(
        &self,
        direction: IndentDirection,
        tab_len: usize,
    ) -> (Vec<(std::ops::Range<usize>, String)>, Vec<CursorSelection>) {
        let tab = self.mode.tab_size();
        let tab_indent = tab.to_string();

        // The edit range for each cursor: an insertion point for indent, the
        // removed range for a removable outdent.
        let mut ranges: Vec<std::ops::Range<usize>> = Vec::with_capacity(self.selections.len());
        for sel in self.selections.iter() {
            let cursor = sel.cursor_offset();
            match direction {
                IndentDirection::Indent => ranges.push(cursor..cursor),
                IndentDirection::Outdent => {
                    let row = self.text.offset_to_point(cursor).row;
                    let start = self.text.line_start_offset(row);
                    let len = tab.outdent_len(self.text.slice(start..).chars());
                    if len > 0 {
                        ranges.push(start..start + len);
                    }
                }
            }
        }

        // Build disjoint edits, dropping any that would overlap a previous one.
        ranges.sort_by_key(|range| range.start);
        let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
        let mut last_end: Option<usize> = None;
        for range in ranges {
            if let Some(last_end) = last_end {
                if range.start < last_end {
                    continue;
                }
            }
            last_end = Some(range.end);
            let text = match direction {
                IndentDirection::Indent => tab_indent.to_string(),
                IndentDirection::Outdent => String::new(),
            };
            edits.push((range, text));
        }

        // Shift every cursor by the surviving edits before (or at) it. Cursors
        // whose own edit was dropped or not applicable keep their position.
        let mut new_selections: Vec<CursorSelection> = Vec::with_capacity(self.selections.len());
        for sel in self.selections.iter() {
            let cursor = sel.cursor_offset();
            let new_offset = match direction {
                IndentDirection::Indent => {
                    let inserted_before = edits
                        .iter()
                        .filter(|(range, _)| range.start <= cursor)
                        .count();
                    cursor + inserted_before * tab_len
                }
                IndentDirection::Outdent => {
                    let removed_before: usize = edits
                        .iter()
                        .map(|(range, _)| range.end.min(cursor) - range.start.min(cursor))
                        .sum();
                    cursor - removed_before
                }
            };
            let mut selection = CursorSelection::new(sel.id, new_offset, new_offset);
            selection.column_anchor = None;
            new_selections.push(selection);
        }

        (edits, new_selections)
    }
}

#[derive(Debug, Copy, Clone, PartialEq)]
enum IndentDirection {
    Indent,
    Outdent,
}

#[cfg(test)]
mod tests {
    use ropey::RopeSlice;

    use super::TabSize;

    #[test]
    fn test_tab_size() {
        let tab = TabSize {
            tab_size: 2,
            hard_tabs: false,
        };
        assert_eq!(tab.to_string(), "  ");
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: false,
        };
        assert_eq!(tab.to_string(), "    ");

        let tab = TabSize {
            tab_size: 2,
            hard_tabs: true,
        };
        assert_eq!(tab.to_string(), "\t");
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: true,
        };
        assert_eq!(tab.to_string(), "\t");
    }

    #[test]
    fn outdent_len_takes_a_tab_or_up_to_tab_size_spaces() {
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: false,
        };
        for (line, expected) in [
            ("    x", 4),
            ("      x", 4),
            ("  x", 2),
            (" ", 1),
            ("\t  x", 1),
            ("  \tx", 2),
            ("x", 0),
            ("", 0),
        ] {
            assert_eq!(tab.outdent_len(line.chars()), expected, "{line:?}");
        }
    }

    #[test]
    fn test_tab_size_indent_count() {
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: false,
        };
        assert_eq!(tab.indent_count(&RopeSlice::from("abc")), 0);
        assert_eq!(tab.indent_count(&RopeSlice::from("  abc")), 2);
        assert_eq!(tab.indent_count(&RopeSlice::from("    abc")), 4);
        assert_eq!(tab.indent_count(&RopeSlice::from("\tabc")), 4);
        assert_eq!(tab.indent_count(&RopeSlice::from("  \tabc")), 4);
        assert_eq!(tab.indent_count(&RopeSlice::from(" \t abc  ")), 5);
        assert_eq!(tab.indent_count(&RopeSlice::from(" \t \tabc")), 8);
        assert_eq!(tab.indent_count(&RopeSlice::from("    \tabc")), 8);
        assert_eq!(tab.indent_count(&RopeSlice::from("abc")), 0);
    }
}

/// Tab size only means something where there is more than one line to indent.
impl<M: crate::input::MultiLineMode> InputBaseState<M> {
    /// Set the tab size for the input.
    #[doc(hidden)]
    pub fn tab_size(mut self, tab: TabSize) -> Self {
        match &mut self.mode {
            LayoutMode::PlainText { tab: t, .. } => *t = tab,
            LayoutMode::CodeEditor { tab: t, .. } => *t = tab,
            _ => {}
        }
        self
    }

    /// The indent settings used for Tab, Shift-Tab and new lines.
    pub fn indent_tab_size(&self) -> TabSize {
        self.mode.tab_size()
    }

    pub fn set_tab_size(&mut self, tab: TabSize, cx: &mut Context<Self>) {
        match &mut self.mode {
            LayoutMode::PlainText { tab: value, .. }
            | LayoutMode::CodeEditor { tab: value, .. } => *value = tab,
            _ => {}
        }
        cx.notify();
    }
}
