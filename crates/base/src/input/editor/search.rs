use crate::input::InputModeKind;
use aho_corasick::{AhoCorasick, Input};
use gpui::{Context, SharedString, Window};
use ropey::Rope;
use std::{ops::Range, rc::Rc};
use sum_tree::Bias;

use super::{
    InputBaseState, Replace, RopeExt as _, Search,
    decorations::{adjust_point_for_edits, prefix_deltas},
    movement::MoveDirection,
    state::ScrollPadding,
};

/// Stateful, presentation-independent search engine used by text inputs.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SearchMatcher {
    text: Rope,
    pub query: Option<AhoCorasick>,
    /// The query for a case-insensitive search that is not ASCII, which
    /// `query` folds only for ASCII letters.
    unicode_query: Option<regex::Regex>,
    /// The query of a regular expression search, `None` while it is invalid.
    /// `query` and `unicode_query` are only for a literal search.
    pattern: Option<Rc<regex::Regex>>,
    /// The query and case mode as they were set, to compile them again when
    /// an option changes.
    source: SharedString,
    case_insensitive: bool,
    matched_ranges: Rc<Vec<Range<usize>>>,
    current_match_ix: usize,
    replacing: bool,
    whole_word: bool,
    regex: bool,
    /// The part of the text to search, `None` for all of it.
    range: Option<Range<usize>>,
    /// What `range` was when `matched_ranges` were found. An edit moves `range`,
    /// also one that leaves the text the same.
    searched_range: Option<Range<usize>>,
}

/// One search over an input: the query, how the built-in panel shows it, and
/// its matches. Read it through [`InputBaseState::search_session`]; it is
/// written only through the input state's search methods, and it grows, so
/// build it with `Default` and do not destructure it exhaustively.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SearchSession {
    /// The built-in search panel is showing.
    pub open: bool,
    pub replace_mode: bool,
    pub case_insensitive: bool,
    pub query: String,
    pub replacement: String,
    pub anchor_offset: Option<usize>,
    pub matcher: SearchMatcher,
    /// A search is in progress and its matches are highlighted: the panel is
    /// open, or a query was set without it and not closed since.
    active: bool,
}

impl Default for SearchSession {
    fn default() -> Self {
        Self {
            open: false,
            active: false,
            replace_mode: false,
            case_insensitive: true,
            query: String::new(),
            replacement: String::new(),
            anchor_offset: None,
            matcher: SearchMatcher::new(),
        }
    }
}

impl SearchSession {
    pub(crate) fn open(&mut self, replace_mode: bool, replaceable: bool) {
        self.open = true;
        self.active = true;
        self.replace_mode = replace_mode && replaceable;
    }

    /// Start a search without the built-in panel. A custom search UI drives
    /// the session through [`InputBaseState::set_search_query`], and the
    /// editor highlights the matches the same way it does for the panel.
    pub(crate) fn activate(&mut self) {
        self.active = true;
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.active = false;
        self.matcher.range = None;
    }

    /// Whether a search is in progress: the built-in panel is open, or a
    /// query was set without it and [`InputBaseState::close_search`] has not
    /// run since. Matches are highlighted while this holds.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Whether matches must be whole words. Set through the input state's
    /// [`InputBaseState::set_search_whole_word`] or the panel's toggle.
    pub fn is_whole_word(&self) -> bool {
        self.matcher.is_whole_word()
    }

    /// Whether the query is a regular expression. Set through the input
    /// state's [`InputBaseState::set_search_regex`] or the panel's toggle.
    pub fn is_regex(&self) -> bool {
        self.matcher.is_regex()
    }

    /// The part of the text the search is limited to, `None` for all of it. Set
    /// through the input state's [`InputBaseState::set_search_range`] or the
    /// panel's toggle.
    pub fn range(&self) -> Option<Range<usize>> {
        self.matcher.range.clone()
    }

    pub(crate) fn update_query(&mut self, query: impl Into<String>, case_insensitive: bool) {
        let query = query.into();
        if self.query == query && self.case_insensitive == case_insensitive {
            return;
        }

        self.query = query;
        self.case_insensitive = case_insensitive;
        self.matcher.update_query(&self.query, case_insensitive);
    }
}

impl<M: InputModeKind> InputBaseState<M> {
    /// Open the search session, or re-invoke it if it is already open.
    ///
    /// This is not idempotent: every call advances
    /// [`InputBaseState::search_activation_revision`], and the presentation
    /// layer answers that by re-focusing the search field and selecting its
    /// contents, the same as pressing the shortcut a second time. Call it from
    /// an action or another user gesture, never from a render pass or an
    /// observer that runs every frame — that would re-select the field under
    /// the user on every frame and make it impossible to type.
    pub fn open_search(&mut self, replace_mode: bool, cx: &mut Context<Self>) {
        if !self.searchable {
            return;
        }
        self.search_activation_revision = self.search_activation_revision.wrapping_add(1);
        self.search_session
            .open(replace_mode, self.is_replaceable());
        let selected = self.selected_text().to_string();
        let query = if selected.is_empty() {
            self.search_session.query.clone()
        } else if self.search_session.is_regex() {
            // The selection is the text to find, not a pattern. A one-line
            // search field can show its line breaks and tabs only as escapes.
            regex::escape(&selected)
                .replace('\n', r"\n")
                .replace('\r', r"\r")
                .replace('\t', r"\t")
        } else {
            selected
        };
        self.set_search_query(query, self.search_session.case_insensitive, cx);
    }

    pub fn search_session(&self) -> &SearchSession {
        &self.search_session
    }

    /// A counter that advances every time [`InputBaseState::open_search`] runs,
    /// including while the session is already open.
    ///
    /// Re-invoking search leaves the session itself identical, so a presentation
    /// layer that decides what to rebuild by comparing session state cannot see
    /// the second request. Fold this into that comparison to notice it.
    pub fn search_activation_revision(&self) -> u64 {
        self.search_activation_revision
    }

    #[doc(hidden)]
    pub fn set_search_replace_mode(&mut self, replace_mode: bool, cx: &mut Context<Self>) {
        self.search_session.replace_mode = replace_mode && self.is_replaceable();
        cx.notify();
    }

    /// Returns true if the search panel can replace the matches.
    ///
    /// This is false when the input is not `replaceable`, or when it is
    /// `disabled` or `readonly`.
    pub fn is_replaceable(&self) -> bool {
        self.replaceable && self.is_editable()
    }

    /// Set the search query and highlight its matches.
    ///
    /// This is the entry point for a custom search UI: it needs neither
    /// `searchable` nor the built-in panel. Navigate the matches with
    /// [`InputBaseState::next_search_match`] and
    /// [`InputBaseState::previous_search_match`], read the count and the
    /// current index from [`InputBaseState::search_session`], and end the
    /// search with [`InputBaseState::close_search`].
    ///
    /// A changed query or case mode starts at the current viewport. Setting
    /// the same query and case mode again retains the current occurrence.
    pub fn set_search_query(
        &mut self,
        query: impl Into<String>,
        case_insensitive: bool,
        cx: &mut Context<Self>,
    ) {
        let query = query.into();
        self.search_session.activate();
        if query == self.search_session.query
            && case_insensitive == self.search_session.case_insensitive
        {
            self.search_session.anchor_offset = None;
            self.sync_search_matcher();
            cx.notify();
        } else {
            self.change_search(|session| session.update_query(query, case_insensitive), cx);
        }
    }

    /// Change the query or an option of the search and start at the current
    /// viewport. The change recomputes the matches, over the current text: a
    /// closed search still has the one it was closed with.
    fn change_search(&mut self, change: impl FnOnce(&mut SearchSession), cx: &mut Context<Self>) {
        let anchor = self
            .last_layout
            .as_ref()
            .map(|layout| layout.visible_range_offset.start);
        self.search_session.anchor_offset = anchor;
        self.search_session.matcher.set_text(&self.text);
        change(&mut self.search_session);
        if let Some(anchor) = anchor {
            self.search_session.matcher.update_cursor_by_offset(anchor);
        }
        cx.notify();
    }

    /// Require search matches to be whole words.
    ///
    /// A match is a whole word when the character immediately before it and
    /// the character immediately after it are not word characters
    /// (`char::is_alphanumeric()` or `_`). The bounds are evaluated on whole
    /// Unicode characters, so a match adjacent to an accented letter or a CJK
    /// character is not a whole word. In a regular expression search the word
    /// characters are the ones `\w` matches.
    ///
    /// The option is off by default and stays in effect across query and case
    /// changes, like [`InputBaseState::set_search_query`]'s case mode. The
    /// built-in search panel toggles it with
    /// [`InputBaseState::search_session`]'s current value, and a custom search
    /// UI can set it through this method.
    pub fn set_search_whole_word(&mut self, whole_word: bool, cx: &mut Context<Self>) {
        if self.search_session.is_whole_word() != whole_word {
            self.change_search(|session| session.matcher.set_whole_word(whole_word), cx);
        }
    }

    /// Treat the search query as a regular expression.
    ///
    /// The syntax is the one of the [`regex`] crate. Unless the pattern sets
    /// other flags, `^` and `$` match at every line and `.` stops at the end of
    /// one. A pattern that names a line break, as `\n` or `\s` does, can match
    /// across lines. Matches of no characters, as `a*` finds between other
    /// letters, are left out. Replacements stay literal: `$1` inserts `$1`.
    ///
    /// While a pattern is not valid there are no matches, and
    /// [`SearchMatcher::is_invalid`] tells it from a query that finds nothing.
    ///
    /// The option is off by default, combines with the case mode and
    /// [`InputBaseState::set_search_whole_word`], and stays in effect across
    /// query changes like them.
    pub fn set_search_regex(&mut self, regex: bool, cx: &mut Context<Self>) {
        if self.search_session.is_regex() != regex {
            self.change_search(|session| session.matcher.set_regex(regex), cx);
        }
    }

    /// Limit the search to a UTF-8 byte range of the text, or search all of it
    /// with `None`.
    ///
    /// Only matches that lie inside the range are highlighted, counted,
    /// navigated and replaced. The text around it still decides what is a whole
    /// word or the start of a line. To search in the selection, pass
    /// [`InputBaseState::selected_range`].
    ///
    /// The range stays on its text across later edits. Text inserted at either
    /// end becomes part of it, and so does a replacement that reaches over an
    /// end, such as one of the whole text. It lasts across query and option
    /// changes, until [`InputBaseState::close_search`].
    pub fn set_search_range(&mut self, range: Option<Range<usize>>, cx: &mut Context<Self>) {
        if self.search_session.range() != range {
            self.change_search(|session| session.matcher.set_range(range), cx);
        }
    }

    /// End the search: hide the built-in panel and the match highlights, and
    /// drop the range of [`InputBaseState::set_search_range`]. The query is kept
    /// so the next [`InputBaseState::open_search`] resumes it.
    pub fn close_search(&mut self, cx: &mut Context<Self>) {
        self.search_session.close();
        cx.notify();
    }

    pub fn next_search_match(&mut self, cx: &mut Context<Self>) -> Option<Range<usize>> {
        self.sync_search_matcher();
        let range = self.search_session.matcher.next()?;
        // Match order does not describe viewport direction after a manual
        // scroll. Always allow search navigation to reveal the active match.
        self.scroll_to_with_padding(range.end, None, ScrollPadding::SurroundingLines, cx);
        Some(range)
    }

    pub fn previous_search_match(&mut self, cx: &mut Context<Self>) -> Option<Range<usize>> {
        self.sync_search_matcher();
        let range = self.search_session.matcher.next_back()?;
        // Match order does not describe viewport direction after a manual
        // scroll. Always allow search navigation to reveal the active match.
        self.scroll_to_with_padding(range.start, None, ScrollPadding::SurroundingLines, cx);
        Some(range)
    }

    /// Replace the current match and move on to the next one. Returns whether
    /// there was a match to replace.
    pub fn replace_current_search_match(
        &mut self,
        replacement: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_replaceable() {
            return false;
        }
        self.sync_search_matcher();
        let matcher = &mut self.search_session.matcher;
        let Some(range) = matcher
            .matched_ranges()
            .get(matcher.current_match_index())
            .cloned()
        else {
            return false;
        };
        let next = matcher.peek().unwrap_or_else(|| range.clone());
        let direction = matcher
            .has_next_without_wrap()
            .then_some(MoveDirection::Down);
        matcher.begin_replacement();
        let range_utf16 = self.range_to_utf16(&range);
        self.scroll_to(next.end, direction, cx);
        self.replace_text_in_range_silent(Some(range_utf16), replacement, window, cx);
        // The replacement can match the query itself, as `Foo` for `foo`
        // does, and is not to be replaced again.
        self.sync_search_matcher();
        self.search_session
            .matcher
            .move_to_match_from(range.start + replacement.len());
        true
    }

    /// Replace every match. Returns how many were replaced.
    pub fn replace_all_search_matches(
        &mut self,
        replacement: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        if !self.is_replaceable() {
            return 0;
        }
        self.sync_search_matcher();
        let ranges = self.search_session.matcher.matched_ranges();
        if ranges.is_empty() {
            return 0;
        }
        self.search_session.matcher.begin_replacement();
        let count = ranges.len();
        if self.is_multi_line() {
            self.replace_ranges_in_place(&ranges, replacement, window, cx);
        } else {
            let mut text = self.text.clone();
            for range in ranges.iter().rev() {
                text.replace(range.clone(), replacement);
            }
            let text = text.to_string();
            self.replace_text_in_range_silent(Some(0..self.text.len()), &text, window, cx);
        }
        self.scroll_to(0, Some(MoveDirection::Down), cx);
        count
    }

    /// Keep the matches in step with an edit. A closed search skips the scan:
    /// it copies and searches the whole document, and nothing reads the
    /// matches until the search is resumed or navigated, which sync first.
    pub(super) fn update_search(&mut self, _cx: &mut gpui::App) {
        if !self.search_session.is_active() {
            return;
        }
        self.sync_search_matcher();
    }

    /// Recompute the matches if the text changed since the last scan.
    fn sync_search_matcher(&mut self) {
        self.search_session.matcher.update(&self.text);
    }

    /// An input that is not `searchable` leaves the shortcut to its
    /// ancestors, so a custom search UI can take it.
    pub(super) fn on_action_search(&mut self, _: &Search, _: &mut Window, cx: &mut Context<Self>) {
        if !self.searchable {
            cx.propagate();
            return;
        }
        self.open_search(false, cx);
    }

    pub(super) fn on_action_replace(
        &mut self,
        _: &Replace,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.searchable {
            cx.propagate();
            return;
        }
        self.open_search(true, cx);
    }
}

impl Default for SearchMatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchMatcher {
    pub fn new() -> Self {
        Self {
            text: "".into(),
            query: None,
            unicode_query: None,
            pattern: None,
            source: SharedString::default(),
            case_insensitive: false,
            matched_ranges: Rc::new(Vec::new()),
            current_match_ix: 0,
            replacing: false,
            whole_word: false,
            regex: false,
            range: None,
            searched_range: None,
        }
    }

    /// Set the source text right before a change that recomputes the matches.
    fn set_text(&mut self, text: &Rope) {
        self.text = text.clone();
        self.replacing = false;
    }

    /// Update the source text and recompute matches.
    pub fn update(&mut self, text: &Rope) {
        if self.text.eq(text) && self.range == self.searched_range {
            self.replacing = false;
            return;
        }
        self.text = text.clone();
        self.update_matches();
    }

    pub fn update_query(&mut self, query: &str, case_insensitive: bool) {
        self.source = SharedString::new(query);
        self.case_insensitive = case_insensitive;
        self.compile_query();
        self.update_matches();
    }

    fn compile_query(&mut self) {
        let query: &str = &self.source;
        let case_insensitive = self.case_insensitive;
        self.pattern = None;
        if self.regex {
            self.query = None;
            self.unicode_query = None;
            if !query.is_empty() {
                self.pattern =
                    compile_pattern(query, case_insensitive, self.whole_word).map(Rc::new);
            }
            return;
        }
        self.query = (!query.is_empty()).then(|| {
            AhoCorasick::builder()
                .ascii_case_insensitive(case_insensitive)
                .build([query])
                .expect("failed to build input search query")
        });
        // A query too long to compile within the regex size limit keeps the
        // ASCII-folding matcher rather than failing the search.
        self.unicode_query = (case_insensitive && !query.is_ascii())
            .then(|| {
                regex::RegexBuilder::new(&regex::escape(query))
                    .case_insensitive(true)
                    .build()
                    .ok()
            })
            .flatten();
    }

    /// Require matches to be whole words, filtering the current text again.
    ///
    /// The setting is off by default and stays in effect when
    /// [`SearchMatcher::update_query`] changes the query, so a search UI only
    /// sets it when the user toggles the option. A match is kept when the
    /// characters around it on both sides are not word characters
    /// (`char::is_alphanumeric()` or `_`, and for a regular expression the ones
    /// `\w` matches).
    pub fn set_whole_word(&mut self, whole_word: bool) {
        if self.whole_word == whole_word {
            return;
        }
        self.whole_word = whole_word;
        if self.regex {
            self.compile_query();
        }
        self.update_matches();
    }

    /// Whether matches must be whole words.
    pub fn is_whole_word(&self) -> bool {
        self.whole_word
    }

    /// Treat the query as a regular expression, matching the current text
    /// again. See [`InputBaseState::set_search_regex`] for what a pattern
    /// matches.
    ///
    /// The setting is off by default and stays in effect when
    /// [`SearchMatcher::update_query`] changes the query. Changing it compiles
    /// that query again, which replaces a matcher assigned to
    /// [`SearchMatcher::query`].
    pub fn set_regex(&mut self, regex: bool) {
        if self.regex == regex {
            return;
        }
        self.regex = regex;
        self.compile_query();
        self.update_matches();
    }

    /// Whether the query is a regular expression.
    pub fn is_regex(&self) -> bool {
        self.regex
    }

    /// Limit the matches to a range of the current text, finding them again.
    fn set_range(&mut self, range: Option<Range<usize>>) {
        self.range = range.map(|range| {
            let start = self.text.clip_offset(range.start, Bias::Left);
            start..self.text.clip_offset(range.end, Bias::Right).max(start)
        });
        self.update_matches();
    }

    /// Keep the range on its text across a sorted, disjoint batch of
    /// `(pre_edit_range, inserted_len)` edits.
    ///
    /// Unlike a decoration, the range takes in text inserted right at its start
    /// or end, so undoing a deletion there brings the deleted text back into it.
    pub(super) fn adjust_range(&mut self, edits: &[(Range<usize>, usize)]) {
        let Some(range) = &mut self.range else {
            return;
        };
        let deltas = prefix_deltas(edits);
        let start = adjust_point_for_edits(range.start, edits, &deltas);
        let ix = edits.partition_point(|(edited, _)| edited.end <= range.end);
        let end = match edits.get(ix) {
            Some((edited, inserted_len)) if edited.start < range.end => edited.start + inserted_len,
            _ => range.end,
        };
        *range = start..end.saturating_add_signed(deltas[ix]);
    }

    /// Whether the query is not a valid regular expression, so nothing can
    /// match it. A pattern that compiles to more than the [`regex`] crate's
    /// size limit is invalid too; a literal or an empty query never is.
    pub fn is_invalid(&self) -> bool {
        self.regex && !self.source.is_empty() && self.pattern.is_none()
    }

    pub fn matched_ranges(&self) -> Rc<Vec<Range<usize>>> {
        self.matched_ranges.clone()
    }

    pub fn current_match_index(&self) -> usize {
        self.current_match_ix
    }

    /// The index of the current match into [`SearchMatcher::matched_ranges`],
    /// `None` while there is no match.
    pub fn current(&self) -> Option<usize> {
        (!self.is_empty()).then_some(self.current_match_ix)
    }

    pub fn len(&self) -> usize {
        self.matched_ranges.len()
    }

    pub fn is_empty(&self) -> bool {
        self.matched_ranges.is_empty()
    }

    /// `2/5`: the current match and the total, `0/0` without matches.
    pub fn label(&self) -> String {
        match self.current() {
            Some(ix) => format!("{}/{}", ix + 1, self.len()),
            None => "0/0".into(),
        }
    }

    fn peek(&self) -> Option<Range<usize>> {
        self.next_index()
            .and_then(|ix| self.matched_ranges.get(ix).cloned())
    }

    fn has_next_without_wrap(&self) -> bool {
        self.current_match_ix < self.matched_ranges.len().saturating_sub(1)
    }

    pub fn update_cursor_by_offset(&mut self, offset: usize) {
        for (ix, range) in self.matched_ranges.iter().enumerate() {
            self.current_match_ix = ix;
            // A match that takes a line break with it can end right at `offset`,
            // and is before it then.
            if range.end > offset {
                return;
            }
        }
    }

    /// Preserve the current logical match while a replacement mutates text.
    fn begin_replacement(&mut self) {
        self.replacing = true;
    }

    #[cfg(test)]
    fn set_current_match_index(&mut self, index: usize) {
        self.current_match_ix = index.min(self.matched_ranges.len().saturating_sub(1));
    }

    /// Make the first match at or after `offset` the current one, wrapping to
    /// the first match when there is none.
    fn move_to_match_from(&mut self, offset: usize) {
        self.current_match_ix = self
            .matched_ranges
            .iter()
            .position(|range| range.start >= offset)
            .unwrap_or(0);
    }

    fn next_index(&self) -> Option<usize> {
        if self.is_empty() {
            None
        } else if self.has_next_without_wrap() {
            Some(self.current_match_ix + 1)
        } else {
            Some(0)
        }
    }

    fn update_matches(&mut self) {
        let Range { start, end } = self.range.clone().unwrap_or(0..self.text.len());
        let mut ranges = Vec::new();
        if self.regex {
            if let Some(pattern) = &self.pattern {
                let text = self.text.to_string();
                // Search the whole text from an offset rather than a slice of it,
                // which would hide from the pattern what surrounds the range.
                let mut offset = start;
                while let Some(found) = pattern.find_at(&text, offset)
                    && found.end() <= end
                {
                    offset = found.end();
                    if !found.is_empty() {
                        ranges.push(found.range());
                        continue;
                    }
                    // A match of no characters has nothing to highlight or replace.
                    let Some(next) = text[offset..].chars().next() else {
                        break;
                    };
                    offset += next.len_utf8();
                }
            }
        } else if let Some(query) = &self.unicode_query {
            let text = self.text.to_string();
            let mut offset = start;
            while let Some(found) = query.find_at(&text, offset)
                && found.end() <= end
            {
                let range = found.range();
                if self.whole_word && !has_whole_word_boundaries(&text, &range) {
                    // Look again from the next character, so this match does
                    // not hide a later one that overlaps it.
                    offset =
                        range.start + text[range.start..].chars().next().map_or(1, char::len_utf8);
                    continue;
                }
                offset = range.end.max(range.start + 1);
                ranges.push(range);
            }
        } else if let Some(query) = &self.query {
            let text = self.text.to_string();
            if self.whole_word {
                // Filter overlapping matches before enforcing non-overlap, so an
                // earlier match that fails the boundary check cannot consume a
                // later match that passes it.
                let mut previous_end = 0;
                for found in query.find_overlapping_iter(Input::new(&text).range(start..end)) {
                    let range = found.range();
                    if range.start < previous_end || !has_whole_word_boundaries(&text, &range) {
                        continue;
                    }
                    previous_end = range.end;
                    ranges.push(range);
                }
            } else {
                ranges.extend(
                    query
                        .stream_find_iter(&text.as_bytes()[start..end])
                        .map(|result| result.expect("input search match"))
                        .map(|found| start + found.start()..start + found.end()),
                );
            }
        }
        self.searched_range = self.range.clone();
        self.matched_ranges = Rc::new(ranges);
        if !self.replacing || self.is_empty() {
            self.current_match_ix = 0;
        } else {
            self.current_match_ix = self.current_match_ix.min(self.len() - 1);
        }
        self.replacing = false;
    }
}

/// Compile a regular expression query, `None` when it is not a valid one.
///
/// The whole-word bounds are part of the pattern rather than a filter over its
/// matches, so `cat|catalog` finds the whole word `catalog`.
fn compile_pattern(query: &str, case_insensitive: bool, whole_word: bool) -> Option<regex::Regex> {
    let compile = |pattern: &str| {
        regex::RegexBuilder::new(pattern)
            .case_insensitive(case_insensitive)
            .multi_line(true)
            .crlf(true)
            .build()
            .ok()
    };
    // The query has to be valid on its own: `a)(b` is not, but the group
    // around it below would make it so.
    let pattern = compile(query)?;
    if whole_word {
        // A `(?x)` query can end in a comment, which takes the rest of the
        // pattern with it unless a line break ends it.
        ["", "\n"]
            .into_iter()
            .find_map(|end| compile(&format!(r"\b{{start-half}}(?:{query}{end})\b{{end-half}}")))
    } else {
        Some(pattern)
    }
}

pub(super) fn has_whole_word_boundaries(text: &str, range: &Range<usize>) -> bool {
    let before = text[..range.start].chars().next_back();
    let after = text[range.end..].chars().next();
    !before.is_some_and(is_word_character) && !after.is_some_and(is_word_character)
}

fn is_word_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

impl Iterator for SearchMatcher {
    type Item = Range<usize>;

    fn next(&mut self) -> Option<Self::Item> {
        let ix = self.next_index()?;
        self.current_match_ix = ix;
        self.matched_ranges.get(ix).cloned()
    }
}

impl DoubleEndedIterator for SearchMatcher {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.is_empty() {
            return None;
        }
        if self.current_match_ix == 0 {
            self.current_match_ix = self.len();
        }
        self.current_match_ix -= 1;
        self.matched_ranges.get(self.current_match_ix).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_navigates_and_preserves_replacement_position() {
        let mut matcher = SearchMatcher::new();
        matcher.update(&Rope::from("foo FOO foo"));
        matcher.update_query("foo", true);
        assert_eq!(&*matcher.matched_ranges(), &[0..3, 4..7, 8..11]);
        assert_eq!(matcher.next(), Some(4..7));
        assert_eq!(matcher.next_back(), Some(0..3));

        matcher.set_current_match_index(2);
        matcher.begin_replacement();
        matcher.update(&Rope::from("foo FOO bar"));
        assert_eq!(matcher.current_match_index(), 1);
    }

    #[test]
    fn next_wraps_to_start() {
        let mut matcher = SearchMatcher::new();
        matcher.update(&Rope::from(".....aaaaa.....aaaaa.....aaaaa"));
        matcher.update_query("aaaaa", false);
        matcher.set_current_match_index(2);
        assert_eq!(matcher.next(), Some(5..10));
    }

    #[test]
    fn a_query_set_without_the_panel_keeps_the_session_active_until_closed() {
        let mut session = SearchSession::default();
        assert!(!session.is_active());

        session.open(false, true);
        assert!(session.is_active());
        session.close();
        assert!(!session.is_active());

        // A custom search UI never opens the panel; setting a query is what
        // turns the match highlights on, and closing turns them off again.
        session.activate();
        assert!(session.is_active());
        assert!(!session.open);
        session.close();
        assert!(!session.is_active());
    }

    #[test]
    fn identical_query_keeps_the_current_match() {
        let mut session = SearchSession::default();
        session.update_query("foo", true);
        session.matcher.update(&Rope::from("foo bar foo baz foo"));
        session.matcher.update_cursor_by_offset(12);
        assert_eq!(session.matcher.current_match_index(), 2);

        // Reopening Find and the styled search panel's initial query echo both
        // update the session with the same query. Neither should reset the
        // previously active occurrence.
        session.update_query("foo", true);

        assert_eq!(session.matcher.current_match_index(), 2);
        assert_eq!(session.matcher.label(), "3/3");
    }

    #[test]
    fn replacement_keeps_current_match_index_on_next_match() {
        let mut matcher = SearchMatcher::new();
        matcher.update(&Rope::from("foo foo foo"));
        matcher.update_query("foo", true);
        assert_eq!(matcher.label(), "1/3");

        assert!(matcher.has_next_without_wrap());
        matcher.begin_replacement();
        matcher.update(&Rope::from("bar foo foo"));
        assert_eq!(matcher.current_match_index(), 0);
        assert_eq!(matcher.matched_ranges()[0], 4..7);
        assert_eq!(matcher.label(), "1/2");

        matcher.set_current_match_index(1);
        assert!(!matcher.has_next_without_wrap());
        matcher.set_current_match_index(0);
        matcher.begin_replacement();
        matcher.update(&Rope::from("bar foo bar"));
        assert_eq!(matcher.current_match_index(), 0);
        assert_eq!(matcher.matched_ranges()[0], 4..7);
        assert_eq!(matcher.label(), "1/1");
    }

    #[test]
    fn update_matches_clamps_current_match_index_while_replacing() {
        let mut matcher = SearchMatcher::new();
        matcher.update(&Rope::from("foo foo foo"));
        matcher.update_query("foo", true);
        matcher.set_current_match_index(2);
        matcher.begin_replacement();

        matcher.update(&Rope::from("foo xoo foo"));

        assert_eq!(matcher.len(), 2);
        assert_eq!(matcher.current_match_index(), 1);
        assert_eq!(matcher.label(), "2/2");
    }

    fn whole_word_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
        let mut matcher = SearchMatcher::new();
        matcher.update(&Rope::from(text));
        matcher.update_query(query, false);
        matcher.set_whole_word(true);
        matcher.matched_ranges().as_ref().clone()
    }

    #[test]
    fn whole_word_filters_ascii_separators_digits_and_underscores() {
        assert_eq!(whole_word_ranges("cat catalog", "cat"), vec![0..3]);
        assert_eq!(whole_word_ranges("catalog cat", "cat"), vec![8..11]);
        assert_eq!(whole_word_ranges("cat, cat.", "cat"), vec![0..3, 5..8]);
        assert_eq!(whole_word_ranges("cat_2 cat2 cat", "cat"), vec![11..14]);
        assert_eq!(whole_word_ranges("2cat cat3 cat", "cat"), vec![10..13]);
    }

    #[test]
    fn whole_word_checks_whole_unicode_characters_on_both_sides() {
        let text = "caté écat cat 猫cat cat猫 cat";
        assert_eq!(whole_word_ranges(text, "cat"), vec![12..15, 30..33]);

        // The same boundaries hold when the query itself is non-ASCII.
        assert_eq!(whole_word_ranges("猫 猫猫 猫", "猫"), vec![0..3, 11..14]);
    }

    #[test]
    fn case_insensitive_search_folds_non_ascii_letters() {
        let mut matcher = SearchMatcher::new();
        matcher.update(&Rope::from("Привет привет ÄPFEL äpfel"));
        matcher.update_query("ПРИВЕТ", true);
        assert_eq!(matcher.len(), 2);
        matcher.update_query("äpfel", true);
        assert_eq!(matcher.len(), 2);

        // A case-sensitive search still tells the cases apart.
        matcher.update_query("привет", false);
        assert_eq!(matcher.len(), 1);

        // Whole-word search applies to these matches too.
        matcher.update(&Rope::from("Été été étés"));
        matcher.update_query("été", true);
        matcher.set_whole_word(true);
        assert_eq!(matcher.matched_ranges().as_ref(), &vec![0..5, 6..11]);
    }

    #[test]
    fn whole_word_keeps_later_valid_overlapping_match() {
        // "a-a-" overlaps itself. The first occurrence ends before a word
        // character, but the second is a whole word; filtering only the
        // non-overlapping scan would miss it.
        assert_eq!(whole_word_ranges("a-a-a-", "a-a-"), vec![2..6]);
    }

    #[test]
    fn whole_word_persists_across_query_edits_and_combines_with_case_mode() {
        let text = "Cat cat CAT catalog";
        let mut matcher = SearchMatcher::new();
        matcher.update(&Rope::from(text));
        matcher.update_query("cat", true);
        assert_eq!(matcher.len(), 4);
        matcher.set_whole_word(true);
        assert!(matcher.is_whole_word());
        assert_eq!(matcher.matched_ranges().as_ref(), &[0..3, 4..7, 8..11]);

        matcher.update_query("Cat", false);
        assert!(matcher.is_whole_word());
        assert_eq!(matcher.matched_ranges().as_ref(), &[0..3]);

        matcher.update_query("cat", true);
        assert_eq!(matcher.matched_ranges().as_ref(), &[0..3, 4..7, 8..11]);

        matcher.set_whole_word(false);
        assert_eq!(
            matcher.matched_ranges().as_ref(),
            &[0..3, 4..7, 8..11, 12..15]
        );
    }

    fn regex_matcher(text: &str, query: &str, case_insensitive: bool) -> SearchMatcher {
        let mut matcher = SearchMatcher::new();
        matcher.update(&Rope::from(text));
        matcher.update_query(query, case_insensitive);
        matcher.set_regex(true);
        matcher
    }

    #[test]
    fn regex_anchors_to_lines_and_spans_them_only_when_asked() {
        let text = "été\r\ntwo\nthree four\r\n";
        for (query, ranges) in [
            // The line break is in neither match, whichever one it is.
            (r"^\w+$", vec![0..5, 7..10]),
            ("^.+$", vec![0..5, 7..10, 11..21]),
            // A line break in the query matches one in the text, as it does in
            // a literal search.
            ("two\nthree", vec![7..16]),
            (r"two\sthree", vec![7..16]),
            ("two.three", vec![]),
        ] {
            let matcher = regex_matcher(text, query, false);
            assert_eq!(matcher.matched_ranges().as_ref(), &ranges, "{query}");
        }
    }

    #[test]
    fn regex_leaves_out_matches_of_no_characters() {
        let mut matcher = regex_matcher("baac\n\na", "a*", false);
        assert_eq!(matcher.matched_ranges().as_ref(), &[1..3, 6..7]);
        assert_eq!(matcher.label(), "1/2");

        for query in ["^", "$", r"\b", "x*", "a*?", "()"] {
            matcher.update_query(query, false);
            assert!(matcher.is_empty(), "{query}");
            assert!(!matcher.is_invalid(), "{query}");
            assert_eq!(matcher.label(), "0/0");
            assert_eq!(matcher.next(), None);
            assert_eq!(matcher.next_back(), None);
        }
    }

    #[test]
    fn a_match_that_ends_at_the_offset_is_before_it() {
        let mut matcher = regex_matcher("a\nb\nc\n", r".\n", false);
        for (offset, current) in [(0, 0), (1, 0), (2, 1), (4, 2), (6, 2)] {
            matcher.update_cursor_by_offset(offset);
            assert_eq!(matcher.current_match_index(), current, "{offset}");
        }
    }

    #[test]
    fn invalid_regex_matches_nothing_until_it_is_completed() {
        let mut matcher = regex_matcher("f(x) [y]", "", true);
        assert!(!matcher.is_invalid());
        for (query, invalid, len) in [
            ("[", true, 0),
            ("[x", true, 0),
            ("[xy]", false, 2),
            ("*", true, 0),
            // Valid syntax, refused for the memory it would take.
            (r"((\w{100}){100}){100}", true, 0),
            ("", false, 0),
            ("[", true, 0),
        ] {
            matcher.update_query(query, true);
            assert_eq!(matcher.is_invalid(), invalid, "{query}");
            assert_eq!(matcher.len(), len, "{query}");
        }

        // A matcher assigned to the public field is for a literal search.
        matcher.query = Some(AhoCorasick::new(["x"]).unwrap());
        matcher.update(&Rope::from("f(x) [y] x"));
        assert!(matcher.is_invalid());
        assert!(matcher.is_empty());

        // The same query is fine as literal text.
        matcher.set_regex(false);
        assert!(!matcher.is_invalid());
        assert_eq!(matcher.matched_ranges().as_ref(), &[5..6]);
    }

    #[test]
    fn regex_combines_with_case_mode_and_whole_word() {
        let text = "Cat cat catalog CATALOG 猫cat";
        let mut matcher = regex_matcher(text, "cat|catalog", false);
        assert_eq!(matcher.matched_ranges().as_ref(), &[4..7, 8..11, 27..30]);

        // The bounds choose the alternative, so the first one that matches
        // does not hide the whole word.
        matcher.set_whole_word(true);
        assert_eq!(matcher.matched_ranges().as_ref(), &[4..7, 8..15]);
        matcher.update_query("cat|catalog", true);
        assert_eq!(
            matcher.matched_ranges().as_ref(),
            &[0..3, 4..7, 8..15, 16..23]
        );

        // The comment does not hide the bounds.
        matcher.update_query("(?x)cat # animal", false);
        assert!(!matcher.is_invalid());
        assert_eq!(matcher.matched_ranges().as_ref(), &[4..7]);

        // Unlike `\b`, the bounds need no word character at the ends of the match.
        let mut symbols = regex_matcher("a+b + ", r"\+", false);
        symbols.set_whole_word(true);
        assert_eq!(symbols.matched_ranges().as_ref(), &[4..5]);

        // Not a pattern on its own, even if a group around it makes it one.
        matcher.update_query("cat)(dog", true);
        assert!(matcher.is_invalid());

        matcher.update_query("cat.*", true);
        matcher.set_whole_word(false);
        assert_eq!(matcher.matched_ranges().as_ref(), &[0..text.len()]);
        matcher.update(&Rope::from("a xcat"));
        assert_eq!(matcher.matched_ranges().as_ref(), &[3..6]);
    }

    #[test]
    fn a_range_limits_matches_count_and_navigation() {
        // 0..3, 4..7, 8..11, 12..15
        let mut matcher = SearchMatcher::new();
        matcher.update(&Rope::from("foo foo foo foo"));
        matcher.update_query("foo", true);

        // A match that reaches out of the range on either side is not in it.
        matcher.set_range(Some(1..14));
        assert_eq!(matcher.matched_ranges().as_ref(), &[4..7, 8..11]);
        assert_eq!(matcher.label(), "1/2");
        assert_eq!(matcher.next(), Some(8..11));
        assert_eq!(matcher.next(), Some(4..7));
        assert_eq!(matcher.next_back(), Some(8..11));

        // The range stays in effect when the query changes.
        matcher.update_query("o f", true);
        assert_eq!(matcher.matched_ranges().as_ref(), &[2..5, 6..9, 10..13]);

        matcher.set_range(Some(5..5));
        assert!(matcher.is_empty());
        assert_eq!(matcher.next(), None);

        matcher.set_range(None);
        matcher.update_query("foo", true);
        assert_eq!(matcher.len(), 4);
    }

    #[test]
    fn a_range_starts_the_scan_instead_of_filtering_it() {
        // Over the whole text the match is 0..2, which hides the one at 1..3.
        for regex in [false, true] {
            let mut matcher = SearchMatcher::new();
            matcher.update(&Rope::from("aaa"));
            matcher.update_query("aa", false);
            matcher.set_regex(regex);
            matcher.set_range(Some(1..3));
            assert_eq!(matcher.matched_ranges().as_ref(), &[1..3], "regex: {regex}");
        }
    }

    #[test]
    fn a_range_that_cuts_a_word_or_a_line_does_not_end_it() {
        // The range takes "cat cat\ncat" out of the middle of two words.
        let text = "concat cat\ncatalog";
        let range = 3..14;
        for (query, case_insensitive) in [("cat", false), ("cat", true)] {
            for regex in [false, true] {
                let mut matcher = SearchMatcher::new();
                matcher.update(&Rope::from(text));
                matcher.update_query(query, case_insensitive);
                matcher.set_regex(regex);
                matcher.set_range(Some(range.clone()));
                assert_eq!(matcher.matched_ranges().as_ref(), &[3..6, 7..10, 11..14]);
                matcher.set_whole_word(true);
                assert_eq!(matcher.matched_ranges().as_ref(), &[7..10]);
            }
        }

        let mut matcher = regex_matcher(text, "^cat", false);
        matcher.set_range(Some(range.clone()));
        assert_eq!(matcher.matched_ranges().as_ref(), &[11..14]);
        matcher.update_query("cat$", false);
        assert_eq!(matcher.matched_ranges().as_ref(), &[7..10]);

        // The same for a query that is folded as Unicode.
        let mut matcher = SearchMatcher::new();
        matcher.update(&Rope::from("été été étés"));
        matcher.update_query("ÉTÉ", true);
        matcher.set_range(Some(6..17));
        assert_eq!(matcher.matched_ranges().as_ref(), &[6..11, 12..17]);
        matcher.set_whole_word(true);
        assert_eq!(matcher.matched_ranges().as_ref(), &[6..11]);
        matcher.set_range(Some(6..9));
        assert!(matcher.is_empty());
    }

    #[test]
    fn a_range_leaves_out_matches_of_no_characters() {
        let mut matcher = regex_matcher("aa 猫 aa", "a*", false);
        matcher.set_range(Some(1..9));
        assert_eq!(matcher.matched_ranges().as_ref(), &[1..2, 7..9]);
        matcher.update_query("^|$", false);
        assert!(matcher.is_empty());
    }

    #[test]
    fn a_range_is_clipped_to_the_text() {
        let mut matcher = SearchMatcher::new();
        matcher.update(&Rope::from("猫 cat"));
        matcher.update_query("cat", true);
        for (range, clipped) in [
            (1..100, 0..7),
            (4..7, 4..7),
            (100..200, 7..7),
            // Reversed, so nothing is in it.
            (Range { start: 6, end: 2 }, 6..6),
        ] {
            matcher.set_range(Some(range.clone()));
            assert_eq!(matcher.range, Some(clipped), "{range:?}");
        }
    }

    #[test]
    fn a_range_stays_on_its_text_across_edits() {
        for (edits, range) in [
            // Before and after the range.
            (vec![(0..0, 3)], 13..23),
            (vec![(2..6, 1)], 7..17),
            (vec![(25..26, 9)], 10..20),
            // Inside of it.
            (vec![(12..12, 5)], 10..25),
            (vec![(12..18, 0)], 10..14),
            // Replacing its first or last text.
            (vec![(10..13, 5)], 10..22),
            (vec![(17..20, 1)], 10..18),
            // Up to its ends, which stay where they are in the text.
            (vec![(7..10, 0)], 7..17),
            (vec![(20..23, 0)], 10..20),
            // Text inserted at an end becomes part of it.
            (vec![(10..10, 2)], 10..22),
            (vec![(20..20, 2)], 10..22),
            // Across an end, and all of it.
            (vec![(8..12, 6)], 8..22),
            (vec![(18..22, 6)], 10..24),
            (vec![(5..25, 3)], 5..8),
            // Several at once.
            (
                vec![(0..2, 0), (10..12, 0), (15..15, 4), (20..22, 9)],
                8..20,
            ),
        ] {
            let mut matcher = SearchMatcher::new();
            matcher.update(&Rope::from("x".repeat(30)));
            matcher.set_range(Some(10..20));
            matcher.adjust_range(&edits);
            assert_eq!(matcher.range, Some(range), "{edits:?}");
        }

        // A range emptied by an edit takes its text back when it is undone.
        let mut matcher = SearchMatcher::new();
        matcher.update(&Rope::from("x".repeat(30)));
        matcher.set_range(Some(10..20));
        matcher.adjust_range(&[(10..20, 0)]);
        assert_eq!(matcher.range, Some(10..10));
        matcher.adjust_range(&[(10..10, 10)]);
        assert_eq!(matcher.range, Some(10..20));
    }
}
