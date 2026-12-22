//! Commenting lines in and out with the comment syntax of the language.

use gpui::{Context, Window};
use ropey::Rope;
use std::ops::Range;

use super::{
    EditorMode, InputBaseState, LanguageConfig, RopeExt as _, ToggleComment,
    cursor::CursorSelection,
};

/// One replacement, and how far into the new text a caret at its start moves.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CommentEdit {
    range: Range<usize>,
    text: String,
    caret: usize,
}

impl CommentEdit {
    fn insert(at: usize, text: String, caret: usize) -> Self {
        Self {
            range: at..at,
            text,
            caret,
        }
    }

    fn remove(range: Range<usize>) -> Self {
        Self {
            range,
            text: String::new(),
            caret: 0,
        }
    }
}

impl InputBaseState<EditorMode> {
    pub(super) fn on_action_toggle_comment(
        &mut self,
        _: &ToggleComment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = self
            .mode
            .language_config()
            .filter(|config| config.line_comment.is_some() || config.block_comment.is_some())
            .filter(|_| self.is_editable())
        else {
            cx.propagate();
            return;
        };

        let edits: Vec<CommentEdit> = self
            .selected_row_blocks()
            .into_iter()
            .flat_map(|rows| toggle_comment(&self.text, rows, &config))
            .collect();
        if edits.is_empty() {
            return;
        }

        let before: Vec<CursorSelection> = self.selections.iter().copied().collect();
        let after: Vec<CursorSelection> = before
            .iter()
            .map(|selection| CursorSelection {
                start: moved_offset(&edits, selection.start),
                end: moved_offset(&edits, selection.end),
                column_anchor: None,
                ..*selection
            })
            .collect();
        let edits: Vec<(Range<usize>, String)> = edits
            .into_iter()
            .map(|edit| (edit.range, edit.text))
            .collect();

        self.undo_manager.begin_transaction();
        self.replace_text_in_ranges(&edits, window, cx);
        self.selections.replace_all(after);
        // Carets on either side of a removed token end up in one place.
        self.selections.merge_overlapping();
        let after = self.selections.iter().copied().collect();
        self.undo_manager.record_selections(before, after);
        self.undo_manager.commit_transaction();

        self.scroll_to(self.cursor(), None, cx);
        cx.notify();
    }
}

/// The edits that comment `rows` out, or back in when they all are comments.
///
/// The edits are disjoint and in order. A language with line comments uses
/// them; one with only a block comment wraps the rows in it.
fn toggle_comment(text: &Rope, rows: Range<usize>, config: &LanguageConfig) -> Vec<CommentEdit> {
    let lines: Vec<Line> = rows.map(|row| Line::new(text, row)).collect();
    if let Some(token) = &config.line_comment {
        toggle_line_comments(&lines, token)
    } else if let Some(pair) = &config.block_comment {
        toggle_block_comment(text, &lines, &pair.open, &pair.close)
    } else {
        Vec::new()
    }
}

/// A line without its line break, split into its indentation and the rest.
struct Line {
    start: usize,
    indent: String,
    /// Empty on a blank line. Whitespace at the end is kept.
    content: String,
}

impl Line {
    fn new(text: &Rope, row: usize) -> Self {
        let line = text.slice_line(row).to_string();
        let line = line.strip_suffix('\r').unwrap_or(&line);
        let content = line.trim_start();
        Self {
            start: text.line_start_offset(row),
            indent: line[..line.len() - content.len()].to_string(),
            content: content.to_string(),
        }
    }

    fn is_blank(&self) -> bool {
        self.content.is_empty()
    }

    fn content_start(&self) -> usize {
        self.start + self.indent.len()
    }
}

fn toggle_line_comments(lines: &[Line], token: &str) -> Vec<CommentEdit> {
    // Blank lines between commented ones stay blank, unless there is nothing else.
    let all_blank = lines.iter().all(Line::is_blank);
    let lines = || lines.iter().filter(|line| all_blank || !line.is_blank());

    if lines().all(|line| line.content.starts_with(token)) {
        return lines()
            .map(|line| {
                let space = line.content[token.len()..].starts_with(' ');
                let start = line.content_start();
                CommentEdit::remove(start..start + token.len() + usize::from(space))
            })
            .collect();
    }

    // The comments line up at the indentation that all lines share.
    let indent = lines()
        .map(|line| line.indent.as_str())
        .reduce(common_prefix)
        .map_or(0, str::len);
    lines()
        .map(|line| CommentEdit::insert(line.start + indent, format!("{token} "), token.len() + 1))
        .collect()
}

fn toggle_block_comment(text: &Rope, lines: &[Line], open: &str, close: &str) -> Vec<CommentEdit> {
    let (Some(first), Some(last)) = (
        lines.iter().find(|line| !line.is_blank()),
        lines.iter().rfind(|line| !line.is_blank()),
    ) else {
        // On a blank line, the caret goes into an empty comment.
        let Some(line) = lines.first() else {
            return Vec::new();
        };
        return vec![CommentEdit::insert(
            line.content_start(),
            format!("{open}  {close}"),
            open.len() + 1,
        )];
    };
    let start = first.content_start();
    let end = last.content_start() + last.content.trim_end().len();

    let content = text.slice(start..end).to_string();
    let inner = content
        .strip_prefix(open)
        .and_then(|content| content.strip_suffix(close));
    if let Some(inner) = inner {
        let leading = usize::from(inner.starts_with(' '));
        let trailing = usize::from(inner.len() > leading && inner.ends_with(' '));
        return vec![
            CommentEdit::remove(start..start + open.len() + leading),
            CommentEdit::remove(end - close.len() - trailing..end),
        ];
    }

    vec![
        CommentEdit::insert(start, format!("{open} "), open.len() + 1),
        // A caret at the end of the text stays in the comment.
        CommentEdit::insert(end, format!(" {close}"), 0),
    ]
}

fn common_prefix<'a>(a: &'a str, b: &'a str) -> &'a str {
    let len = a
        .char_indices()
        .zip(b.chars())
        .find(|((_, a), b)| a != b)
        .map_or(a.len().min(b.len()), |((ix, _), _)| ix);
    &a[..len]
}

/// Where `offset` is after `edits`, which are disjoint and in order.
fn moved_offset(edits: &[CommentEdit], offset: usize) -> usize {
    let mut moved = offset;
    for edit in edits {
        if edit.range.end < offset || (edit.range.end == offset && !edit.range.is_empty()) {
            moved = moved + edit.text.len() - edit.range.len();
        } else if edit.range.start <= offset {
            moved = moved - (offset - edit.range.start) + edit.caret;
        }
    }
    moved
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::EditorState;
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

    fn editor(
        cx: &mut TestAppContext,
        config: LanguageConfig,
    ) -> (Entity<EditorState>, &mut VisualTestContext) {
        cx.update(|cx| {
            crate::init(cx);
            crate::input::set_language_config("test", config, cx);
        });
        cx.add_window_view(|window, cx| EditorState::new(window, cx).language("test"))
    }

    /// Toggles `before` into `after`, undoes it, and does it again.
    #[track_caller]
    fn check(editor: &Entity<EditorState>, cx: &mut VisualTestContext, before: &str, after: &str) {
        editor.update_in(cx, |editor, window, cx| {
            let (text, selections) = unmark(before);
            editor.set_value(text, window, cx);
            let selections = selections
                .into_iter()
                .map(|range| {
                    let id = editor.selections.generate_id();
                    CursorSelection::new(id, range.start, range.end)
                })
                .collect();
            editor.selections.replace_all(selections);
            editor.on_action_toggle_comment(&ToggleComment, window, cx);
            assert_eq!(mark(editor), after, "toggled {before:?}");
            editor.undo(&crate::input::Undo, window, cx);
            assert_eq!(mark(editor), before, "undone");
            editor.redo(&crate::input::Redo, window, cx);
            assert_eq!(mark(editor), after, "redone");
        });
    }

    #[gpui::test]
    fn line_comments(cx: &mut TestAppContext) {
        let (editor, cx) = editor(
            cx,
            LanguageConfig::default()
                .line_comment("//")
                .block_comment("/*", "*/"),
        );
        let mut check = |before, after| check(&editor, cx, before, after);

        check("  a|b\nc", "  // a|b\nc");
        check("  // a|b\nc", "  a|b\nc");
        // The space after the token is optional, and only one is removed.
        check("//|a", "|a");
        check("//  a|", " a|");
        // The caret keeps to its text, and goes after the token of an empty line.
        check("|a", "// |a");
        check("| a", "| // a");
        check("a\n|\nb", "a\n// |\nb");
        check("a\n// |\nb", "a\n|\nb");
        check("/|/ a", "|a");
        // The comments line up, and blank lines stay blank.
        check(
            "«  if a {\n\n    b\n  }»",
            "«  // if a {\n\n  //   b\n  // }»",
        );
        check(
            "  «// if a {\n\n  //   b\n  // }»",
            "  «if a {\n\n    b\n  }»",
        );
        check("«\ta\n\t\tb»", "«\t// a\n\t// \tb»");
        check("«\ta\n    b»", "// «\ta\n//     b»");
        // One line without a comment comments them all.
        check("«// a\nb»", "// «// a\n// b»");
        // A selection that ends at the start of a line does not cover it.
        check("«a\n»b", "// «a\n»b");
        // A line break of CRLF is not part of an empty line.
        check("a\r\n|\r\nb", "a\r\n// |\r\nb");
        check("«a\r\n\r\nb»\r\n", "// «a\r\n\r\n// b»\r\n");
        check("«é\n  语»", "// «é\n//   语»");
    }

    #[gpui::test]
    fn each_selection_toggles_its_lines(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx, LanguageConfig::default().line_comment("#"));
        let mut check = |before, after| check(&editor, cx, before, after);

        check("a|\nb\n# c|", "# a|\nb\nc|");
        // Several selections in a line toggle it once.
        check("«a» b| c\n«d»", "# «a» b| c\n# «d»");
        check("a «b\nc» d| e", "# a «b\n# c» d| e");
        check("#| |a", "|a");
    }

    #[gpui::test]
    fn block_comments(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx, LanguageConfig::default().block_comment("<!--", "-->"));
        let mut check = |before, after| check(&editor, cx, before, after);

        check("  <a>|  \nb", "  <!-- <a>| -->  \nb");
        check("  <!-- <a>| -->  \nb", "  <a>|  \nb");
        check("<!--a|-->", "a|");
        check("<!-- a --|>", "a|");
        check("a\n  |\n", "a\n  <!-- | -->\n");
        check("<!-- | -->", "|");
        check("<!--|-->", "|");
        // One comment holds all lines of a selection.
        check("«  <a>\r\n  </a>\r\n»b", "«  <!-- <a>\r\n  </a> -->\r\n»b");
        check("«  <!-- <a>\r\n  </a> -->\r\n»b", "«  <a>\r\n  </a>\r\n»b");
        check("a|\nb|", "<!-- a| -->\n<!-- b| -->");
    }

    #[gpui::test]
    fn leaves_the_text_alone(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx, LanguageConfig::default().line_comment("//"));
        editor.update_in(cx, |editor, window, cx| {
            editor.set_value("a", window, cx);
            editor.set_readonly(true, cx);
            editor.on_action_toggle_comment(&ToggleComment, window, cx);
            assert_eq!(editor.value(), "a");

            // A language without comments.
            editor.set_readonly(false, cx);
            editor.set_highlighter("other", cx);
            editor.on_action_toggle_comment(&ToggleComment, window, cx);
            assert_eq!(editor.value(), "a");
        });
    }
}
