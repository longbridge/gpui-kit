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
    BracketPair, EditorMode, InputBaseState, InputModeKind, SyntaxContext, mode::LayoutMode,
    rope_ext::is_word_char,
};

/// Target byte size of one cached lex chunk.
const TARGET_CHUNK_BYTES: usize = 4096;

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
}

impl BracketRules {
    fn from_pairs(pairs: &[BracketPair]) -> Self {
        let mut normalized: Vec<[String; 2]> = pairs
            .iter()
            .map(|pair| [&pair.open, &pair.close].map(|it| it.to_ascii_lowercase()))
            // Nothing tells whether a delimiter opens or closes when both are the same.
            .filter(|[open, close]| !open.is_empty() && !close.is_empty() && open != close)
            .collect();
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

        Self {
            delimiters,
            ascii_table,
            opener_count: openers.len(),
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
    /// Code-context bracket tokens within `range`, in ascending byte order.
    tokens: Vec<BracketToken>,
    /// Net stack summary of `tokens`.
    summary: ChunkSummary,
    /// `SyntaxContext` at `range.start` when last lexed.
    start_context: SyntaxContext,
    /// `SyntaxContext` at `range.end` (first byte of the next chunk) when last lexed.
    next_start_context: SyntaxContext,
    /// Needs re-lexing before it can be trusted.
    dirty: bool,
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
            start_context: SyntaxContext::Code,
            next_start_context: SyntaxContext::Code,
            dirty: true,
            tree_stale: false,
            from_highlighter: false,
        }
    }
}

#[derive(Clone, Default)]
struct VisibleBracketCache {
    /// Matches `BracketPairColors::version` when resolved from clean chunks.
    version: u64,
    /// Chunk index range covered by `brackets`, or `None` while holding edit-shifted spans.
    chunk_range: Option<Range<usize>>,
    /// Sorted, non-overlapping colored brackets.
    brackets: Vec<ColoredBracket>,
}

impl VisibleBracketCache {
    fn clear(&mut self) {
        self.chunk_range = None;
        self.brackets.clear();
    }

    /// Shift cached brackets over an edit into `new_len` bytes, dropping any
    /// bracket touched by the edit so brackets stay colored without blinking.
    fn adjust(&mut self, edit: &Range<usize>, new_len: usize) {
        self.chunk_range = None;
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
    settings_generation: u64,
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

        let first = self
            .chunks
            .partition_point(|chunk| chunk.range.end < edit.start)
            .min(self.chunks.len() - 1);
        let last = self
            .chunks
            .partition_point(|chunk| chunk.range.start <= edit.end)
            .saturating_sub(1)
            .max(first);

        let merged_start = self.chunks[first].range.start;
        let merged_end = self.chunks[last]
            .range
            .end
            .saturating_sub(edit.len())
            .saturating_add(new_len);
        let old_start_context = self.chunks[first].start_context;
        let old_next_start_context = self.chunks[last].next_start_context;

        if last > first {
            self.chunks.drain(first + 1..=last);
        }

        let delta_pos = new_len as isize - edit.len() as isize;
        let shift_from = if merged_start == merged_end {
            self.chunks.remove(first);
            if let Some(prev) = first.checked_sub(1).and_then(|ix| self.chunks.get_mut(ix)) {
                prev.dirty = true;
                prev.tree_stale = true;
            }
            if let Some(next) = self.chunks.get_mut(first) {
                next.dirty = true;
                next.tree_stale = true;
            }
            first
        } else {
            let chunk = &mut self.chunks[first];
            chunk.range = merged_start..merged_end;
            chunk.tokens.clear();
            chunk.summary = ChunkSummary::default();
            chunk.start_context = old_start_context;
            chunk.next_start_context = old_next_start_context;
            chunk.dirty = true;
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

    /// Return the colored brackets overlapping `visible_range`, computing and
    /// caching them synchronously from the chunk summaries when clean.
    fn colored_brackets_in(&self, visible_range: &Range<usize>) -> Vec<ColoredBracket> {
        if visible_range.is_empty() || self.rules.is_empty() {
            return Vec::new();
        }
        let mut cache = self.visible_cache.borrow_mut();

        if self.chunks.is_empty() {
            return filter_overlapping(&cache.brackets, visible_range);
        }

        let first_chunk = self
            .chunks
            .partition_point(|chunk| chunk.range.end <= visible_range.start);
        if first_chunk >= self.chunks.len() {
            return Vec::new();
        }
        let last_chunk = self
            .chunks
            .partition_point(|chunk| chunk.range.start < visible_range.end)
            .saturating_sub(1)
            .max(first_chunk);
        let chunk_range = first_chunk..last_chunk + 1;

        if cache.version == self.version && cache.chunk_range.as_ref() == Some(&chunk_range) {
            return filter_overlapping(&cache.brackets, visible_range);
        }

        // While any chunk up through the visible viewport is still dirty (for example
        // during the typing debounce), keep the edit-shifted cache so visible brackets
        // never blink or show wrong nesting depths.
        if self.chunks[..chunk_range.end]
            .iter()
            .any(|chunk| chunk.dirty)
        {
            return filter_overlapping(&cache.brackets, visible_range);
        }

        let resolved = resolve_chunk_range(&self.chunks, &self.rules, chunk_range.clone());
        cache.version = self.version;
        cache.chunk_range = Some(chunk_range);
        cache.brackets = resolved;
        filter_overlapping(&cache.brackets, visible_range)
    }
}

fn filter_overlapping(
    brackets: &[ColoredBracket],
    visible_range: &Range<usize>,
) -> Vec<ColoredBracket> {
    let start = brackets.partition_point(|b| b.range.end <= visible_range.start);
    let end = brackets.partition_point(|b| b.range.start < visible_range.end);
    if start >= end {
        return Vec::new();
    }
    brackets[start..end].to_vec()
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
        let settings_gen = language.settings_generation();
        if !state.initialized
            || state.language_name != lang_name
            || state.settings_generation != settings_gen
        {
            let new_rules = BracketRules::from_pairs(&language.config().brackets);
            state.language_name = lang_name;
            state.settings_generation = settings_gen;
            if state.rules != new_rules {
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

        let is_initial = !state.initialized || state.chunks.is_empty();
        if is_initial {
            state.chunks = partition_chunks(&self.text, 0..self.text.len(), &state.rules);
            state.version = state.version.wrapping_add(1);
            state.aborted_for_revision = None;
        }

        let revision_changed = state.revision != self.document_revision;
        if !is_initial && !revision_changed {
            return;
        }

        let delay = if is_initial { None } else { Some(UPDATE_DELAY) };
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
            if state.chunks[ix].range.len() > TARGET_CHUNK_BYTES * 2 {
                let old_start_ctx = state.chunks[ix].start_context;
                let old_next_ctx = state.chunks[ix].next_start_context;
                let tree_stale = state.chunks[ix].tree_stale;
                let range = state.chunks[ix].range.clone();
                let mut split = partition_chunks(&self.text, range, &state.rules);
                if let Some(first) = split.first_mut() {
                    first.start_context = old_start_ctx;
                }
                if let Some(last) = split.last_mut() {
                    last.next_start_context = old_next_ctx;
                }
                for chunk in &mut split {
                    chunk.tree_stale = tree_stale;
                }
                if split.len() > 1 {
                    state.chunks.splice(ix..=ix, split);
                }
            }

            let chunk_range = state.chunks[ix].range.clone();
            let old_next_start = state.chunks[ix].next_start_context;
            let Some(lexed) = lex_chunk(
                &self.text,
                &chunk_range,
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
            chunk.start_context = lexed.start_context;
            chunk.next_start_context = lexed.next_start_context;
            chunk.from_highlighter = lexed.from_highlighter;
            chunk.dirty = false;
            chunks_lexed += 1;

            // Propagate syntax-context changes (e.g. typing `/*` or `"`) to downstream chunks.
            if ix + 1 < state.chunks.len()
                && (old_next_start != lexed.next_start_context
                    || state.chunks[ix + 1].start_context != lexed.next_start_context
                    || lexed.next_start_context != SyntaxContext::Code)
            {
                state.chunks[ix + 1].dirty = true;
            }
            ix += 1;
        }
        drop(highlighter_ref);

        let still_dirty = state.has_dirty_chunks();
        if chunks_lexed > 0 {
            state.version = state.version.wrapping_add(1);
            state.visible_cache.borrow_mut().chunk_range = None;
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

    /// Return the visible colored brackets as `(byte_range, HighlightStyle)` runs.
    ///
    /// Returns an empty `Vec` with zero allocation when the option is off or masked.
    pub(super) fn bracket_pair_highlight_styles(
        &self,
        visible_range: &Range<usize>,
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

        let brackets = state.colored_brackets_in(visible_range);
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
        state.colored_brackets_in(&visible_range)
    }
}

struct LexedChunk {
    tokens: Vec<BracketToken>,
    summary: ChunkSummary,
    start_context: SyntaxContext,
    next_start_context: SyntaxContext,
    from_highlighter: bool,
}

/// Partition `range` of `text` into contiguous chunks of roughly `TARGET_CHUNK_BYTES`,
/// preferring line boundaries and never splitting inside a word or multi-char delimiter.
fn partition_chunks(text: &Rope, range: Range<usize>, rules: &BracketRules) -> Vec<BracketChunk> {
    if range.is_empty() {
        return Vec::new();
    }
    let mut chunks = Vec::with_capacity(range.len() / TARGET_CHUNK_BYTES + 1);
    let mut start = range.start;
    while start < range.end {
        let target = (start + TARGET_CHUNK_BYTES).min(range.end);
        let end = if target >= range.end {
            range.end
        } else {
            find_chunk_split(text, target, range.end, rules)
        };
        chunks.push(BracketChunk::new_dirty(start..end));
        start = end;
    }
    chunks
}

fn find_chunk_split(text: &Rope, target: usize, limit: usize, rules: &BracketRules) -> usize {
    let mut pos = align_char_boundary_forward(text, target, limit);
    let max_scan = (pos + TARGET_CHUNK_BYTES).min(limit);

    // Prefer splitting immediately after a newline within one chunk length.
    let mut scan = pos;
    for piece in text.slice(pos..max_scan).chunks() {
        if let Some(nl) = piece.find('\n') {
            return scan + nl + 1;
        }
        scan += piece.len();
    }

    // No newline nearby (e.g. a very long single line). For single-byte ASCII
    // delimiters any char boundary is safe; for word/multi-char delimiters avoid
    // splitting inside a word or delimiter sequence.
    if rules.ascii_table.is_some() {
        return pos;
    }

    let mut chars = text.chars_at(pos);
    while pos < limit {
        let Some(c) = chars.next() else {
            break;
        };
        let char_end = pos + c.len_utf8();
        if c.is_whitespace() {
            return char_end.min(limit);
        }
        pos = char_end;
    }
    limit
}

fn align_char_boundary_forward(text: &Rope, mut offset: usize, limit: usize) -> usize {
    offset = offset.min(limit);
    while offset < limit && !text.is_char_boundary(offset) {
        offset += 1;
    }
    offset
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
    rules: &BracketRules,
    highlighter: Option<&dyn super::InputHighlighter>,
    language: &super::language::EditorLanguage,
    is_late: &dyn Fn() -> bool,
) -> Option<LexedChunk> {
    let query_end = if range.end < text.len() {
        next_char_boundary(text, range.end)
    } else {
        range.end
    };

    if let Some(contexts) = highlighter.and_then(|h| h.syntax_contexts(&(range.start..query_end))) {
        let start_context = context_in_slice(&contexts, range.start);
        let next_start_context = if range.end < text.len() {
            context_in_slice(&contexts, range.end)
        } else {
            SyntaxContext::Code
        };
        let tokens = lex_tokens_with_contexts(text, range, rules, &contexts);
        let summary = ChunkSummary::from_tokens(&tokens, rules);
        return Some(LexedChunk {
            tokens,
            summary,
            start_context,
            next_start_context,
            from_highlighter: true,
        });
    }

    // Fallback: ask the language's SyntaxContextProvider only at boundaries and
    // candidate bracket offsets, respecting `is_late`.
    if is_late() {
        return None;
    }
    let start_context = language.context_at(text, range.start);
    if is_late() {
        return None;
    }
    let next_start_context = if range.end < text.len() {
        language.context_at(text, range.end)
    } else {
        SyntaxContext::Code
    };
    let tokens = lex_tokens_with_provider(
        text,
        range,
        rules,
        |offset| language.context_at(text, offset) == SyntaxContext::Code,
        is_late,
    )?;
    let summary = ChunkSummary::from_tokens(&tokens, rules);
    Some(LexedChunk {
        tokens,
        summary,
        start_context,
        next_start_context,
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
    rules: &BracketRules,
    contexts: &[(Range<usize>, SyntaxContext)],
) -> Vec<BracketToken> {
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
        for piece in text.slice(range.clone()).chunks() {
            for &byte in piece.as_bytes() {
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
        return tokens;
    }

    lex_tokens_general(text, range, rules, &mut is_code, &|| false).unwrap_or_default()
}

fn lex_tokens_with_provider(
    text: &Rope,
    range: &Range<usize>,
    rules: &BracketRules,
    mut is_code: impl FnMut(usize) -> bool,
    is_late: &dyn Fn() -> bool,
) -> Option<Vec<BracketToken>> {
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
        return Some(tokens);
    }

    lex_tokens_general(text, range, rules, &mut is_code, is_late)
}

fn lex_tokens_general(
    text: &Rope,
    range: &Range<usize>,
    rules: &BracketRules,
    is_code: &mut dyn FnMut(usize) -> bool,
    is_late: &dyn Fn() -> bool,
) -> Option<Vec<BracketToken>> {
    let mut tokens = Vec::new();
    let mut offset = range.start;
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
            if offset + delimiter.text.len() > range.end {
                continue;
            }
            if is_delimiter_at(text, delimiter, offset) {
                if is_late() {
                    return None;
                }
                if is_code(offset) {
                    matched = Some((ix, delimiter.text.len()));
                    break;
                }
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
    Some(tokens)
}

/// Whether `delimiter` matches at `start` (ASCII case-insensitive) with whole-word
/// boundaries when the delimiter starts or ends with a word character, matching
/// `bracket_match.rs`.
fn is_delimiter_at(text: &Rope, delimiter: &Delimiter, start: usize) -> bool {
    if !text.is_char_boundary(start) {
        return false;
    }
    let mut chars = text.chars_at(start);
    let matched = delimiter
        .text
        .chars()
        .all(|expected| chars.next().map(|c| c.to_ascii_lowercase()) == Some(expected));
    if !matched {
        return false;
    }
    if delimiter.ends_with_word && chars.next().is_some_and(is_word_char) {
        return false;
    }
    if delimiter.starts_with_word
        && text
            .chars_at(start)
            .reversed()
            .next()
            .is_some_and(is_word_char)
    {
        return false;
    }
    true
}

/// Resolve all colored brackets inside `chunk_range` using cached chunk summaries
/// for chunks above and below `chunk_range`.
///
/// Precondition: every chunk in `0..chunk_range.end` is clean (`!dirty`).
fn resolve_chunk_range(
    chunks: &[BracketChunk],
    rules: &BracketRules,
    chunk_range: Range<usize>,
) -> Vec<ColoredBracket> {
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

    // Phase 1: Chunks above the visible range.
    for chunk in &chunks[..chunk_range.start] {
        if !chunk.summary.has_ambiguous_close {
            for &close_ix in &chunk.summary.leading_closes {
                apply_close(
                    close_ix,
                    None,
                    &mut stack,
                    &mut open_counts,
                    &mut pending,
                    &mut unresolved_visible_opens,
                );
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
                            &mut stack,
                            &mut open_counts,
                            &mut pending,
                            &mut unresolved_visible_opens,
                        );
                    }
                }
            }
        }
    }

    // Phase 2: Visible chunks (token by token).
    for chunk in &chunks[chunk_range.clone()] {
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

    // Phase 3: Chunks below the visible range, stopping as soon as every open
    // visible bracket has been resolved.
    let mut hit_dirty_below = false;
    if unresolved_visible_opens > 0 {
        'below: for chunk in &chunks[chunk_range.end..] {
            if chunk.dirty {
                hit_dirty_below = true;
                break;
            }
            if !chunk.summary.has_ambiguous_close {
                for &close_ix in &chunk.summary.leading_closes {
                    apply_close(
                        close_ix,
                        None,
                        &mut stack,
                        &mut open_counts,
                        &mut pending,
                        &mut unresolved_visible_opens,
                    );
                    if unresolved_visible_opens == 0 {
                        break 'below;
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
                                &mut stack,
                                &mut open_counts,
                                &mut pending,
                                &mut unresolved_visible_opens,
                            );
                            if unresolved_visible_opens == 0 {
                                break 'below;
                            }
                        }
                    }
                }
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
        let tokens = lex_tokens_general(&rope, &(0..text.len()), &rules, &mut is_code, &|| false)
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
        let mut chunks = Vec::new();
        let mut start = 0;
        while start < text.len() {
            let mut end = (start + chunk_size).min(text.len());
            while end < text.len() && !rope.is_char_boundary(end) {
                end += 1;
            }
            if rules.ascii_table.is_none() {
                while end < text.len() && !text[end..].starts_with(char::is_whitespace) {
                    end += text[end..].chars().next().map_or(1, char::len_utf8);
                }
            }
            let chunk_range = start..end;
            let tokens = lex_tokens_with_contexts(&rope, &chunk_range, &rules, &contexts);
            let summary = ChunkSummary::from_tokens(&tokens, &rules);
            chunks.push(BracketChunk {
                range: chunk_range,
                tokens,
                summary,
                start_context: SyntaxContext::Code,
                next_start_context: SyntaxContext::Code,
                dirty: false,
                tree_stale: false,
                from_highlighter: true,
            });
            start = end;
        }

        // Resolve every chunk individually (stress-testing Phase 1, Phase 2, and Phase 3)
        // and verify it matches both the whole-range chunk resolution and the oracle.
        let mut per_chunk = Vec::new();
        for ix in 0..chunks.len() {
            for b in resolve_chunk_range(&chunks, &rules, ix..ix + 1) {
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
            for chunk_size in [4, 8, 64] {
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
                let old_next = state.chunks[ix].next_start_context;
                let tokens = lex_tokens_with_contexts(&rope, &r, &rules, &contexts);
                let summary = ChunkSummary::from_tokens(&tokens, &rules);
                let start_ctx = context_in_slice(&contexts, r.start);
                let next_ctx = if r.end < text.len() {
                    context_in_slice(&contexts, r.end)
                } else {
                    SyntaxContext::Code
                };
                let chunk = &mut state.chunks[ix];
                chunk.tokens = tokens;
                chunk.summary = summary;
                chunk.start_context = start_ctx;
                chunk.next_start_context = next_ctx;
                chunk.dirty = false;
                if ix + 1 < state.chunks.len()
                    && (old_next != next_ctx
                        || state.chunks[ix + 1].start_context != next_ctx
                        || next_ctx != SyntaxContext::Code)
                {
                    state.chunks[ix + 1].dirty = true;
                }
                ix += 1;
            }
            state.version = state.version.wrapping_add(1);
            state.visible_cache.borrow_mut().chunk_range = None;

            let got: Vec<(Range<usize>, BracketColor)> = state
                .colored_brackets_in(&(0..text.len()))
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

        let chunk0_tokens = lex_tokens_with_contexts(&rope, &(0..6), &rules, &[]);
        let chunk0_summary = ChunkSummary::from_tokens(&chunk0_tokens, &rules);
        let chunk0 = BracketChunk {
            range: 0..6,
            tokens: chunk0_tokens,
            summary: chunk0_summary,
            start_context: SyntaxContext::Code,
            next_start_context: SyntaxContext::Code,
            dirty: false,
            tree_stale: false,
            from_highlighter: true,
        };
        let mut chunk1 = BracketChunk::new_dirty(6..text.len());

        // While chunk 1 is still dirty, the inner `()` is already resolved at depth 1,
        // while the outer `{` is omitted instead of flashing red as Unmatched.
        let partial = resolve_chunk_range(&[chunk0.clone(), chunk1.clone()], &rules, 0..1);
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
        let chunk1_tokens = lex_tokens_with_contexts(&rope, &(6..text.len()), &rules, &[]);
        chunk1.summary = ChunkSummary::from_tokens(&chunk1_tokens, &rules);
        chunk1.tokens = chunk1_tokens;
        chunk1.dirty = false;
        let full = resolve_chunk_range(&[chunk0, chunk1], &rules, 0..1);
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
}
