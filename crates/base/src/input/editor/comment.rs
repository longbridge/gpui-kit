//! Commenting lines in and out with the comment syntax of the language.

use gpui::{Context, Window};
use ropey::Rope;
use std::ops::Range;

use super::{EditorMode, InputBaseState, RopeExt as _, ToggleComments, cursor::CursorSelection};

/// How a language comments a line out.
enum CommentSyntax {
    /// What starts a comment that runs to the end of the line.
    Line(&'static str),
    /// The pair to wrap the lines in, for a language without line comments.
    Block(&'static str, &'static str),
}

/// The comment syntax of the languages the editor knows, by canonical name. JSON
/// has it for JSONC, which shares its name.
const COMMENTS: &[(CommentSyntax, &[&str])] = &[
    (
        CommentSyntax::Line("//"),
        &[
            "c",
            "cpp",
            "csharp",
            "go",
            "java",
            "javascript",
            "json",
            "kotlin",
            "php",
            "proto",
            "rust",
            "scala",
            "swift",
            "tsx",
            "typescript",
            "zig",
        ],
    ),
    (
        CommentSyntax::Line("#"),
        &[
            "bash", "cmake", "elixir", "graphql", "make", "python", "ruby", "toml", "yaml",
        ],
    ),
    (CommentSyntax::Line("--"), &["lua", "sql"]),
    (CommentSyntax::Block("/*", "*/"), &["css"]),
    (
        CommentSyntax::Block("<!--", "-->"),
        &["astro", "ejs", "erb", "html", "markdown", "svelte"],
    ),
];

fn comment_syntax(language: &str) -> Option<&'static CommentSyntax> {
    COMMENTS
        .iter()
        .find(|(_, languages)| languages.contains(&language))
        .map(|(syntax, _)| syntax)
}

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
    pub(super) fn on_action_toggle_comments(
        &mut self,
        _: &ToggleComments,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(syntax) = self
            .mode
            .canonical_language()
            .and_then(|language| comment_syntax(&language))
            .filter(|_| self.is_editable())
        else {
            cx.propagate();
            return;
        };

        let edits: Vec<CommentEdit> = self
            .selected_row_blocks()
            .into_iter()
            .flat_map(|rows| toggle_comment(&self.text, rows, syntax))
            .collect();
        if edits.is_empty() {
            return;
        }

        let before: Vec<CursorSelection> = self.selections.iter().copied().collect();
        let after: Vec<CursorSelection> = {
            let moved_offset = offsets_after(&edits);
            before
                .iter()
                .map(|selection| CursorSelection {
                    start: moved_offset(selection.start),
                    end: moved_offset(selection.end),
                    column_anchor: None,
                    ..*selection
                })
                .collect()
        };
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
/// The edits are disjoint and in order.
fn toggle_comment(text: &Rope, rows: Range<usize>, syntax: &CommentSyntax) -> Vec<CommentEdit> {
    let lines: Vec<Line> = rows.map(|row| Line::new(text, row)).collect();
    match syntax {
        CommentSyntax::Line(token) => toggle_line_comments(&lines, token),
        CommentSyntax::Block(open, close) => toggle_block_comment(text, &lines, open, close),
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
        .and_then(|content| content.strip_suffix(close))
        .filter(|inner| is_one_comment(inner, open, close));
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

/// Whether the comment that opens before `inner` is still open at its end.
///
/// A comment around other ones, as commenting out lines with comments makes
/// it, is one too, so that toggling again takes it away.
fn is_one_comment(inner: &str, open: &str, close: &str) -> bool {
    let mut depth = 1;
    let mut rest = inner;
    while let Some(ch) = rest.chars().next() {
        let len = if rest.starts_with(close) {
            depth -= 1;
            close.len()
        } else if rest.starts_with(open) {
            depth += 1;
            open.len()
        } else {
            ch.len_utf8()
        };
        if depth == 0 {
            return false;
        }
        rest = &rest[len..];
    }
    true
}

fn common_prefix<'a>(a: &'a str, b: &'a str) -> &'a str {
    let len = a
        .char_indices()
        .zip(b.chars())
        .find(|((_, a), b)| a != b)
        .map_or(a.len().min(b.len()), |((ix, _), _)| ix);
    &a[..len]
}

/// Where an offset is after `edits`, which are disjoint and in order.
fn offsets_after(edits: &[CommentEdit]) -> impl Fn(usize) -> usize + '_ {
    // What the edits before each one, and before the end, add and remove.
    let mut totals = vec![(0, 0)];
    totals.extend(edits.iter().scan((0, 0), |(added, removed), edit| {
        *added += edit.text.len();
        *removed += edit.range.len();
        Some((*added, *removed))
    }));

    move |offset| {
        let passed = edits.partition_point(|edit| {
            edit.range.end < offset || (edit.range.end == offset && !edit.range.is_empty())
        });
        let (added, removed) = totals[passed];
        let moved = offset + added - removed;
        match edits.get(passed) {
            Some(edit) if edit.range.start <= offset => {
                moved - (offset - edit.range.start) + edit.caret
            }
            _ => moved,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{EditorState, LanguageConfig};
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

    fn editor<'a>(
        cx: &'a mut TestAppContext,
        language: &'static str,
    ) -> (Entity<EditorState>, &'a mut VisualTestContext) {
        cx.update(crate::init);
        cx.add_window_view(|window, cx| EditorState::new(window, cx).language(language))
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
            editor.on_action_toggle_comments(&ToggleComments, window, cx);
            assert_eq!(mark(editor), after, "toggled {before:?}");
            editor.undo(&crate::input::Undo, window, cx);
            assert_eq!(mark(editor), before, "undone");
            editor.redo(&crate::input::Redo, window, cx);
            assert_eq!(mark(editor), after, "redone");
        });
    }

    #[gpui::test]
    fn line_comments(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx, "rust");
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
        let (editor, cx) = editor(cx, "python");
        let mut check = |before, after| check(&editor, cx, before, after);

        check("a|\nb\n# c|", "# a|\nb\nc|");
        // Several selections in a line toggle it once.
        check("«a» b| c\n«d»", "# «a» b| c\n# «d»");
        check("a «b\nc» d| e", "# a «b\n# c» d| e");
        check("#| |a", "|a");
    }

    #[gpui::test]
    fn block_comments(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx, "html");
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

    /// Text from one comment to another is not a comment, though it starts and
    /// ends like one.
    #[gpui::test]
    fn a_block_comment_around_others(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx, "html");
        let mut check = |before, after| {
            check(&editor, cx, before, after);
            check(&editor, cx, after, before);
        };

        check(
            "<!-- a --> |x <!-- b -->",
            "<!-- <!-- a --> |x <!-- b --> -->",
        );
        check("<!-- a| -->\n<!-- b| -->", "a|\nb|");
        check(
            "<!-- «a -->\n<p>x</p>\n<!-- b» -->",
            "<!-- <!-- «a -->\n<p>x</p>\n<!-- b» --> -->",
        );
        // A comment may hold the start of another one.
        check("<!-- a| <!-- b -->", "a| <!-- b");
    }

    /// The two ends look the same, so any in between ends the comment.
    #[test]
    fn block_comments_with_one_token() {
        let toggle = |before: &str| {
            let text = Rope::from(before);
            let mut after = before.to_string();
            let edits = toggle_block_comment(&text, &[Line::new(&text, 0)], "%%", "%%");
            for edit in edits.into_iter().rev() {
                after.replace_range(edit.range, &edit.text);
            }
            after
        };

        assert_eq!(toggle("%% a %%"), "a");
        assert_eq!(toggle("%% a %% x %% b %%"), "%% %% a %% x %% b %% %%");
    }

    /// The comments are not among the rules that an application sets.
    #[gpui::test]
    fn a_language_with_other_rules_keeps_its_comments(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx, "rust");
        cx.update(|_, cx| {
            let rules = LanguageConfig::default().brackets([]);
            crate::input::set_language_config("rust", rules, cx);
        });
        check(&editor, cx, "a|", "// a|");
    }

    #[gpui::test]
    fn leaves_the_text_alone(cx: &mut TestAppContext) {
        let (editor, cx) = editor(cx, "rust");
        editor.update_in(cx, |editor, window, cx| {
            editor.set_value("a", window, cx);
            editor.set_readonly(true, cx);
            editor.on_action_toggle_comments(&ToggleComments, window, cx);
            assert_eq!(editor.value(), "a");

            // Languages without comments, and one the editor doesn't know.
            editor.set_readonly(false, cx);
            for language in ["text", "diff", "ini"] {
                editor.set_highlighter(language, cx);
                editor.on_action_toggle_comments(&ToggleComments, window, cx);
                assert_eq!(editor.value(), "a", "{language}");
            }
        });
    }
}
