//! Syntax highlighting from syntect and bat's syntax collection.
//!
//! The lighter of the two highlighters: about two hundred languages for a few
//! megabytes, where the full tree-sitter set costs tens. It is regex-based and
//! line-oriented, so there is no syntax tree behind it — folding is by braces
//! and editing decisions use the default `Code` context. An application that
//! needs a structural editor enables `tree-sitter` instead.
//!
//! Syntect names what it matched with TextMate scopes (`keyword.control.rust`,
//! `string.quoted.double`). Those are mapped onto the highlight names the
//! theme already defines (`keyword`, `string`), so colors keep following the
//! application's theme rather than a syntect theme.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ops::Range,
    rc::Rc,
    sync::{Arc, LazyLock},
    task::Poll,
    time::Duration,
};

use gpui::{HighlightStyle, SharedString, Task};
use gpui_base::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter,
    InputHighlighterFactory, RopeExt as _,
};
use ropey::Rope;
use syntect::{
    parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet},
    util::LinesWithEndings,
};
use web_time::Instant;

/// Deserializing the syntax set takes tens of milliseconds, so it happens once,
/// on the first highlight, and is shared by every highlighter after that.
static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// Lines between two saved parser states: about what one edit parses again.
const BLOCK_LINES: usize = 16;
/// The editor draws longer lines without highlights. Syntect cannot stop inside
/// a line, so they are not parsed either: the scopes before one go on after it.
const MAX_LINE_BYTES: usize = 10_000;

/// How long a keystroke, and the first highlight of a document, may parse
/// before the rest goes to the background.
const EDIT_PARSE_BUDGET: Duration = Duration::from_millis(8);
const FIRST_PARSE_BUDGET: Duration = Duration::from_millis(24);
/// How long the rest is parsed at a time. A browser page does it on its own
/// thread, which has to draw and take input in between.
const PARSE_SLICE: Duration = Duration::from_millis(16);

/// Fold candidates of documents up to this size are found on the keystroke; a
/// larger document keeps its old ones until typing pauses.
const SYNC_FOLD_MAX_BYTES: usize = 64 * 1024;
const FOLD_DEBOUNCE: Duration = Duration::from_millis(150);

/// Highlight names, ordered and non-overlapping.
type Highlights = Vec<(Range<usize>, &'static str)>;
/// [`Highlights`] of one line, counted from its start.
type LineHighlights = Arc<[(Range<usize>, &'static str)]>;
/// What [`semantic_name`] said about the scopes met so far.
type ScopeNames = HashMap<Scope, Option<&'static str>>;

pub(crate) fn input_highlighter_factory() -> InputHighlighterFactory {
    Rc::new(|language| {
        find_syntax(language)
            .map(|syntax| Box::new(SyntectInputHighlighter::new(language, syntax)) as _)
    })
}

/// Styles for one code block of a text view, or nothing for a language
/// syntect does not know.
pub(crate) fn highlight_code(
    language: &str,
    code: &str,
    resolver: &dyn HighlightStyleResolver,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(syntax) = find_syntax(language) else {
        return Vec::new();
    };
    resolve_styles(&parse(syntax, code), &(0..code.len()), resolver)
}

/// Highlight names for `text`, for presentations that resolve styles later.
pub(crate) fn capture_names(language: &str, text: &str) -> Vec<(Range<usize>, SharedString)> {
    let Some(syntax) = find_syntax(language) else {
        return Vec::new();
    };
    parse(syntax, text)
        .into_iter()
        .map(|(range, name)| (range, SharedString::new_static(name)))
        .collect()
}

/// The syntax for a code fence or editor language name.
///
/// Syntect matches a token against extensions and syntax names. Most of the
/// names the rest of the library uses are already one of those; the few that
/// are not are spelled here the way syntect knows them.
fn find_syntax(language: &str) -> Option<&'static SyntaxReference> {
    let syntaxes = &*SYNTAXES;
    let canonical = super::language_name(language);
    let alias = match canonical.as_ref() {
        "text" => return None,
        "csharp" => "cs",
        "make" => "Makefile",
        "markdown_inline" => "md",
        "embedded_template" | "ejs" => "erb",
        other => other,
    };
    [language, canonical.as_ref(), alias]
        .into_iter()
        .find_map(|token| syntaxes.find_syntax_by_token(token))
        .filter(|syntax| syntax.name != "Plain Text")
}

/// Runs syntect over `text` and keeps the spans that map to a highlight name.
fn parse(syntax: &SyntaxReference, text: &str) -> Highlights {
    let mut state = LineState::new(syntax);
    let mut names = ScopeNames::new();
    let mut highlights = Highlights::new();
    let mut offset = 0;
    for line in LinesWithEndings::from(text) {
        for (range, name) in state.parse_line(line, &mut names) {
            push_highlight(
                &mut highlights,
                offset + range.start..offset + range.end,
                name,
            );
        }
        offset += line.len();
    }
    highlights
}

/// Adds a highlight after the others, joining it to one of the same name that
/// it continues.
fn push_highlight(highlights: &mut Highlights, range: Range<usize>, name: &'static str) {
    match highlights.last_mut() {
        Some((last, last_name)) if last.end == range.start && *last_name == name => {
            last.end = range.end;
        }
        _ => highlights.push((range, name)),
    }
}

/// What syntect carries from one line to the next.
#[derive(Clone, PartialEq, Eq)]
struct LineState {
    parser: ParseState,
    scopes: ScopeStack,
}

impl LineState {
    fn new(syntax: &SyntaxReference) -> Self {
        Self {
            parser: ParseState::new(syntax),
            scopes: ScopeStack::new(),
        }
    }

    /// Highlights of `line`, given with its line ending, from its start.
    fn parse_line(&mut self, line: &str, names: &mut ScopeNames) -> Highlights {
        let mut highlights = Highlights::new();
        let mut push = |range: Range<usize>, scopes: &ScopeStack| {
            if range.is_empty() {
                return;
            }
            // The innermost scope that names something wins, so the quotes of a
            // string — `punctuation.definition.string` inside `string` — color as
            // the string rather than as punctuation.
            let name =
                scopes.scopes.iter().rev().find_map(|scope| {
                    *names.entry(*scope).or_insert_with(|| semantic_name(*scope))
                });
            if let Some(name) = name {
                push_highlight(&mut highlights, range, name);
            }
        };

        // A line syntect cannot parse keeps the scopes it started with; the
        // next line starts over from them rather than losing the document.
        if let Ok(operations) = self.parser.parse_line(line, &SYNTAXES) {
            let mut cursor = 0;
            for (index, operation) in operations {
                push(cursor..index, &self.scopes);
                let _ = self.scopes.apply(&operation);
                cursor = index;
            }
            push(cursor..line.len(), &self.scopes);
        }
        highlights
    }
}

/// Consecutive lines and the state in front of the first of them.
#[derive(Clone)]
struct Block {
    start: Arc<LineState>,
    lines: Arc<Vec<LineHighlights>>,
    /// The lines are still to be parsed from `start`; until then they keep the
    /// highlights they had.
    stale: bool,
}

/// A text with its highlights, parsed again only where an edit changed them.
///
/// An edit makes its block stale. Once the block is parsed, the state after it
/// is compared with the one the next block was parsed from: when they are equal
/// nothing further down can differ, otherwise the next block is stale too. A
/// letter usually ends in its own block, an opened comment runs to the end.
///
/// Clones share their blocks, so the background parses a copy.
#[derive(Clone)]
struct Document {
    syntax: &'static SyntaxReference,
    text: Rope,
    blocks: Vec<Block>,
    names: ScopeNames,
    /// What the tests hold to a limit, instead of the time it took.
    #[cfg(test)]
    parsed_lines: usize,
}

impl Document {
    fn new(syntax: &'static SyntaxReference, text: Rope) -> Self {
        let lines = vec![LineHighlights::default(); text.lines_len()];
        Self {
            syntax,
            text,
            blocks: stale_blocks(&Arc::new(LineState::new(syntax)), &lines),
            names: ScopeNames::new(),
            #[cfg(test)]
            parsed_lines: 0,
        }
    }

    /// Follows `edits`, made one after another, to `text`.
    fn edit<'a>(&mut self, edits: impl IntoIterator<Item = &'a InputEdit>, text: &Rope) {
        self.text = text.clone();
        let followed = edits
            .into_iter()
            .all(|edit| self.edit_lines(edit).is_some());
        let lines: usize = self.blocks.iter().map(|block| block.lines.len()).sum();
        if !followed || lines != text.lines_len() {
            // The edits are of a text this document has not seen.
            *self = Self::new(self.syntax, text.clone());
        }
    }

    /// Replaces the lines `edit` touched, or returns `None` when there are no
    /// such lines. What did not change on them keeps its highlights.
    fn edit_lines(&mut self, edit: &InputEdit) -> Option<()> {
        let (start, old_end, new_end) = (
            edit.start_position,
            edit.old_end_position,
            edit.new_end_position,
        );
        let mut first = 0;
        let mut first_row = 0;
        while first_row + self.blocks.get(first)?.lines.len() <= start.row {
            first_row += self.blocks[first].lines.len();
            first += 1;
        }
        let mut last = first;
        let mut end_row = first_row + self.blocks[first].lines.len();
        while end_row <= old_end.row {
            last += 1;
            end_row += self.blocks.get(last)?.lines.len();
        }

        let mut lines: Vec<LineHighlights> = self.blocks[first..=last]
            .iter()
            .flat_map(|block| block.lines.iter().cloned())
            .collect();
        let (start_line, old_end_line) = (start.row - first_row, old_end.row - first_row);
        let before = lines[start_line]
            .iter()
            .filter(|(range, _)| range.end <= start.column)
            .cloned();
        let after = lines[old_end_line]
            .iter()
            .filter(|(range, _)| range.start >= old_end.column)
            .map(|(range, name)| {
                let moved = |column: usize| column - old_end.column + new_end.column;
                (moved(range.start)..moved(range.end), *name)
            });
        let replacement = match new_end.row.checked_sub(start.row)? {
            0 => vec![before.chain(after).collect()],
            added => {
                let mut replacement = vec![LineHighlights::default(); added + 1];
                replacement[0] = before.collect();
                replacement[added] = after.collect();
                replacement
            }
        };
        lines.splice(start_line..=old_end_line, replacement);

        let start = self.blocks[first].start.clone();
        self.blocks
            .splice(first..=last, stale_blocks(&start, &lines));
        Some(())
    }

    /// Parses stale lines from the top until `out_of_time`, asked after every
    /// line. Returns whether nothing is stale any more.
    fn parse(&mut self, mut out_of_time: impl FnMut() -> bool) -> bool {
        let mut row = 0;
        let mut index = 0;
        while index < self.blocks.len() {
            let block = &mut self.blocks[index];
            let count = block.lines.len();
            if !block.stale {
                row += count;
                index += 1;
                continue;
            }

            let mut state = (*block.start).clone();
            let lines = Arc::make_mut(&mut block.lines);
            let mut parsed = 0;
            let mut stopped = false;
            while parsed < count && !stopped {
                let start = self.text.line_start_offset(row + parsed);
                let end = match row + parsed + 1 {
                    next if next < self.text.lines_len() => self.text.line_start_offset(next),
                    _ => self.text.len(),
                };
                lines[parsed] = if start == end || end - start > MAX_LINE_BYTES {
                    LineHighlights::default()
                } else {
                    let line = self.text.slice(start..end).to_string();
                    state.parse_line(&line, &mut self.names).into()
                };
                parsed += 1;
                stopped = out_of_time();
            }
            #[cfg(test)]
            {
                self.parsed_lines += parsed;
            }

            block.stale = false;
            if parsed < count {
                let rest = Block {
                    start: Arc::new(state),
                    lines: Arc::new(lines.split_off(parsed)),
                    stale: true,
                };
                self.blocks.insert(index + 1, rest);
            } else if let Some(next) = self.blocks.get_mut(index + 1)
                && *next.start != state
            {
                next.start = Arc::new(state);
                next.stale = true;
            }
            if stopped {
                return !self.blocks[index + 1..].iter().any(|block| block.stale);
            }
            row += parsed;
            index += 1;
        }
        true
    }

    /// Whether parsing the rest may change the highlights of `range`: a parse
    /// goes down from the first stale line and never changes anything above it.
    fn may_change(&self, range: &Range<usize>) -> bool {
        let mut row = 0;
        for block in &self.blocks {
            if block.stale {
                return self.text.line_start_offset(row) < range.end;
            }
            row += block.lines.len();
        }
        false
    }

    /// Highlights of the lines `range` touches.
    fn highlights(&self, range: &Range<usize>) -> Highlights {
        let first_row = self.text.offset_to_point(range.start).row;
        let mut row = 0;
        let mut highlights = Highlights::new();
        for block in &self.blocks {
            if row + block.lines.len() <= first_row {
                row += block.lines.len();
                continue;
            }
            for line in block.lines.iter() {
                if row >= first_row {
                    let start = self.text.line_start_offset(row);
                    if start >= range.end {
                        return highlights;
                    }
                    for (range, name) in line.iter() {
                        push_highlight(
                            &mut highlights,
                            start + range.start..start + range.end,
                            name,
                        );
                    }
                }
                row += 1;
            }
        }
        highlights
    }
}

/// `lines` as blocks to parse. Each starts from `start` until the parse of the
/// one before it says otherwise.
fn stale_blocks(start: &Arc<LineState>, lines: &[LineHighlights]) -> Vec<Block> {
    let mut blocks = Vec::with_capacity(lines.len() / BLOCK_LINES + 1);
    let mut rest = lines;
    while !rest.is_empty() {
        // A block a few lines were added to stays whole rather than leaving a
        // tiny one behind.
        let count = if rest.len() > BLOCK_LINES + BLOCK_LINES / 2 {
            BLOCK_LINES
        } else {
            rest.len()
        };
        let (block, after) = rest.split_at(count);
        blocks.push(Block {
            start: start.clone(),
            lines: Arc::new(block.to_vec()),
            stale: true,
        });
        rest = after;
    }
    blocks
}

/// The theme's highlight name for a TextMate scope, or `None` to let an
/// enclosing scope decide.
fn semantic_name(scope: Scope) -> Option<&'static str> {
    let scope = scope.build_string();
    let is = |prefix: &str| {
        scope == prefix
            || scope
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('.'))
    };

    let name = if is("punctuation.definition.string")
        || is("punctuation.definition.comment")
        || is("invalid")
        || is("meta")
        || is("source")
        || is("text")
    {
        // Delimiters belong to what they delimit; the rest are containers
        // with no color of their own.
        return None;
    } else if is("comment.block.documentation") || is("comment.line.documentation") {
        "comment.doc"
    } else if is("comment") {
        "comment"
    } else if is("constant.character.escape") {
        "string.escape"
    } else if is("string.regexp") {
        "string.regex"
    } else if is("string") {
        "string"
    } else if is("constant.numeric") {
        "number"
    } else if is("constant.language.boolean") {
        "boolean"
    } else if is("constant") || is("support.constant") || is("entity.name.constant") {
        "constant"
    } else if is("keyword.operator") {
        "operator"
    } else if is("keyword.control.import") || is("meta.preprocessor") {
        "preproc"
    } else if is("keyword") || is("storage.modifier") {
        "keyword"
    } else if is("storage.type") {
        // `fn`, `class` and `let` are declarations, `int` and `bool` are types.
        if [
            "class",
            "enum",
            "function",
            "impl",
            "interface",
            "module",
            "namespace",
            "struct",
            "trait",
            "type",
            "let",
            "var",
            "const",
        ]
        .iter()
        .any(|word| scope.contains(word))
        {
            "keyword"
        } else {
            "type"
        }
    } else if is("entity.name.function")
        || is("support.function")
        || is("variable.function")
        || is("meta.function-call")
    {
        "function"
    } else if is("entity.name.type")
        || is("entity.name.class")
        || is("entity.name.struct")
        || is("entity.name.enum")
        || is("entity.name.trait")
        || is("entity.name.interface")
        || is("entity.other.inherited-class")
        || is("support.type")
        || is("support.class")
    {
        "type"
    } else if is("entity.name.tag") {
        "tag"
    } else if is("entity.other.attribute-name") {
        "attribute"
    } else if is("entity.name.label") {
        "label"
    } else if is("entity.name.section") || is("markup.heading") {
        "title"
    } else if is("variable.language") {
        "variable.special"
    } else if is("variable.other.member")
        || is("variable.other.property")
        || is("support.variable.property")
        || is("meta.mapping.key")
    {
        "property"
    } else if is("variable") {
        "variable"
    } else if is("markup.bold") {
        "emphasis.strong"
    } else if is("markup.italic") {
        "emphasis"
    } else if is("markup.underline.link") {
        "link_uri"
    } else if is("markup.raw") {
        "text.literal"
    } else if is("markup.list") {
        "punctuation.list_marker"
    } else if is("punctuation.section") || is("punctuation.definition.block") {
        "punctuation.bracket"
    } else if is("punctuation.separator") || is("punctuation.terminator") {
        "punctuation.delimiter"
    } else if is("punctuation") {
        "punctuation"
    } else {
        return None;
    };
    Some(name)
}

/// Turns the highlights overlapping `range` into gap-free style runs.
///
/// `highlights` is ordered and non-overlapping, so the first candidate is found
/// by binary search instead of scanning the whole document on every frame.
fn resolve_styles(
    highlights: &[(Range<usize>, &'static str)],
    range: &Range<usize>,
    resolver: &dyn HighlightStyleResolver,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let first = highlights.partition_point(|(highlight, _)| highlight.end <= range.start);
    let mut runs = Vec::new();
    let mut cursor = range.start;

    for (highlight, name) in &highlights[first..] {
        if highlight.start >= range.end {
            break;
        }
        let start = highlight.start.max(range.start);
        let end = highlight.end.min(range.end);
        if start >= end || end <= cursor {
            continue;
        }
        if cursor < start {
            runs.push((cursor..start, HighlightStyle::default()));
        }
        runs.push((start..end, resolver.style(name).unwrap_or_default()));
        cursor = end;
    }

    if cursor < range.end {
        runs.push((cursor..range.end, HighlightStyle::default()));
    }
    runs
}

struct SyntectInputHighlighter {
    language: SharedString,
    document: Rc<RefCell<Document>>,
    /// Whether highlights were drawn that the rest of the parse may change.
    awaited: Rc<Cell<bool>>,
    folds: Rc<RefCell<Vec<FoldRange>>>,
    parse_task: Option<Task<()>>,
    fold_task: Option<Task<()>>,
}

impl SyntectInputHighlighter {
    fn new(language: &str, syntax: &'static SyntaxReference) -> Self {
        Self {
            language: language.to_owned().into(),
            document: Rc::new(RefCell::new(Document::new(syntax, Rope::new()))),
            awaited: Rc::default(),
            folds: Rc::default(),
            parse_task: None,
            fold_task: None,
        }
    }

    /// Highlights the document after a change: at once what fits the budget,
    /// the rest in the background.
    fn parse(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<EditorState>,
        first: bool,
    ) {
        let budget = if first {
            FIRST_PARSE_BUDGET
        } else {
            EDIT_PARSE_BUDGET
        };
        let started = Instant::now();
        // Replacing the task drops the previous one: a slice still being parsed
        // is of the text before this change.
        self.parse_task = None;
        // The editor draws the change by itself, and that sets this again.
        self.awaited.set(false);
        if self
            .document
            .borrow_mut()
            .parse(|| started.elapsed() >= budget)
        {
            return;
        }
        self.parse_rest(window, cx);
    }

    /// Goes on with the parse in slices, and has the editor draw again when
    /// they change what it drew.
    fn parse_rest(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<EditorState>) {
        let document = self.document.clone();
        let awaited = self.awaited.clone();
        self.parse_task = Some(cx.spawn_in(window, async move |entity, cx| {
            loop {
                let complete = if cfg!(target_family = "wasm") {
                    // Without threads the background is this same thread, only
                    // two turns of the event loop away instead of one.
                    yield_now().await;
                    let started = Instant::now();
                    document
                        .borrow_mut()
                        .parse(|| started.elapsed() >= PARSE_SLICE)
                } else {
                    let mut slice = document.borrow().clone();
                    let (slice, complete) = cx
                        .background_executor()
                        .spawn(async move {
                            let started = Instant::now();
                            let complete = slice.parse(|| started.elapsed() >= PARSE_SLICE);
                            (slice, complete)
                        })
                        .await;
                    *document.borrow_mut() = slice;
                    complete
                };
                // A redraw asks for the highlights again, and sets this again
                // while they may still change.
                if awaited.take() && entity.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
                if complete {
                    break;
                }
            }
        }));
    }

    fn update_folds(
        &mut self,
        text: &Rope,
        folding: bool,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<EditorState>,
    ) {
        self.fold_task = None;
        if !folding || text.len() <= SYNC_FOLD_MAX_BYTES {
            *self.folds.borrow_mut() = if folding {
                brace_fold_ranges(&text.to_string())
            } else {
                Vec::new()
            };
            return;
        }

        let folds = self.folds.clone();
        let text = text.clone();
        self.fold_task = Some(cx.spawn_in(window, async move |entity, cx| {
            cx.background_executor().timer(FOLD_DEBOUNCE).await;
            let folded = cx
                .background_executor()
                .spawn(async move { brace_fold_ranges(&text.to_string()) })
                .await;
            *folds.borrow_mut() = folded.clone();
            let _ = entity.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(folded, cx);
            });
        }));
    }
}

/// Hands the thread back once; the task goes on in its next turn.
async fn yield_now() {
    let mut yielded = false;
    std::future::poll_fn(|cx| {
        if yielded {
            return Poll::Ready(());
        }
        yielded = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

impl InputHighlighter for SyntectInputHighlighter {
    fn language(&self) -> SharedString {
        self.language.clone()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        folding: bool,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<EditorState>,
    ) {
        let first = {
            let mut document = self.document.borrow_mut();
            // A new text in place of the old one is drawn for the first time.
            let first = edit.is_none_or(|edit| {
                edit.start_byte == 0 && edit.old_end_byte == document.text.len()
            });
            match edit {
                Some(edit) => document.edit([&edit], text),
                None => *document = Document::new(document.syntax, text.clone()),
            }
            first
        };
        self.parse(window, cx, first);
        self.update_folds(text, folding, window, cx);
    }

    fn update_batch(
        &mut self,
        edits: &[(InputEdit, Rope)],
        folding: bool,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<EditorState>,
    ) {
        let Some((_, text)) = edits.last() else {
            return;
        };
        self.document
            .borrow_mut()
            .edit(edits.iter().map(|(edit, _)| edit), text);
        self.parse(window, cx, false);
        self.update_folds(text, folding, window, cx);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let document = self.document.borrow();
        if document.may_change(range) {
            self.awaited.set(true);
        }
        resolve_styles(&document.highlights(range), range, resolver)
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        self.folds.borrow().clone()
    }
}

/// Fold candidates from matching braces outside strings and line comments.
///
/// Without a syntax tree this is the structure most languages share; a
/// language that nests by indentation alone gets no candidates.
fn brace_fold_ranges(text: &str) -> Vec<FoldRange> {
    let mut starts = Vec::new();
    let mut ranges = Vec::new();

    for (line_number, line) in text.lines().enumerate() {
        let mut chars = line.chars().peekable();
        let mut quote = None;
        let mut escaped = false;
        while let Some(character) = chars.next() {
            match quote {
                Some(open) => {
                    if escaped {
                        escaped = false;
                    } else if character == '\\' {
                        escaped = true;
                    } else if character == open {
                        quote = None;
                    }
                }
                None => match character {
                    '/' if chars.peek() == Some(&'/') => break,
                    '#' => break,
                    '"' | '\'' | '`' => quote = Some(character),
                    '{' => starts.push(line_number),
                    '}' => {
                        if let Some(start) = starts.pop()
                            && line_number.saturating_sub(start) >= 2
                        {
                            ranges.push(FoldRange::new(start, line_number));
                        }
                    }
                    _ => {}
                },
            }
        }
    }
    ranges.sort_by_key(|range| range.start_line);
    ranges.dedup_by_key(|range| range.start_line);
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(language: &str, code: &str) -> Vec<(&'static str, String)> {
        let syntax = find_syntax(language).expect("a known language");
        parse(syntax, code)
            .into_iter()
            .map(|(range, name)| (name, code[range].to_owned()))
            .collect()
    }

    #[test]
    fn common_fence_names_find_a_syntax() {
        for language in [
            "rust",
            "rs",
            "toml",
            "typescript",
            "ts",
            "tsx",
            "javascript",
            "js",
            "python",
            "py",
            "bash",
            "sh",
            "yaml",
            "yml",
            "json",
            "jsonc",
            "markdown",
            "md",
            "go",
            "c",
            "cpp",
            "csharp",
            "java",
            "kotlin",
            "swift",
            "ruby",
            "html",
            "css",
            "sql",
            "diff",
            "make",
            "dockerfile",
            "zig",
            "lua",
            "php",
        ] {
            assert!(
                find_syntax(language).is_some(),
                "`{language}` has no syntax"
            );
        }
        assert!(
            find_syntax("text").is_none(),
            "plain text is not highlighted"
        );
        assert!(find_syntax("no-such-language").is_none());
    }

    #[test]
    fn scopes_map_onto_the_themes_highlight_names() {
        let toml = names(
            "toml",
            "[package]\nname = \"demo\" # the name\nversion = 1\n",
        );
        assert!(
            toml.contains(&("string", "\"demo\"".to_owned())),
            "{toml:?}"
        );
        assert!(
            toml.iter()
                .any(|(name, text)| *name == "comment" && text.contains("the name"))
        );
        assert!(toml.contains(&("number", "1".to_owned())), "{toml:?}");

        let rust = names("rust", "fn main() { let x = 42; }\n");
        assert!(rust.contains(&("keyword", "fn".to_owned())), "{rust:?}");
        assert!(rust.contains(&("function", "main".to_owned())), "{rust:?}");
        assert!(rust.contains(&("number", "42".to_owned())), "{rust:?}");
    }

    #[test]
    fn style_runs_cover_the_range_without_gaps() {
        struct Named;
        impl HighlightStyleResolver for Named {
            fn style(&self, _: &str) -> Option<HighlightStyle> {
                Some(HighlightStyle::default())
            }
        }
        let runs = resolve_styles(&[(2..4, "keyword"), (6..8, "string")], &(0..10), &Named);
        let ranges: Vec<_> = runs.into_iter().map(|(range, _)| range).collect();
        assert_eq!(ranges, vec![0..2, 2..4, 4..6, 6..8, 8..10]);
    }

    /// A text and its document, changed together the way the editor does it.
    struct Edited {
        syntax: &'static SyntaxReference,
        text: Rope,
        document: Document,
    }

    impl Edited {
        fn new(language: &str, text: &str) -> Self {
            let syntax = find_syntax(language).expect("a known language");
            let text = Rope::from_str(text);
            let document = Document::new(syntax, text.clone());
            Self {
                syntax,
                text,
                document,
            }
        }

        fn change(&mut self, range: Range<usize>, new_text: &str) -> InputEdit {
            let old = self.text.clone();
            self.text.replace(range.clone(), new_text);
            let new_end = range.start + new_text.len();
            InputEdit {
                start_byte: range.start,
                old_end_byte: range.end,
                new_end_byte: new_end,
                start_position: old.offset_to_point(range.start),
                old_end_position: old.offset_to_point(range.end),
                new_end_position: self.text.offset_to_point(new_end),
            }
        }

        fn edit(&mut self, range: Range<usize>, new_text: &str) {
            let edit = self.change(range, new_text);
            self.document.edit([&edit], &self.text);
        }

        /// How many lines were parsed to bring the highlights up to date.
        fn parse(&mut self) -> usize {
            let before = self.document.parsed_lines;
            assert!(self.document.parse(|| false));
            self.document.parsed_lines - before
        }

        #[track_caller]
        fn assert_matches_a_full_parse(&self) {
            assert_eq!(
                self.document.highlights(&(0..self.text.len())),
                parse(self.syntax, &self.text.to_string()),
                "{}",
                self.text
            );
        }
    }

    /// A text of `count` lines, without an ending after the last one.
    fn items(count: usize) -> String {
        (1..=count)
            .map(|i| format!("const item{i} = item({i}, \"item\");"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Always the same numbers, so a failure repeats.
    struct Numbers(u64);

    impl Numbers {
        fn below(&mut self, limit: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) % limit.max(1) as u64) as usize
        }
    }

    #[test]
    fn highlights_after_edits_are_those_of_a_full_parse() {
        let typescript = concat!(
            "/** Docs. */\nimport { a } from \"./a\";\r\n\n",
            "export const text = `first ${a({ b: `inner` })}\n  second // not a comment\n`;\n",
            "/* a comment\n   over lines */\nfunction f<T>(x: T): string {\n",
            "  const re = /[a-z]+/g; // é ünicode 漢字\n  return x ? \"да\" : 'no';\n}\n",
            "class A {\n  #b = 0x1f;\n  get c() { return this.#b; }\n}\n/* never closed\n",
            "const last = 1;\n",
        );
        let rust = concat!(
            "//! Docs.\nfn main() {\n    let s = r#\"raw\n  \" still raw\n\"#;\n",
            "    /* outer /* inner */ still outer */\n    println!(\"{s}\");\n}\n",
        );
        let markdown = concat!(
            "# Title\n\nSome *text* and `code`.\n\n```rust\nfn a() {}\n```\n\n",
            "- one\n- two\n\n```js\nlet unclosed = `\n",
        );
        let pieces = [
            "x",
            "\n",
            "\r\n",
            "{",
            "}",
            "`",
            "\"",
            "'",
            "/*",
            "*/",
            "//",
            "${",
            "```\n",
            "é",
            "漢",
            "const a = 1;\n",
            "/* one\n two */\n",
            "",
        ];

        let mut numbers = Numbers(7);
        for (language, source) in [
            ("typescript", typescript),
            ("tsx", typescript),
            ("rust", rust),
            ("markdown", markdown),
        ] {
            for repeat in [1, 5] {
                let mut edited = Edited::new(language, &source.repeat(repeat));
                for _ in 0..60 {
                    let mut offsets = [0, 0].map(|_| {
                        let offset = numbers.below(edited.text.len() + 1);
                        edited.text.floor_char_boundary(offset)
                    });
                    offsets.sort_unstable();
                    let [start, mut end] = offsets;
                    if numbers.below(4) > 0 {
                        // Mostly an insertion, or a few characters replaced.
                        let near = (start + numbers.below(4)).min(edited.text.len());
                        end = end.min(edited.text.ceil_char_boundary(near));
                    }
                    edited.edit(start..end, pieces[numbers.below(pieces.len())]);

                    // The next edit often finds the last one parsed in part.
                    let mut lines = numbers.below(24);
                    edited.document.parse(|| {
                        lines = lines.saturating_sub(1);
                        lines == 0
                    });
                    if numbers.below(3) == 0 {
                        edited.parse();
                        edited.assert_matches_a_full_parse();
                    }
                }
                edited.parse();
                edited.assert_matches_a_full_parse();
            }
        }
    }

    #[test]
    fn a_letter_parses_its_block_and_not_the_document() {
        let count = 2_000;
        let mut edited = Edited::new("typescript", &items(count));
        assert_eq!(edited.parse(), count);

        let limit = BLOCK_LINES + BLOCK_LINES / 2;
        for line in [0, count / 2, count - 1] {
            let offset = edited.text.line_start_offset(line) + "const it".len();
            edited.edit(offset..offset, "x");
            let parsed = edited.parse();
            assert!(
                parsed <= limit,
                "{parsed} lines for a letter on line {line}"
            );
        }
        edited.assert_matches_a_full_parse();
    }

    #[test]
    fn changing_every_line_at_once_parses_each_line_once() {
        let count = 500;
        let mut edited = Edited::new("typescript", &items(count));
        edited.parse();

        let edits: Vec<InputEdit> = (0..count)
            .rev()
            .map(|line| {
                let offset = edited.text.line_start_offset(line);
                edited.change(offset..offset, "  ")
            })
            .collect();
        edited.document.edit(&edits, &edited.text);
        assert_eq!(edited.parse(), count);
        edited.assert_matches_a_full_parse();
    }

    #[test]
    fn a_parse_stops_after_the_line_that_ran_out_of_time() {
        let mut edited = Edited::new("typescript", &format!("/*\n{}", items(100)));
        let mut turns = 0;
        while !edited.document.parse(|| true) {
            turns += 1;
            assert_eq!(edited.document.parsed_lines, turns);
        }
        assert_eq!(edited.document.parsed_lines, 101);
        edited.assert_matches_a_full_parse();
    }

    #[test]
    fn an_edit_shifts_later_highlights_and_drops_touched_ones() {
        let mut edited = Edited::new("typescript", "const a = \"b\"; let c;\nlet d;\n");
        edited.parse();
        let highlighted = |edited: &Edited| -> Vec<String> {
            let all = edited.document.highlights(&(0..edited.text.len()));
            all.into_iter()
                .filter(|(_, name)| matches!(*name, "keyword" | "string"))
                .map(|(range, _)| edited.text.slice(range).to_string())
                .collect()
        };
        assert_eq!(highlighted(&edited), ["const", "\"b\"", "let", "let"]);

        // Before anything is parsed again.
        edited.edit(11..11, "bbb");
        assert_eq!(highlighted(&edited), ["const", "let", "let"]);
        edited.edit(5..6, "\n\n");
        assert_eq!(highlighted(&edited), ["const", "let", "let"]);
    }

    #[test]
    fn an_edit_of_another_text_starts_the_document_over() {
        let mut edited = Edited::new("typescript", "const a = 1;\n");
        edited.parse();
        edited.text = Rope::from_str(&items(40));
        edited.edit(100..100, "x");
        edited.parse();
        edited.assert_matches_a_full_parse();
    }

    #[test]
    fn a_line_too_long_to_draw_highlighted_is_not_parsed() {
        let long = format!("const long = \"{}\"; /*\n", "x".repeat(MAX_LINE_BYTES));
        let mut edited = Edited::new("typescript", &format!("{long}let a;\n"));
        edited.parse();
        assert_eq!(
            edited.document.highlights(&(0..long.len())),
            Highlights::new()
        );
        assert_eq!(
            edited.document.highlights(&(long.len()..long.len() + 1))[0].1,
            "keyword"
        );
    }

    mod in_an_editor {
        use gpui::{
            AppContext as _, Entity, IntoElement, ParentElement as _, Render, Styled as _,
            TestAppContext, VisualTestContext, Window, div,
        };

        use super::*;
        use crate::input::Editor;

        struct Harness {
            state: Entity<EditorState>,
        }

        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().size_full().child(Editor::new(&self.state))
            }
        }

        /// Colors no name twice, so a style says which name it came from.
        struct Named;

        impl HighlightStyleResolver for Named {
            fn style(&self, name: &str) -> Option<HighlightStyle> {
                (name == "keyword").then(|| HighlightStyle {
                    fade_out: Some(0.5),
                    ..Default::default()
                })
            }
        }

        fn highlighter(
            cx: &mut TestAppContext,
        ) -> (
            Entity<EditorState>,
            SyntectInputHighlighter,
            &mut VisualTestContext,
        ) {
            cx.update(crate::init);
            let (harness, cx) = cx.add_window_view(|window, cx| Harness {
                state: cx.new(|cx| EditorState::new(window, cx)),
            });
            let state = cx.update(|_, cx| harness.read(cx).state.clone());
            let syntax = find_syntax("typescript").expect("a known language");
            (
                state,
                SyntectInputHighlighter::new("typescript", syntax),
                cx,
            )
        }

        fn is_keyword(highlighter: &SyntectInputHighlighter, range: Range<usize>) -> bool {
            let styles = highlighter.styles(&range, &Named);
            styles.len() == 1 && styles[0].1.fade_out.is_some()
        }

        /// The clock never moves here, so nothing may wait out a pause in
        /// typing either.
        #[gpui::test]
        fn a_large_text_is_highlighted_to_its_end_and_an_edit_at_once(cx: &mut TestAppContext) {
            let (state, mut highlighter, cx) = highlighter(cx);
            let mut edited = Edited::new("typescript", &items(2_000));
            assert!(edited.text.len() > SYNC_FOLD_MAX_BYTES);

            cx.update(|window, cx| {
                state.update(cx, |_, cx| {
                    highlighter.update(None, &edited.text, false, window, cx)
                });
            });
            assert!(
                is_keyword(&highlighter, 0..5),
                "the top is not left for later"
            );
            cx.cx.run_until_parked();
            let last = edited.text.line_start_offset(1_999);
            assert!(is_keyword(&highlighter, last..last + 5));

            let parsed = highlighter.document.borrow().parsed_lines;
            let line = edited.text.line_start_offset(1_000);
            let edit = edited.change(line..line, "let a; ");
            cx.update(|window, cx| {
                state.update(cx, |_, cx| {
                    highlighter.update(Some(edit), &edited.text, false, window, cx)
                });
            });
            cx.cx.run_until_parked();
            assert!(is_keyword(&highlighter, line..line + 3));
            assert!(highlighter.document.borrow().parsed_lines - parsed <= 2 * BLOCK_LINES);
        }

        /// An edit above the lines on screen: they are not stale yet when they
        /// are drawn, so the redraw has to come from the parse reaching them.
        #[gpui::test]
        fn lines_drawn_before_the_parse_reached_them_are_drawn_again(cx: &mut TestAppContext) {
            let (state, mut highlighter, cx) = highlighter(cx);
            let mut edited = Edited::new("typescript", &items(2_000));
            cx.update(|window, cx| {
                state.update(cx, |_, cx| {
                    highlighter.update(None, &edited.text, false, window, cx)
                });
            });
            cx.cx.run_until_parked();
            let redraws = Rc::new(Cell::new(0));
            let _subscription = cx.update(|_, cx| {
                let redraws = redraws.clone();
                cx.observe(&state, move |_, _| redraws.set(redraws.get() + 1))
            });

            let edit = edited.change(0..0, "/* {");
            let (top, bottom) = (
                0..10,
                edited.text.line_start_offset(1_999)..edited.text.len(),
            );
            // The first block is parsed, so what is left lies below it.
            highlighter
                .document
                .borrow_mut()
                .edit([&edit], &edited.text);
            let mut lines = 0;
            highlighter.document.borrow_mut().parse(|| {
                lines += 1;
                lines == 2 * BLOCK_LINES
            });
            assert!(!highlighter.document.borrow().may_change(&top));
            assert!(highlighter.document.borrow().may_change(&bottom));

            assert!(is_keyword(&highlighter, bottom.start..bottom.start + 5));
            assert!(highlighter.awaited.get());
            assert_eq!(redraws.get(), 0);
            cx.update(|window, cx| {
                state.update(cx, |_, cx| highlighter.parse_rest(window, cx));
            });
            cx.cx.run_until_parked();
            assert_eq!(redraws.get(), 1, "once: nothing here draws in between");
            assert!(!is_keyword(&highlighter, bottom.start..bottom.start + 5));
            assert!(!highlighter.awaited.get(), "nothing is left to change");
        }

        #[gpui::test]
        fn a_change_of_many_lines_is_parsed_once(cx: &mut TestAppContext) {
            let (state, mut highlighter, cx) = highlighter(cx);
            let count = 500;
            let mut edited = Edited::new("typescript", &items(count));
            cx.update(|window, cx| {
                state.update(cx, |_, cx| {
                    highlighter.update(None, &edited.text, false, window, cx)
                });
            });
            cx.cx.run_until_parked();

            let parsed = highlighter.document.borrow().parsed_lines;
            let edits: Vec<(InputEdit, Rope)> = (0..count)
                .map(|line| {
                    let offset = edited.text.line_start_offset(line);
                    (edited.change(offset..offset, "  "), edited.text.clone())
                })
                .collect();
            cx.update(|window, cx| {
                state.update(cx, |_, cx| {
                    highlighter.update_batch(&edits, false, window, cx)
                });
            });
            cx.cx.run_until_parked();
            assert_eq!(highlighter.document.borrow().parsed_lines - parsed, count);
            assert_eq!(
                highlighter
                    .document
                    .borrow()
                    .highlights(&(0..edited.text.len())),
                parse(edited.syntax, &edited.text.to_string())
            );
        }
    }

    #[test]
    fn braces_outside_strings_and_comments_fold() {
        let folds = brace_fold_ranges("fn a() {\n  let s = \"{\";\n  // }\n}\n");
        assert_eq!(folds, vec![FoldRange::new(0, 3)]);
    }
}
