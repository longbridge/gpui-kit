//! Snippets in accepted completions: the parser and the tab stops Tab walks through.
//!
//! https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#snippet_syntax

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use gpui::{Context, Window};

use crate::input::{EditorMode, InputBaseState, RopeExt as _, undo_manager::EditIntent};

/// The stop of the field that spans the whole snippet. Tab never goes there.
const WHOLE: u64 = 0;
/// `$0`, visited after every other stop.
const FINAL: u64 = u64::MAX;

/// The text of a snippet without its syntax, and where the tab stops are in it.
#[derive(Debug, PartialEq)]
struct Snippet {
    text: String,
    /// In document order, a field before the ones nested in it. The first one
    /// spans the whole snippet.
    fields: Vec<Field>,
}

/// One place Tab selects. Fields with the same stop are edited together.
#[derive(Debug, PartialEq)]
struct Field {
    stop: u64,
    /// `None` once an edit replaced the text around the field.
    range: Option<Range<usize>>,
    /// The index of the field this one is nested in. The field of a whole snippet
    /// is its own parent.
    parent: usize,
}

/// How often the stops are filled in with each other's texts before giving up.
const MAX_PASSES: usize = 4;

/// What a snippet needs to know about the place it is inserted at.
#[derive(Default)]
struct Surroundings {
    /// The indent of the current line, repeated on every further line.
    indent: String,
    /// Written for a tab that indents a line.
    tab: String,
    variables: HashMap<&'static str, String>,
}

impl Snippet {
    fn parse(source: &str, surroundings: &Surroundings) -> Self {
        let closing_braces = closing_braces(source);
        // `$1` takes the text another `${1:text}` gives the same stop, which
        // may come later, and may hold such stops itself. Each pass finds the
        // texts for the next one, until they stay the same.
        let mut defaults = HashMap::new();
        for _ in 0..MAX_PASSES {
            let parser = Parser::new(source, surroundings, &closing_braces, &defaults);
            let (snippet, texts) = parser.run();
            if texts == defaults {
                return snippet;
            }
            defaults = texts;
        }
        // Stops that hold each other have no end, and stay empty.
        let defaults = HashMap::new();
        let parser = Parser::new(source, surroundings, &closing_braces, &defaults);
        parser.run().0
    }
}

/// An opened `${…:` whose `}` has not been reached.
enum Open {
    Placeholder(usize),
    /// A variable that has a value. Its default is dropped, down to these
    /// lengths of the text and the fields.
    Variable(String, usize, usize),
    /// A variable without a value, which leaves its default in the text.
    Default,
}

struct Parser<'a> {
    source: &'a str,
    rest: &'a str,
    surroundings: &'a Surroundings,
    closing_braces: &'a HashMap<usize, usize>,
    defaults: &'a HashMap<u64, String>,
    text: String,
    fields: Vec<Field>,
    /// The fields without a text of their own, which got the default.
    filled_in: HashSet<usize>,
    open: Vec<Open>,
    /// Whether the text ends in the leading whitespace of a further line.
    indenting: bool,
}

impl<'a> Parser<'a> {
    fn new(
        source: &'a str,
        surroundings: &'a Surroundings,
        closing_braces: &'a HashMap<usize, usize>,
        defaults: &'a HashMap<u64, String>,
    ) -> Self {
        Self {
            source,
            rest: source,
            surroundings,
            closing_braces,
            defaults,
            filled_in: HashSet::new(),
            text: String::new(),
            fields: vec![Field {
                stop: WHOLE,
                range: None,
                parent: 0,
            }],
            open: Vec::new(),
            indenting: false,
        }
    }

    /// The snippet, and the text that each stop is given somewhere in it.
    fn run(mut self) -> (Snippet, HashMap<u64, String>) {
        while let Some(ch) = self.rest.chars().next() {
            if ch == '$'
                && let Some(rest) = self.reference(&self.rest[1..])
            {
                self.rest = rest;
                continue;
            }
            self.rest = &self.rest[ch.len_utf8()..];
            match ch {
                '}' if !self.open.is_empty() => self.close(),
                '\\' if self.rest.starts_with(['$', '}', '\\']) => {
                    self.push(&self.rest[..1]);
                    self.rest = &self.rest[1..];
                }
                _ => self.push(ch.encode_utf8(&mut [0; 4])),
            }
        }
        // A brace the snippet forgot to close ends with it.
        while !self.open.is_empty() {
            self.close();
        }

        let end = self.text.len();
        self.fields[0].range = Some(0..end);
        if self.fields.iter().all(|field| field.stop != FINAL) {
            self.fields.push(Field {
                stop: FINAL,
                range: Some(end..end),
                parent: 0,
            });
        }
        let mut texts = HashMap::new();
        for (ix, field) in self.fields.iter().enumerate() {
            let text = &self.text[field.range.clone().unwrap_or_default()];
            if field.stop != WHOLE && !text.is_empty() && !self.filled_in.contains(&ix) {
                texts.entry(field.stop).or_insert(text.to_string());
            }
        }
        let snippet = Snippet {
            text: self.text,
            fields: self.fields,
        };
        (snippet, texts)
    }

    fn push(&mut self, text: &str) {
        for ch in text.chars() {
            match ch {
                '\n' => {
                    self.text.push(ch);
                    self.text.push_str(&self.surroundings.indent);
                    self.indenting = true;
                }
                '\t' if self.indenting => self.text.push_str(&self.surroundings.tab),
                _ => {
                    self.indenting &= ch == ' ';
                    self.text.push(ch);
                }
            }
        }
    }

    /// Read what follows a `$`. Returns the rest after it, or `None` when it is
    /// not a tab stop or a variable and the `$` is plain text.
    fn reference(&mut self, source: &'a str) -> Option<&'a str> {
        let braced = source.strip_prefix('{');
        let (name, rest) = split_name(braced.unwrap_or(source))?;
        let stop = match name.as_bytes()[0].is_ascii_digit() {
            true => Some(name.parse::<u32>().ok()?),
            false => None,
        };

        if braced.is_none() {
            self.open(name, stop, true);
            return Some(rest);
        }
        match rest.chars().next()? {
            '}' => {
                self.open(name, stop, true);
                Some(&rest[1..])
            }
            ':' => {
                self.open(name, stop, false);
                Some(&rest[1..])
            }
            // The first choice is the default. There is no menu for the others.
            '|' if stop.is_some() => {
                let (choice, rest) = first_choice(&rest[1..])?;
                self.open(name, stop, false);
                self.push(&choice);
                self.close();
                Some(rest)
            }
            // A transform is dropped, and the text goes in as it is.
            '/' => {
                let open = self.source.len() - source.len();
                let close = self.closing_braces.get(&open)?;
                self.open(name, stop, true);
                Some(&self.source[close + 1..])
            }
            _ => None,
        }
    }

    /// Start a tab stop or a variable, and end it at once when it is `bare`.
    fn open(&mut self, name: &str, stop: Option<u32>, bare: bool) {
        let open = match (stop, self.surroundings.variables.get(name)) {
            (Some(0), _) => self.open_field(FINAL),
            (Some(stop), _) => self.open_field(stop.into()),
            (None, Some(value)) if !value.is_empty() => {
                Open::Variable(value.clone(), self.text.len(), self.fields.len())
            }
            // The protocol asks for the name of an unknown variable as a
            // placeholder. It comes after every stop that has a number.
            (None, None) if bare => {
                let open = self.open_field(u64::from(u32::MAX) + self.fields.len() as u64);
                self.push(name);
                open
            }
            (None, _) => Open::Default,
        };
        self.open.push(open);
        if bare {
            self.close();
        }
    }

    fn open_field(&mut self, stop: u64) -> Open {
        let parent = self.open.iter().rev().find_map(|open| match open {
            Open::Placeholder(ix) => Some(*ix),
            _ => None,
        });
        self.fields.push(Field {
            stop,
            range: Some(self.text.len()..self.text.len()),
            parent: parent.unwrap_or(0),
        });
        Open::Placeholder(self.fields.len() - 1)
    }

    fn close(&mut self) {
        match self.open.pop() {
            Some(Open::Placeholder(ix)) => {
                let field = &mut self.fields[ix];
                if let Some(range) = field.range.as_mut() {
                    if range.start == self.text.len()
                        && let Some(default) = self.defaults.get(&field.stop)
                    {
                        self.text.push_str(default);
                        self.indenting = false;
                        self.filled_in.insert(ix);
                    }
                    range.end = self.text.len();
                }
            }
            Some(Open::Variable(value, text, fields)) => {
                self.text.truncate(text);
                self.fields.truncate(fields);
                self.filled_in.retain(|ix| *ix < fields);
                self.push(&value);
            }
            Some(Open::Default) | None => {}
        }
    }
}

/// Split the number or the variable name `source` starts with from the rest.
fn split_name(source: &str) -> Option<(&str, &str)> {
    let number = source.starts_with(|ch: char| ch.is_ascii_digit());
    let end = source
        .find(|ch: char| match number {
            true => !ch.is_ascii_digit(),
            false => ch != '_' && !ch.is_ascii_alphanumeric(),
        })
        .unwrap_or(source.len());
    (end > 0).then(|| source.split_at(end))
}

/// The first of the comma-separated choices, and what follows the `|}` after them.
fn first_choice(source: &str) -> Option<(String, &str)> {
    let mut first = String::new();
    let mut in_first = true;
    let mut chars = source.char_indices();
    while let Some((ix, mut ch)) = chars.next() {
        let rest = &source[ix + ch.len_utf8()..];
        match ch {
            '|' => return Some((first, rest.strip_prefix('}')?)),
            ',' => in_first = false,
            '\\' if rest.starts_with(['\\', ',', '|', '$', '}']) => ch = chars.next()?.1,
            _ => {}
        }
        if in_first {
            first.push(ch);
        }
    }
    None
}

/// Where the brace that closes each `{` is.
fn closing_braces(source: &str) -> HashMap<usize, usize> {
    let mut open = Vec::new();
    let mut closing = HashMap::new();
    let mut chars = source.char_indices();
    while let Some((ix, ch)) = chars.next() {
        match ch {
            '\\' => _ = chars.next(),
            '{' => open.push(ix),
            '}' => _ = open.pop().map(|open| closing.insert(open, ix)),
            _ => {}
        }
    }
    closing
}

/// An inserted snippet that still has stops to visit.
pub(crate) struct ActiveSnippet {
    fields: Vec<Field>,
    /// The stop the cursors are at.
    stop: u64,
}

impl ActiveSnippet {
    fn ranges(&self, stop: u64) -> impl Iterator<Item = Range<usize>> {
        self.fields
            .iter()
            .filter(move |field| field.stop == stop)
            .filter_map(|field| field.range.clone())
    }

    /// The stop after or before the current one.
    fn neighbor(&self, forward: bool) -> Option<u64> {
        let stops = self
            .fields
            .iter()
            .filter(|field| field.range.is_some())
            .map(|field| field.stop);
        match forward {
            true => stops.filter(|stop| *stop > self.stop).min(),
            false => stops
                .filter(|stop| *stop != WHOLE && *stop < self.stop)
                .max(),
        }
    }

    /// Make the stop that holds every selection the current one. Returns false
    /// when there is none, so the user has moved on.
    fn follow(&mut self, selections: &[Range<usize>]) -> bool {
        let holds = |stop: u64| {
            selections.iter().all(|selection| {
                self.ranges(stop)
                    .any(|range| range.start <= selection.start && selection.end <= range.end)
            })
        };
        if holds(self.stop) {
            return true;
        }
        let stop = self
            .fields
            .iter()
            .map(|field| field.stop)
            .find(|stop| !matches!(*stop, WHOLE | FINAL) && holds(*stop));
        self.stop = stop.unwrap_or(self.stop);
        stop.is_some()
    }

    /// Move the fields along with an edit. Returns false when the edit replaced
    /// the whole snippet, as undoing it does.
    fn adjust(&mut self, edit: &Range<usize>, inserted_len: usize) -> bool {
        if self
            .ranges(WHOLE)
            .any(|whole| !whole.is_empty() && edit.start <= whole.start && whole.end <= edit.end)
        {
            return false;
        }

        // Text typed at the edge of the current field belongs to it, and to the
        // fields around it. The others move away or stay where they are.
        let typed_in = self.fields.iter().rposition(|field| {
            field.stop == self.stop
                && field
                    .range
                    .as_ref()
                    .is_some_and(|range| range.start <= edit.start && edit.end <= range.end)
        });
        let mut growing = vec![];
        let mut next = typed_in;
        while let Some(ix) = next {
            growing.push(ix);
            next = Some(self.fields[ix].parent).filter(|parent| *parent != ix);
        }

        let moved = |offset: usize| offset - edit.len() + inserted_len;
        for (ix, field) in self.fields.iter_mut().enumerate() {
            let Some(range) = field.range.as_mut() else {
                continue;
            };
            if growing.contains(&ix) {
                range.end = moved(range.end);
            } else if typed_in.is_some_and(|typed_in| ix < typed_in) {
                // Ends before the field that was typed in.
            } else if edit.end <= range.start {
                *range = moved(range.start)..moved(range.end);
            } else if range.end <= edit.start {
                // Ends before the edit.
            } else if range.start <= edit.start
                && edit.end <= range.end
                && (typed_in.is_none() || range != edit)
            {
                range.end = moved(range.end);
            } else {
                field.range = None;
            }
        }
        true
    }
}

impl InputBaseState<EditorMode> {
    /// Insert the snippet of an accepted completion over `range`, together with
    /// the edits that come with it, and select its first stop.
    ///
    /// Further lines get the indent of the current one, unless `as_is`.
    pub(super) fn insert_snippet(
        &mut self,
        source: &str,
        range: Range<usize>,
        as_is: bool,
        additional: Vec<(Range<usize>, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editable() {
            return;
        }
        let Snippet { text, fields } = self.parse_snippet(source, range.start, as_is);
        let selection_before = *self.active_selection();
        let len = text.len();
        self.undo_manager.set_pending_intent(EditIntent::Atomic);
        self.replace_completion(range, text, additional, window, cx);

        // In a repeated stop of another snippet, every place has got the text, and
        // the stops in it are repeated too.
        let mut ends: Vec<_> = self
            .selections
            .iter()
            .map(|selection| selection.end)
            .collect();
        ends.sort();
        let fields = ends
            .iter()
            .enumerate()
            .flat_map(|(copy, end)| {
                let (start, first) = (end - len, copy * fields.len());
                fields.iter().map(move |field| Field {
                    stop: field.stop,
                    range: field
                        .range
                        .as_ref()
                        .map(|range| range.start + start..range.end + start),
                    parent: field.parent + first,
                })
            })
            .collect();
        self.extras.snippets.push(ActiveSnippet {
            fields,
            stop: WHOLE,
        });
        self.move_to_snippet_stop(true, cx);
        self.undo_manager.record_selections(
            vec![selection_before],
            self.selections.iter().copied().collect(),
        );
    }

    fn parse_snippet(&self, source: &str, offset: usize, as_is: bool) -> Snippet {
        let position = self.text.offset_to_point(offset);
        let line = self.text.slice_line(position.row).to_string();
        let line = line.trim_end_matches(['\r', '\n']);
        let word = |ch: &char| ch.is_alphanumeric() || *ch == '_';
        let (before, after) = line.split_at(position.column.min(line.len()));
        let before_word = before.trim_end_matches(|ch| word(&ch)).len();
        let current_word = before[before_word..]
            .chars()
            .chain(after.chars().take_while(word))
            .collect();

        let indent = match as_is {
            true => "",
            false => &before[..before.len() - before.trim_start_matches([' ', '\t']).len()],
        };
        let tab = match as_is {
            true => "\t".into(),
            false => self.mode.tab_size().to_string(),
        };
        let surroundings = Surroundings {
            indent: indent.into(),
            tab: tab.into(),
            variables: HashMap::from([
                ("TM_CURRENT_LINE", line.to_string()),
                ("TM_CURRENT_WORD", current_word),
                ("TM_LINE_INDEX", position.row.to_string()),
                ("TM_LINE_NUMBER", (position.row + 1).to_string()),
                // Accepting a completion replaces the selection, and the editor
                // does not know its file.
                ("TM_SELECTED_TEXT", String::new()),
                ("TM_FILENAME", String::new()),
                ("TM_FILENAME_BASE", String::new()),
                ("TM_DIRECTORY", String::new()),
                ("TM_FILEPATH", String::new()),
            ]),
        };
        Snippet::parse(source, &surroundings)
    }

    /// Select the next or previous stop of the innermost snippet. Returns false
    /// when there is none to go to.
    pub(crate) fn move_to_snippet_stop(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        self.follow_snippets();
        let Some(snippet) = self.extras.snippets.last_mut() else {
            return false;
        };
        let Some(stop) = snippet.neighbor(forward) else {
            return false;
        };
        snippet.stop = stop;
        let selections = snippet.ranges(stop).map(|range| (range, false)).collect();
        if stop == FINAL {
            self.extras.snippets.pop();
        }
        self.set_selections(selections, cx);
        true
    }

    /// Whether the selections are in a stop that has more than one place.
    pub(crate) fn is_in_repeated_stop(&mut self) -> bool {
        self.is_in_snippet()
            && self
                .extras
                .snippets
                .last()
                .is_some_and(|snippet| snippet.ranges(snippet.stop).nth(1).is_some())
    }

    /// Give the other places of the current stop the text of the one the active
    /// cursor is in, after an edit that reached only that one, and put a cursor
    /// in each of them.
    pub(crate) fn repeat_snippet_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_in_repeated_stop() {
            return;
        }
        let Some(snippet) = self.extras.snippets.last() else {
            return;
        };
        let cursor = *self.active_selection();
        let mut places: Vec<_> = snippet.ranges(snippet.stop).collect();
        let Some(source) = places
            .iter()
            .find(|place| place.start <= cursor.start && cursor.end <= place.end)
            .cloned()
        else {
            return;
        };
        let text = self.text.slice(source.clone()).to_string();

        // A place inside another one, as in `${1:a$1}`, goes with that.
        let mut last_end = 0;
        places.retain(|place| {
            let is_apart =
                last_end <= place.start && (place.end <= source.start || source.end <= place.start);
            let is_kept = *place == source || is_apart;
            if is_kept {
                last_end = last_end.max(place.end);
            }
            is_kept
        });
        let edits: Vec<_> = places
            .iter()
            .filter(|place| **place != source && self.text.slice((*place).clone()) != text.as_str())
            .map(|place| (place.clone(), text.clone()))
            .collect();
        self.replace_text_in_ranges(&edits, window, cx);

        let mut selections = Vec::with_capacity(places.len());
        // Each place moves by what the ones before it have grown.
        let mut growth = 0;
        for place in &places {
            let start = place.start.saturating_add_signed(growth);
            let selection = start + cursor.start - source.start..start + cursor.end - source.start;
            selections.push((selection, cursor.reversed));
            growth += text.len() as isize - place.len() as isize;
        }
        // The cursor that was active stays it.
        let active = places.iter().position(|place| *place == source);
        selections.swap(0, active.unwrap_or(0));
        self.set_selections(selections, cx);
        let selections: Vec<_> = self.selections.iter().copied().collect();
        self.undo_manager
            .record_selections(selections.clone(), selections);
    }

    /// Whether a snippet still has stops to visit.
    pub(super) fn is_in_snippet(&mut self) -> bool {
        self.follow_snippets();
        !self.extras.snippets.is_empty()
    }

    /// Forget the snippets, keeping only the active cursor. Returns false when
    /// there was none.
    pub(crate) fn leave_snippets(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.is_in_snippet() {
            return false;
        }
        self.extras.snippets.clear();
        self.undo_manager.break_transaction_coalescing();
        self.selections.remove_all_but_active();
        cx.notify();
        true
    }

    /// Forget the snippets the selections have left.
    pub(crate) fn follow_snippets(&mut self) {
        if self.extras.snippets.is_empty() {
            return;
        }
        if !self.is_editable() {
            self.extras.snippets.clear();
        }
        let selections: Vec<_> = self
            .selections
            .iter()
            .map(|selection| selection.start..selection.end)
            .collect();
        while let Some(snippet) = self.extras.snippets.last_mut()
            && !snippet.follow(&selections)
        {
            self.extras.snippets.pop();
        }
    }

    /// Move the stops along with a sorted, disjoint batch of edits.
    pub(crate) fn adjust_snippets(&mut self, edits: &[(Range<usize>, usize)]) {
        self.extras.snippets.retain_mut(|snippet| {
            // From the last to the first, so that each edit is where the
            // earlier ones of the batch still expect it.
            edits
                .iter()
                .rev()
                .all(|(range, inserted_len)| snippet.adjust(range, *inserted_len))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{CompletionProvider, EditorState, Rope};
    use gpui::{
        App, AppContext as _, EntityInputHandler as _, Task, TestAppContext, VisualTestContext, px,
        size,
    };
    use lsp_types::{
        CompletionContext, CompletionItem, CompletionResponse, CompletionTextEdit,
        InlineCompletionContext, InlineCompletionItem, InlineCompletionResponse, InsertTextFormat,
        InsertTextMode, Position, TextEdit,
    };
    use std::{cell::Cell, rc::Rc, time::Duration};

    /// The text of `source`, and the texts of its stops in the order Tab takes.
    fn parse(source: &str) -> (String, Vec<(u64, Vec<String>)>) {
        let surroundings = Surroundings {
            indent: "  ".into(),
            tab: "    ".into(),
            variables: HashMap::from([
                ("TM_LINE_NUMBER", "7".to_string()),
                ("TM_FILENAME", String::new()),
            ]),
        };
        let snippet = Snippet::parse(source, &surroundings);
        let mut active = ActiveSnippet {
            fields: snippet.fields,
            stop: WHOLE,
        };
        let mut stops = vec![];
        while let Some(stop) = active.neighbor(true) {
            active.stop = stop;
            let texts = active.ranges(stop).map(|range| snippet.text[range].into());
            stops.push((if stop == FINAL { 0 } else { stop }, texts.collect()));
        }
        (snippet.text, stops)
    }

    #[track_caller]
    fn check(source: &str, text: &str, stops: &[(u64, &[&str])]) {
        let (parsed, parsed_stops) = parse(source);
        let stops: Vec<_> = stops
            .iter()
            .map(|(stop, texts)| (*stop, texts.iter().map(|text| text.to_string()).collect()))
            .collect();
        assert_eq!((parsed.as_str(), parsed_stops), (text, stops), "{source}");
    }

    #[test]
    fn parses_the_protocol_grammar() {
        check("print()", "print()", &[(0, &[""])]);
        check(
            "f(${2:b}, $1)$0;",
            "f(b, );",
            &[(1, &[""]), (2, &["b"]), (0, &[""])],
        );
        check(
            "${1:a ${2:b}}${0:c}",
            "a bc",
            &[(1, &["a b"]), (2, &["b"]), (0, &["c"])],
        );
        // Every place of a stop shows the text one of them gives.
        check(
            "$1 = ${1:x}; $1",
            "x = x; x",
            &[(1, &["x", "x", "x"]), (0, &[""])],
        );
        check(
            r"${1|one\,two,three,\|four|}",
            "one,two",
            &[(1, &["one,two"]), (0, &[""])],
        );
        check(r"\$1 \} \\ \n }", r"$1 } \ \n }", &[(0, &[""])]);
        check(r"${1:a\}b}", "a}b", &[(1, &["a}b"]), (0, &[""])]);
        check("${1:ç}é$1", "çéç", &[(1, &["ç", "ç"]), (0, &[""])]);
        // That text may hold other stops, before or after they have one.
        check(
            "$1 ${1:a$2} ${2:b}",
            "ab ab b",
            &[(1, &["ab", "ab"]), (2, &["b", "b"]), (0, &[""])],
        );
        check(
            "${1:$2}${2:<$3>}$1 ${3:c}",
            "<c><c><c> c",
            &[
                (1, &["<c>", "<c>"]),
                (2, &["<c>", "<c>"]),
                (3, &["c", "c"]),
                (0, &[""]),
            ],
        );
        // Stops in each other have no end.
        check("${1:a$1}", "a", &[(1, &["a", ""]), (0, &[""])]);
        check(
            "${1:a$2} ${2:b$1}",
            "a b",
            &[(1, &["a", ""]), (2, &["", "b"]), (0, &[""])],
        );
    }

    #[test]
    fn fills_in_variables() {
        check("$TM_LINE_NUMBER.", "7.", &[(0, &[""])]);
        // A variable without a value leaves its default, one with a value drops it.
        check(
            "${TM_FILENAME}${TM_FILENAME:$1}${TM_LINE_NUMBER:${2:a}}",
            "7",
            &[(1, &[""]), (0, &[""])],
        );
        check("${TM_LINE_NUMBER/(.{1})/${1:/upcase}/}", "7", &[(0, &[""])]);
        // An unknown one becomes a placeholder, after the numbered stops.
        let (text, stops) = parse("$name ${1:a}");
        assert_eq!(text, "name a");
        let texts: Vec<_> = stops.into_iter().map(|(_, texts)| texts.concat()).collect();
        assert_eq!(texts, ["a", "name", ""]);
    }

    #[test]
    fn keeps_what_is_not_snippet_syntax() {
        for text in [
            "$",
            "a$ b",
            "$-1",
            "${}",
            "${1",
            "${1-2}",
            "${1|a,b}",
            "${foo|a|}",
            "$99999999999",
        ] {
            check(text, text, &[(0, &[""])]);
        }
        // Many transforms without an end are read once each.
        let text = "${1/".repeat(50_000);
        check(&text, &text, &[(0, &[""])]);
        check(
            "${1:a ${2:b",
            "a b",
            &[(1, &["a b"]), (2, &["b"]), (0, &[""])],
        );
    }

    #[test]
    fn indents_further_lines() {
        check(
            "if ${1:x} {\n\t$0\n}\t.",
            "if x {\n      \n  }\t.",
            &[(1, &["x"]), (0, &[""])],
        );
    }

    /// The text of the editor with the selections marked: `‹min›`, or `|` for
    /// a caret.
    fn marked(editor: &EditorState) -> String {
        let mut text = editor.value().to_string();
        let mut selections = editor.selections();
        selections.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
        for (range, _) in selections {
            if range.is_empty() {
                text.insert(range.start, '|');
            } else {
                text.insert(range.end, '›');
                text.insert(range.start, '‹');
            }
        }
        text
    }

    fn position(editor: &EditorState, offset: usize) -> Position {
        editor.text.offset_to_position(offset)
    }

    /// An item that puts `source` over the word before the caret.
    fn item(editor: &EditorState, source: &str) -> CompletionItem {
        let end = editor.cursor();
        let text = editor.value();
        let start = text[..end].trim_end_matches(char::is_alphanumeric).len();
        CompletionItem {
            label: "item".into(),
            insert_text_format: Some(InsertTextFormat::SNIPPET),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(
                lsp_types::Range::new(position(editor, start), position(editor, end)),
                source.into(),
            ))),
            ..Default::default()
        }
    }

    enum Step {
        Accept(&'static str),
        AcceptWith(&'static str, fn(&mut CompletionItem)),
        Type(&'static str),
        /// Text an input method is still composing.
        Compose(&'static str),
        Unmark,
        Tab,
        ShiftTab,
        Escape,
        Undo,
        Redo,
        Select(Range<usize>),
        Readonly,
    }
    use Step::*;

    /// Take each step in an editor with the caret at the end of `text`, and
    /// compare the [`marked`] text after it.
    #[track_caller]
    fn run(cx: &mut TestAppContext, text: &str, steps: &[(Step, &str)]) {
        cx.update(crate::init);
        let mut editor = None;
        let window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            editor = Some(cx.new(|cx| EditorState::new(window, cx).default_value(text)));
            gpui::EmptyView
        });
        let editor = editor.unwrap();
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.set_selected_range(text.len()..text.len(), cx);
            for (ix, (step, expected)) in steps.iter().enumerate() {
                match step {
                    Accept(source) => {
                        let item = item(editor, source);
                        editor.insert_completion(&item, 0..0, window, cx);
                    }
                    AcceptWith(source, change) => {
                        let mut item = item(editor, source);
                        change(&mut item);
                        let end = editor.cursor();
                        editor.insert_completion(&item, end..end, window, cx);
                    }
                    Type(text) => editor.replace_text_in_range(None, text, window, cx),
                    Compose(text) => {
                        editor.replace_and_mark_text_in_range(None, text, None, window, cx)
                    }
                    Unmark => editor.unmark_text(window, cx),
                    Tab => editor.indent_inline(&crate::input::IndentInline, window, cx),
                    ShiftTab => editor.outdent_inline(&crate::input::OutdentInline, window, cx),
                    Escape => editor.escape(&crate::input::Escape, window, cx),
                    Undo => editor.undo(&crate::input::Undo, window, cx),
                    Redo => editor.redo(&crate::input::Redo, window, cx),
                    Select(range) => editor.set_selected_range(range.clone(), cx),
                    Readonly => editor.set_readonly(!editor.readonly, cx),
                }
                assert_eq!(marked(editor), *expected, "after step {}", ix + 1);
            }
        });
    }

    #[gpui::test]
    fn tab_goes_through_the_stops(cx: &mut TestAppContext) {
        run(
            cx,
            "x = cla",
            &[
                (
                    Accept("clamp(${1:min}, ${2:max})$0;"),
                    "x = clamp(‹min›, max);",
                ),
                (Type("0"), "x = clamp(0|, max);"),
                (Tab, "x = clamp(0, ‹max›);"),
                (ShiftTab, "x = clamp(‹0›, max);"),
                (Tab, "x = clamp(0, ‹max›);"),
                (Tab, "x = clamp(0, max)|;"),
                // The snippet is over, so these change the indent again.
                (Tab, "x = clamp(0, max)  |;"),
                (Select(0..0), "|x = clamp(0, max)  ;"),
            ],
        );
    }

    #[gpui::test]
    fn a_snippet_without_stops_places_the_caret(cx: &mut TestAppContext) {
        run(
            cx,
            "",
            &[
                (Accept("vec![$0]"), "vec![|]"),
                (Tab, "vec![  |]"),
                (Accept("a()"), "vec![  a()|]"),
                (Tab, "vec![  a()  |]"),
            ],
        );
    }

    #[gpui::test]
    fn the_places_of_a_stop_are_edited_together(cx: &mut TestAppContext) {
        run(
            cx,
            "",
            &[
                (
                    Accept("for ${1:i} in 0..${2:n} { $1; }"),
                    "for ‹i› in 0..n { ‹i›; }",
                ),
                (Type("row"), "for row| in 0..n { row|; }"),
                (Type("s"), "for rows| in 0..n { rows|; }"),
                (Tab, "for rows in 0..‹n› { rows; }"),
                (ShiftTab, "for ‹rows› in 0..n { ‹rows›; }"),
                // Escape stops there, with one caret left.
                (Escape, "for ‹rows› in 0..n { rows; }"),
                (Type("a"), "for a| in 0..n { rows; }"),
                (Tab, "for a  | in 0..n { rows; }"),
            ],
        );
    }

    #[gpui::test]
    fn neighboring_stops_keep_apart(cx: &mut TestAppContext) {
        run(
            cx,
            "",
            &[
                (Accept("[$1$2$0]"), "[|]"),
                (Type("a"), "[a|]"),
                (Tab, "[a|]"),
                (Type("b"), "[ab|]"),
                (ShiftTab, "[‹a›b]"),
                (Type("cd"), "[cd|b]"),
                (Tab, "[cd‹b›]"),
                (Tab, "[cdb|]"),
                (Type("e"), "[cdbe|]"),
            ],
        );
    }

    #[gpui::test]
    fn replacing_a_stop_drops_the_ones_inside_it(cx: &mut TestAppContext) {
        run(
            cx,
            "",
            &[
                (Accept("f(${1:a, ${2:b}}, ${3:c})"), "f(‹a, b›, c)"),
                (Tab, "f(a, ‹b›, c)"),
                (Type("bb"), "f(a, bb|, c)"),
                (ShiftTab, "f(‹a, bb›, c)"),
                (Type("x"), "f(x|, c)"),
                (Tab, "f(x, ‹c›)"),
            ],
        );
    }

    #[gpui::test]
    fn a_snippet_accepted_in_a_stop_returns_to_the_outer_one(cx: &mut TestAppContext) {
        run(
            cx,
            "",
            &[
                (Accept("f(${1:a}, ${2:b})"), "f(‹a›, b)"),
                (Type("g"), "f(g|, b)"),
                (Accept("g(${1:x}, ${2:y})"), "f(g(‹x›, y), b)"),
                (Tab, "f(g(x, ‹y›), b)"),
                (Tab, "f(g(x, y)|, b)"),
                (Tab, "f(g(x, y), ‹b›)"),
                (ShiftTab, "f(‹g(x, y)›, b)"),
            ],
        );
    }

    #[gpui::test]
    fn moving_away_from_the_stops_ends_the_snippet(cx: &mut TestAppContext) {
        run(
            cx,
            "",
            &[
                (Accept("f(${1:a}, ${2:b}, ${3:c})"), "f(‹a›, b, c)"),
                // Another stop goes on from there.
                (Select(5..6), "f(a, ‹b›, c)"),
                (Tab, "f(a, b, ‹c›)"),
                (Select(1..1), "f|(a, b, c)"),
                (Select(2..3), "f(‹a›, b, c)"),
                (Type("x"), "f(x|, b, c)"),
                (Tab, "f(x  |, b, c)"),
            ],
        );
    }

    #[gpui::test]
    fn composed_text_stays_in_its_stop(cx: &mut TestAppContext) {
        run(
            cx,
            "",
            &[
                (Accept("f($1$2, ${3:c})"), "f(|, c)"),
                (Compose("ni"), "f(ni|, c)"),
                (Compose("ni'hao"), "f(ni'hao|, c)"),
                (Type("你好"), "f(你好|, c)"),
                (Tab, "f(你好|, c)"),
                (Type("!"), "f(你好!|, c)"),
                (ShiftTab, "f(‹你好›!, c)"),
            ],
        );
    }

    #[gpui::test]
    fn a_completion_reaches_every_place_of_a_stop(cx: &mut TestAppContext) {
        const LOOP: &str = "for ${1:item} in ${2:items} { use($1); }";
        run(
            cx,
            "",
            &[
                (Accept(LOOP), "for ‹item› in items { use(‹item›); }"),
                (Type("i"), "for i| in items { use(i|); }"),
                (
                    AcceptWith("index", |item| item.insert_text_format = None),
                    "for index| in items { use(index|); }",
                ),
                (Type("2"), "for index2| in items { use(index2|); }"),
                (Undo, "for index| in items { use(index|); }"),
                (Undo, "for i| in items { use(i|); }"),
                (Redo, "for index| in items { use(index|); }"),
                (Tab, "for index in ‹items› { use(index); }"),
                (ShiftTab, "for ‹index› in items { use(‹index›); }"),
            ],
        );
        // The same with an import at the top.
        run(
            cx,
            "\n",
            &[
                (Accept("[$1, $1]"), "\n[|, |]"),
                (Type("a"), "\n[a|, a|]"),
                (
                    AcceptWith("abc", |item| {
                        item.insert_text_format = None;
                        item.additional_text_edits = Some(vec![TextEdit::new(
                            lsp_types::Range::default(),
                            "use abc;".into(),
                        )]);
                    }),
                    "use abc;\n[abc|, abc|]",
                ),
                (Type("d"), "use abc;\n[abcd|, abcd|]"),
                (Undo, "use abc;\n[abc|, abc|]"),
                (Undo, "\n[a|, a|]"),
            ],
        );
    }

    #[gpui::test]
    fn a_snippet_accepted_in_a_repeated_stop_is_filled_in_everywhere(cx: &mut TestAppContext) {
        run(
            cx,
            "",
            &[
                (Accept("[$1, $1]$0;"), "[|, |];"),
                (Type("f"), "[f|, f|];"),
                (Accept("f(${1:x}, ${2:y})"), "[f(‹x›, y), f(‹x›, y)];"),
                (Type("1"), "[f(1|, y), f(1|, y)];"),
                (Tab, "[f(1, ‹y›), f(1, ‹y›)];"),
                (Type("2"), "[f(1, 2|), f(1, 2|)];"),
                (ShiftTab, "[f(‹1›, 2), f(‹1›, 2)];"),
                (Tab, "[f(1, ‹2›), f(1, ‹2›)];"),
                (Tab, "[f(1, 2)|, f(1, 2)|];"),
                // The outer stop goes on in both places.
                (Type("?"), "[f(1, 2)?|, f(1, 2)?|];"),
                (Tab, "[f(1, 2)?, f(1, 2)?]|;"),
            ],
        );
        // It goes away in one step.
        run(
            cx,
            "",
            &[
                (Accept("[$1, $1]$0;"), "[|, |];"),
                (Type("f"), "[f|, f|];"),
                (Accept("f($1)"), "[f(|), f(|)];"),
                (Undo, "[f|, f|];"),
                (Type("g"), "[fg|, fg|];"),
                (Tab, "[fg, fg]|;"),
            ],
        );
    }

    #[gpui::test]
    fn composed_text_reaches_every_place_of_a_stop(cx: &mut TestAppContext) {
        run(
            cx,
            "",
            &[
                (Accept("[${1:a}, $1, ${2:b}]"), "[‹a›, ‹a›, b]"),
                (Compose("ni"), "[ni|, a, b]"),
                (Compose("ni'hao"), "[ni'hao|, a, b]"),
                (Type("你好"), "[你好|, 你好|, b]"),
                (Type("!"), "[你好!|, 你好!|, b]"),
                (Compose("a"), "[你好!a|, 你好!, b]"),
                // Some platforms end a composition without the text.
                (Unmark, "[你好!a|, 你好!a|, b]"),
                (Undo, "[你好!|, 你好!|, b]"),
                (Undo, "[你好|, 你好|, b]"),
                (Undo, "[‹a›, ‹a›, b]"),
                // A canceled one has taken the selected text away.
                (Compose("x"), "[x|, a, b]"),
                (Compose(""), "[|, |, b]"),
                (Type("c"), "[c|, c|, b]"),
                (Tab, "[c, c, ‹b›]"),
            ],
        );
    }

    #[gpui::test]
    fn an_edit_at_one_place_of_a_stop_reaches_the_others(cx: &mut TestAppContext) {
        run(
            cx,
            "",
            &[
                (Accept("$1 é$1; $1"), "| é|; |"),
                (Type("ab"), "ab| éab|; ab|"),
                // The cursor is in the second place now, which stays the active one.
                (Select(6..6), "ab éa|b; ab"),
                (Type("語"), "a語|b éa語|b; a語|b"),
                (Type("c"), "a語c|b éa語c|b; a語c|b"),
                (Undo, "a語|b éa語|b; a語|b"),
                (Undo, "ab éa|b; ab"),
                (Escape, "ab éa|b; ab"),
                (Type("x"), "ab éax|b; ab"),
            ],
        );
    }

    #[gpui::test]
    fn undo_takes_the_snippet_back_in_one_step(cx: &mut TestAppContext) {
        run(
            cx,
            "a",
            &[
                (Type("f"), "af|"),
                (Accept("f(${1:x}, ${2:y})"), "f(‹x›, y)"),
                (Type("1"), "f(1|, y)"),
                (Tab, "f(1, ‹y›)"),
                (Type("2"), "f(1, 2|)"),
                (Undo, "f(1, ‹y›)"),
                (Undo, "f(‹x›, y)"),
                (Tab, "f(x, ‹y›)"),
                (Undo, "af|"),
                (Tab, "af  |"),
                (Undo, "af|"),
            ],
        );
        run(
            cx,
            "f",
            &[
                (Accept("f(${1:x})"), "f(‹x›)"),
                (Undo, "f|"),
                (Redo, "f(‹x›)"),
            ],
        );
    }

    #[gpui::test]
    fn additional_edits_shift_the_stops(cx: &mut TestAppContext) {
        run(
            cx,
            "\nf",
            &[
                (
                    AcceptWith("f(${1:x})", |item| {
                        item.additional_text_edits = Some(vec![TextEdit::new(
                            lsp_types::Range::default(),
                            "use f;".into(),
                        )]);
                    }),
                    "use f;\nf(‹x›)",
                ),
                (Type("y"), "use f;\nf(y|)"),
                (Tab, "use f;\nf(y)|"),
                (Undo, "use f;\nf(‹x›)"),
                (Undo, "\nf|"),
            ],
        );
    }

    #[gpui::test]
    fn further_lines_follow_the_indent_unless_as_is(cx: &mut TestAppContext) {
        run(
            cx,
            "    i",
            &[
                (Accept("if {\n\t$0\n}"), "    if {\n      |\n    }"),
                (Undo, "    i|"),
                (
                    AcceptWith("if {\n\t$0\n}", |item| {
                        item.insert_text_mode = Some(InsertTextMode::AS_IS);
                    }),
                    "    if {\n\t|\n}",
                ),
            ],
        );
    }

    #[gpui::test]
    fn only_the_text_of_a_snippet_item_is_parsed(cx: &mut TestAppContext) {
        run(
            cx,
            "",
            &[
                (
                    AcceptWith("${1:a}", |item| item.insert_text_format = None),
                    "${1:a}|",
                ),
                (
                    AcceptWith("", |item| {
                        item.text_edit = None;
                        item.label = " $1".into();
                    }),
                    "${1:a} $1|",
                ),
                (
                    AcceptWith("", |item| {
                        item.text_edit = None;
                        item.insert_text = Some(" ${1:b};".into());
                    }),
                    "${1:a} $1 ‹b›;",
                ),
            ],
        );
    }

    #[gpui::test]
    fn inline_completions_wait_for_the_end_of_a_snippet(cx: &mut TestAppContext) {
        /// Suggests `!` everywhere, and counts how often it is asked.
        struct Provider(Rc<Cell<usize>>);

        impl CompletionProvider for Provider {
            fn is_completion_trigger(&self, _: usize, _: &str, _: &mut App) -> bool {
                false
            }

            fn completions(
                &self,
                _: &Rope,
                _: usize,
                _: CompletionContext,
                _: &mut Window,
                _: &mut App,
            ) -> Task<anyhow::Result<CompletionResponse>> {
                Task::ready(Ok(CompletionResponse::Array(vec![])))
            }

            fn inline_completion(
                &self,
                _: &Rope,
                _: usize,
                _: InlineCompletionContext,
                _: &mut Window,
                _: &mut App,
            ) -> Task<anyhow::Result<InlineCompletionResponse>> {
                self.0.set(self.0.get() + 1);
                Task::ready(Ok(InlineCompletionResponse::Array(vec![
                    InlineCompletionItem {
                        insert_text: "!".into(),
                        filter_text: None,
                        range: None,
                        command: None,
                        insert_text_format: None,
                    },
                ])))
            }
        }

        cx.update(crate::init);
        let mut editor = None;
        let window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            editor = Some(cx.new(|cx| EditorState::new(window, cx)));
            gpui::EmptyView
        });
        let editor = editor.unwrap();
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        let calls = Rc::new(Cell::new(0));
        editor.update(cx, |editor, _| {
            editor.lsp_mut().completion_provider = Some(Rc::new(Provider(calls.clone())));
        });
        let wait = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        };

        // The request of the typed letter ends with the accepted snippet, though
        // the caret is where it was.
        editor.update_in(cx, |editor, window, cx| {
            editor.replace_text_in_range(None, "f", window, cx);
            let item = item(editor, "f$1 + ${2:b};");
            editor.insert_completion(&item, 0..0, window, cx);
            assert_eq!(marked(editor), "f| + b;");
        });
        wait(cx);
        assert_eq!(calls.get(), 0);

        editor.update_in(cx, |editor, window, cx| {
            editor.replace_text_in_range(None, "a", window, cx);
        });
        wait(cx);
        editor.update_in(cx, |editor, window, cx| {
            assert_eq!(calls.get(), 0);
            assert!(!editor.has_inline_completion());
            editor.indent_inline(&crate::input::IndentInline, window, cx);
            assert_eq!(marked(editor), "fa + ‹b›;");
            editor.indent_inline(&crate::input::IndentInline, window, cx);
            assert_eq!(marked(editor), "fa + b;|");
            editor.replace_text_in_range(None, "c", window, cx);
        });
        wait(cx);
        // The snippet is over, so there is a suggestion again, and Tab takes it.
        editor.update_in(cx, |editor, window, cx| {
            assert_eq!(calls.get(), 1);
            assert!(editor.has_inline_completion());
            editor.indent_inline(&crate::input::IndentInline, window, cx);
            assert_eq!(marked(editor), "fa + b;c!|");
        });
    }

    #[gpui::test]
    fn a_readonly_editor_keeps_no_stops(cx: &mut TestAppContext) {
        run(
            cx,
            "",
            &[
                (Accept("f(${1:x}, ${2:y})"), "f(‹x›, y)"),
                (Readonly, "f(‹x›, y)"),
                (Accept("g($1)"), "f(‹x›, y)"),
                (Readonly, "f(‹x›, y)"),
                (Type("z"), "f(z|, y)"),
                (Tab, "f(z  |, y)"),
            ],
        );
    }
}
