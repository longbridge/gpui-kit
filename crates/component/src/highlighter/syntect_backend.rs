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
    borrow::Cow,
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
    parsing::{Scope, ScopeStack, SyntaxReference, SyntaxSet},
    util::LinesWithEndings,
};
use web_time::Instant;

use super::syntect_parser::{LineParser, Matches, usual_matches};

/// Deserializing the syntax set takes tens of milliseconds, so it happens once,
/// on the first highlight, and is shared by every highlighter after that.
static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// Lines between two saved parser states: about what one edit parses again.
const BLOCK_LINES: usize = 16;
/// How many blocks back a state is looked for before a block gets its own.
const SHARED_STATE_BLOCKS: usize = 128;
/// The editor draws longer lines without highlights. Syntect cannot stop inside
/// a line, so they are not parsed either: the scopes before one go on after it.
const MAX_LINE_BYTES: usize = 10_000;

/// How long an edit may parse the blocks it touched, see [`edit_budget`], and the
/// first highlight of a document its top. What is left goes to the background,
/// and with an edit so does everything below it.
const EDIT_PARSE_BUDGET: Duration = Duration::from_millis(4);
const FIRST_PARSE_BUDGET: Duration = Duration::from_millis(24);
/// How long the rest is parsed at a time. A browser page does it on its own
/// thread, which has to draw and take input in between.
const PARSE_SLICE: Duration = Duration::from_millis(16);
/// For a parse that goes on wherever there is something to parse.
const WHOLE_TEXT: Range<usize> = 0..usize::MAX;

/// Documents up to this size parse the blocks an edit touched and find their fold
/// candidates on the keystroke. A larger one leaves the blocks to the background,
/// if there are threads, and keeps its old candidates until typing pauses.
const SYNC_PARSE_MAX_BYTES: usize = 64 * 1024;
const FOLD_DEBOUNCE: Duration = Duration::from_millis(150);

/// Highlight names, ordered and non-overlapping.
type Highlights = Vec<(Range<usize>, &'static str)>;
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
    resolve_styles(
        [(0, parse(syntax, code).as_slice())],
        &(0..code.len()),
        resolver,
    )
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
fn parse(syntax: &'static SyntaxReference, text: &str) -> Highlights {
    let mut state = LineState::new(syntax);
    let mut names = ScopeNames::new();
    let mut matches = usual_matches();
    let mut highlights = Highlights::new();
    let mut offset = 0;
    for line in LinesWithEndings::from(text) {
        for (range, name) in state.parse_line(line.into(), &mut names, &mut matches) {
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

/// What the parser carries from one line to the next.
#[derive(Clone, PartialEq, Eq)]
struct LineState {
    /// `None` leaves the text without highlights.
    parser: Option<LineParser>,
    scopes: ScopeStack,
}

impl LineState {
    fn new(syntax: &'static SyntaxReference) -> Self {
        Self {
            parser: LineParser::new(&SYNTAXES, syntax),
            scopes: ScopeStack::new(),
        }
    }

    /// Highlights of `line`, given with its line ending, from its start.
    fn parse_line(
        &mut self,
        line: Cow<'_, str>,
        names: &mut ScopeNames,
        matches: &mut Matches,
    ) -> Highlights {
        let line_len = line.len();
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

        // A line that cannot be parsed keeps the scopes it started with; the
        // next line starts over from them rather than losing the document.
        if let Some(operations) = self
            .parser
            .as_mut()
            .and_then(|parser| parser.parse_line(line, matches))
        {
            let mut cursor = 0;
            for (index, operation) in operations {
                push(cursor..index, &self.scopes);
                let _ = self.scopes.apply(&operation);
                cursor = index;
            }
            push(cursor..line_len, &self.scopes);
        }
        highlights
    }
}

/// Consecutive lines and the state in front of the first of them.
#[derive(Clone)]
struct Block {
    /// Where the block starts in the text. It ends where the next one starts.
    start: usize,
    state: Arc<LineState>,
    /// Counted from the start of the block, so an edit further up leaves them
    /// as they are. None of them goes over the end of a line.
    highlights: Arc<[(Range<usize>, &'static str)]>,
    /// The lines are still to be parsed from `state`; until then they keep the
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
/// Clones share what their blocks hold, so the background parses a copy.
#[derive(Clone)]
struct Document {
    syntax: &'static SyntaxReference,
    text: Rope,
    /// In the order of the text, never empty, the first one from its start.
    blocks: Vec<Block>,
    /// The first stale block, or how many blocks there are. Only
    /// [`Self::update_first_stale`] changes it.
    first_stale: usize,
    names: ScopeNames,
    /// What the tests hold to a limit, instead of the time it took.
    #[cfg(test)]
    parsed_lines: usize,
    #[cfg(test)]
    search_steps: Cell<usize>,
}

impl Document {
    fn new(syntax: &'static SyntaxReference, text: Rope) -> Self {
        Self {
            syntax,
            text,
            blocks: vec![Block {
                start: 0,
                state: Arc::new(LineState::new(syntax)),
                highlights: Arc::default(),
                stale: true,
            }],
            first_stale: 0,
            names: ScopeNames::new(),
            #[cfg(test)]
            parsed_lines: 0,
            #[cfg(test)]
            search_steps: Cell::default(),
        }
    }

    /// Follows `edits`, made one after another, to `text`. Returns the part of
    /// it they reach over.
    fn edit<'a>(
        &mut self,
        edits: impl IntoIterator<Item = &'a InputEdit>,
        text: &Rope,
    ) -> Range<usize> {
        let mut len = self.text.len();
        let mut edited: Option<Range<usize>> = None;
        self.text = text.clone();
        for edit in edits {
            if edit.start_byte > edit.old_end_byte.min(edit.new_end_byte) || edit.old_end_byte > len
            {
                len = usize::MAX;
                break;
            }
            self.edit_blocks(edit);
            len = len - edit.old_end_byte + edit.new_end_byte;
            edited = Some(match edited {
                Some(edited) => {
                    let end = if edited.end >= edit.old_end_byte {
                        edited.end - edit.old_end_byte + edit.new_end_byte
                    } else {
                        edit.new_end_byte
                    };
                    edited.start.min(edit.start_byte)..end
                }
                None => edit.start_byte..edit.new_end_byte,
            });
        }
        if len != text.len() {
            // The edits are of a text this document has not seen.
            *self = Self::new(self.syntax, text.clone());
            return 0..text.len();
        }
        edited.unwrap_or(0..0)
    }

    /// Makes one stale block of those `edit` touched. What did not change in it
    /// keeps its highlights, so typing in a word does not take its color away
    /// while the block waits for its parse.
    fn edit_blocks(&mut self, edit: &InputEdit) {
        let moved = |offset: usize| offset - edit.old_end_byte + edit.new_end_byte;
        let first = self.block_at(edit.start_byte);
        let last = self.block_at(edit.old_end_byte);
        let (start, last_start) = (self.blocks[first].start, self.blocks[last].start);

        let before = self.blocks[first]
            .highlights
            .iter()
            .map(|(range, name)| (range.start..range.end.min(edit.start_byte - start), *name))
            .take_while(|(range, _)| range.start < range.end);
        let after = self.blocks[last]
            .highlights
            .iter()
            .filter(|(range, _)| last_start + range.end > edit.old_end_byte)
            .map(|(range, name)| {
                let from = (last_start + range.start).max(edit.old_end_byte);
                let to = last_start + range.end;
                (moved(from) - start..moved(to) - start, *name)
            });
        self.blocks[first].highlights = before.chain(after).collect();
        self.blocks[first].stale = true;
        self.blocks.drain(first + 1..=last);
        for block in &mut self.blocks[first + 1..] {
            block.start = moved(block.start);
        }
        self.update_first_stale(first);
    }

    /// Finds the first stale block again after the blocks from `changed` on
    /// have changed.
    fn update_first_stale(&mut self, changed: usize) {
        let from = self.first_stale.min(changed);
        let parsed = self.blocks[from..].iter().take_while(|block| !block.stale);
        self.first_stale = from + parsed.count();
    }

    /// The block `offset` is in.
    fn block_at(&self, offset: usize) -> usize {
        self.blocks_until(|start| start <= offset).saturating_sub(1)
    }

    /// How many blocks from the top have a start that `is_before` holds for.
    fn blocks_until(&self, is_before: impl Fn(usize) -> bool) -> usize {
        self.blocks.partition_point(|block| {
            #[cfg(test)]
            self.search_steps.set(self.search_steps.get() + 1);
            is_before(block.start)
        })
    }

    /// Parses the stale blocks that `within` touches, from the top, until
    /// `out_of_time`, asked after every line. Returns whether nothing is stale
    /// any more, anywhere.
    fn parse(&mut self, within: Range<usize>, mut out_of_time: impl FnMut() -> bool) -> bool {
        let first = self.block_at(within.start).max(self.first_stale);
        let mut index = first;
        let mut matches = usual_matches();
        while let Some(block) = self.blocks.get(index)
            && block.start <= within.end
        {
            if block.stale && self.parse_block(index, &mut matches, &mut out_of_time) {
                break;
            }
            index += 1;
        }
        self.update_first_stale(first);
        self.first_stale == self.blocks.len()
    }

    /// Parses one block. Its lines after [`BLOCK_LINES`], and the ones there was
    /// no time for, become a block of their own. Returns whether time ran out.
    fn parse_block(
        &mut self,
        index: usize,
        matches: &mut Matches,
        out_of_time: &mut impl FnMut() -> bool,
    ) -> bool {
        let block = &self.blocks[index];
        let first_row = self.text.offset_to_point(block.start).row;
        let end_row = match self.blocks.get(index + 1) {
            Some(next) => self.text.offset_to_point(next.start).row,
            None => self.text.lines_len(),
        };
        // A block a few lines were added to stays whole rather than leaving a
        // tiny one behind.
        let last_row = if end_row - first_row > BLOCK_LINES + BLOCK_LINES / 2 {
            first_row + BLOCK_LINES
        } else {
            end_row
        };

        let mut state = (*block.state).clone();
        let mut highlights = Highlights::new();
        let mut row = first_row;
        let mut stopped = false;
        while row < last_row && !stopped {
            let line = self.text.line_start_offset(row)..self.text.line_start_offset(row + 1);
            if !line.is_empty() && line.len() <= MAX_LINE_BYTES {
                let offset = line.start.saturating_sub(block.start);
                let line = self.text.slice(line).to_string();
                let parsed = state
                    .parse_line(line.into(), &mut self.names, matches)
                    .into_iter();
                highlights.extend(
                    parsed.map(|(range, name)| (offset + range.start..offset + range.end, name)),
                );
            }
            row += 1;
            stopped = out_of_time();
        }
        #[cfg(test)]
        {
            self.parsed_lines += row - first_row;
        }

        let state = self.shared_state(index, state);
        if row < end_row {
            let start = self.text.line_start_offset(row);
            let block = &self.blocks[index];
            let parsed = start - block.start;
            let rest = Block {
                start,
                state,
                highlights: block
                    .highlights
                    .iter()
                    .filter(|(range, _)| range.start >= parsed)
                    .map(|(range, name)| (range.start - parsed..range.end - parsed, *name))
                    .collect(),
                stale: true,
            };
            self.blocks.insert(index + 1, rest);
        } else if let Some(next) = self.blocks.get_mut(index + 1)
            && next.state != state
        {
            next.state = state;
            next.stale = true;
        }
        let block = &mut self.blocks[index];
        block.highlights = highlights.into();
        block.stale = false;
        stopped
    }

    /// `state`, found after the block at `index`. Most blocks have one of a few
    /// states in front, so one close by often has the same to share.
    fn shared_state(&self, index: usize, state: LineState) -> Arc<LineState> {
        let near = index.saturating_sub(SHARED_STATE_BLOCKS)..self.blocks.len().min(index + 2);
        match self.blocks[near]
            .iter()
            .rev()
            .find(|block| *block.state == state)
        {
            Some(block) => block.state.clone(),
            // A clone leaves out the room the parser made to push more.
            None => Arc::new(state.clone()),
        }
    }

    /// Whether parsing the rest may change the highlights of `range`: a parse
    /// goes down from a stale line and never changes anything above it.
    fn may_change(&self, range: &Range<usize>) -> bool {
        self.blocks
            .get(self.first_stale)
            .is_some_and(|block| block.start < range.end)
    }

    /// The blocks that `range` touches, which are all that drawing it looks at.
    fn blocks_in(&self, range: &Range<usize>) -> &[Block] {
        let first = self.block_at(range.start);
        let end = self.blocks_until(|start| start < range.end);
        &self.blocks[first..end.max(first)]
    }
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
/// `parts` are in the order of the text, each with the offset that its
/// highlights are counted from.
fn resolve_styles<'a>(
    parts: impl IntoIterator<Item = (usize, &'a [(Range<usize>, &'static str)])>,
    range: &Range<usize>,
    resolver: &dyn HighlightStyleResolver,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut runs = Vec::new();
    let mut cursor = range.start;

    for (offset, highlights) in parts {
        // `highlights` is ordered and non-overlapping, so the first candidate is
        // found by binary search instead of scanning all of them on every frame.
        let first =
            highlights.partition_point(|(highlight, _)| offset + highlight.end <= range.start);

        for (highlight, name) in &highlights[first..] {
            if offset + highlight.start >= range.end {
                break;
            }
            let start = (offset + highlight.start).max(range.start);
            let end = (offset + highlight.end).min(range.end);
            if start >= end || end <= cursor {
                continue;
            }
            if cursor < start {
                runs.push((cursor..start, HighlightStyle::default()));
            }
            runs.push((start..end, resolver.style(name).unwrap_or_default()));
            cursor = end;
        }
    }

    if cursor < range.end {
        runs.push((cursor..range.end, HighlightStyle::default()));
    }
    runs
}

/// How long an edit may parse on the keystroke, or `None` for not at all: with
/// threads a large document only moves its highlights there, so that a letter
/// costs next to nothing however slow the grammar is.
fn edit_budget(text: &Rope) -> Option<Duration> {
    let later = cfg!(not(target_family = "wasm")) && text.len() > SYNC_PARSE_MAX_BYTES;
    (!later).then_some(EDIT_PARSE_BUDGET)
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

    /// Highlights the document after a change: `now` at once, as far as the
    /// budget goes if there is one, the rest in the background.
    fn parse(
        &mut self,
        now: Range<usize>,
        budget: Option<Duration>,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<EditorState>,
    ) {
        let started = Instant::now();
        // Replacing the task drops the previous one: a slice still being parsed
        // is of the text before this change.
        self.parse_task = None;
        // The editor draws the change by itself, and that sets this again.
        self.awaited.set(false);
        if let Some(budget) = budget
            && self
                .document
                .borrow_mut()
                .parse(now, || started.elapsed() >= budget)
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
                        .parse(WHOLE_TEXT, || started.elapsed() >= PARSE_SLICE)
                } else {
                    let mut slice = document.borrow().clone();
                    let (slice, complete) = cx
                        .background_executor()
                        .spawn(async move {
                            let started = Instant::now();
                            let complete =
                                slice.parse(WHOLE_TEXT, || started.elapsed() >= PARSE_SLICE);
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
        if !folding || text.len() <= SYNC_PARSE_MAX_BYTES {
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
        let (now, budget) = {
            let mut document = self.document.borrow_mut();
            match edit {
                // A new text in place of the old one is drawn for the first time.
                Some(edit) if edit.start_byte > 0 || edit.old_end_byte < document.text.len() => {
                    (document.edit([&edit], text), edit_budget(text))
                }
                _ => {
                    *document = Document::new(document.syntax, text.clone());
                    (WHOLE_TEXT, Some(FIRST_PARSE_BUDGET))
                }
            }
        };
        self.parse(now, budget, window, cx);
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
        let now = self
            .document
            .borrow_mut()
            .edit(edits.iter().map(|(edit, _)| edit), text);
        self.parse(now, edit_budget(text), window, cx);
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
        let parts = document
            .blocks_in(range)
            .iter()
            .map(|block| (block.start, &*block.highlights));
        resolve_styles(parts, range, resolver)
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
    fn a_line_whose_contexts_replace_each_other_ends() {
        // Syntect's own parser never returns from one of the lines of each.
        for (language, code, highlight) in [
            ("js", "i++ /* next */\nlet\n", ("comment", "/* next */")),
            ("js", "return x /* a\nb */\n", ("comment", "/* a\nb */")),
            ("html", "<script>\na /* d\n", ("comment", "/* d\n")),
            ("markdown", "<script>\na /* d\n", ("comment", "/* d\n")),
            ("scala", "class a@&\nval b = 1\n", ("number", "1")),
        ] {
            let names = names(language, code);
            let expected = (highlight.0, highlight.1.to_owned());
            assert!(names.contains(&expected), "{language}: {names:?}");
        }
    }

    #[test]
    fn a_line_that_loops_again_and_again_ends() {
        let blanks = format!("a{}/* b */\nlet c = 1;\n", " ".repeat(2_000));
        let blanks = names("js", &blanks);
        assert!(
            blanks.contains(&("comment", "/* b */".to_owned())),
            "{blanks:?}"
        );

        // More loops than one line may leave: its end stays plain, the next
        // line does not.
        let comments = format!("a{}\nlet c = 1;\n", " /* b */".repeat(100));
        let comments = names("js", &comments);
        assert!(
            comments.contains(&("number", "1".to_owned())),
            "{comments:?}"
        );
    }

    #[test]
    fn style_runs_cover_the_range_without_gaps() {
        struct Named;
        impl HighlightStyleResolver for Named {
            fn style(&self, _: &str) -> Option<HighlightStyle> {
                Some(HighlightStyle::default())
            }
        }
        let runs = resolve_styles(
            [(0, [(2..4, "keyword"), (6..8, "string")].as_slice())],
            &(0..10),
            &Named,
        );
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

        fn edit(&mut self, range: Range<usize>, new_text: &str) -> Range<usize> {
            let edit = self.change(range, new_text);
            self.document.edit([&edit], &self.text)
        }

        /// How many lines were parsed to bring the highlights up to date.
        fn parse(&mut self) -> usize {
            let before = self.document.parsed_lines;
            assert!(self.document.parse(WHOLE_TEXT, || false));
            self.document.parsed_lines - before
        }

        #[track_caller]
        fn assert_matches_a_full_parse(&self) {
            assert_eq!(
                joined(&self.document, 0..self.text.len()),
                parse(self.syntax, &self.text.to_string()),
                "{}",
                self.text
            );
        }

        /// What the document keeps to find its blocks by.
        #[track_caller]
        fn assert_blocks_are_in_place(&self) {
            let blocks = &self.document.blocks;
            assert_eq!(blocks[0].start, 0);
            assert!(blocks.is_sorted_by(|block, next| block.start < next.start));
            for block in blocks {
                let row = self.text.offset_to_point(block.start).row;
                assert_eq!(self.text.line_start_offset(row), block.start);
            }
            let first_stale = blocks.iter().position(|block| block.stale);
            assert_eq!(
                self.document.first_stale,
                first_stale.unwrap_or(blocks.len())
            );
        }
    }

    /// The highlights of `range` the way [`parse`] gives them, over line ends.
    fn joined(document: &Document, range: Range<usize>) -> Highlights {
        let mut highlights = Highlights::new();
        for block in document.blocks_in(&range) {
            for (highlight, name) in block.highlights.iter() {
                let highlight = block.start + highlight.start..block.start + highlight.end;
                if highlight.end > range.start && highlight.start < range.end {
                    push_highlight(&mut highlights, highlight, name);
                }
            }
        }
        highlights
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
                    let edits: Vec<InputEdit> = (0..1 + numbers.below(3))
                        .map(|_| {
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
                            edited.change(start..end, pieces[numbers.below(pieces.len())])
                        })
                        .collect();
                    let now = edited.document.edit(&edits, &edited.text);
                    edited.assert_blocks_are_in_place();

                    // The next edit often finds the last one parsed in part, at
                    // the edit as on a keystroke, or from the top.
                    let within = [now, WHOLE_TEXT][numbers.below(2)].clone();
                    let mut lines = numbers.below(24);
                    edited.document.parse(within, || {
                        lines = lines.saturating_sub(1);
                        lines == 0
                    });
                    edited.assert_blocks_are_in_place();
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
        while !edited.document.parse(WHOLE_TEXT, || true) {
            turns += 1;
            assert_eq!(edited.document.parsed_lines, turns);
        }
        assert_eq!(edited.document.parsed_lines, 101);
        edited.assert_matches_a_full_parse();
    }

    #[test]
    fn an_edit_shifts_later_highlights_and_leaves_the_new_text_without() {
        let mut edited = Edited::new("typescript", "const a = \"b\"; let c;\nlet d;\n");
        edited.parse();
        let highlighted = |edited: &Edited| -> Vec<String> {
            let all = joined(&edited.document, 0..edited.text.len());
            all.into_iter()
                .filter(|(_, name)| matches!(*name, "keyword" | "string"))
                .map(|(range, _)| edited.text.slice(range).to_string())
                .collect()
        };
        assert_eq!(highlighted(&edited), ["const", "\"b\"", "let", "let"]);

        // Before anything is parsed again.
        edited.edit(11..11, "bbb");
        assert_eq!(highlighted(&edited), ["const", "\"", "b\"", "let", "let"]);
        edited.edit(5..6, "\n\n");
        assert_eq!(highlighted(&edited), ["const", "\"", "b\"", "let", "let"]);
        edited.edit(3..19, "");
        assert_eq!(highlighted(&edited), ["conlet", "let"]);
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
        assert_eq!(joined(&edited.document, 0..long.len()), Highlights::new());
        assert_eq!(
            joined(&edited.document, long.len()..long.len() + 1)[0].1,
            "keyword"
        );
    }

    #[test]
    fn drawing_looks_at_the_lines_drawn_and_not_at_the_document() {
        let steps = |count: usize| {
            let mut edited = Edited::new("typescript", &items(count));
            edited.parse();
            // The end is still to be parsed again.
            let end = edited.text.line_start_offset(count - 1);
            edited.edit(end..end, "/*");

            let [start, end] = [0, 60].map(|line| edited.text.line_start_offset(count / 2 + line));
            let before = edited.document.search_steps.get();
            assert!(!edited.document.may_change(&(start..end)));
            let blocks = edited.document.blocks_in(&(start..end));
            assert!(blocks.len() <= 60 / BLOCK_LINES + 2);
            edited.document.search_steps.get() - before
        };
        let (short, long) = (steps(280), steps(2_240));
        assert!(
            long <= short + 2 * 3,
            "{long} steps for 8 times the lines, {short} before: both ends of what is \
             drawn are found by halving the blocks"
        );
    }

    #[test]
    fn blocks_with_the_same_state_in_front_share_it() {
        let mut edited = Edited::new("typescript", &items(1_000));
        edited.parse();
        let blocks = &edited.document.blocks;
        assert!(blocks.len() > 50);
        assert!(
            blocks[1..]
                .iter()
                .all(|block| Arc::ptr_eq(&block.state, &blocks[1].state)),
            "only the start of the text has a state of its own"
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
        fn a_large_text_is_highlighted_to_its_end_and_leaves_an_edit_for_later(
            cx: &mut TestAppContext,
        ) {
            let (state, mut highlighter, cx) = highlighter(cx);
            let mut edited = Edited::new("typescript", &items(2_000));
            assert!(edited.text.len() > SYNC_PARSE_MAX_BYTES);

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

            let redraws = Rc::new(Cell::new(0));
            let _subscription = cx.update(|_, cx| {
                let redraws = redraws.clone();
                cx.observe(&state, move |_, _| redraws.set(redraws.get() + 1))
            });
            let parsed = highlighter.document.borrow().parsed_lines;
            let line = edited.text.line_start_offset(1_000);
            // The second edit comes before the background is back from the first.
            for (new_text, moved) in [("let a; ", 7), ("let b; ", 14)] {
                let edit = edited.change(line..line, new_text);
                cx.update(|window, cx| {
                    state.update(cx, |_, cx| {
                        highlighter.update(Some(edit), &edited.text, false, window, cx)
                    });
                });
                assert_eq!(highlighter.document.borrow().parsed_lines, parsed);
                assert!(!is_keyword(&highlighter, line..line + 3));
                assert!(
                    is_keyword(&highlighter, line + moved..line + moved + 5),
                    "the rest of the line keeps its highlights"
                );
            }
            assert_eq!(redraws.get(), 0);

            cx.cx.run_until_parked();
            assert!(is_keyword(&highlighter, line..line + 3));
            assert!(is_keyword(&highlighter, line + 7..line + 10));
            assert_eq!(redraws.get(), 1);
            assert!(highlighter.document.borrow().parsed_lines - parsed <= 2 * BLOCK_LINES);
            assert_eq!(
                joined(&highlighter.document.borrow(), 0..edited.text.len()),
                parse(edited.syntax, &edited.text.to_string())
            );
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
            highlighter.document.borrow_mut().parse(WHOLE_TEXT, || {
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
            for count in [500, 2_000] {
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
                    joined(&highlighter.document.borrow(), 0..edited.text.len()),
                    parse(edited.syntax, &edited.text.to_string())
                );
            }
        }

        /// The lines below keep their highlights until the background has the
        /// new ones, and are drawn again then. In a large text so does the line
        /// itself.
        #[gpui::test]
        fn opening_a_comment_parses_its_block_at_most_and_the_rest_later(cx: &mut TestAppContext) {
            let (state, mut highlighter, cx) = highlighter(cx);
            for count in [200, 2_000] {
                let mut edited = Edited::new("typescript", &items(count));
                let large = edited.text.len() > SYNC_PARSE_MAX_BYTES;
                assert_eq!(large, count == 2_000);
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

                let parsed = highlighter.document.borrow().parsed_lines;
                let line = edited.text.line_start_offset(count / 2);
                let edit = edited.change(line..line, "/*");
                cx.update(|window, cx| {
                    state.update(cx, |_, cx| {
                        highlighter.update(Some(edit), &edited.text, false, window, cx)
                    });
                });
                let limit = BLOCK_LINES + BLOCK_LINES / 2;
                let parsed = highlighter.document.borrow().parsed_lines - parsed;
                assert!(parsed <= limit);
                assert_eq!(parsed == 0, large);
                assert!(!is_keyword(&highlighter, line..line + 5));
                let below = edited.text.line_start_offset(count / 2 + limit);
                assert!(is_keyword(&highlighter, below..below + 5));
                assert_eq!(redraws.get(), 0);

                cx.cx.run_until_parked();
                assert!(!is_keyword(&highlighter, line + 2..line + 7));
                assert!(!is_keyword(&highlighter, below..below + 5));
                assert_eq!(redraws.get(), 1);
                assert_eq!(
                    joined(&highlighter.document.borrow(), 0..edited.text.len()),
                    parse(edited.syntax, &edited.text.to_string())
                );
            }
        }
    }

    #[test]
    fn braces_outside_strings_and_comments_fold() {
        let folds = brace_fold_ranges("fn a() {\n  let s = \"{\";\n  // }\n}\n");
        assert_eq!(folds, vec![FoldRange::new(0, 3)]);
    }
}
