//! Coloring matching bracket pairs by nesting depth.
//!
//! Brackets are read from [`LanguageConfig::brackets`](super::LanguageConfig::brackets),
//! skipping those inside strings and comments, just as [`super::bracket_match`] does.
//!
//! The document is partitioned into line-aligned chunks whose lexed bracket tokens
//! and net stack summaries are cached incrementally. Typing only shifts chunk
//! offsets and marks edited chunks dirty without blocking keystrokes; re-lexing
//! runs after typing pauses, in time-bounded slices. Scrolling resolves visible
//! brackets synchronously from the cached chunk summaries.

use std::{
    cell::{Cell, RefCell},
    cmp::Reverse,
    ops::Range,
    rc::Rc,
    time::Duration,
};

use gpui::{Context, HighlightStyle, SharedString, Task, Window};
use ropey::Rope;

use super::{
    BracketPair, EditorMode, InputBaseState, InputModeKind, SyntaxContext,
    bracket_match::{is_delimiter_at, normalize_bracket_pairs},
    mode::LayoutMode,
    rope_ext::is_word_char,
};

/// Target byte size of one cached lex chunk.
const TARGET_CHUNK_BYTES: usize = 4096;

/// Hard upper bound on a single lex chunk (modulo at most one UTF-8 character)
/// so no single chunk can stall past `LEX_BUDGET`.
const MAX_CHUNK_BYTES: usize = TARGET_CHUNK_BYTES * 2;

/// Upper bound on document size for bracket pair colorization.
/// Documents larger than this are left uncolored to bound memory and scan cost.
pub(super) const MAX_DOCUMENT_BYTES: usize = 2 * 1024 * 1024;

/// How long typing rests before re-lexing edited chunks, matching `bracket_match::SEARCH_DELAY`.
pub(super) const UPDATE_DELAY: Duration = Duration::from_millis(50);

/// Maximum UI-thread time per incremental lex slice (~half a 120 Hz frame).
const LEX_BUDGET: Duration = Duration::from_millis(4);

/// Delay between progressive lex slices for large documents so frames can paint in between.
pub(super) const SLICE_DELAY: Duration = Duration::from_millis(8);

/// How a visible bracket should be colored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BracketColor {
    /// Matched bracket pair at 0-based nesting depth.
    Nested(usize),
    /// Unmatched opening or closing bracket.
    Unmatched,
}

/// One bracket span in the visible viewport and its color assignment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ColoredBracket {
    pub range: Range<usize>,
    pub color: BracketColor,
    /// Whether this bracket came from a word delimiter (affects edit-boundary invalidation).
    is_word: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DelimiterRole {
    /// Opens bracket kind `opener_id`.
    /// If a delimiter both opens one pair and closes another, it is treated as an
    /// opener, matching `bracket_match.rs`.
    Open(u16),
    /// Closes any of the listed `opener_id`s (e.g. `end` closing both `begin` and `do`).
    Close(Vec<u16>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Delimiter {
    text: String,
    first_char: char,
    starts_with_word: bool,
    ends_with_word: bool,
    role: DelimiterRole,
}

impl Delimiter {
    fn is_word(&self) -> bool {
        self.starts_with_word || self.ends_with_word
    }
}

/// Compiled delimiter rules derived from `LanguageConfig::brackets`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct BracketRules {
    /// Unique delimiters sorted longest-first so longer delimiters win at any offset.
    delimiters: Vec<Delimiter>,
    /// Fast path when every delimiter is a single ASCII non-word byte (e.g. `()`, `[]`, `{}`).
    /// Maps ASCII byte -> `delimiter_ix + 1` (`0` means not a delimiter).
    ascii_table: Option<[u8; 256]>,
    /// Number of distinct opener IDs (`0..opener_count`).
    opener_count: usize,
    /// Longest delimiter length in UTF-8 bytes.
    max_delimiter_len: usize,
    /// Whether any configured delimiter contains a newline.
    has_newline_delimiter: bool,
}

impl BracketRules {
    fn from_pairs(pairs: &[BracketPair]) -> Self {
        let mut normalized = normalize_bracket_pairs(pairs);
        normalized.sort();
        normalized.dedup();
        if normalized.is_empty() {
            return Self::default();
        }

        // Assign one opener ID per distinct opening delimiter string.
        let mut openers: Vec<&str> = normalized.iter().map(|[open, _]| open.as_str()).collect();
        openers.sort_unstable();
        openers.dedup();
        if openers.len() > u16::MAX as usize {
            openers.truncate(u16::MAX as usize);
        }

        let mut unique: Vec<&str> = normalized.iter().flatten().map(String::as_str).collect();
        unique.sort_by_key(|delimiter| (Reverse(delimiter.len()), *delimiter));
        unique.dedup();
        if unique.len() > u16::MAX as usize {
            unique.truncate(u16::MAX as usize);
        }

        let mut delimiters = Vec::with_capacity(unique.len());
        for text in unique {
            let Some(first_char) = text.chars().next() else {
                continue;
            };
            let role = if let Ok(open_ix) = openers.binary_search(&text) {
                DelimiterRole::Open(open_ix as u16)
            } else {
                let mut compat: Vec<u16> = normalized
                    .iter()
                    .filter(|[_, close]| close == text)
                    .filter_map(|[open, _]| {
                        openers
                            .binary_search(&open.as_str())
                            .ok()
                            .map(|ix| ix as u16)
                    })
                    .collect();
                compat.sort_unstable();
                compat.dedup();
                if compat.is_empty() {
                    continue;
                }
                DelimiterRole::Close(compat)
            };
            delimiters.push(Delimiter {
                text: text.to_string(),
                first_char,
                starts_with_word: text.starts_with(is_word_char),
                ends_with_word: text.ends_with(is_word_char),
                role,
            });
        }

        let ascii_table = (delimiters.len() < u8::MAX as usize
            && delimiters.iter().all(|d| {
                d.text.len() == 1
                    && d.text.as_bytes()[0].is_ascii()
                    && !d.starts_with_word
                    && !d.ends_with_word
            }))
        .then(|| {
            let mut table = [0u8; 256];
            for (ix, delimiter) in delimiters.iter().enumerate() {
                table[delimiter.text.as_bytes()[0] as usize] = (ix + 1) as u8;
            }
            table
        });

        let max_delimiter_len = delimiters.iter().map(|d| d.text.len()).max().unwrap_or(0);
        let has_newline_delimiter = delimiters.iter().any(|d| d.text.contains('\n'));

        Self {
            delimiters,
            ascii_table,
            opener_count: openers.len(),
            max_delimiter_len,
            has_newline_delimiter,
        }
    }

    fn is_empty(&self) -> bool {
        self.delimiters.is_empty()
    }
}

/// One lexed bracket token inside a [`BracketChunk`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BracketToken {
    /// Byte offset relative to the chunk's `range.start`.
    offset: u32,
    /// Byte length of this delimiter.
    len: u16,
    /// Index into `BracketRules::delimiters`.
    delimiter_ix: u16,
}

/// Net effect of a chunk's tokens on the global bracket stack.
#[derive(Clone, Debug, Default)]
struct ChunkSummary {
    /// Closing delimiters encountered when the chunk's local stack was empty.
    leading_closes: Vec<u16>,
    /// Opener IDs remaining on the chunk's local stack at chunk end.
    trailing_opens: Vec<u16>,
    /// True if any closer did not match an opener in a non-empty local stack
    /// (for example `[ ) ]`), so resolving across this chunk replays its tokens.
    has_ambiguous_close: bool,
}

impl ChunkSummary {
    fn from_tokens(tokens: &[BracketToken], rules: &BracketRules) -> Self {
        let mut local_stack: Vec<u16> = Vec::new();
        let mut open_counts: Vec<usize> = vec![0; rules.opener_count];
        let mut leading_closes: Vec<u16> = Vec::new();
        let mut has_ambiguous_close = false;

        for token in tokens {
            match &rules.delimiters[token.delimiter_ix as usize].role {
                DelimiterRole::Open(opener_id) => {
                    local_stack.push(*opener_id);
                    open_counts[*opener_id as usize] += 1;
                }
                DelimiterRole::Close(compat) => {
                    if local_stack.is_empty() {
                        leading_closes.push(token.delimiter_ix);
                    } else if compat.iter().any(|&id| open_counts[id as usize] > 0) {
                        while let Some(popped) = local_stack.pop() {
                            open_counts[popped as usize] -= 1;
                            if compat.contains(&popped) {
                                break;
                            }
                        }
                    } else {
                        has_ambiguous_close = true;
                        break;
                    }
                }
            }
        }

        if has_ambiguous_close {
            Self {
                leading_closes: Vec::new(),
                trailing_opens: Vec::new(),
                has_ambiguous_close: true,
            }
        } else {
            Self {
                leading_closes,
                trailing_opens: local_stack,
                has_ambiguous_close: false,
            }
        }
    }
}

#[derive(Clone, Debug)]
struct BracketChunk {
    /// Byte range in the current document. Chunks contiguously partition `0..text.len()`.
    range: Range<usize>,
    /// Code-context bracket tokens whose start lies in `range`, in ascending byte order.
    /// A multi-character delimiter starting near `range.end` may extend past `range.end`
    /// by `spill_bytes`; the following chunk skips those bytes via `leading_skip`.
    tokens: Vec<BracketToken>,
    /// Net stack summary of `tokens`.
    summary: ChunkSummary,
    /// `SyntaxContext` at the last character immediately before `range.start`.
    prev_end_context: SyntaxContext,
    /// `SyntaxContext` at `range.start` when last lexed.
    start_context: SyntaxContext,
    /// `SyntaxContext` at the last character inside `range` when last lexed.
    end_context: SyntaxContext,
    /// `SyntaxContext` at `range.end` (first character of the next chunk) when last lexed.
    next_start_context: SyntaxContext,
    /// Bytes at `range.start` skipped because they belong to a multi-character
    /// delimiter spilling from the previous chunk.
    leading_skip: u16,
    /// Bytes extending past `range.end` consumed by a multi-character delimiter
    /// owned by this chunk.
    spill_bytes: u16,
    /// Needs re-lexing before it can be trusted.
    dirty: bool,
    /// Propagate re-lexing forward while this chunk ends inside a non-code
    /// context (for example editing inside a nested block comment `/* /* */`).
    propagate_forward: bool,
    /// Propagate re-lexing backward while this chunk starts inside a non-code
    /// context (for example closing or reopening an outer block comment).
    propagate_backward: bool,
    /// Edited since the last background highlighter tree arrived.
    tree_stale: bool,
    /// Lexed using `InputHighlighter::syntax_contexts` rather than the fallback provider.
    from_highlighter: bool,
}

impl BracketChunk {
    fn new_dirty(range: Range<usize>) -> Self {
        Self {
            range,
            tokens: Vec::new(),
            summary: ChunkSummary::default(),
            prev_end_context: SyntaxContext::Code,
            start_context: SyntaxContext::Code,
            end_context: SyntaxContext::Code,
            next_start_context: SyntaxContext::Code,
            leading_skip: 0,
            spill_bytes: 0,
            dirty: true,
            propagate_forward: false,
            propagate_backward: false,
            tree_stale: false,
            from_highlighter: false,
        }
    }
}

#[derive(Clone, Default)]
struct VisibleBracketCache {
    /// Matches `BracketPairColors::version` when resolved from clean chunks.
    version: u64,
    /// Disjoint chunk index spans covered by `brackets`, or `None` while holding
    /// edit-shifted spans.
    chunk_spans: Option<Vec<Range<usize>>>,
    /// Sorted, non-overlapping colored brackets.
    brackets: Vec<ColoredBracket>,
}

impl VisibleBracketCache {
    fn clear(&mut self) {
        self.chunk_spans = None;
        self.brackets.clear();
    }

    /// Shift cached brackets over an edit into `new_len` bytes, dropping any
    /// bracket touched by the edit so brackets stay colored without blinking.
    fn adjust(&mut self, edit: &Range<usize>, new_len: usize) {
        self.chunk_spans = None;
        self.brackets.retain_mut(|bracket| {
            let touches_after = if bracket.is_word {
                edit.end < bracket.range.start
            } else {
                edit.end <= bracket.range.start
            };
            if touches_after {
                let start = bracket.range.start - edit.len() + new_len;
                bracket.range = start..start + bracket.range.len();
                return true;
            }
            if bracket.is_word {
                bracket.range.end < edit.start
            } else {
                bracket.range.end <= edit.start
            }
        });
    }
}

/// Incremental bracket pair colorization state for a code editor.
#[derive(Clone, Default)]
pub(crate) struct BracketPairColors {
    revision: u64,
    language_name: SharedString,
    provider_generation: u64,
    config_generation: u64,
    rules: BracketRules,
    chunks: Vec<BracketChunk>,
    /// Bumped whenever chunks finish lexing or reset.
    version: u64,
    /// True once initial chunks have been scheduled/lexed for the current setup.
    initialized: bool,
    /// If a single chunk hit `LEX_BUDGET` with 0 progress, avoid spinning on the same revision.
    aborted_for_revision: Option<u64>,
    /// Pending debounce or continuation slice task.
    pub(super) task: Option<Rc<Task<()>>>,
    /// Lazily resolved visible brackets cached across frames and scrolls.
    visible_cache: RefCell<VisibleBracketCache>,
}

impl BracketPairColors {
    /// Whether chunks have not been partitioned yet, for tests.
    #[cfg(test)]
    pub(super) fn chunks_is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    fn reset_chunks(&mut self) {
        self.chunks.clear();
        self.version = self.version.wrapping_add(1);
        self.aborted_for_revision = None;
        self.task = None;
        self.visible_cache.borrow_mut().clear();
    }

    /// Move cached chunk offsets and visible brackets across an edit into `new_len` bytes.
    pub(super) fn adjust(&mut self, edit: &Range<usize>, new_len: usize) {
        self.visible_cache.borrow_mut().adjust(edit, new_len);
        if self.chunks.is_empty() {
            return;
        }
        let old_doc_len = self.chunks.last().map_or(0, |chunk| chunk.range.end);
        let new_doc_len = old_doc_len
            .saturating_sub(edit.len())
            .saturating_add(new_len);
        if new_doc_len == 0
            || new_doc_len > MAX_DOCUMENT_BYTES
            || (edit.start == 0 && edit.end >= old_doc_len)
        {
            self.chunks.clear();
            self.version = self.version.wrapping_add(1);
            self.visible_cache.borrow_mut().clear();
            return;
        }

        // For multi-character delimiters, expand the touched window slightly so
        // edits near a chunk boundary that form or break a delimiter (such as
        // `end if`) re-lex both neighboring chunks together.
        let margin = self.rules.max_delimiter_len.saturating_sub(1);
        let touch_start = edit.start.saturating_sub(margin);
        let touch_end = edit.end.saturating_add(margin).min(old_doc_len);
        let first = self
            .chunks
            .partition_point(|chunk| chunk.range.end < touch_start)
            .min(self.chunks.len() - 1);
        let last = self
            .chunks
            .partition_point(|chunk| chunk.range.start <= touch_end)
            .saturating_sub(1)
            .max(first);

        let merged_start = self.chunks[first].range.start;
        let merged_end = self.chunks[last]
            .range
            .end
            .saturating_sub(edit.len())
            .saturating_add(new_len);
        let old_prev_end_context = self.chunks[first].prev_end_context;
        let old_start_context = self.chunks[first].start_context;
        let old_end_context = self.chunks[last].end_context;
        let old_next_start_context = self.chunks[last].next_start_context;
        let old_leading_skip = self.chunks[first].leading_skip;
        let old_spill_bytes = self.chunks[last].spill_bytes;

        if last > first {
            self.chunks.drain(first + 1..=last);
        }

        let delta_pos = new_len as isize - edit.len() as isize;
        let shift_from = if merged_start == merged_end {
            self.chunks.remove(first);
            if let Some(prev) = first.checked_sub(1).and_then(|ix| self.chunks.get_mut(ix)) {
                prev.dirty = true;
                prev.propagate_forward = true;
                prev.propagate_backward = true;
                prev.tree_stale = true;
            }
            if let Some(next) = self.chunks.get_mut(first) {
                next.dirty = true;
                next.propagate_forward = true;
                next.propagate_backward = true;
                next.tree_stale = true;
            }
            first
        } else {
            let chunk = &mut self.chunks[first];
            chunk.range = merged_start..merged_end;
            chunk.tokens.clear();
            chunk.summary = ChunkSummary::default();
            chunk.prev_end_context = old_prev_end_context;
            chunk.start_context = old_start_context;
            chunk.end_context = old_end_context;
            chunk.next_start_context = old_next_start_context;
            chunk.leading_skip = old_leading_skip;
            chunk.spill_bytes = old_spill_bytes;
            chunk.dirty = true;
            chunk.propagate_forward = true;
            chunk.propagate_backward = true;
            chunk.tree_stale = true;
            first + 1
        };

        for chunk in &mut self.chunks[shift_from..] {
            chunk.range.start = (chunk.range.start as isize + delta_pos) as usize;
            chunk.range.end = (chunk.range.end as isize + delta_pos) as usize;
        }
        self.version = self.version.wrapping_add(1);
    }

    fn has_dirty_chunks(&self) -> bool {
        self.chunks.iter().any(|chunk| chunk.dirty)
    }

    /// Return the colored brackets overlapping any of the sorted, disjoint
    /// `visible_ranges`, resolving only the chunks touched by those ranges and
    /// advancing through hidden (folded) gaps using chunk summaries alone.
    fn colored_brackets_in_ranges(&self, visible_ranges: &[Range<usize>]) -> Vec<ColoredBracket> {
        if visible_ranges.is_empty() || self.rules.is_empty() {
            return Vec::new();
        }
        let mut cache = self.visible_cache.borrow_mut();

        if self.chunks.is_empty() {
            return filter_overlapping_ranges(&cache.brackets, visible_ranges);
        }

        let mut chunk_spans: Vec<Range<usize>> = Vec::with_capacity(visible_ranges.len());
        for range in visible_ranges {
            if range.is_empty() {
                continue;
            }
            let mut first = self
                .chunks
                .partition_point(|chunk| chunk.range.end <= range.start);
            if first >= self.chunks.len() {
                continue;
            }
            // Include preceding chunks whose multi-character token spills into `range`.
            while first > 0
                && self.chunks[first - 1].spill_bytes > 0
                && self.chunks[first - 1].range.end + self.chunks[first - 1].spill_bytes as usize
                    > range.start
            {
                first -= 1;
            }
            let last = self
                .chunks
                .partition_point(|chunk| chunk.range.start < range.end)
                .saturating_sub(1)
                .max(first);
            let span = first..last + 1;
            if let Some(prev) = chunk_spans.last_mut()
                && span.start <= prev.end
            {
                prev.end = prev.end.max(span.end);
            } else {
                chunk_spans.push(span);
            }
        }
        if chunk_spans.is_empty() {
            return Vec::new();
        }

        if cache.version == self.version
            && cache.chunk_spans.as_deref() == Some(chunk_spans.as_slice())
        {
            return filter_overlapping_ranges(&cache.brackets, visible_ranges);
        }

        // While any chunk up through the last visible chunk is still dirty (for
        // example during the typing debounce), keep the edit-shifted cache so
        // visible brackets never blink or show wrong nesting depths.
        let last_visible_end = chunk_spans.last().unwrap().end;
        if self.chunks[..last_visible_end]
            .iter()
            .any(|chunk| chunk.dirty)
        {
            return filter_overlapping_ranges(&cache.brackets, visible_ranges);
        }

        let resolved = resolve_chunk_spans(&self.chunks, &self.rules, &chunk_spans);
        cache.version = self.version;
        cache.chunk_spans = Some(chunk_spans);
        cache.brackets = resolved;
        filter_overlapping_ranges(&cache.brackets, visible_ranges)
    }
}

fn filter_overlapping_ranges(
    brackets: &[ColoredBracket],
    visible_ranges: &[Range<usize>],
) -> Vec<ColoredBracket> {
    if brackets.is_empty() || visible_ranges.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut search_from = 0usize;
    for range in visible_ranges {
        if range.is_empty() || search_from >= brackets.len() {
            continue;
        }
        let tail = &brackets[search_from..];
        let start = tail.partition_point(|b| b.range.end <= range.start);
        let end = tail[start..].partition_point(|b| b.range.start < range.end) + start;
        if start < end {
            out.extend_from_slice(&tail[start..end]);
        }
        search_from += end;
    }
    out
}

impl InputBaseState<EditorMode> {
    /// Set whether to color matching bracket pairs by nesting depth, default is false.
    ///
    /// Uses the language's
    /// [`brackets`](crate::input::language_config::LanguageConfig::brackets) and skips
    /// brackets inside strings and comments, matching [`Self::match_brackets`].
    pub fn bracket_pair_colors(mut self, enabled: bool) -> Self {
        if let LayoutMode::CodeEditor {
            bracket_pair_colors,
            ..
        } = &mut self.mode
        {
            *bracket_pair_colors = enabled;
        }
        self
    }

    /// Set whether to color matching bracket pairs by nesting depth at runtime.
    pub fn set_bracket_pair_colors(
        &mut self,
        enabled: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let LayoutMode::CodeEditor {
            bracket_pair_colors,
            bracket_pair_color_state,
            ..
        } = &mut self.mode
        {
            if *bracket_pair_colors == enabled {
                return;
            }
            *bracket_pair_colors = enabled;
            if !enabled {
                *bracket_pair_color_state = None;
            }
        }
        cx.notify();
    }
}

impl<M: InputModeKind> InputBaseState<M> {
    /// Whether bracket pair colorization is enabled on this state.
    #[inline]
    pub(super) fn has_bracket_pair_colors(&self) -> bool {
        matches!(
            &self.mode,
            LayoutMode::CodeEditor {
                bracket_pair_colors: true,
                ..
            }
        )
    }

    /// Schedule incremental lexing for bracket pair colors when enabled and stale.
    ///
    /// Does nothing when the option is off.
    pub(super) fn sync_bracket_pair_colors(&mut self, cx: &mut Context<Self>) {
        let LayoutMode::CodeEditor {
            bracket_pair_colors,
            bracket_pair_color_state,
            language,
            ..
        } = &mut self.mode
        else {
            return;
        };
        if !*bracket_pair_colors {
            return;
        }

        if self.masked || self.text.len() > MAX_DOCUMENT_BYTES {
            *bracket_pair_color_state = None;
            return;
        }

        let state = bracket_pair_color_state.get_or_insert_with(Default::default);
        let lang_name = language.name();
        let (provider_gen, config_gen) = language.settings_generations();
        let provider_changed = state.initialized && state.provider_generation != provider_gen;
        if !state.initialized
            || state.language_name != lang_name
            || state.provider_generation != provider_gen
            || state.config_generation != config_gen
        {
            let new_rules = BracketRules::from_pairs(&language.config().brackets);
            state.language_name = lang_name;
            state.provider_generation = provider_gen;
            state.config_generation = config_gen;
            // A replacement LanguageProvider may change how strings and comments
            // are classified even when the configured bracket pairs stay identical.
            if provider_changed || state.rules != new_rules {
                state.rules = new_rules;
                state.reset_chunks();
            }
        }

        if state.rules.is_empty() || self.text.len() == 0 {
            if !state.chunks.is_empty() || !state.visible_cache.borrow().brackets.is_empty() {
                state.reset_chunks();
            }
            state.revision = self.document_revision;
            state.initialized = true;
            return;
        }

        if state
            .chunks
            .last()
            .is_some_and(|chunk| chunk.range.end != self.text.len())
        {
            state.reset_chunks();
        }

        let revision_changed = state.revision != self.document_revision;
        if !revision_changed && state.aborted_for_revision == Some(self.document_revision) {
            return;
        }

        // Partitioning runs inside the async task (never synchronously in prepaint).
        let needs_initial = !state.initialized || (state.chunks.is_empty() && state.task.is_none());
        if !needs_initial && !revision_changed {
            return;
        }

        let delay = if !state.initialized || state.chunks.is_empty() {
            None
        } else {
            Some(UPDATE_DELAY)
        };
        state.revision = self.document_revision;
        state.initialized = true;
        state.aborted_for_revision = None;
        state.task = Some(Rc::new(cx.spawn(async move |state, cx| {
            if let Some(delay) = delay {
                cx.background_executor().timer(delay).await;
            }
            _ = state.update(cx, |state, cx| state.step_bracket_pair_colors(cx));
        })));
    }

    /// Re-lex affected chunks when the highlighter finishes a background parse.
    ///
    /// Does nothing when the option is off.
    pub(super) fn refresh_bracket_pair_colors(&mut self, cx: &mut Context<Self>) {
        let LayoutMode::CodeEditor {
            bracket_pair_colors,
            bracket_pair_color_state,
            ..
        } = &mut self.mode
        else {
            return;
        };
        if !*bracket_pair_colors {
            return;
        }
        let Some(state) = bracket_pair_color_state.as_deref_mut() else {
            return;
        };
        if state.chunks.is_empty() || self.masked || self.text.len() > MAX_DOCUMENT_BYTES {
            return;
        }

        let mut marked_any = false;
        for chunk in &mut state.chunks {
            if chunk.tree_stale || !chunk.from_highlighter {
                chunk.dirty = true;
                if chunk.tree_stale {
                    chunk.propagate_forward = true;
                    chunk.propagate_backward = true;
                }
                chunk.tree_stale = false;
                marked_any = true;
            }
        }
        state.aborted_for_revision = None;

        if marked_any && state.task.is_none() {
            self.step_bracket_pair_colors(cx);
        }
    }

    /// Lex dirty chunks up to `LEX_BUDGET`, scheduling a continuation slice if more remain.
    fn step_bracket_pair_colors(&mut self, cx: &mut Context<Self>) {
        let LayoutMode::CodeEditor {
            bracket_pair_colors,
            bracket_pair_color_state,
            language,
            highlighter,
            ..
        } = &mut self.mode
        else {
            return;
        };
        if !*bracket_pair_colors {
            return;
        }
        let Some(state) = bracket_pair_color_state.as_deref_mut() else {
            return;
        };
        state.task = None;

        if self.masked
            || self.text.len() == 0
            || self.text.len() > MAX_DOCUMENT_BYTES
            || state.revision != self.document_revision
            || state.aborted_for_revision == Some(self.document_revision)
        {
            return;
        }

        if state.chunks.is_empty() {
            state.chunks = partition_chunks(&self.text, 0..self.text.len(), &state.rules);
            state.version = state.version.wrapping_add(1);
        }

        let highlighter_ref = highlighter.borrow();
        let executor = cx.background_executor();
        let start = executor.now();
        let is_late_flag = Cell::new(false);
        let is_late = || {
            is_late_flag.set(is_late_flag.get() || executor.now() - start >= LEX_BUDGET);
            is_late_flag.get()
        };

        let mut chunks_lexed = 0usize;
        let mut ix = 0usize;
        while ix < state.chunks.len() {
            if !state.chunks[ix].dirty {
                ix += 1;
                continue;
            }
            if chunks_lexed > 0 && is_late() {
                break;
            }

            // Split an oversized dirty chunk (for example after a large paste)
            // before lexing so no single chunk stalls a frame.
            if state.chunks[ix].range.len() > MAX_CHUNK_BYTES {
                let old_prev_end_ctx = state.chunks[ix].prev_end_context;
                let old_start_ctx = state.chunks[ix].start_context;
                let old_end_ctx = state.chunks[ix].end_context;
                let old_next_ctx = state.chunks[ix].next_start_context;
                let old_leading_skip = state.chunks[ix].leading_skip;
                let old_spill = state.chunks[ix].spill_bytes;
                let tree_stale = state.chunks[ix].tree_stale;
                let propagate_forward = state.chunks[ix].propagate_forward;
                let propagate_backward = state.chunks[ix].propagate_backward;
                let range = state.chunks[ix].range.clone();
                let mut split = partition_chunks(&self.text, range, &state.rules);
                if let Some(first) = split.first_mut() {
                    first.prev_end_context = old_prev_end_ctx;
                    first.start_context = old_start_ctx;
                    first.leading_skip = old_leading_skip;
                    first.propagate_backward = propagate_backward;
                }
                if let Some(last) = split.last_mut() {
                    last.end_context = old_end_ctx;
                    last.next_start_context = old_next_ctx;
                    last.spill_bytes = old_spill;
                    last.propagate_forward = propagate_forward;
                }
                for chunk in &mut split {
                    chunk.tree_stale = tree_stale;
                }
                if split.len() > 1 {
                    state.chunks.splice(ix..=ix, split);
                }
            }

            let chunk_range = state.chunks[ix].range.clone();
            let leading_skip = if ix > 0 {
                state.chunks[ix - 1].spill_bytes
            } else {
                0
            };
            let propagate_forward = state.chunks[ix].propagate_forward;
            let propagate_backward = state.chunks[ix].propagate_backward;
            let Some(lexed) = lex_chunk(
                &self.text,
                &chunk_range,
                leading_skip as usize,
                &state.rules,
                highlighter_ref.as_deref(),
                language,
                &is_late,
            ) else {
                // Hit LEX_BUDGET inside this chunk; leave dirty.
                break;
            };

            let chunk = &mut state.chunks[ix];
            chunk.tokens = lexed.tokens;
            chunk.summary = lexed.summary;
            chunk.prev_end_context = lexed.prev_end_context;
            chunk.start_context = lexed.start_context;
            chunk.end_context = lexed.end_context;
            chunk.next_start_context = lexed.next_start_context;
            chunk.leading_skip = leading_skip;
            chunk.spill_bytes = lexed.spill_bytes;
            chunk.from_highlighter = lexed.from_highlighter;
            chunk.dirty = false;
            chunk.propagate_forward = false;
            chunk.propagate_backward = false;
            chunks_lexed += 1;

            // Propagate syntax-context or delimiter-spill mismatches forward.
            // If an edit occurred inside an ongoing multi-chunk comment/string
            // (for example Rust nested `/* /* */`), propagate forward one-way
            // until the comment/string closes.
            if ix + 1 < state.chunks.len() {
                let next = &mut state.chunks[ix + 1];
                let boundary_mismatch = !next.dirty
                    && (next.start_context != lexed.next_start_context
                        || next.prev_end_context != lexed.end_context
                        || next.leading_skip != lexed.spill_bytes);
                let nested_forward =
                    propagate_forward && !next.dirty && lexed.end_context != SyntaxContext::Code;
                if boundary_mismatch || nested_forward {
                    next.dirty = true;
                    if nested_forward {
                        next.propagate_forward = true;
                    }
                }
            }

            // Propagate syntax-context mismatches backward (for example typing or
            // deleting `*/` or a multi-line string delimiter in a later chunk
            // changes the syntax context of earlier chunks). Also propagate
            // one-way backward while inside a multi-chunk comment/string so
            // nested block-comment edits reach the outer opener chunk.
            if ix > 0 {
                let prev = &mut state.chunks[ix - 1];
                let boundary_mismatch = !prev.dirty
                    && (prev.end_context != lexed.prev_end_context
                        || prev.next_start_context != lexed.start_context);
                let nested_backward = propagate_backward
                    && !prev.dirty
                    && lexed.prev_end_context != SyntaxContext::Code;
                if boundary_mismatch || nested_backward {
                    prev.dirty = true;
                    if nested_backward {
                        prev.propagate_backward = true;
                    }
                    ix -= 1;
                    continue;
                }
            }
            ix += 1;
        }
        drop(highlighter_ref);

        let still_dirty = state.has_dirty_chunks();
        if chunks_lexed > 0 {
            state.version = state.version.wrapping_add(1);
            state.visible_cache.borrow_mut().chunk_spans = None;
            if still_dirty {
                state.task = Some(Rc::new(cx.spawn(async move |state, cx| {
                    cx.background_executor().timer(SLICE_DELAY).await;
                    _ = state.update(cx, |state, cx| state.step_bracket_pair_colors(cx));
                })));
            }
            cx.notify();
        } else if still_dirty && is_late_flag.get() {
            // A single chunk alone exceeded LEX_BUDGET (e.g. slow syntax provider);
            // stop retrying until the text or highlighter changes.
            state.aborted_for_revision = Some(self.document_revision);
        }
    }

    /// Return the visible colored brackets across the disjoint, sorted
    /// `visible_ranges` (typically the non-folded visible line groups) as
    /// `(byte_range, HighlightStyle)` runs.
    ///
    /// Returns an empty `Vec` with zero allocation when the option is off or masked.
    pub(super) fn bracket_pair_highlight_styles(
        &self,
        visible_ranges: &[Range<usize>],
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        if self.masked {
            return Vec::new();
        }
        let LayoutMode::CodeEditor {
            bracket_pair_colors: true,
            bracket_pair_color_state: Some(state),
            ..
        } = &self.mode
        else {
            return Vec::new();
        };

        let palette = self.editor_style.highlight_styles.bracket_pair_colors();
        if palette.is_empty() {
            return Vec::new();
        }
        let unexpected = self.editor_style.diagnostics.error;
        let has_unexpected = unexpected.a > 0.;

        let brackets = state.colored_brackets_in_ranges(visible_ranges);
        if brackets.is_empty() {
            return Vec::new();
        }

        let mut styles = Vec::with_capacity(brackets.len());
        for bracket in brackets {
            let color = match bracket.color {
                BracketColor::Nested(depth) => Some(palette[depth % palette.len()]),
                BracketColor::Unmatched => has_unexpected.then_some(unexpected),
            };
            if let Some(color) = color {
                styles.push((
                    bracket.range,
                    HighlightStyle {
                        color: Some(color),
                        ..Default::default()
                    },
                ));
            }
        }
        styles
    }

    /// Colored brackets overlapping `visible_range`, for tests.
    #[cfg(test)]
    pub(super) fn colored_brackets(&self, visible_range: Range<usize>) -> Vec<ColoredBracket> {
        let LayoutMode::CodeEditor {
            bracket_pair_colors: true,
            bracket_pair_color_state: Some(state),
            ..
        } = &self.mode
        else {
            return Vec::new();
        };
        state.colored_brackets_in_ranges(&[visible_range])
    }
}

struct LexedChunk {
    tokens: Vec<BracketToken>,
    summary: ChunkSummary,
    prev_end_context: SyntaxContext,
    start_context: SyntaxContext,
    end_context: SyntaxContext,
    next_start_context: SyntaxContext,
    spill_bytes: u16,
    from_highlighter: bool,
}

/// Partition `range` of `text` into contiguous chunks of roughly `TARGET_CHUNK_BYTES`
/// (capped at `MAX_CHUNK_BYTES` modulo one UTF-8 character), preferring line boundaries.
fn partition_chunks(text: &Rope, range: Range<usize>, rules: &BracketRules) -> Vec<BracketChunk> {
    if range.is_empty() {
        return Vec::new();
    }
    let mut chunks = Vec::with_capacity(range.len() / TARGET_CHUNK_BYTES + 1);
    let mut start = range.start;
    while start < range.end {
        let end = find_chunk_split(text, start, range.end, rules);
        chunks.push(BracketChunk::new_dirty(start..end));
        start = end;
    }
    chunks
}

fn find_chunk_split(text: &Rope, start: usize, limit: usize, rules: &BracketRules) -> usize {
    let target = align_char_boundary_forward(text, (start + TARGET_CHUNK_BYTES).min(limit), limit);
    if target >= limit {
        return limit;
    }
    let max_scan = align_char_boundary_forward(text, (start + MAX_CHUNK_BYTES).min(limit), limit);

    // Prefer splitting immediately after a newline within `target..max_scan`
    // unless a configured delimiter itself contains `\n`.
    if !rules.has_newline_delimiter {
        let mut scan = target;
        for piece in text.slice(target..max_scan).chunks() {
            if let Some(nl) = piece.find('\n') {
                return scan + nl + 1;
            }
            scan += piece.len();
        }
    }

    // No newline nearby (e.g. a very long single line). Splitting at any UTF-8
    // char boundary is exact because `lex_tokens_general` reads multi-character
    // delimiters across chunk boundaries and records `spill_bytes` for the next
    // chunk to skip.
    target
}

fn align_char_boundary_forward(text: &Rope, mut offset: usize, limit: usize) -> usize {
    offset = offset.min(limit);
    while offset < limit && !text.is_char_boundary(offset) {
        offset += 1;
    }
    offset
}

fn prev_char_boundary(text: &Rope, offset: usize) -> usize {
    if offset == 0 {
        return 0;
    }
    let offset = offset.min(text.len());
    text.chars_at(offset)
        .reversed()
        .next()
        .map_or(0, |c| offset - c.len_utf8())
}

fn next_char_boundary(text: &Rope, offset: usize) -> usize {
    if offset >= text.len() {
        return text.len();
    }
    let mut chars = text.chars_at(offset);
    chars
        .next()
        .map_or(text.len(), |c| (offset + c.len_utf8()).min(text.len()))
}

fn lex_chunk(
    text: &Rope,
    range: &Range<usize>,
    leading_skip: usize,
    rules: &BracketRules,
    highlighter: Option<&dyn super::InputHighlighter>,
    language: &super::language::EditorLanguage,
    is_late: &dyn Fn() -> bool,
) -> Option<LexedChunk> {
    let query_start = if range.start > 0 {
        prev_char_boundary(text, range.start)
    } else {
        0
    };
    let last_in_chunk = prev_char_boundary(text, range.end).max(range.start);
    let query_end = if range.end < text.len() {
        next_char_boundary(text, range.end)
    } else {
        range.end
    };

    if let Some(contexts) = highlighter.and_then(|h| h.syntax_contexts(&(query_start..query_end))) {
        let prev_end_context = if range.start > 0 {
            context_in_slice(&contexts, query_start)
        } else {
            SyntaxContext::Code
        };
        let start_context = context_in_slice(&contexts, range.start);
        let end_context = context_in_slice(&contexts, last_in_chunk);
        let next_start_context = if range.end < text.len() {
            context_in_slice(&contexts, range.end)
        } else {
            SyntaxContext::Code
        };
        let (tokens, spill_bytes) =
            lex_tokens_with_contexts(text, range, leading_skip, rules, &contexts, is_late)?;
        let summary = ChunkSummary::from_tokens(&tokens, rules);
        return Some(LexedChunk {
            tokens,
            summary,
            prev_end_context,
            start_context,
            end_context,
            next_start_context,
            spill_bytes,
            from_highlighter: true,
        });
    }

    // Fallback: ask the language's SyntaxContextProvider only at boundaries and
    // candidate bracket offsets, respecting `is_late`.
    if is_late() {
        return None;
    }
    let prev_end_context = if range.start > 0 {
        language.context_at(text, query_start)
    } else {
        SyntaxContext::Code
    };
    if is_late() {
        return None;
    }
    let start_context = language.context_at(text, range.start);
    if is_late() {
        return None;
    }
    let end_context = if last_in_chunk == range.start {
        start_context
    } else {
        language.context_at(text, last_in_chunk)
    };
    if is_late() {
        return None;
    }
    let next_start_context = if range.end < text.len() {
        language.context_at(text, range.end)
    } else {
        SyntaxContext::Code
    };
    let (tokens, spill_bytes) = lex_tokens_with_provider(
        text,
        range,
        leading_skip,
        rules,
        |offset| language.context_at(text, offset) == SyntaxContext::Code,
        is_late,
    )?;
    let summary = ChunkSummary::from_tokens(&tokens, rules);
    Some(LexedChunk {
        tokens,
        summary,
        prev_end_context,
        start_context,
        end_context,
        next_start_context,
        spill_bytes,
        from_highlighter: false,
    })
}

fn context_in_slice(contexts: &[(Range<usize>, SyntaxContext)], offset: usize) -> SyntaxContext {
    let ix = contexts.partition_point(|(range, _)| range.end <= offset);
    contexts
        .get(ix)
        .filter(|(range, _)| offset >= range.start)
        .map_or(SyntaxContext::Code, |(_, context)| *context)
}

fn lex_tokens_with_contexts(
    text: &Rope,
    range: &Range<usize>,
    leading_skip: usize,
    rules: &BracketRules,
    contexts: &[(Range<usize>, SyntaxContext)],
    is_late: &dyn Fn() -> bool,
) -> Option<(Vec<BracketToken>, u16)> {
    let mut ctx_ix = 0usize;
    let mut is_code = |offset: usize| {
        while ctx_ix < contexts.len() && contexts[ctx_ix].0.end <= offset {
            ctx_ix += 1;
        }
        contexts
            .get(ctx_ix)
            .is_none_or(|(r, context)| offset < r.start || *context == SyntaxContext::Code)
    };

    if let Some(table) = &rules.ascii_table {
        let mut tokens = Vec::new();
        let mut offset = range.start;
        let mut steps = 0usize;
        for piece in text.slice(range.clone()).chunks() {
            for &byte in piece.as_bytes() {
                if steps.is_multiple_of(256) && is_late() {
                    return None;
                }
                steps += 1;
                let slot = table[byte as usize];
                if slot != 0 && is_code(offset) {
                    tokens.push(BracketToken {
                        offset: (offset - range.start) as u32,
                        len: 1,
                        delimiter_ix: (slot - 1) as u16,
                    });
                }
                offset += 1;
            }
        }
        return Some((tokens, 0));
    }

    lex_tokens_general(text, range, leading_skip, rules, &mut is_code, is_late)
}

fn lex_tokens_with_provider(
    text: &Rope,
    range: &Range<usize>,
    leading_skip: usize,
    rules: &BracketRules,
    mut is_code: impl FnMut(usize) -> bool,
    is_late: &dyn Fn() -> bool,
) -> Option<(Vec<BracketToken>, u16)> {
    if let Some(table) = &rules.ascii_table {
        let mut tokens = Vec::new();
        let mut offset = range.start;
        let mut steps = 0usize;
        for piece in text.slice(range.clone()).chunks() {
            for &byte in piece.as_bytes() {
                if steps.is_multiple_of(256) && is_late() {
                    return None;
                }
                steps += 1;
                let slot = table[byte as usize];
                if slot != 0 {
                    if is_late() {
                        return None;
                    }
                    if is_code(offset) {
                        tokens.push(BracketToken {
                            offset: (offset - range.start) as u32,
                            len: 1,
                            delimiter_ix: (slot - 1) as u16,
                        });
                    }
                }
                offset += 1;
            }
        }
        return Some((tokens, 0));
    }

    lex_tokens_general(text, range, leading_skip, rules, &mut is_code, is_late)
}

fn lex_tokens_general(
    text: &Rope,
    range: &Range<usize>,
    leading_skip: usize,
    rules: &BracketRules,
    is_code: &mut dyn FnMut(usize) -> bool,
    is_late: &dyn Fn() -> bool,
) -> Option<(Vec<BracketToken>, u16)> {
    let mut offset =
        align_char_boundary_forward(text, range.start.saturating_add(leading_skip), text.len());
    if offset >= range.end {
        let spill = (offset - range.end).min(u16::MAX as usize) as u16;
        return Some((Vec::new(), spill));
    }

    let mut tokens = Vec::new();
    let mut chars = text.chars_at(offset);
    let mut steps = 0usize;

    while offset < range.end {
        if steps.is_multiple_of(256) && is_late() {
            return None;
        }
        steps += 1;
        let Some(c) = chars.next() else {
            break;
        };
        let lower = c.to_ascii_lowercase();
        let mut matched: Option<(usize, usize)> = None;
        for (ix, delimiter) in rules.delimiters.iter().enumerate() {
            if delimiter.first_char != lower {
                continue;
            }
            if offset + delimiter.text.len() > text.len() {
                continue;
            }
            if is_delimiter_at(text, &delimiter.text, offset) {
                if is_late() {
                    return None;
                }
                if is_code(offset) {
                    matched = Some((ix, delimiter.text.len()));
                }
                break;
            }
        }

        if let Some((delimiter_ix, len)) = matched {
            tokens.push(BracketToken {
                offset: (offset - range.start) as u32,
                len: len as u16,
                delimiter_ix: delimiter_ix as u16,
            });
            let extra_chars = rules.delimiters[delimiter_ix].text.chars().count() - 1;
            for _ in 0..extra_chars {
                chars.next();
            }
            offset += len;
        } else {
            offset += c.len_utf8();
        }
    }
    let spill = offset.saturating_sub(range.end).min(u16::MAX as usize) as u16;
    Some((tokens, spill))
}

/// Resolve all colored brackets inside the sorted, disjoint `chunk_spans` using
/// cached chunk summaries for all chunks outside `chunk_spans` (above, in folded
/// gaps between spans, and below).
///
/// Precondition: every chunk up to the last visible span's end is clean (`!dirty`).
fn resolve_chunk_spans(
    chunks: &[BracketChunk],
    rules: &BracketRules,
    chunk_spans: &[Range<usize>],
) -> Vec<ColoredBracket> {
    if chunk_spans.is_empty() {
        return Vec::new();
    }

    struct StackEntry {
        opener_id: u16,
        visible_out_ix: Option<usize>,
    }

    #[derive(Clone, Copy)]
    enum OutputColor {
        Pending,
        Resolved(BracketColor),
    }

    struct PendingBracket {
        range: Range<usize>,
        color: OutputColor,
        is_word: bool,
    }

    let mut stack: Vec<StackEntry> = Vec::new();
    let mut open_counts: Vec<usize> = vec![0; rules.opener_count];
    let mut pending: Vec<PendingBracket> = Vec::new();
    let mut unresolved_visible_opens = 0usize;

    let apply_close = |delimiter_ix: u16,
                       visible_out_ix: Option<usize>,
                       stack: &mut Vec<StackEntry>,
                       open_counts: &mut [usize],
                       pending: &mut [PendingBracket],
                       unresolved_visible_opens: &mut usize| {
        let DelimiterRole::Close(compat) = &rules.delimiters[delimiter_ix as usize].role else {
            return;
        };
        if !compat.iter().any(|&id| open_counts[id as usize] > 0) {
            if let Some(out_ix) = visible_out_ix {
                pending[out_ix].color = OutputColor::Resolved(BracketColor::Unmatched);
            }
            return;
        }
        while let Some(entry) = stack.pop() {
            open_counts[entry.opener_id as usize] -= 1;
            if compat.contains(&entry.opener_id) {
                let depth = stack.len();
                if let Some(out_ix) = entry.visible_out_ix {
                    pending[out_ix].color = OutputColor::Resolved(BracketColor::Nested(depth));
                    *unresolved_visible_opens -= 1;
                }
                if let Some(out_ix) = visible_out_ix {
                    pending[out_ix].color = OutputColor::Resolved(BracketColor::Nested(depth));
                }
                break;
            }
            if let Some(out_ix) = entry.visible_out_ix {
                pending[out_ix].color = OutputColor::Resolved(BracketColor::Unmatched);
                *unresolved_visible_opens -= 1;
            }
        }
    };

    let apply_summary_chunk = |chunk: &BracketChunk,
                               stop_when_resolved: bool,
                               stack: &mut Vec<StackEntry>,
                               open_counts: &mut [usize],
                               pending: &mut [PendingBracket],
                               unresolved_visible_opens: &mut usize|
     -> bool {
        if !chunk.summary.has_ambiguous_close {
            for &close_ix in &chunk.summary.leading_closes {
                apply_close(
                    close_ix,
                    None,
                    stack,
                    open_counts,
                    pending,
                    unresolved_visible_opens,
                );
                if stop_when_resolved && *unresolved_visible_opens == 0 {
                    return true;
                }
            }
            for &opener_id in &chunk.summary.trailing_opens {
                stack.push(StackEntry {
                    opener_id,
                    visible_out_ix: None,
                });
                open_counts[opener_id as usize] += 1;
            }
        } else {
            for token in &chunk.tokens {
                match &rules.delimiters[token.delimiter_ix as usize].role {
                    DelimiterRole::Open(opener_id) => {
                        stack.push(StackEntry {
                            opener_id: *opener_id,
                            visible_out_ix: None,
                        });
                        open_counts[*opener_id as usize] += 1;
                    }
                    DelimiterRole::Close(_) => {
                        apply_close(
                            token.delimiter_ix,
                            None,
                            stack,
                            open_counts,
                            pending,
                            unresolved_visible_opens,
                        );
                        if stop_when_resolved && *unresolved_visible_opens == 0 {
                            return true;
                        }
                    }
                }
            }
        }
        false
    };

    // Walk alternating hidden (summary-only) gaps and visible (token-by-token) spans.
    let mut cursor = 0usize;
    for span in chunk_spans {
        for chunk in &chunks[cursor..span.start] {
            apply_summary_chunk(
                chunk,
                false,
                &mut stack,
                &mut open_counts,
                &mut pending,
                &mut unresolved_visible_opens,
            );
        }
        for chunk in &chunks[span.clone()] {
            for token in &chunk.tokens {
                let start = chunk.range.start + token.offset as usize;
                let end = start + token.len as usize;
                let delimiter = &rules.delimiters[token.delimiter_ix as usize];
                let is_word = delimiter.is_word();
                match &delimiter.role {
                    DelimiterRole::Open(opener_id) => {
                        let out_ix = pending.len();
                        pending.push(PendingBracket {
                            range: start..end,
                            color: OutputColor::Pending,
                            is_word,
                        });
                        stack.push(StackEntry {
                            opener_id: *opener_id,
                            visible_out_ix: Some(out_ix),
                        });
                        open_counts[*opener_id as usize] += 1;
                        unresolved_visible_opens += 1;
                    }
                    DelimiterRole::Close(_) => {
                        let out_ix = pending.len();
                        pending.push(PendingBracket {
                            range: start..end,
                            color: OutputColor::Resolved(BracketColor::Unmatched),
                            is_word,
                        });
                        apply_close(
                            token.delimiter_ix,
                            Some(out_ix),
                            &mut stack,
                            &mut open_counts,
                            &mut pending,
                            &mut unresolved_visible_opens,
                        );
                    }
                }
            }
        }
        cursor = span.end;
    }

    // Chunks below the last visible span, stopping as soon as every open
    // visible bracket has been resolved.
    let mut hit_dirty_below = false;
    if unresolved_visible_opens > 0 {
        for chunk in &chunks[cursor..] {
            if chunk.dirty {
                hit_dirty_below = true;
                break;
            }
            if apply_summary_chunk(
                chunk,
                true,
                &mut stack,
                &mut open_counts,
                &mut pending,
                &mut unresolved_visible_opens,
            ) {
                break;
            }
        }
    }

    // If all chunks below were clean, any visible opener still pending at EOF
    // is genuinely unmatched. If lexing is still in progress below the viewport,
    // leave unresolved openers uncolored instead of flashing them as unmatched.
    pending
        .into_iter()
        .filter_map(|item| {
            let color = match item.color {
                OutputColor::Resolved(color) => color,
                OutputColor::Pending if !hit_dirty_below => BracketColor::Unmatched,
                OutputColor::Pending => return None,
            };
            Some(ColoredBracket {
                range: item.range,
                color,
                is_word: item.is_word,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simple full-document reference oracle for property and unit tests.
    fn oracle_colorize(
        text: &str,
        pairs: &[BracketPair],
        mut is_code: impl FnMut(usize) -> bool,
    ) -> Vec<(Range<usize>, BracketColor)> {
        let rope = Rope::from_str(text);
        let rules = BracketRules::from_pairs(pairs);
        if rules.is_empty() || text.is_empty() {
            return Vec::new();
        }
        let (tokens, _) =
            lex_tokens_general(&rope, &(0..text.len()), 0, &rules, &mut is_code, &|| false)
                .unwrap_or_default();

        let mut stack: Vec<(u16, usize)> = Vec::new();
        let mut open_counts = vec![0usize; rules.opener_count];
        let mut result: Vec<(Range<usize>, BracketColor)> = Vec::with_capacity(tokens.len());

        for token in tokens {
            let range = token.offset as usize..(token.offset as usize + token.len as usize);
            match &rules.delimiters[token.delimiter_ix as usize].role {
                DelimiterRole::Open(opener_id) => {
                    let out_ix = result.len();
                    result.push((range, BracketColor::Unmatched));
                    stack.push((*opener_id, out_ix));
                    open_counts[*opener_id as usize] += 1;
                }
                DelimiterRole::Close(compat) => {
                    let out_ix = result.len();
                    result.push((range, BracketColor::Unmatched));
                    if compat.iter().any(|&id| open_counts[id as usize] > 0) {
                        while let Some((opener_id, open_out_ix)) = stack.pop() {
                            open_counts[opener_id as usize] -= 1;
                            if compat.contains(&opener_id) {
                                let depth = stack.len();
                                result[open_out_ix].1 = BracketColor::Nested(depth);
                                result[out_ix].1 = BracketColor::Nested(depth);
                                break;
                            }
                        }
                    }
                }
            }
        }
        result
    }

    /// Format colored brackets inline: matched depth `d` becomes `<d:...>`, unmatched `<x:...>`.
    fn format_colored(text: &str, brackets: &[(Range<usize>, BracketColor)]) -> String {
        let mut out = text.to_string();
        for (range, color) in brackets.iter().rev() {
            let tag = match color {
                BracketColor::Nested(d) => d.to_string(),
                BracketColor::Unmatched => "x".to_string(),
            };
            out.insert(range.end, '>');
            out.insert_str(range.start, &format!("<{tag}:"));
        }
        out
    }

    fn double_quote_contexts(text: &str) -> Vec<(Range<usize>, SyntaxContext)> {
        let mut out = Vec::new();
        let mut start = None;
        for (ix, b) in text.bytes().enumerate() {
            if b == b'"' {
                if let Some(s) = start.take() {
                    out.push((s..ix + 1, SyntaxContext::String));
                } else {
                    start = Some(ix);
                }
            }
        }
        if let Some(s) = start {
            out.push((s..text.len(), SyntaxContext::String));
        }
        out
    }

    fn colorize_chunked(
        text: &str,
        pairs: &[(&'static str, &'static str)],
        chunk_size: usize,
    ) -> String {
        let pairs: Vec<BracketPair> = pairs
            .iter()
            .map(|(o, c)| BracketPair::new(*o, *c))
            .collect();
        let rules = BracketRules::from_pairs(&pairs);
        let rope = Rope::from_str(text);
        let contexts = double_quote_contexts(text);
        let mut chunks: Vec<BracketChunk> = Vec::new();
        let mut start = 0;
        let mut leading_skip = 0u16;
        while start < text.len() {
            let mut end = (start + chunk_size).min(text.len());
            while end < text.len() && !rope.is_char_boundary(end) {
                end += 1;
            }
            let chunk_range = start..end;
            let (tokens, spill_bytes) = lex_tokens_with_contexts(
                &rope,
                &chunk_range,
                leading_skip as usize,
                &rules,
                &contexts,
                &|| false,
            )
            .unwrap();
            let summary = ChunkSummary::from_tokens(&tokens, &rules);
            chunks.push(BracketChunk {
                range: chunk_range,
                tokens,
                summary,
                prev_end_context: SyntaxContext::Code,
                start_context: SyntaxContext::Code,
                end_context: SyntaxContext::Code,
                next_start_context: SyntaxContext::Code,
                leading_skip,
                spill_bytes,
                dirty: false,
                propagate_forward: false,
                propagate_backward: false,
                tree_stale: false,
                from_highlighter: true,
            });
            leading_skip = spill_bytes;
            start = end;
        }

        // Resolve every chunk individually (stress-testing Phase 1, Phase 2, and Phase 3)
        // and verify it matches both the whole-range chunk resolution and the oracle.
        let mut per_chunk = Vec::new();
        for ix in 0..chunks.len() {
            for b in resolve_chunk_spans(&chunks, &rules, &[ix..ix + 1]) {
                per_chunk.push((b.range, b.color));
            }
        }
        let oracle = oracle_colorize(text, &pairs, |offset| {
            context_in_slice(&contexts, offset) == SyntaxContext::Code
        });
        assert_eq!(
            per_chunk, oracle,
            "chunked mismatch for {text:?} (chunk_size={chunk_size})"
        );
        format_colored(text, &per_chunk)
    }

    #[test]
    fn nested_and_unmatched_brackets_follow_monaco_depth_and_recovery() {
        let pairs = &[("(", ")"), ("[", "]"), ("{", "}")];
        for (input, expected) in [
            ("([{}])", "<0:(><1:[><2:{><2:}><1:]><0:)>"),
            ("(()())", "<0:(><1:(><1:)><1:(><1:)><0:)>"),
            ("(((())))", "<0:(><1:(><2:(><3:(><3:)><2:)><1:)><0:)>"),
            // Unmatched closing bracket does not disturb subsequent depth.
            ("())()", "<0:(><0:)><x:)><0:(><0:)>"),
            // Unmatched opening bracket stays unmatched while inner pairs stay nested.
            ("(()", "<x:(><1:(><1:)>"),
            // Crossed brackets: `)` closes outer `(`, marking `[` unmatched.
            ("([)", "<0:(><x:[><0:)>"),
            // Stray closer inside `(` does not break `(`..`)`.
            ("(])", "<0:(><x:]><0:)>"),
            // Crossed with trailing closer.
            ("([)]", "<0:(><x:[><0:)><x:]>"),
            // Complex nesting recovery across multiple kinds.
            ("{([)}", "<0:{><1:(><x:[><1:)><0:}>"),
            // Brackets inside strings are skipped.
            ("(\"(\" [\"}\"])", "<0:(>\"(\" <1:[>\"}\"<1:]><0:)>"),
            // Multi-byte UTF-8 characters around brackets.
            ("(é[中])", "<0:(>é<1:[>中<1:]><0:)>"),
        ] {
            for chunk_size in [1, 2, 3, 5, 64] {
                assert_eq!(
                    colorize_chunked(input, pairs, chunk_size),
                    expected,
                    "{input:?} chunk_size={chunk_size}"
                );
            }
        }
    }

    #[test]
    fn word_shared_and_overlapping_delimiters_match_bracket_match_rules() {
        let pairs = &[
            ("IF", "END_IF"),
            ("begin", "end"),
            ("do", "end"),
            ("try", "catch"),
            ("catch", "end"),
            ("~", "~"),
            ("[", "]"),
            ("[[", "]]"),
        ];
        for (input, expected) in [
            (
                "IF elif if END_IF end_if",
                "<0:IF> elif <1:if> <1:END_IF> <0:end_if>",
            ),
            ("begin do end end", "<0:begin> <1:do> <1:end> <0:end>"),
            // `catch` both closes `try` and opens `catch..end`, so it is an opener.
            ("try catch end", "<x:try> <1:catch> <1:end>"),
            // Equal open/close pair is ignored.
            ("~a~", "~a~"),
            // Longest delimiter wins (`[[` / `]]` over `[` / `]`).
            ("[[a [b] ]]", "<0:[[>a <1:[>b<1:]> <0:]]>"),
            ("[[a[b]]]", "<0:[[>a<x:[>b<0:]]><x:]>"),
        ] {
            for chunk_size in [1, 2, 4, 8, 64] {
                assert_eq!(
                    colorize_chunked(input, pairs, chunk_size),
                    expected,
                    "{input:?} chunk_size={chunk_size}"
                );
            }
        }
    }

    #[test]
    fn incremental_edits_match_oracle_across_random_mutations() {
        let pairs = vec![
            BracketPair::new("(", ")"),
            BracketPair::new("[", "]"),
            BracketPair::new("{", "}"),
        ];
        let rules = BracketRules::from_pairs(&pairs);
        let alphabet: &[&str] = &[
            "(", ")", "[", "]", "{", "}", "\"", "a", "\n", "()", "([", ")]", " ", "é",
        ];

        // Deterministic xorshift64 PRNG so test failures reproduce exactly.
        let mut seed: u64 = 0x5313_cafe_beef_1234;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let mut text = String::new();
        let mut state = BracketPairColors {
            rules: rules.clone(),
            ..Default::default()
        };

        for step in 0..2_000 {
            let rope_before = Rope::from_str(&text);
            let len = text.len();
            let a = if len == 0 {
                0
            } else {
                (next() as usize) % (len + 1)
            };
            let b = if len == 0 {
                0
            } else {
                (next() as usize) % (len + 1)
            };
            let (raw_start, raw_end) = if a <= b { (a, b) } else { (b, a) };
            let start = align_char_boundary_forward(&rope_before, raw_start, len);
            let end = align_char_boundary_forward(&rope_before, raw_end, len).max(start);

            let insert = if next() % 4 == 0 {
                String::new()
            } else {
                let count = (next() % 5 + 1) as usize;
                (0..count)
                    .map(|_| alphabet[(next() as usize) % alphabet.len()])
                    .collect::<String>()
            };

            text.replace_range(start..end, &insert);
            state.adjust(&(start..end), insert.len());

            // Verify chunk partition invariants after adjust.
            if !state.chunks.is_empty() {
                assert_eq!(state.chunks[0].range.start, 0, "step {step}");
                for pair in state.chunks.windows(2) {
                    assert_eq!(pair[0].range.end, pair[1].range.start, "step {step}");
                    assert!(!pair[0].range.is_empty(), "step {step}");
                }
                assert_eq!(
                    state.chunks.last().unwrap().range.end,
                    text.len(),
                    "step {step}"
                );
            }

            // Verify edit-shifted visible cache brackets stay within bounds and on valid brackets.
            for bracket in &state.visible_cache.borrow().brackets {
                assert!(bracket.range.end <= text.len(), "step {step}");
                assert!(text.is_char_boundary(bracket.range.start), "step {step}");
                assert!(text.is_char_boundary(bracket.range.end), "step {step}");
                let slice = &text[bracket.range.clone()];
                assert!(
                    ["(", ")", "[", "]", "{", "}"].contains(&slice),
                    "step {step}: shifted bracket landed on {slice:?}"
                );
            }

            // Re-lex dirty chunks using a tiny target chunk size of 16 bytes to exercise
            // cross-chunk propagation, merging, and splitting heavily.
            let rope = Rope::from_str(&text);
            let contexts = double_quote_contexts(&text);
            if state.chunks.is_empty() && !text.is_empty() {
                let mut pos = 0;
                while pos < text.len() {
                    let next_pos =
                        align_char_boundary_forward(&rope, (pos + 16).min(text.len()), text.len());
                    state.chunks.push(BracketChunk::new_dirty(pos..next_pos));
                    pos = next_pos;
                }
            }

            let mut ix = 0;
            while ix < state.chunks.len() {
                if !state.chunks[ix].dirty {
                    ix += 1;
                    continue;
                }
                let r = state.chunks[ix].range.clone();
                let leading_skip = if ix > 0 {
                    state.chunks[ix - 1].spill_bytes
                } else {
                    0
                };
                let propagate_forward = state.chunks[ix].propagate_forward;
                let propagate_backward = state.chunks[ix].propagate_backward;
                let (tokens, spill_bytes) = lex_tokens_with_contexts(
                    &rope,
                    &r,
                    leading_skip as usize,
                    &rules,
                    &contexts,
                    &|| false,
                )
                .unwrap();
                let summary = ChunkSummary::from_tokens(&tokens, &rules);
                let prev_end_ctx = if r.start > 0 {
                    context_in_slice(&contexts, prev_char_boundary(&rope, r.start))
                } else {
                    SyntaxContext::Code
                };
                let start_ctx = context_in_slice(&contexts, r.start);
                let last_in = prev_char_boundary(&rope, r.end).max(r.start);
                let end_ctx = context_in_slice(&contexts, last_in);
                let next_ctx = if r.end < text.len() {
                    context_in_slice(&contexts, r.end)
                } else {
                    SyntaxContext::Code
                };
                let chunk = &mut state.chunks[ix];
                chunk.tokens = tokens;
                chunk.summary = summary;
                chunk.prev_end_context = prev_end_ctx;
                chunk.start_context = start_ctx;
                chunk.end_context = end_ctx;
                chunk.next_start_context = next_ctx;
                chunk.leading_skip = leading_skip;
                chunk.spill_bytes = spill_bytes;
                chunk.dirty = false;
                chunk.propagate_forward = false;
                chunk.propagate_backward = false;

                if ix + 1 < state.chunks.len() {
                    let next = &mut state.chunks[ix + 1];
                    let boundary_mismatch = !next.dirty
                        && (next.start_context != next_ctx
                            || next.prev_end_context != end_ctx
                            || next.leading_skip != spill_bytes);
                    let nested_forward =
                        propagate_forward && !next.dirty && end_ctx != SyntaxContext::Code;
                    if boundary_mismatch || nested_forward {
                        next.dirty = true;
                        if nested_forward {
                            next.propagate_forward = true;
                        }
                    }
                }
                if ix > 0 {
                    let prev = &mut state.chunks[ix - 1];
                    let boundary_mismatch = !prev.dirty
                        && (prev.end_context != prev_end_ctx
                            || prev.next_start_context != start_ctx);
                    let nested_backward =
                        propagate_backward && !prev.dirty && prev_end_ctx != SyntaxContext::Code;
                    if boundary_mismatch || nested_backward {
                        prev.dirty = true;
                        if nested_backward {
                            prev.propagate_backward = true;
                        }
                        ix -= 1;
                        continue;
                    }
                }
                ix += 1;
            }
            state.version = state.version.wrapping_add(1);
            state.visible_cache.borrow_mut().chunk_spans = None;

            let got: Vec<(Range<usize>, BracketColor)> = state
                .colored_brackets_in_ranges(&[0..text.len()])
                .into_iter()
                .map(|b| (b.range, b.color))
                .collect();
            let expected = oracle_colorize(&text, &pairs, |offset| {
                context_in_slice(&contexts, offset) == SyntaxContext::Code
            });
            assert_eq!(got, expected, "step {step} text={text:?}");
        }
    }

    #[test]
    fn progressive_lexing_does_not_flash_unresolved_openers_as_unmatched() {
        let pairs = vec![BracketPair::new("(", ")"), BracketPair::new("{", "}")];
        let rules = BracketRules::from_pairs(&pairs);
        let text = "{ () \n }";
        let rope = Rope::from_str(text);

        let (chunk0_tokens, chunk0_spill) =
            lex_tokens_with_contexts(&rope, &(0..6), 0, &rules, &[], &|| false).unwrap();
        let chunk0_summary = ChunkSummary::from_tokens(&chunk0_tokens, &rules);
        let chunk0 = BracketChunk {
            range: 0..6,
            tokens: chunk0_tokens,
            summary: chunk0_summary,
            prev_end_context: SyntaxContext::Code,
            start_context: SyntaxContext::Code,
            end_context: SyntaxContext::Code,
            next_start_context: SyntaxContext::Code,
            leading_skip: 0,
            spill_bytes: chunk0_spill,
            dirty: false,
            propagate_forward: false,
            propagate_backward: false,
            tree_stale: false,
            from_highlighter: true,
        };
        let mut chunk1 = BracketChunk::new_dirty(6..text.len());

        // While chunk 1 is still dirty, the inner `()` is already resolved at depth 1,
        // while the outer `{` is omitted instead of flashing red as Unmatched.
        let partial = resolve_chunk_spans(&[chunk0.clone(), chunk1.clone()], &rules, &[0..1]);
        assert_eq!(
            partial
                .iter()
                .map(|b| (b.range.clone(), b.color))
                .collect::<Vec<_>>(),
            vec![
                (2..3, BracketColor::Nested(1)),
                (3..4, BracketColor::Nested(1)),
            ]
        );

        // Once chunk 1 finishes lexing, `{` resolves to depth 0.
        let (chunk1_tokens, chunk1_spill) =
            lex_tokens_with_contexts(&rope, &(6..text.len()), 0, &rules, &[], &|| false).unwrap();
        chunk1.summary = ChunkSummary::from_tokens(&chunk1_tokens, &rules);
        chunk1.tokens = chunk1_tokens;
        chunk1.spill_bytes = chunk1_spill;
        chunk1.dirty = false;
        let full = resolve_chunk_spans(&[chunk0, chunk1], &rules, &[0..1]);
        assert_eq!(
            full.iter()
                .map(|b| (b.range.clone(), b.color))
                .collect::<Vec<_>>(),
            vec![
                (0..1, BracketColor::Nested(0)),
                (2..3, BracketColor::Nested(1)),
                (3..4, BracketColor::Nested(1)),
            ]
        );
    }

    #[test]
    fn partition_chunks_aligns_multibyte_utf8_boundaries_without_panicking() {
        let ascii_rules = BracketRules::from_pairs(&[
            BracketPair::new("(", ")"),
            BracketPair::new("[", "]"),
            BracketPair::new("{", "}"),
        ]);
        let word_rules = BracketRules::from_pairs(&[
            BracketPair::new("if", "end if"),
            BracketPair::new("(", ")"),
        ]);

        for text in [
            "中".repeat(3000),
            "🦀".repeat(3000),
            format!("({}[{}])", "中".repeat(2500), "🦀".repeat(2000)),
            format!("if {} end if {}", "中".repeat(1500), "🦀".repeat(1500)),
        ] {
            let rope = Rope::from_str(&text);
            for rules in [&ascii_rules, &word_rules] {
                let chunks = partition_chunks(&rope, 0..text.len(), rules);
                assert!(!chunks.is_empty());
                assert_eq!(chunks[0].range.start, 0);
                for pair in chunks.windows(2) {
                    assert_eq!(pair[0].range.end, pair[1].range.start);
                }
                assert_eq!(chunks.last().unwrap().range.end, text.len());
                for chunk in &chunks {
                    assert!(rope.is_char_boundary(chunk.range.start));
                    assert!(rope.is_char_boundary(chunk.range.end));
                    assert!(chunk.range.len() <= MAX_CHUNK_BYTES + 4);
                }
            }
        }
    }

    fn lex_all_chunks(
        rope: &Rope,
        chunks: &mut [BracketChunk],
        rules: &BracketRules,
        contexts: &[(Range<usize>, SyntaxContext)],
    ) {
        let mut leading_skip = 0u16;
        for chunk in chunks {
            let (tokens, spill_bytes) = lex_tokens_with_contexts(
                rope,
                &chunk.range,
                leading_skip as usize,
                rules,
                contexts,
                &|| false,
            )
            .unwrap();
            chunk.summary = ChunkSummary::from_tokens(&tokens, rules);
            chunk.tokens = tokens;
            chunk.leading_skip = leading_skip;
            chunk.spill_bytes = spill_bytes;
            chunk.dirty = false;
            leading_skip = spill_bytes;
        }
    }

    #[test]
    fn partition_chunks_keeps_space_containing_multichar_delimiters_intact() {
        let pairs = vec![BracketPair::new("if", "end if")];
        let rules = BracketRules::from_pairs(&pairs);

        let spaced_tail = format!(" {}", "b".repeat(5000));
        for tail in ["", " ", spaced_tail.as_str()] {
            let text = format!("if {} end if{tail}", "a".repeat(4089));
            let rope = Rope::from_str(&text);
            let mut chunks = partition_chunks(&rope, 0..text.len(), &rules);
            lex_all_chunks(&rope, &mut chunks, &rules, &[]);
            let got: Vec<(Range<usize>, BracketColor)> =
                resolve_chunk_spans(&chunks, &rules, &[0..chunks.len()])
                    .into_iter()
                    .map(|b| (b.range, b.color))
                    .collect();
            let expected = oracle_colorize(&text, &pairs, |_| true);
            assert_eq!(got, expected, "tail len={}", tail.len());
            assert_eq!(got.len(), 2);
            assert_eq!(got[0].1, BracketColor::Nested(0));
            assert_eq!(got[1].1, BracketColor::Nested(0));
        }
    }

    #[test]
    fn forced_chunk_split_preserves_multichar_delimiters_with_spill_bytes() {
        let pairs = vec![BracketPair::new("[[", "]]")];
        let rules = BracketRules::from_pairs(&pairs);
        // `x` shifts every `[[` onto odd offsets so the forced 4 KiB split lands
        // directly in the middle of a `[[` delimiter.
        let text = format!("x{} {}", "[[".repeat(4096), "]] ".repeat(4096));
        let rope = Rope::from_str(&text);

        let mut chunks = partition_chunks(&rope, 0..text.len(), &rules);
        assert!(chunks.len() >= 2);
        lex_all_chunks(&rope, &mut chunks, &rules, &[]);
        assert_eq!(
            chunks[0].spill_bytes, 1,
            "first chunk should spill the second `[` across the forced split"
        );
        assert_eq!(chunks[1].leading_skip, 1);

        let state = BracketPairColors {
            rules: rules.clone(),
            chunks: chunks.clone(),
            version: 1,
            initialized: true,
            ..Default::default()
        };
        let got: Vec<(Range<usize>, BracketColor)> = state
            .colored_brackets_in_ranges(&[0..text.len()])
            .into_iter()
            .map(|b| (b.range, b.color))
            .collect();
        let expected = oracle_colorize(&text, &pairs, |_| true);
        assert_eq!(got.len(), 8192);
        assert!(
            got.iter()
                .all(|(_, color)| !matches!(color, BracketColor::Unmatched)),
            "no delimiter may be misclassified as unmatched across a forced split"
        );
        assert_eq!(got, expected);

        // Querying a visible range that starts right at chunk 1 (mid-`[[`) must
        // still return the spilled delimiter owned by chunk 0.
        let split_offset = chunks[1].range.start;
        let visible = state.colored_brackets_in_ranges(&[split_offset..split_offset + 5]);
        assert_eq!(visible[0].range, split_offset - 1..split_offset + 1);
        assert_eq!(&text[visible[0].range.clone()], "[[");
    }

    #[test]
    fn partition_chunks_handles_long_word_runs_without_whitespace() {
        let pairs = vec![BracketPair::new("if", "end if")];
        let rules = BracketRules::from_pairs(&pairs);
        let text = format!("if {} end if", "a".repeat(256 * 1024));
        let rope = Rope::from_str(&text);

        let mut chunks = partition_chunks(&rope, 0..text.len(), &rules);
        assert!(chunks.len() >= 64);
        for chunk in &chunks {
            assert!(chunk.range.len() <= MAX_CHUNK_BYTES + 4);
        }
        lex_all_chunks(&rope, &mut chunks, &rules, &[]);
        let got: Vec<(Range<usize>, BracketColor)> =
            resolve_chunk_spans(&chunks, &rules, &[0..chunks.len()])
                .into_iter()
                .map(|b| (b.range, b.color))
                .collect();
        assert_eq!(got, oracle_colorize(&text, &pairs, |_| true));
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].1, BracketColor::Nested(0));
        assert_eq!(got[1].1, BracketColor::Nested(0));
    }

    #[test]
    fn incremental_edits_propagate_backward_for_block_comments_and_multichar_delimiters() {
        // Simulates tree-sitter-rust nested block comments: an unclosed `/*`
        // stays Code until its closing `*/` exists later in the document.
        fn block_comment_contexts(text: &str) -> Vec<(Range<usize>, SyntaxContext)> {
            let bytes = text.as_bytes();
            let mut opens: Vec<usize> = Vec::new();
            let mut closed: Vec<(Range<usize>, SyntaxContext)> = Vec::new();
            let mut i = 0;
            while i + 1 < bytes.len() {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    opens.push(i);
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    if let Some(start) = opens.pop() {
                        closed.push((start..i + 2, SyntaxContext::Comment));
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            // Keep outermost non-overlapping closed spans.
            closed.sort_by_key(|(r, _)| (r.start, Reverse(r.end)));
            let mut merged: Vec<(Range<usize>, SyntaxContext)> = Vec::new();
            for (r, ctx) in closed {
                if let Some((last, _)) = merged.last_mut()
                    && r.start <= last.end
                {
                    last.end = last.end.max(r.end);
                } else {
                    merged.push((r, ctx));
                }
            }
            merged
        }

        let pairs = vec![
            BracketPair::new("(", ")"),
            BracketPair::new("[[", "]]"),
            BracketPair::new("if", "end if"),
        ];
        let rules = BracketRules::from_pairs(&pairs);
        let alphabet: &[&str] = &[
            "(", ")", "[[", "]]", "if ", " end if", "/*", "*/", "a", " ", "\n",
        ];

        let mut seed: u64 = 0x5320_dead_beef_9876;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let mut text = String::new();
        let mut state = BracketPairColors {
            rules: rules.clone(),
            ..Default::default()
        };

        for step in 0..1_200 {
            let rope_before = Rope::from_str(&text);
            let len = text.len();
            let a = if len == 0 {
                0
            } else {
                (next() as usize) % (len + 1)
            };
            let b = if len == 0 {
                0
            } else {
                (next() as usize) % (len + 1)
            };
            let (raw_start, raw_end) = if a <= b { (a, b) } else { (b, a) };
            let start = align_char_boundary_forward(&rope_before, raw_start, len);
            let end = align_char_boundary_forward(&rope_before, raw_end, len).max(start);

            let insert = if next() % 4 == 0 {
                String::new()
            } else {
                let count = (next() % 4 + 1) as usize;
                (0..count)
                    .map(|_| alphabet[(next() as usize) % alphabet.len()])
                    .collect::<String>()
            };

            text.replace_range(start..end, &insert);
            state.adjust(&(start..end), insert.len());

            let rope = Rope::from_str(&text);
            let contexts = block_comment_contexts(&text);
            if state.chunks.is_empty() && !text.is_empty() {
                let mut pos = 0;
                while pos < text.len() {
                    let next_pos =
                        align_char_boundary_forward(&rope, (pos + 12).min(text.len()), text.len());
                    state.chunks.push(BracketChunk::new_dirty(pos..next_pos));
                    pos = next_pos;
                }
            }

            let mut ix = 0;
            let mut iterations = 0usize;
            while ix < state.chunks.len() {
                iterations += 1;
                assert!(
                    iterations < state.chunks.len() * 8 + 32,
                    "propagation failed to terminate at step {step}"
                );
                if !state.chunks[ix].dirty {
                    ix += 1;
                    continue;
                }
                let r = state.chunks[ix].range.clone();
                let leading_skip = if ix > 0 {
                    state.chunks[ix - 1].spill_bytes
                } else {
                    0
                };
                let propagate_forward = state.chunks[ix].propagate_forward;
                let propagate_backward = state.chunks[ix].propagate_backward;
                let (tokens, spill_bytes) = lex_tokens_with_contexts(
                    &rope,
                    &r,
                    leading_skip as usize,
                    &rules,
                    &contexts,
                    &|| false,
                )
                .unwrap();
                let summary = ChunkSummary::from_tokens(&tokens, &rules);
                let prev_end_ctx = if r.start > 0 {
                    context_in_slice(&contexts, prev_char_boundary(&rope, r.start))
                } else {
                    SyntaxContext::Code
                };
                let start_ctx = context_in_slice(&contexts, r.start);
                let last_in = prev_char_boundary(&rope, r.end).max(r.start);
                let end_ctx = context_in_slice(&contexts, last_in);
                let next_ctx = if r.end < text.len() {
                    context_in_slice(&contexts, r.end)
                } else {
                    SyntaxContext::Code
                };
                let chunk = &mut state.chunks[ix];
                chunk.tokens = tokens;
                chunk.summary = summary;
                chunk.prev_end_context = prev_end_ctx;
                chunk.start_context = start_ctx;
                chunk.end_context = end_ctx;
                chunk.next_start_context = next_ctx;
                chunk.leading_skip = leading_skip;
                chunk.spill_bytes = spill_bytes;
                chunk.dirty = false;
                chunk.propagate_forward = false;
                chunk.propagate_backward = false;

                if ix + 1 < state.chunks.len() {
                    let next = &mut state.chunks[ix + 1];
                    let boundary_mismatch = !next.dirty
                        && (next.start_context != next_ctx
                            || next.prev_end_context != end_ctx
                            || next.leading_skip != spill_bytes);
                    let nested_forward =
                        propagate_forward && !next.dirty && end_ctx != SyntaxContext::Code;
                    if boundary_mismatch || nested_forward {
                        next.dirty = true;
                        if nested_forward {
                            next.propagate_forward = true;
                        }
                    }
                }
                if ix > 0 {
                    let prev = &mut state.chunks[ix - 1];
                    let boundary_mismatch = !prev.dirty
                        && (prev.end_context != prev_end_ctx
                            || prev.next_start_context != start_ctx);
                    let nested_backward =
                        propagate_backward && !prev.dirty && prev_end_ctx != SyntaxContext::Code;
                    if boundary_mismatch || nested_backward {
                        prev.dirty = true;
                        if nested_backward {
                            prev.propagate_backward = true;
                        }
                        ix -= 1;
                        continue;
                    }
                }
                ix += 1;
            }
            state.version = state.version.wrapping_add(1);
            state.visible_cache.borrow_mut().chunk_spans = None;

            let got: Vec<(Range<usize>, BracketColor)> = state
                .colored_brackets_in_ranges(&[0..text.len()])
                .into_iter()
                .map(|b| (b.range, b.color))
                .collect();
            let expected = oracle_colorize(&text, &pairs, |offset| {
                context_in_slice(&contexts, offset) == SyntaxContext::Code
            });
            assert_eq!(got, expected, "step {step} text={text:?}");
        }
    }

    #[test]
    fn long_single_line_with_multichar_rules_splits_into_bounded_chunks_and_honors_budget() {
        let pairs = vec![BracketPair::new("(", ")"), BracketPair::new("[[", "]]")];
        let rules = BracketRules::from_pairs(&pairs);
        let text = "()".repeat(64 * 1024); // 128 KiB single line without whitespace
        let rope = Rope::from_str(&text);

        let chunks = partition_chunks(&rope, 0..text.len(), &rules);
        assert!(
            chunks.len() >= 16,
            "expected bounded chunks, got {}",
            chunks.len()
        );
        for chunk in &chunks {
            assert!(
                chunk.range.len() <= MAX_CHUNK_BYTES + 4,
                "chunk exceeded hard cap: {}",
                chunk.range.len()
            );
        }

        // Highlighter context path must also abort cleanly when `is_late` triggers.
        let checks = Cell::new(0);
        let is_late = || checks.replace(checks.get() + 1) >= 2;
        assert!(
            lex_tokens_with_contexts(&rope, &chunks[0].range, 0, &rules, &[], &is_late).is_none()
        );
    }

    #[test]
    fn folded_gap_resolves_only_visible_line_groups_using_summaries() {
        let pairs = vec![BracketPair::new("(", ")"), BracketPair::new("{", "}")];
        let rules = BracketRules::from_pairs(&pairs);
        let hidden = "    let v = (1 + (2 + 3));\n".repeat(4000); // ~108 KiB of nested pairs
        let text = format!("fn top() {{\n{hidden}    let last = (0);\n}}\n");
        let rope = Rope::from_str(&text);

        let mut chunks = partition_chunks(&rope, 0..text.len(), &rules);
        assert!(chunks.len() > 20);
        lex_all_chunks(&rope, &mut chunks, &rules, &[]);
        let state = BracketPairColors {
            rules: rules.clone(),
            chunks,
            version: 1,
            initialized: true,
            ..Default::default()
        };

        let first_line = 0..text.find('\n').unwrap() + 1;
        let last_two_lines_start = text.rfind("    let last").unwrap();
        let tail_lines = last_two_lines_start..text.len();

        let visible = state.colored_brackets_in_ranges(&[first_line, tail_lines]);
        // Only the 7 brackets on the visible top and bottom lines are returned —
        // none of the 16,000 hidden brackets inside the folded body.
        assert_eq!(
            visible
                .iter()
                .map(|b| (&text[b.range.clone()], b.color))
                .collect::<Vec<_>>(),
            vec![
                ("(", BracketColor::Nested(0)),
                (")", BracketColor::Nested(0)),
                ("{", BracketColor::Nested(0)),
                ("(", BracketColor::Nested(1)),
                (")", BracketColor::Nested(1)),
                ("}", BracketColor::Nested(0)),
            ]
        );
    }
}
