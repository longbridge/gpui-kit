//! The bracket at each caret and the one that pairs with it.

use std::{
    cell::{Cell, RefCell},
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    rc::Rc,
    time::Duration,
};

use gpui::{Context, Task, Window};
use ropey::Rope;

use super::{
    BracketPair, EditorMode, InputBaseState, InputModeKind, SyntaxContext, mode::LayoutMode,
    rope_ext::is_word_char,
};

/// How far from a bracket its partner is searched for, in bytes. Several carets
/// divide it, so that a caret on every line does not read the text once for each.
const MAX_SEARCH_DISTANCE: usize = 100_000;

/// How long the text and the carets rest before the search, as in Monaco, so that no
/// key pays for it.
pub(super) const SEARCH_DELAY: Duration = Duration::from_millis(50);

/// How long a search may take, about half a frame at 120 Hz.
const SEARCH_BUDGET: Duration = Duration::from_millis(4);

/// The brackets outlined at the carets.
#[derive(Clone, Default)]
pub(crate) struct BracketMatches {
    /// The text and the carets that the search is for.
    revision: u64,
    carets: Vec<usize>,
    /// In document order. Those of the last search, moved with the edits after it.
    ranges: Vec<Range<usize>>,
    /// The search to come, once the text and the carets rest.
    pub(super) search: Option<Rc<Task<()>>>,
}

impl BracketMatches {
    /// Move the outlines over an edit into `new_len` bytes. The brackets that it
    /// changes lose theirs.
    pub(super) fn adjust(&mut self, edit: &Range<usize>, new_len: usize) {
        self.ranges.retain_mut(|range| {
            if edit.end <= range.start {
                let start = range.start - edit.len() + new_len;
                *range = start..start + range.len();
                return true;
            }
            range.end <= edit.start
        });
    }
}

impl InputBaseState<EditorMode> {
    /// Set whether to outline the bracket at the caret and its partner, default is true.
    ///
    /// The pairs are the
    /// [`brackets`](crate::input::language_config::LanguageConfig::brackets) of the
    /// language, which stay the same, as does auto-closing.
    pub fn match_brackets(mut self, match_brackets: bool) -> Self {
        if let LayoutMode::CodeEditor {
            match_brackets: m, ..
        } = &mut self.mode
        {
            *m = match_brackets;
        }
        self
    }

    /// Set the outline of matching brackets at runtime.
    pub fn set_match_brackets(
        &mut self,
        match_brackets: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let LayoutMode::CodeEditor {
            match_brackets: m,
            bracket_matches,
            ..
        } = &mut self.mode
        {
            *m = match_brackets;
            if !match_brackets {
                **bracket_matches = Default::default();
            }
        }
        cx.notify();
    }
}

impl<M: InputModeKind> InputBaseState<M> {
    /// The brackets the carets touch and their partners, in document order.
    pub(super) fn bracket_matches(&self) -> &[Range<usize>] {
        match &self.mode {
            LayoutMode::CodeEditor {
                bracket_matches, ..
            } => &bracket_matches.ranges,
            _ => &[],
        }
    }

    /// Search again after an edit or a caret move, once both rest. Until then the
    /// outlines stay at their brackets. There are none while they are turned off or
    /// without focus in the active window.
    pub(super) fn sync_bracket_matches(&mut self, window: &Window, cx: &mut Context<Self>) {
        let LayoutMode::CodeEditor {
            bracket_matches,
            match_brackets,
            ..
        } = &self.mode
        else {
            return;
        };
        let is_same_text = bracket_matches.revision == self.document_revision;
        let is_shown = *match_brackets
            && !self.masked
            && !self.disabled
            && window.is_window_active()
            && self.has_selection_focus(window, cx);
        let active_id = self.active_selection().id;
        let carets = || {
            let selections = self.selections.iter().filter(|_| is_shown);
            selections.filter_map(|selection| {
                // While composing, the active caret is drawn after the marked text,
                // whatever is selected in it.
                if selection.id == active_id && self.ime_marked_range.is_some() {
                    Some(self.cursor())
                } else {
                    selection.is_empty().then(|| selection.cursor_offset())
                }
            })
        };
        if is_same_text && carets().eq(bracket_matches.carets.iter().copied()) {
            return;
        }

        let carets = carets().collect::<Vec<_>>();
        let search = (!carets.is_empty()).then(|| {
            Rc::new(cx.spawn(async move |state, cx| {
                cx.background_executor().timer(SEARCH_DELAY).await;
                _ = state.update(cx, |state, cx| state.find_bracket_matches(cx));
            }))
        });
        if let LayoutMode::CodeEditor {
            bracket_matches, ..
        } = &mut self.mode
        {
            if carets.is_empty() {
                bracket_matches.ranges.clear();
            }
            bracket_matches.revision = self.document_revision;
            bracket_matches.carets = carets;
            bracket_matches.search = search;
        }
    }

    /// Search again in a new tree of the highlighter, unless a search is to come.
    pub(super) fn refresh_bracket_matches(&mut self, cx: &mut Context<Self>) {
        if matches!(&self.mode, LayoutMode::CodeEditor { bracket_matches, .. }
            if bracket_matches.search.is_none())
        {
            self.find_bracket_matches(cx);
        }
    }

    fn find_bracket_matches(&mut self, cx: &mut Context<Self>) {
        let LayoutMode::CodeEditor {
            language,
            highlighter,
            bracket_matches,
            match_brackets,
            ..
        } = &self.mode
        else {
            return;
        };
        // The next layout searches in the new text.
        if !match_brackets || bracket_matches.revision != self.document_revision {
            return;
        }

        let highlighter = highlighter.borrow();
        let executor = cx.background_executor();
        let start = executor.now();
        let is_late = Cell::new(false);
        let is_late = || {
            is_late.set(is_late.get() || executor.now() - start >= SEARCH_BUDGET);
            is_late.get()
        };
        // What the highlighter tells of the piece of text that was asked about last.
        let known = RefCell::new((0..0, Vec::new()));
        let is_code = |offset| {
            if is_late() {
                return false;
            }
            let mut known = known.borrow_mut();
            if !known.0.contains(&offset) {
                let (chunk, chunk_start) = self.text.chunk(offset);
                let chunk = chunk_start..chunk_start + chunk.len();
                let Some(contexts) = highlighter
                    .as_ref()
                    .and_then(|highlighter| highlighter.syntax_contexts(&chunk))
                else {
                    return language.context_at(&self.text, offset) == SyntaxContext::Code;
                };
                *known = (chunk, contexts);
            }
            let contexts = &known.1;
            let next = contexts.partition_point(|(range, _)| range.end <= offset);
            contexts.get(next).is_none_or(|(range, context)| {
                offset < range.start || *context == SyntaxContext::Code
            })
        };
        let pairs = &language.config().brackets;
        let carets = &bracket_matches.carets;
        let mut ranges = matching_brackets(&self.text, carets, pairs, is_code, is_late);
        // Unread text can hold the right partner, so a part of the answer is none.
        if is_late() {
            ranges.clear();
        }
        drop(highlighter);

        if let LayoutMode::CodeEditor {
            bracket_matches, ..
        } = &mut self.mode
        {
            bracket_matches.search = None;
            if bracket_matches.ranges != ranges {
                bracket_matches.ranges = ranges;
                cx.notify();
            }
        }
    }
}

/// Normalize configured bracket pairs to lowercase, dropping empty pairs and
/// pairs whose open and close delimiters are identical.
pub(super) fn normalize_bracket_pairs(pairs: &[BracketPair]) -> Vec<[String; 2]> {
    pairs
        .iter()
        .map(|pair| [&pair.open, &pair.close].map(|it| it.to_ascii_lowercase()))
        // Nothing tells whether a delimiter opens or closes when both are the same.
        .filter(|[open, close]| !open.is_empty() && !close.is_empty() && open != close)
        .collect()
}

/// Whether `delimiter` (already ASCII-lowercased) matches at `start`, and not
/// as part of a longer word.
pub(super) fn is_delimiter_at(text: &Rope, delimiter: &str, start: usize) -> bool {
    if !text.is_char_boundary(start) {
        return false;
    }
    let mut chars = text.chars_at(start);
    let before = || text.chars_at(start).reversed().next();
    delimiter
        .chars()
        .all(|expected| chars.next().map(|c| c.to_ascii_lowercase()) == Some(expected))
        && !(delimiter.ends_with(is_word_char) && chars.next().is_some_and(is_word_char))
        && !(delimiter.starts_with(is_word_char) && before().is_some_and(is_word_char))
}

/// Find the bracket each of `carets` touches and its partner, in document order
/// and without overlaps.
///
/// Only brackets that start where `is_code` holds count. Delimiters match in any
/// ASCII letter case, as in Monaco, and words only as whole words. What was not
/// found when `is_late` turns true is missing.
fn matching_brackets(
    text: &Rope,
    carets: &[usize],
    pairs: &[BracketPair],
    is_code: impl Fn(usize) -> bool,
    is_late: impl Fn() -> bool,
) -> Vec<Range<usize>> {
    let pairs = normalize_bracket_pairs(pairs);
    let mut delimiters = pairs
        .iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>();
    delimiters.sort_by_key(|delimiter| (Reverse(delimiter.len()), *delimiter));
    delimiters.dedup();

    let search = BracketSearch {
        text,
        pairs: &pairs,
        delimiters,
        is_code: &is_code,
        is_late: &is_late,
        max_distance: MAX_SEARCH_DISTANCE / carets.len().max(1),
    };
    let mut found = BTreeMap::<usize, usize>::new();
    // In document order, whichever caret was added first.
    let carets = carets.iter().copied().collect::<BTreeSet<_>>();
    let carets = carets.into_iter().take_while(|_| !is_late());
    for pair in carets.filter_map(|caret| search.pair_at(caret)) {
        // Two carets can read the same characters as parts of different pairs, as
        // in `/*a*/*b*/`. The pair of the first caret stays, and stays whole.
        let is_free = pair.iter().all(|range| {
            found
                .range(..range.end)
                .next_back()
                .is_none_or(|(_, end)| *end <= range.start)
        });
        if is_free {
            found.extend(pair.map(|range| (range.start, range.end)));
        }
    }
    found.into_iter().map(|(start, end)| start..end).collect()
}

struct BracketSearch<'a> {
    text: &'a Rope,
    pairs: &'a [[String; 2]],
    /// Every delimiter of `pairs` once, the longest first, so that `end if` is
    /// found before the `if` in it.
    delimiters: Vec<&'a str>,
    is_code: &'a dyn Fn(usize) -> bool,
    is_late: &'a dyn Fn() -> bool,
    max_distance: usize,
}

impl BracketSearch<'_> {
    /// The bracket that touches `caret` and its partner.
    ///
    /// Between two brackets the one after the caret is taken, or the one before
    /// it when that one has no partner, as in Monaco.
    fn pair_at(&self, caret: usize) -> Option<[Range<usize>; 2]> {
        let mut touching: Vec<(&str, Range<usize>)> = Vec::new();
        for &delimiter in &self.delimiters {
            for start in caret.saturating_sub(delimiter.len())..=caret {
                let range = start..start + delimiter.len();
                if self.is_at(delimiter, start) && !self.is_inside_longer(&range) {
                    touching.push((delimiter, range));
                }
            }
        }
        touching.sort_by_key(|(_, range)| Reverse(range.start));
        touching
            .into_iter()
            .filter(|(_, range)| (self.is_code)(range.start))
            .find_map(|(delimiter, range)| {
                let (found, partner) = self.partner(delimiter, &range)?;
                // Overlapping delimiters, such as `]` and `]]`, can read
                // differently from the other side. A pair holds from both.
                // Single characters do not overlap.
                let can_overlap = self.delimiters.iter().any(|d| d.chars().count() > 1);
                if can_overlap
                    && (self.is_inside_longer(&partner)
                        || self
                            .partner(found, &partner)
                            .is_none_or(|(_, back)| back != range))
                {
                    return None;
                }
                Some([range, partner])
            })
    }

    /// Whether the delimiter at `range` is a part of a longer one in code.
    fn is_inside_longer(&self, range: &Range<usize>) -> bool {
        self.delimiters.iter().any(|longer| {
            longer.len() > range.len()
                && (range.end.saturating_sub(longer.len())..=range.start)
                    .any(|start| self.is_at(longer, start) && (self.is_code)(start))
        })
    }

    /// Read away from the bracket at `range`, forward from an opening one and
    /// backward from a closing one, past the pairs nested in between.
    fn partner(&self, delimiter: &str, range: &Range<usize>) -> Option<(&str, Range<usize>)> {
        // Pairs that share a delimiter, such as `if`/`end` and `do`/`end`, nest in
        // each other, so all of theirs count. One pass for each pair finds them.
        let mut related = vec![delimiter];
        for pair in self.pairs.iter().flat_map(|_| self.pairs) {
            let [open, close] = pair.each_ref().map(String::as_str);
            if related.contains(&open) != related.contains(&close) {
                related.extend([open, close]);
            }
        }
        // Of the others, only those of several characters can have a related one in them.
        let delimiters = self
            .delimiters
            .iter()
            .copied()
            .filter(|it| related.contains(it) || it.chars().nth(1).is_some())
            .collect::<Vec<_>>();
        let is_open = |delimiter: &str| self.pairs.iter().any(|[open, _]| open == delimiter);

        let forward = is_open(delimiter);
        let advance = |offset: usize, len: usize| {
            if forward { offset + len } else { offset - len }
        };
        let origin = if forward { range.end } else { range.start };
        let mut chars = self.text.chars_at(origin);
        if !forward {
            chars = chars.reversed();
        }
        let mut offset = origin;
        let mut depth = 0;
        let mut steps = 0_usize;
        while offset.abs_diff(origin) < self.max_distance {
            // Not at each character, because the clock costs more than one.
            if steps.is_multiple_of(256) && (self.is_late)() {
                return None;
            }
            steps += 1;
            let c = chars.next()?;
            let found = delimiters.iter().copied().find(|delimiter| {
                let mut it = delimiter.chars();
                let first = if forward { it.next() } else { it.next_back() };
                if first != Some(c.to_ascii_lowercase()) || (!forward && delimiter.len() > offset) {
                    return false;
                }
                let start = offset.min(advance(offset, delimiter.len()));
                self.is_at(delimiter, start) && (self.is_code)(start)
            });
            let Some(found) = found else {
                offset = advance(offset, c.len_utf8());
                continue;
            };

            for _ in found.chars().skip(1) {
                chars.next();
            }
            let start = offset.min(advance(offset, found.len()));
            offset = advance(offset, found.len());
            if !related.contains(&found) {
                continue;
            }
            if is_open(found) == forward {
                depth += 1;
            } else if depth > 0 {
                depth -= 1;
            } else {
                let mut pair = [delimiter, found];
                if !forward {
                    pair.reverse();
                }
                let is_pair = self.pairs.iter().any(|it| *it == pair);
                return is_pair.then(|| (found, start..start + found.len()));
            }
        }
        None
    }

    /// Whether `delimiter` is at `start`, and not as a part of a longer word.
    fn is_at(&self, delimiter: &str, start: usize) -> bool {
        is_delimiter_at(self.text, delimiter, start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Match the brackets of `spec`, where `|` is a caret and text in double
    /// quotes is not code, and write what was found between `<` and `>`.
    fn matched(spec: &str, pairs: &[(&'static str, &'static str)]) -> String {
        let mut text = String::new();
        let mut carets = Vec::new();
        for c in spec.chars() {
            if c == '|' {
                carets.push(text.len());
            } else {
                text.push(c);
            }
        }
        let pairs = pairs.iter().map(|it| BracketPair::new(it.0, it.1));
        let pairs = pairs.collect::<Vec<_>>();
        let find = |carets: &[usize]| {
            let is_code = |offset: usize| text[..offset].matches('"').count() % 2 == 0;
            matching_brackets(&Rope::from_str(&text), carets, &pairs, is_code, || false)
        };
        let found = find(&carets);
        carets.reverse();
        assert_eq!(
            find(&carets),
            found,
            "{spec:?} with the carets in another order"
        );
        for range in found.into_iter().rev() {
            text.insert(range.end, '>');
            text.insert(range.start, '<');
        }
        text
    }

    #[test]
    fn a_bracket_is_matched_past_nested_pairs_and_strings() {
        let pairs = &[("(", ")"), ("[", "]"), ("{", "}")];
        for (spec, expected) in [
            ("|(a (é) [)", "<(>a (é) [<)>"),
            ("(|a (é) [)", "<(>a (é) [<)>"),
            ("(a (é) [)|", "<(>a (é) [<)>"),
            ("(a (é|) [)", "(a <(>é<)> [)"),
            ("|(\")\" )", "<(>\")\" <)>"),
            ("(\"(|)\")", "(\"()\")"),
            ("{|\r\n  a\r\n}", "<{>\r\n  a\r\n<}>"),
            ("|(a) [b|]", "<(>a<)> <[>b<]>"),
            // Between two brackets, the one after the caret if it has a partner.
            ("()|()", "()<(><)>"),
            ("()|(", "<(><)>("),
            ("(|)", "<(><)>"),
            // Without a partner.
            ("|(", "("),
            ("|(a]", "(a]"),
            (")|", ")"),
            ("(a|b)", "(ab)"),
        ] {
            assert_eq!(matched(spec, pairs), expected, "{spec:?}");
        }
    }

    #[test]
    fn words_match_whole_and_in_any_letter_case() {
        let pairs = &[
            ("IF", "END_IF"),
            ("begin", "end"),
            ("do", "end"),
            ("try", "catch"),
            ("catch", "end"),
            ("~", "~"),
        ];
        for (spec, expected) in [
            ("|IF elif if END_IF end_if", "<IF> elif if END_IF <end_if>"),
            ("if iffy END|_IF", "<if> iffy <END_IF>"),
            // `end` closes both, so the one of the nested `do` is not taken.
            ("|begin do end end", "<begin> do end <end>"),
            ("begin do end end|", "<begin> do end <end>"),
            // `catch` closes one pair and opens another, so it is an opening one.
            ("try |catch end", "try <catch> <end>"),
            ("|try catch end", "try catch end"),
            ("|~a~", "~a~"),
        ] {
            assert_eq!(matched(spec, pairs), expected, "{spec:?}");
        }
    }

    #[test]
    fn overlapping_delimiters_are_marked_only_in_whole_pairs() {
        let pairs = &[
            ("[", "]"),
            ("[[", "]]"),
            ("/*", "*/"),
            ("if", "end if"),
            ("(", ")"),
            ("(\"", "\")"),
        ];
        for (spec, expected) in [
            ("|[[a [b] ]]", "<[[>a [b] <]]>"),
            ("[[a [b] ]]|", "<[[>a [b] <]]>"),
            // The first two of `]]]` close `[[` from either end.
            ("|[[a[b]]]", "<[[>a[b<]]>]"),
            ("[[a[b]]]|", "[[a[b]]]"),
            ("|[[a[b]]]|", "<[[>a[b<]]>]"),
            // The `]` that is left of `]]]` is also a half of `]]`.
            ("|[x]]]", "[x]]]"),
            ("[x]]|]", "[x]]]"),
            ("[x]]]|", "[x]]]"),
            // Two carets read the same characters as parts of different pairs.
            ("|/*a*/*b*/", "</*>a<*/>*b*/"),
            ("/*a*/*b*/|", "/*a*</*>b<*/>"),
            ("|/*a*/*b*/|", "</*>a<*/>*b*/"),
            ("|if a end if", "<if> a <end if>"),
            ("if a end if|", "<if> a <end if>"),
            // The longer `")` starts in the string, so only the `)` in it counts.
            ("|( \"a\")", "<(> \"a\"<)>"),
            ("( \"a\")|", "<(> \"a\"<)>"),
        ] {
            assert_eq!(matched(spec, pairs), expected, "{spec:?}");
        }
    }

    #[test]
    fn a_partner_is_searched_for_up_to_a_distance_the_carets_divide() {
        let find = |distance: usize, carets: &[usize]| {
            let text = Rope::from_str(&format!("({})", " ".repeat(distance)));
            let pairs = [BracketPair::new("(", ")")];
            matching_brackets(&text, carets, &pairs, |_| true, || false).len()
        };
        assert_eq!(find(MAX_SEARCH_DISTANCE - 1, &[0]), 2);
        assert_eq!(find(MAX_SEARCH_DISTANCE, &[0]), 0);
        assert_eq!(find(MAX_SEARCH_DISTANCE / 2, &[0, 10]), 0);
    }

    #[test]
    fn a_late_search_reads_no_further() {
        let pairs = [BracketPair::new("(", ")")];
        let far = MAX_SEARCH_DISTANCE - 1;
        // In text without brackets too, where nothing asks what is code.
        for between in [" ".repeat(far), "()".repeat(far / 2)] {
            let text = Rope::from_str(&format!("({between})"));
            let checks = Cell::new(0);
            let is_late = || checks.replace(checks.get() + 1) >= 2;
            let found = matching_brackets(&text, &[0, 1, 2], &pairs, |_| true, is_late);
            // The last check is for the second caret, which is not looked at.
            assert_eq!((found, checks.get()), (vec![], 4));
        }
    }
}
