#[cfg(test)]
use crate::highlighter::HighlightTheme;
use crate::highlighter::LanguageRegistry;

use anyhow::{Context, Result, anyhow};
use gpui::{HighlightStyle, SharedString};
use gpui_base::input::RopeExt as _;
use ropey::{ChunkCursor, Rope};
use smallvec::SmallVec;
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::{ControlFlow, Range};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};
use std::time::Duration;
use sum_tree::Bias;
use tree_sitter::{
    InputEdit, ParseOptions, Parser, Point, Query, QueryCursor, QueryCursorOptions,
    QueryCursorState, StreamingIterator, Tree,
};
use web_time::Instant;

const MAX_INJECTION_RANGES: usize = 4096;
const MAX_INJECTION_BYTES: usize = 512 * 1024;
const MAX_INJECTION_LANGUAGE_BYTES: usize = 64;
/// Parse attempts, not resulting layers: a failed parse still spends budget.
/// Matches past it are deferred and parsed once [`SyntaxHighlighter::styles`]
/// asks for a range they cover.
const MAX_NON_COMBINED_INJECTION_PARSES: usize = 512;
/// Deferred matches kept per parse. Matches past it keep host highlighting
/// but get no injected tokens.
const MAX_DEFERRED_INJECTIONS: usize = 16 * 1024;
/// Deferred layers one [`SyntaxHighlighter::styles`] call may parse.
const MAX_DEFERRED_PARSES_PER_CALL: usize = 128;
/// Time one [`SyntaxHighlighter::styles`] call may spend parsing deferred
/// layers. A parse already running finishes within its own layer budget.
const DEFERRED_PARSE_BUDGET: Duration = Duration::from_millis(4);
/// Budget of one injection layer when the caller bounded the parse. A layer
/// past it is dropped; an unbounded parse gives its layers no budget either.
pub(crate) const INJECTION_PARSE_TIMEOUT: Duration = Duration::from_millis(20);
#[cfg(test)]
thread_local! {
    /// Injection layers this thread has started parsing, so tests can check
    /// how much work a pass did without timing it.
    static INJECTION_LAYER_PARSES: Cell<usize> = const { Cell::new(0) };
}
/// Upper bound on retained scratch capture capacity across `styles()` calls so
/// a one-off full-file highlight does not hold a large buffer forever.
const MAX_SCRATCH_CAPTURES: usize = 16 * 1024;

/// A compiled tree-sitter highlight query with pre-interned capture names and
/// per-pattern metadata, shared across injection layers of the same language.
struct CompiledHighlightQuery {
    query: Query,
    capture_names: Vec<SharedString>,
    allow_overlap_patterns: Vec<bool>,
}

/// Precomputed per-pattern metadata for an injections query.
struct InjectionPatternMeta {
    language: Option<SharedString>,
    combined: bool,
    root_kind: Option<u16>,
    anchored_guard: Option<AnchoredChildGuard>,
}

/// An anchored root-level pattern of the form
/// `(RootKind . (FirstChildKind . (SecondChildKind) ...))`, such as Markdown's
/// frontmatter rule. When the tree root does not start with that child chain
/// (and no existing layer came from it), the pattern cannot match anywhere.
#[derive(Clone, Copy)]
struct AnchoredChildGuard {
    root_kind: u16,
    first_child_kind: u16,
    second_child_kind: u16,
}

/// Metadata enabling O(dirty) incremental injection patching via
/// `QueryCursor::set_byte_range`.
struct IncrementalQueryMeta {
    /// Named AST node kind IDs that can root non-guarded injection patterns.
    local_root_kinds: Vec<u16>,
    /// Root-anchored patterns guarded by a fixed first-child chain.
    anchored_guards: Vec<AnchoredChildGuard>,
}

/// A compiled tree-sitter injections query with precomputed pattern settings
/// and incremental-patching metadata, shared between main and background parses.
pub(crate) struct CompiledInjectionsQuery {
    query: Query,
    content_capture_index: Option<u32>,
    language_capture_index: Option<u32>,
    patterns: Vec<InjectionPatternMeta>,
    incremental_meta: Option<IncrementalQueryMeta>,
}

impl CompiledInjectionsQuery {
    fn new(grammar: &tree_sitter::Language, source: &str) -> Option<Self> {
        if source.is_empty() {
            return None;
        }
        let query = Query::new(grammar, source).ok()?;
        let content_capture_index = query
            .capture_names()
            .iter()
            .position(|name| *name == "injection.content")
            .map(|i| i as u32);
        let language_capture_index = query
            .capture_names()
            .iter()
            .position(|name| *name == "injection.language")
            .map(|i| i as u32);

        let mut patterns = Vec::with_capacity(query.pattern_count());
        let mut local_root_kinds = Vec::new();
        let mut anchored_guards = Vec::new();
        let mut can_patch_incrementally = true;

        for pattern_index in 0..query.pattern_count() {
            let mut language = None;
            let mut combined = false;
            for prop in query.property_settings(pattern_index) {
                match prop.key.as_ref() {
                    "injection.language" => {
                        language = prop
                            .value
                            .as_ref()
                            .map(|v| SharedString::from(v.to_string()));
                    }
                    "injection.combined" => combined = true,
                    _ => {}
                }
            }

            let parsed_root = if query.is_pattern_rooted(pattern_index)
                && !query.is_pattern_non_local(pattern_index)
            {
                let start = query.start_byte_for_pattern(pattern_index);
                let end = query.end_byte_for_pattern(pattern_index);
                source
                    .get(start..end)
                    .and_then(|pat_src| parse_pattern_root(grammar, pat_src))
            } else {
                None
            };

            let (root_kind, anchored_guard) = match parsed_root {
                Some((kind_id, Some(guard))) => {
                    anchored_guards.push(guard);
                    (Some(kind_id), Some(guard))
                }
                Some((kind_id, None)) => {
                    if !local_root_kinds.contains(&kind_id) {
                        local_root_kinds.push(kind_id);
                    }
                    (Some(kind_id), None)
                }
                None => {
                    can_patch_incrementally = false;
                    (None, None)
                }
            };

            patterns.push(InjectionPatternMeta {
                language,
                combined,
                root_kind,
                anchored_guard,
            });
        }

        let incremental_meta = can_patch_incrementally.then_some(IncrementalQueryMeta {
            local_root_kinds,
            anchored_guards,
        });

        Some(Self {
            query,
            content_capture_index,
            language_capture_index,
            patterns,
            incremental_meta,
        })
    }
}

/// Skip whitespace and `; ...` line comments in a tree-sitter query slice.
fn skip_query_ws_and_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix(';') {
            s = rest.split_once('\n').map_or("", |(_, tail)| tail);
        } else {
            return s;
        }
    }
}

/// Read a named tree-sitter node kind identifier from the start of `s`.
fn read_query_ident(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut len = 0;
    while len < bytes.len() {
        let b = bytes[len];
        if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
            len += 1;
        } else {
            break;
        }
    }
    if len == 0 {
        return None;
    }
    let ident = &s[..len];
    if ident == "_" || ident == "ERROR" || ident == "MISSING" {
        return None;
    }
    Some((ident, &s[len..]))
}

/// Extract the root named node kind (and optional anchored first-child-of-first-child
/// guard) of a rooted, local S-expression pattern. Returns `None` conservatively for
/// wildcards, alternations, anonymous literals, or unrecognized syntax.
fn parse_pattern_root(
    grammar: &tree_sitter::Language,
    pattern_source: &str,
) -> Option<(u16, Option<AnchoredChildGuard>)> {
    let mut s = skip_query_ws_and_comments(pattern_source);
    if !s.starts_with('(') {
        return None;
    }
    // Peel outer grouping parens such as `((node ...) (#set! ...))`.
    loop {
        s = skip_query_ws_and_comments(&s[1..]);
        if !s.starts_with('(') {
            break;
        }
    }

    let (root_name, after_root) = read_query_ident(s)?;
    let root_kind = grammar.id_for_node_kind(root_name, true);
    if root_kind == 0 {
        return None;
    }

    // Detect `(RootKind . (FirstChildKind . (SecondChildKind ...)))`.
    let anchored_guard = (|| -> Option<AnchoredChildGuard> {
        let rest = skip_query_ws_and_comments(after_root).strip_prefix('.')?;
        let rest = skip_query_ws_and_comments(rest).strip_prefix('(')?;
        let (first_name, rest) = read_query_ident(skip_query_ws_and_comments(rest))?;
        let first_child_kind = grammar.id_for_node_kind(first_name, true);
        if first_child_kind == 0 {
            return None;
        }
        let rest = skip_query_ws_and_comments(rest).strip_prefix('.')?;
        let rest = skip_query_ws_and_comments(rest).strip_prefix('(')?;
        let (second_name, _) = read_query_ident(skip_query_ws_and_comments(rest))?;
        let second_child_kind = grammar.id_for_node_kind(second_name, true);
        if second_child_kind == 0 {
            return None;
        }
        Some(AnchoredChildGuard {
            root_kind,
            first_child_kind,
            second_child_kind,
        })
    })();

    Some((root_kind, anchored_guard))
}

/// One raw match contributing ranges to a combined injection layer (e.g. an
/// `(inline)` node in Markdown or a `(text)` node in PHP).
#[derive(Clone)]
pub(crate) struct CombinedMatchEntry {
    match_byte_range: Range<usize>,
    ranges: SmallVec<[tree_sitter::Range; 1]>,
}

impl CompiledHighlightQuery {
    fn new(query: Query) -> Self {
        let capture_names = query
            .capture_names()
            .iter()
            .map(|&name| SharedString::from(name.to_string()))
            .collect();
        let allow_overlap_patterns = (0..query.pattern_count())
            .map(|pattern_index| {
                query
                    .property_settings(pattern_index)
                    .iter()
                    .any(|prop| prop.key.as_ref() == "highlight.allow-overlap")
            })
            .collect();
        Self {
            query,
            capture_names,
            allow_overlap_patterns,
        }
    }
}

/// Reusable scratch buffers and theme-independent last-viewport capture cache
/// for `styles()` and `match_styles()`.
#[derive(Default)]
struct StyleScratch {
    query_cursor: Option<QueryCursor>,
    /// Compact captures `(clipped_range, name_slot)` for `cached_key`.
    captures: Vec<(Range<usize>, u32)>,
    /// Distinct capture names referenced by `captures` (~10–30 entries).
    cached_names: Vec<SharedString>,
    /// `Some((generation, range))` when `captures`, `cached_names`, and sorted
    /// `endpoints` match that state.
    cached_key: Option<(u64, Range<usize>)>,
    /// Last emitted style count for `cached_key`, used to size the output `Vec`.
    cached_output_len: usize,
    /// Maps query-local capture index to `name_slot + 1` (`0` = unassigned).
    capture_to_slot: Vec<u32>,
    /// Resolved styles aligned with `cached_names` for the current `theme`.
    palette: Vec<HighlightStyle>,
    /// Reusable sweep-line endpoint buffer (kept sorted for `cached_key`).
    endpoints: Vec<(usize, usize)>,
}

impl StyleScratch {
    fn trim_excess(&mut self) {
        if self.captures.capacity() > MAX_SCRATCH_CAPTURES {
            self.captures.clear();
            self.captures.shrink_to(MAX_SCRATCH_CAPTURES);
            self.cached_names.clear();
            self.cached_key = None;
            self.cached_output_len = 0;
        }
        if self.endpoints.capacity() > MAX_SCRATCH_CAPTURES * 2 + 2 {
            self.endpoints.clear();
            self.endpoints.shrink_to(MAX_SCRATCH_CAPTURES * 2 + 2);
            self.cached_key = None;
            self.cached_output_len = 0;
        }
    }
}

/// A syntax highlighter that supports incremental parsing, multiline text,
/// and caching of highlight results.
#[allow(unused)]
pub struct SyntaxHighlighter {
    language: SharedString,
    query: Option<Query>,
    /// Pre-interned capture names for `query`, avoiding per-token string
    /// allocations in `match_styles` / `capture_names`.
    capture_names: Vec<SharedString>,
    /// The compiled injections query with precomputed pattern metadata.
    injections_query: Option<Arc<CompiledInjectionsQuery>>,

    locals_pattern_index: usize,
    highlights_pattern_index: usize,
    // highlight_indices: Vec<Option<Highlight>>,
    non_local_variable_patterns: Vec<bool>,
    local_scope_capture_index: Option<u32>,
    local_def_capture_index: Option<u32>,
    local_def_value_capture_index: Option<u32>,
    local_ref_capture_index: Option<u32>,

    /// The last parsed source text.
    text: Rope,
    parser: Parser,
    /// The last parsed tree.
    tree: Option<Tree>,

    /// Parsed injection trees, sorted by start byte.
    /// These are built once in update() and queried multiple times in match_styles().
    /// `styles` adds deferred layers here once it parses them.
    injection_layers: Mutex<Vec<InjectionLayer>>,
    /// Injection matches past the parse budget, sorted by start byte, parsed
    /// on demand by `styles`.
    deferred_injections: Mutex<Vec<DeferredInjection>>,
    /// Budget of one deferred layer, as for the layers parsed in `update`.
    deferred_injection_timeout: Option<Duration>,
    /// Raw combined injection matches per language for incremental patching.
    combined_entries: HashMap<SharedString, Vec<CombinedMatchEntry>>,
    /// Whether `injection_layers` + `deferred_injections` + `combined_entries`
    /// form a complete snapshot up to `pending_dirty_ranges`.
    injections_complete: bool,
    /// True when any combined layer hit `MAX_INJECTION_RANGES` / `MAX_INJECTION_BYTES`,
    /// disabling incremental combined patching.
    combined_truncated: bool,
    /// True when any existing layer came from an anchored-guard pattern.
    has_guarded_pattern_layer: bool,
    /// Upper bound on `byte_range.start - match_byte_range.start` across
    /// `deferred_injections`, so range queries stop in O(log N + K).
    max_deferred_match_lead: usize,
    /// Sorted, disjoint post-edit byte ranges not yet reconciled into
    /// `injection_layers` (accumulated across edits, timeouts, and `edit_tree`).
    pending_dirty_ranges: Vec<Range<usize>>,
    /// `LanguageRegistry::generation()` when the current injection state was built.
    registry_generation: u64,
    /// Monotonic counter bumped whenever `tree`, `text`, or `injection_layers`
    /// changes, invalidating the cached viewport captures in `scratch`.
    generation: AtomicU64,
    /// Reusable query cursor, sweep-line scratch buffers, and last-range cache.
    scratch: Mutex<StyleScratch>,
}

/// Lock `mutex`, ignoring poisoning: the data is a cache rebuilt by every parse.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// An injection match left unparsed because the parse budget ran out.
pub(crate) struct DeferredInjection {
    language_name: SharedString,
    highlight_query: Arc<CompiledHighlightQuery>,
    ranges: Vec<tree_sitter::Range>,
    byte_range: Range<usize>,
    /// Bounding byte range of the pattern-root host node that produced this match.
    match_byte_range: Range<usize>,
    /// Prefix maximum of `byte_range.end.max(match_byte_range.end)` across
    /// `deferred_injections[0..=i]` for O(log N) overlap queries.
    prefix_max_end: usize,
    /// The tree of the same layer from an earlier parse, edited to match the text.
    old_tree: Option<Tree>,
}

/// Injection layers computed from a host tree.
#[derive(Default)]
pub(crate) struct ComputedInjections {
    pub(crate) layers: Vec<InjectionLayer>,
    pub(crate) deferred: Vec<DeferredInjection>,
    /// Budget of one deferred layer.
    pub(crate) timeout: Option<Duration>,
    combined_entries: HashMap<SharedString, Vec<CombinedMatchEntry>>,
    combined_truncated: bool,
    has_guarded_pattern_layer: bool,
    max_deferred_match_lead: usize,
    registry_generation: u64,
    complete: bool,
}

/// A parsed injection layer.
/// Stores the parsed tree and the ranges it covers.
pub(crate) struct InjectionLayer {
    pub(crate) language_name: SharedString,
    highlight_query: Arc<CompiledHighlightQuery>,
    pub(crate) ranges: Vec<tree_sitter::Range>,
    pub(crate) byte_range: Range<usize>,
    /// Bounding byte range of the pattern-root host node that produced this layer.
    match_byte_range: Range<usize>,
    /// Prefix maximum of `byte_range.end` across `injection_layers[0..=i]` for
    /// O(log N) viewport overlap queries.
    prefix_max_end: usize,
    pub(crate) tree: Tree,
    /// Whether this layer parses the ranges of every match combined.
    pub(crate) combined: bool,
    /// True once any edit, column shift, or host-tree changed range has touched
    /// this layer since it was last parsed.
    dirty: bool,
}

/// Data needed to compute injection layers on a background thread.
pub(crate) struct InjectionParseData {
    pub(crate) query: Arc<CompiledInjectionsQuery>,
    /// Old injection layers, edited to match the text being parsed, whose
    /// trees are reused as the old trees of the new layers (or reused directly
    /// when untouched).
    pub(crate) old_layers: Vec<ReusableInjectionLayer>,
    registry_generation: u64,
}

pub(crate) struct ReusableInjectionLayer {
    pub(crate) language_name: SharedString,
    highlight_query: Arc<CompiledHighlightQuery>,
    pub(crate) ranges: Vec<tree_sitter::Range>,
    byte_range: Range<usize>,
    pub(crate) tree: Tree,
    pub(crate) combined: bool,
    dirty: bool,
}

impl From<InjectionLayer> for ReusableInjectionLayer {
    fn from(layer: InjectionLayer) -> Self {
        Self {
            language_name: layer.language_name,
            highlight_query: layer.highlight_query,
            ranges: layer.ranges,
            byte_range: layer.byte_range,
            tree: layer.tree,
            combined: layer.combined,
            dirty: layer.dirty,
        }
    }
}

struct TextProvider<'a> {
    rope: &'a Rope,
    chunk_start: usize,
    chunk_bytes: &'a [u8],
}

impl<'a> TextProvider<'a> {
    fn new(rope: &'a Rope) -> Self {
        Self {
            rope,
            chunk_start: 0,
            chunk_bytes: &[],
        }
    }
}

enum ByteChunks<'a> {
    Single(Option<&'a [u8]>),
    Multi {
        cursor: ChunkCursor<'a>,
        node_start: usize,
        node_end: usize,
        at_first: bool,
    },
}

impl<'a> tree_sitter::TextProvider<&'a [u8]> for TextProvider<'a> {
    type I = ByteChunks<'a>;

    fn text(&mut self, node: tree_sitter::Node) -> Self::I {
        let range = node.byte_range();
        if range.start >= range.end || range.start >= self.rope.len() {
            return ByteChunks::Single(None);
        }

        let chunk_end = self.chunk_start + self.chunk_bytes.len();
        if range.start >= self.chunk_start && range.end <= chunk_end {
            return ByteChunks::Single(Some(
                &self.chunk_bytes[range.start - self.chunk_start..range.end - self.chunk_start],
            ));
        }

        let (chunk, chunk_start) = self.rope.chunk(range.start);
        let chunk_bytes = chunk.as_bytes();
        self.chunk_start = chunk_start;
        self.chunk_bytes = chunk_bytes;

        if range.end <= chunk_start + chunk_bytes.len() {
            return ByteChunks::Single(Some(
                &chunk_bytes[range.start - chunk_start..range.end - chunk_start],
            ));
        }

        let cursor = self.rope.chunk_cursor_at(range.start);
        ByteChunks::Multi {
            cursor,
            node_start: range.start,
            node_end: range.end,
            at_first: true,
        }
    }
}

impl<'a> Iterator for ByteChunks<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            ByteChunks::Single(slice) => slice.take(),
            ByteChunks::Multi {
                cursor,
                node_start,
                node_end,
                at_first,
            } => {
                if !*at_first && !cursor.next() {
                    return None;
                }
                *at_first = false;

                let chunk_byte_start = cursor.byte_offset();
                if chunk_byte_start >= *node_end {
                    return None;
                }

                let chunk = cursor.chunk().as_bytes();

                // Slice the chunk to only include bytes within the node's range.
                let start_in_chunk = node_start.saturating_sub(chunk_byte_start);
                let end_in_chunk = (*node_end - chunk_byte_start).min(chunk.len());

                if start_in_chunk >= end_in_chunk {
                    return None;
                }

                Some(&chunk[start_in_chunk..end_in_chunk])
            }
        }
    }
}

/// Fast UTF-8 char-boundary clipper over a `Rope`.
///
/// Pure-ASCII ropes skip chunk lookup entirely; multi-byte ropes reuse the
/// current chunk so monotonic token offsets avoid repeated B-tree descents.
struct FastCharBoundary<'a> {
    text: &'a Rope,
    text_len: usize,
    is_ascii: bool,
    chunk_start: usize,
    chunk_bytes: &'a [u8],
}

impl<'a> FastCharBoundary<'a> {
    fn new(text: &'a Rope) -> Self {
        let text_len = text.len();
        let is_ascii = text_len == text.len_chars();
        Self {
            text,
            text_len,
            is_ascii,
            chunk_start: 0,
            chunk_bytes: &[],
        }
    }

    #[inline]
    fn clip(&mut self, offset: usize, bias: Bias) -> usize {
        if offset >= self.text_len {
            return self.text_len;
        }
        if self.is_ascii {
            return offset;
        }
        if offset < self.chunk_start || offset >= self.chunk_start + self.chunk_bytes.len() {
            let (chunk, chunk_start) = self.text.chunk(offset);
            self.chunk_start = chunk_start;
            self.chunk_bytes = chunk.as_bytes();
        }
        // UTF-8 leading bytes (0xxxxxxx or 11xxxxxx) are char boundaries;
        // continuation bytes have top two bits 10xxxxxx.
        if (self.chunk_bytes[offset - self.chunk_start] & 0xC0) != 0x80 {
            return offset;
        }
        self.text.clip_offset(offset, bias)
    }
}

#[inline]
fn clip_highlight_range(
    boundary: &mut FastCharBoundary<'_>,
    node_range: Range<usize>,
    visible_range: &Range<usize>,
) -> Option<Range<usize>> {
    let start = node_range.start.max(visible_range.start);
    let end = node_range.end.min(visible_range.end).max(start);
    // The tree can be stale while a background reparse is pending (sync-parse
    // timeout, or the large-text `edit_tree` path), so node offsets may fall
    // inside multi-byte characters of the current text. Snap to char
    // boundaries — text shaping panics on a mid-char style boundary.
    let start = boundary.clip(start, Bias::Left);
    let end = boundary.clip(end, Bias::Right);
    (start < end).then_some(start..end)
}

#[inline]
fn resolve_capture_slot(
    slot: &mut u32,
    highlight_name: &SharedString,
    cached_names: &mut Vec<SharedString>,
    palette: &mut Vec<HighlightStyle>,
    theme: &dyn gpui_base::input::HighlightStyleResolver,
) -> u32 {
    if *slot == 0 {
        let style = theme.style(highlight_name.as_ref()).unwrap_or_default();
        cached_names.push(highlight_name.clone());
        palette.push(style);
        *slot = palette.len() as u32;
    }
    *slot - 1
}

/// Answer a tree-sitter read request at byte `offset`.
///
/// Tree-sitter reads bytes, not chars: a stale tree or stale included ranges
/// can ask for an offset inside a multi-byte character. Slicing `&str` there
/// panics, and a panic inside tree-sitter's `extern "C"` read callback aborts
/// the process, so the chunk is sliced as bytes.
pub(crate) fn parse_input_bytes(text: &Rope, offset: usize) -> &[u8] {
    if offset >= text.len() {
        return &[];
    }

    let (chunk, chunk_byte_ix) = text.chunk(offset);
    &chunk.as_bytes()[offset - chunk_byte_ix..]
}

fn injection_range_len(range: &tree_sitter::Range) -> usize {
    range.end_byte.saturating_sub(range.start_byte)
}

fn injection_ranges_byte_count(ranges: &[tree_sitter::Range]) -> usize {
    ranges.iter().map(injection_range_len).sum()
}

fn bounding_byte_range(ranges: &[tree_sitter::Range]) -> Option<Range<usize>> {
    let start = ranges.iter().map(|r| r.start_byte).min()?;
    let end = ranges.iter().map(|r| r.end_byte).max()?;
    Some(start..end)
}

fn injection_ranges_within_limits(ranges: &[tree_sitter::Range]) -> bool {
    ranges.len() <= MAX_INJECTION_RANGES
        && injection_ranges_byte_count(ranges) <= MAX_INJECTION_BYTES
}

/// Compact hash key for a layer's byte ranges, avoiding heap allocation for
/// the common single-range injection layer.
#[derive(Hash, PartialEq, Eq)]
enum LayerRangesKey {
    Single(usize, usize),
    Multi(Vec<(usize, usize)>),
}

impl LayerRangesKey {
    fn from_ranges(ranges: &[tree_sitter::Range]) -> Self {
        match ranges {
            [only] => Self::Single(only.start_byte, only.end_byte),
            many => Self::Multi(many.iter().map(|r| (r.start_byte, r.end_byte)).collect()),
        }
    }
}

/// Shift a byte range through `edit`, matching `tree_sitter::InputEdit::edit_range`.
fn edit_byte_range(range: &mut Range<usize>, edit: &InputEdit) {
    if range.end >= edit.old_end_byte {
        range.end = edit.new_end_byte + (range.end - edit.old_end_byte);
    } else if range.end > edit.start_byte {
        range.end = edit.start_byte;
    }

    if range.start >= edit.old_end_byte {
        range.start = edit.new_end_byte + (range.start - edit.old_end_byte);
    } else if range.start > edit.start_byte {
        range.start = edit.start_byte;
    }
}

/// Sort `ranges` and merge overlapping or touching intervals in place so the
/// result is strictly disjoint (`r[i].end < r[i + 1].start`).
fn merge_ranges(ranges: &mut Vec<Range<usize>>) {
    if ranges.len() <= 1 {
        return;
    }
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    let mut write = 0usize;
    for read in 1..ranges.len() {
        let next = ranges[read].clone();
        if next.start <= ranges[write].end {
            ranges[write].end = ranges[write].end.max(next.end);
        } else {
            write += 1;
            ranges[write] = next;
        }
    }
    ranges.truncate(write + 1);
}

/// Collect and merge the host-tree byte ranges that structurally changed
/// between an edited `old_tree` and a freshly parsed `new_tree`.
pub(crate) fn collect_changed_ranges(old_tree: &Tree, new_tree: &Tree) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = old_tree
        .changed_ranges(new_tree)
        .map(|r| r.start_byte..r.end_byte)
        .collect();
    merge_ranges(&mut ranges);
    ranges
}

/// Returns whether `range` overlaps or touches any interval in sorted,
/// disjoint `dirty_ranges` (using closed endpoints so edits right at a layer
/// boundary conservatively mark it dirty).
fn intersects_dirty_ranges(range: &Range<usize>, dirty_ranges: &[Range<usize>]) -> bool {
    if dirty_ranges.is_empty() {
        return false;
    }
    let ix = dirty_ranges.partition_point(|dirty| dirty.end < range.start);
    dirty_ranges
        .get(ix)
        .is_some_and(|dirty| dirty.start <= range.end)
}

#[inline]
fn ranges_touch(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start <= b.end && b.start <= a.end
}

#[inline]
fn ranges_overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

/// Apply `edit` to a layer's included ranges, bounding `byte_range`, and
/// `match_byte_range`. Returns `true` if the edit touched the layer (including
/// boundaries or match wrapper) or shifted any range's column.
fn edit_layer_ranges(
    ranges: &mut [tree_sitter::Range],
    byte_range: &mut Range<usize>,
    match_byte_range: &mut Range<usize>,
    edit: &InputEdit,
) -> bool {
    let edit_old = edit.start_byte..edit.old_end_byte;
    let touched = ranges_touch(byte_range, &edit_old) || ranges_touch(match_byte_range, &edit_old);
    let mut column_shifted = false;
    for range in ranges.iter_mut() {
        let old_start_col = range.start_point.column;
        let old_end_col = range.end_point.column;
        edit.edit_range(range);
        if range.start_point.column != old_start_col || range.end_point.column != old_end_col {
            column_shifted = true;
        }
    }
    if let Some(new_byte_range) = bounding_byte_range(ranges) {
        *byte_range = new_byte_range;
    }
    edit_byte_range(match_byte_range, edit);
    touched || column_shifted
}

fn recompute_layer_prefix_max(layers: &mut [InjectionLayer], start_ix: usize) {
    if start_ix >= layers.len() {
        return;
    }
    let mut max_end = if start_ix > 0 {
        layers[start_ix - 1].prefix_max_end
    } else {
        0
    };
    for layer in &mut layers[start_ix..] {
        max_end = max_end.max(layer.byte_range.end);
        layer.prefix_max_end = max_end;
    }
}

fn recompute_deferred_prefix_max(deferred: &mut [DeferredInjection], start_ix: usize) {
    if start_ix >= deferred.len() {
        return;
    }
    let mut max_end = if start_ix > 0 {
        deferred[start_ix - 1].prefix_max_end
    } else {
        0
    };
    for entry in &mut deferred[start_ix..] {
        max_end = max_end.max(entry.byte_range.end.max(entry.match_byte_range.end));
        entry.prefix_max_end = max_end;
    }
}

fn sort_injection_ranges(ranges: &mut [tree_sitter::Range]) {
    ranges.sort_unstable_by(|a, b| {
        a.start_byte
            .cmp(&b.start_byte)
            .then_with(|| a.end_byte.cmp(&b.end_byte))
    });
}

/// Remove elements at strictly increasing `indices` from `vec` in place,
/// touching only `indices[0]..vec.len()` while preserving relative order.
fn remove_sorted_indices<T>(vec: &mut Vec<T>, indices: &[usize]) {
    let Some(&first_rm) = indices.first() else {
        return;
    };
    let mut rm_iter = indices.iter().copied().peekable();
    let mut write = first_rm;
    for read in first_rm..vec.len() {
        if rm_iter.next_if_eq(&read).is_some() {
            continue;
        }
        if write != read {
            vec.swap(write, read);
        }
        write += 1;
    }
    vec.truncate(write);
}

fn compute_match_byte_range(
    query_match: &tree_sitter::QueryMatch<'_, '_>,
    root_kind: Option<u16>,
    fallback: &Range<usize>,
) -> Range<usize> {
    let captures = query_match.captures();
    let Some(first) = captures.first() else {
        return fallback.clone();
    };
    let mut min_start = first.node.start_byte();
    let mut max_end = first.node.end_byte();
    for cap in &captures[1..] {
        min_start = min_start.min(cap.node.start_byte());
        max_end = max_end.max(cap.node.end_byte());
    }
    if let Some(root_kind) = root_kind {
        let mut node = Some(first.node);
        while let Some(curr) = node {
            if curr.kind_id() == root_kind
                && curr.start_byte() <= min_start
                && curr.end_byte() >= max_end
            {
                return curr.byte_range();
            }
            node = curr.parent();
        }
    }
    min_start..max_end
}

fn get_or_init_parser<'a>(
    language_name: &SharedString,
    parsers: &'a mut HashMap<SharedString, Option<Parser>>,
) -> Option<&'a mut Parser> {
    if !parsers.contains_key(language_name) {
        let created = LanguageRegistry::singleton()
            .parser(language_name)
            .ok()
            .and_then(|(mut parser, grammar)| parser.set_language(&grammar).ok().map(|()| parser));
        parsers.insert(language_name.clone(), created);
    }
    parsers.get_mut(language_name).and_then(Option::as_mut)
}

enum LayerParseOutcome {
    Parsed(InjectionLayer),
    TimedOut,
    Failed,
}

struct OldLayerView<'a> {
    language_name: &'a SharedString,
    highlight_query: &'a Arc<CompiledHighlightQuery>,
    ranges: &'a [tree_sitter::Range],
    tree: &'a Tree,
    combined: bool,
    dirty: bool,
    reusable_index: Option<usize>,
}

enum PlannedLayer {
    Reused {
        old_index: usize,
        match_byte_range: Range<usize>,
    },
    Parsed(InjectionLayer),
}

struct ComputedInjectionPlan {
    layers: Vec<PlannedLayer>,
    deferred: Vec<DeferredInjection>,
    combined_entries: HashMap<SharedString, Vec<CombinedMatchEntry>>,
    combined_truncated: bool,
    has_guarded_pattern_layer: bool,
    max_deferred_match_lead: usize,
    registry_generation: u64,
}

struct DeferredParseOutcome {
    #[cfg(test)]
    parsed: usize,
    has_more_in_range: bool,
}

/// Read a captured injection language without ever allocating an unbounded
/// amount of source text. Language identifiers in fenced code blocks are tiny;
/// longer captures cannot name a registered language and are ignored.
///
/// The range comes from a tree that can be stale relative to `text`; one that
/// no longer lands on char boundaries cannot name a language either.
fn captured_injection_language(text: &Rope, range: Range<usize>) -> Option<SharedString> {
    if range.end > text.len()
        || range.start >= range.end
        || range.end.saturating_sub(range.start) > MAX_INJECTION_LANGUAGE_BYTES
        || !text.is_char_boundary(range.start)
        || !text.is_char_boundary(range.end)
    {
        return None;
    }

    let language = text.slice(range).to_string();
    let language = language.trim();
    (!language.is_empty()).then(|| SharedString::from(language.to_string()))
}

/// Combined markdown inline injections are parsed as one tree with
/// `set_included_ranges`. If we include only the inline nodes that contain
/// trigger bytes, the parser sees those ranges as adjacent and can merge a
/// closing backtick from one list item with an opening backtick from the next.
/// Re-inserting the separator bytes between retained inline ranges preserves
/// the original boundaries.
///
/// The separator bytes count against the same `MAX_INJECTION_RANGES` /
/// `MAX_INJECTION_BYTES` budget as the content ranges, so on a very large
/// document the tail ranges may be dropped here even though `push_limited`
/// already admitted them.
fn normalize_combined_injection_ranges(
    language_name: &SharedString,
    ranges: Vec<tree_sitter::Range>,
) -> Vec<tree_sitter::Range> {
    if language_name.as_ref() != "markdown_inline" || ranges.len() <= 1 {
        return ranges;
    }

    let mut normalized = Vec::with_capacity(ranges.len().min(MAX_INJECTION_RANGES));
    let mut byte_count = 0usize;
    let mut previous_range: Option<tree_sitter::Range> = None;

    for range in ranges {
        let mut pending_ranges = Vec::with_capacity(2);
        if let Some(previous) = previous_range {
            if previous.end_byte < range.start_byte {
                pending_ranges.push(tree_sitter::Range {
                    start_byte: previous.end_byte,
                    end_byte: range.start_byte,
                    start_point: previous.end_point,
                    end_point: range.start_point,
                });
            }
        }
        pending_ranges.push(range);

        let pending_len = pending_ranges
            .iter()
            .map(injection_range_len)
            .sum::<usize>();
        if normalized.len().saturating_add(pending_ranges.len()) > MAX_INJECTION_RANGES
            || byte_count.saturating_add(pending_len) > MAX_INJECTION_BYTES
        {
            break;
        }

        byte_count += pending_len;
        normalized.extend(pending_ranges);
        previous_range = Some(range);
    }

    normalized
}

fn should_include_injection_range(
    language_name: &SharedString,
    range: &tree_sitter::Range,
    text: &Rope,
) -> bool {
    if language_name.as_ref() != "markdown_inline" {
        return true;
    }

    markdown_inline_range_has_trigger(text, range.start_byte..range.end_byte)
}

/// Returns whether an inline range contains any byte that could start a
/// Markdown inline construct, so plain prose ranges skip the injected parse.
///
/// The byte set must stay a superset of the trigger characters for every node
/// captured by `languages/markdown_inline/highlights.scm` (emphasis, code
/// spans, links, images, autolinks). If that query gains a construct with a new
/// trigger character (e.g. GFM bare autolinks), add it here or the construct
/// will silently lose highlighting.
///
/// The range comes from a tree that can be stale relative to `text`, so it is
/// clipped to the text's char boundaries before slicing.
fn markdown_inline_range_has_trigger(text: &Rope, range: Range<usize>) -> bool {
    let start = text.clip_offset(range.start, Bias::Left);
    let end = text.clip_offset(range.end, Bias::Right).max(start);
    text.slice(start..end).bytes().any(|byte| {
        matches!(
            byte,
            b'*' | b'_' | b'`' | b'[' | b']' | b'(' | b')' | b'<' | b'>' | b'!' | b'~' | b'$'
        )
    })
}

#[derive(Debug, Default, Clone)]
struct HighlightSummary {
    count: usize,
    start: usize,
    end: usize,
    min_start: usize,
    max_end: usize,
}

/// The highlight item, the range is offset of the token in the tree.
#[derive(Debug, Default, Clone)]
struct HighlightItem {
    /// The byte range of the highlight in the text.
    range: Range<usize>,
    /// The highlight name, like `function`, `string`, `comment`, etc.
    name: SharedString,
}

impl HighlightItem {
    pub fn new(range: Range<usize>, name: impl Into<SharedString>) -> Self {
        Self {
            range,
            name: name.into(),
        }
    }
}

impl sum_tree::Item for HighlightItem {
    type Summary = HighlightSummary;
    fn summary(&self, _cx: &()) -> Self::Summary {
        HighlightSummary {
            count: 1,
            start: self.range.start,
            end: self.range.end,
            min_start: self.range.start,
            max_end: self.range.end,
        }
    }
}

impl sum_tree::Summary for HighlightSummary {
    type Context<'a> = &'a ();
    fn zero(_: Self::Context<'_>) -> Self {
        HighlightSummary {
            count: 0,
            start: usize::MIN,
            end: usize::MAX,
            min_start: usize::MAX,
            max_end: usize::MIN,
        }
    }

    fn add_summary(&mut self, other: &Self, _: Self::Context<'_>) {
        self.min_start = self.min_start.min(other.min_start);
        self.max_end = self.max_end.max(other.max_end);
        self.start = other.start;
        self.end = other.end;
        self.count += other.count;
    }
}

impl<'a> sum_tree::Dimension<'a, HighlightSummary> for usize {
    fn zero(_: &()) -> Self {
        0
    }

    fn add_summary(&mut self, _: &'a HighlightSummary, _: &()) {}
}

impl<'a> sum_tree::Dimension<'a, HighlightSummary> for Range<usize> {
    fn zero(_: &()) -> Self {
        Default::default()
    }

    fn add_summary(&mut self, summary: &'a HighlightSummary, _: &()) {
        self.start = summary.start;
        self.end = summary.end;
    }
}

impl SyntaxHighlighter {
    /// Create a new SyntaxHighlighter for the given language.
    pub fn new(lang: &str) -> Self {
        match Self::build_for_language(&lang) {
            Ok(result) => result,
            Err(err) => {
                tracing::warn!(
                    "SyntaxHighlighter init failed, fallback to use `text`, {}",
                    err
                );
                Self::build_for_language("text").unwrap()
            }
        }
    }

    /// Build an inert highlighter that never parses and creates no styles,
    /// for languages without a grammar.
    fn build_inert(language: SharedString) -> Self {
        Self {
            language,
            query: None,
            capture_names: Vec::new(),
            injections_query: None,
            locals_pattern_index: 0,
            highlights_pattern_index: 0,
            non_local_variable_patterns: Vec::new(),
            local_scope_capture_index: None,
            local_def_capture_index: None,
            local_def_value_capture_index: None,
            local_ref_capture_index: None,
            text: Rope::new(),
            parser: Parser::new(),
            tree: None,
            injection_layers: Mutex::default(),
            deferred_injections: Mutex::default(),
            deferred_injection_timeout: None,
            combined_entries: HashMap::new(),
            injections_complete: false,
            combined_truncated: false,
            has_guarded_pattern_layer: false,
            max_deferred_match_lead: 0,
            pending_dirty_ranges: Vec::new(),
            registry_generation: LanguageRegistry::singleton().generation(),
            generation: AtomicU64::new(0),
            scratch: Mutex::default(),
        }
    }

    /// Build the highlighter for the given language.
    ///
    /// https://github.com/tree-sitter/tree-sitter/blob/v0.26.8/crates/highlight/src/highlight.rs#L339
    fn build_for_language(lang: &str) -> Result<Self> {
        let Some(config) = LanguageRegistry::singleton().language(&lang) else {
            return Err(anyhow!(
                "language {:?} is not registered in `LanguageRegistry`",
                lang
            ));
        };

        // Languages without a parser (neither a statically linked grammar nor a
        // registered parser factory) default to a highlighter that never parses
        // and creates no styles.
        if !LanguageRegistry::singleton().has_parser(lang) {
            return Ok(Self::build_inert(config.name));
        }

        let (mut parser, grammar) = LanguageRegistry::singleton().parser(lang)?;
        parser
            .set_language(&grammar)
            .context("parse set_language")?;

        // Concatenate the query strings, keeping track of the start offset of each section.
        let mut query_source = String::new();
        query_source.push_str(&config.injections);
        let locals_query_offset = query_source.len();
        query_source.push_str(&config.locals);
        let highlights_query_offset = query_source.len();
        query_source.push_str(&config.highlights);

        // Construct a single query by concatenating the three query strings, but record the
        // range of pattern indices that belong to each individual string.
        let mut query = Query::new(&grammar, &query_source).context("new query")?;

        let mut locals_pattern_index = 0;
        let mut highlights_pattern_index = 0;
        for i in 0..(query.pattern_count()) {
            let pattern_offset = query.start_byte_for_pattern(i);
            if pattern_offset < highlights_query_offset {
                if pattern_offset < highlights_query_offset {
                    highlights_pattern_index += 1;
                }
                if pattern_offset < locals_query_offset {
                    locals_pattern_index += 1;
                }
            }
        }

        let injections_query =
            CompiledInjectionsQuery::new(&grammar, &config.injections).map(Arc::new);

        // Injection layers are computed separately during parsing, so do not
        // emit injection captures from the main highlight query.
        for pattern_index in 0..locals_pattern_index {
            query.disable_pattern(pattern_index);
        }

        // Find all of the highlighting patterns that are disabled for nodes that
        // have been identified as local variables.
        let non_local_variable_patterns = (0..query.pattern_count())
            .map(|i| {
                query
                    .property_predicates(i)
                    .iter()
                    .any(|(prop, positive)| !*positive && prop.key.as_ref() == "local")
            })
            .collect();

        // Store the numeric ids for all of the special captures.
        let mut local_def_capture_index = None;
        let mut local_def_value_capture_index = None;
        let mut local_ref_capture_index = None;
        let mut local_scope_capture_index = None;
        for (i, name) in query.capture_names().iter().enumerate() {
            let i = Some(i as u32);
            match *name {
                "local.definition" => local_def_capture_index = i,
                "local.definition-value" => local_def_value_capture_index = i,
                "local.reference" => local_ref_capture_index = i,
                "local.scope" => local_scope_capture_index = i,
                _ => {}
            }
        }

        // let highlight_indices = vec![None; query.capture_names().len()];
        let capture_names = query
            .capture_names()
            .iter()
            .map(|&name| SharedString::from(name.to_string()))
            .collect();

        Ok(Self {
            language: config.name.clone(),
            query: Some(query),
            capture_names,
            injections_query,

            locals_pattern_index,
            highlights_pattern_index,
            non_local_variable_patterns,
            local_scope_capture_index,
            local_def_capture_index,
            local_def_value_capture_index,
            local_ref_capture_index,
            text: Rope::new(),
            parser,
            tree: None,
            injection_layers: Mutex::default(),
            deferred_injections: Mutex::default(),
            deferred_injection_timeout: None,
            combined_entries: HashMap::new(),
            injections_complete: false,
            combined_truncated: false,
            has_guarded_pattern_layer: false,
            max_deferred_match_lead: 0,
            pending_dirty_ranges: Vec::new(),
            registry_generation: LanguageRegistry::singleton().generation(),
            generation: AtomicU64::new(0),
            scratch: Mutex::default(),
        })
    }

    fn invalidate_cache(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.scratch
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .cached_key = None;
    }

    pub fn is_empty(&self) -> bool {
        self.text.len() == 0
    }

    /// Get the parsed tree (if available)
    pub fn tree(&self) -> Option<&Tree> {
        self.tree.as_ref()
    }

    /// Apply only the structural `edit` to the existing tree and update the stored text,
    /// without re-parsing.
    pub fn edit_tree(&mut self, edit: Option<InputEdit>, text: &Rope) {
        if let (Some(edit), Some(tree)) = (edit, self.tree.as_mut()) {
            tree.edit(&edit);
        }
        self.edit_injection_layers(edit.as_ref());
        self.text = text.clone();
        self.invalidate_cache();
    }

    /// Keep the injection layers in step with `edit`, the way `Tree::edit`
    /// keeps a tree, so the next injection pass reuses their trees instead of
    /// parsing every layer after the edit from scratch. Without an edit the
    /// layers no longer describe the text and are dropped.
    fn edit_injection_layers(&mut self, edit: Option<&InputEdit>) {
        let Some(edit) = edit else {
            self.injection_layers
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.deferred_injections
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.combined_entries.clear();
            self.pending_dirty_ranges.clear();
            self.injections_complete = false;
            self.combined_truncated = false;
            self.has_guarded_pattern_layer = false;
            self.max_deferred_match_lead = 0;
            return;
        };

        for range in &mut self.pending_dirty_ranges {
            edit_byte_range(range, edit);
        }
        self.pending_dirty_ranges
            .push(edit.start_byte..edit.new_end_byte);
        merge_ranges(&mut self.pending_dirty_ranges);

        let layers = self
            .injection_layers
            .get_mut()
            .unwrap_or_else(|e| e.into_inner());
        let mut first_edited = layers.len();
        for (ix, layer) in layers.iter_mut().enumerate() {
            if layer.byte_range.end < edit.start_byte
                && layer.match_byte_range.end < edit.start_byte
            {
                continue;
            }
            first_edited = first_edited.min(ix);
            if layer.byte_range.end >= edit.start_byte {
                layer.tree.edit(edit);
            }
            if edit_layer_ranges(
                &mut layer.ranges,
                &mut layer.byte_range,
                &mut layer.match_byte_range,
                edit,
            ) {
                layer.dirty = true;
            }
        }
        recompute_layer_prefix_max(layers, first_edited);

        let deferred = self
            .deferred_injections
            .get_mut()
            .unwrap_or_else(|e| e.into_inner());
        let first_affected =
            deferred.partition_point(|entry| entry.prefix_max_end < edit.start_byte);
        for entry in &mut deferred[first_affected..] {
            if entry.byte_range.end < edit.start_byte
                && entry.match_byte_range.end < edit.start_byte
            {
                continue;
            }
            if entry.byte_range.end >= edit.start_byte
                && let Some(tree) = &mut entry.old_tree
            {
                tree.edit(edit);
            }
            edit_layer_ranges(
                &mut entry.ranges,
                &mut entry.byte_range,
                &mut entry.match_byte_range,
                edit,
            );
            let lead = entry
                .byte_range
                .start
                .saturating_sub(entry.match_byte_range.start);
            self.max_deferred_match_lead = self.max_deferred_match_lead.max(lead);
        }
        recompute_deferred_prefix_max(deferred, first_affected);

        for entries in self.combined_entries.values_mut() {
            for entry in entries.iter_mut() {
                if entry.match_byte_range.end < edit.start_byte
                    && entry
                        .ranges
                        .last()
                        .is_none_or(|range| range.end_byte < edit.start_byte)
                {
                    continue;
                }
                edit_byte_range(&mut entry.match_byte_range, edit);
                for range in &mut entry.ranges {
                    edit.edit_range(range);
                }
            }
        }
    }

    /// Mark any injection layer intersecting `dirty_ranges` as dirty so it will
    /// be re-parsed even if the current pass times out and hands off to the
    /// background thread.
    fn mark_dirty_injection_layers(&mut self, dirty_ranges: &[Range<usize>]) {
        if dirty_ranges.is_empty() {
            return;
        }
        let layers = self
            .injection_layers
            .get_mut()
            .unwrap_or_else(|e| e.into_inner());
        for layer in layers.iter_mut() {
            if !layer.dirty
                && (intersects_dirty_ranges(&layer.byte_range, dirty_ranges)
                    || intersects_dirty_ranges(&layer.match_byte_range, dirty_ranges))
            {
                layer.dirty = true;
            }
        }
    }

    /// Every layer and deferred entry with a tree, to reuse in the next parse.
    fn reusable_injection_layers(&self) -> Vec<ReusableInjectionLayer> {
        let layers = lock(&self.injection_layers);
        let deferred = lock(&self.deferred_injections);
        layers
            .iter()
            .map(|layer| ReusableInjectionLayer {
                language_name: layer.language_name.clone(),
                highlight_query: layer.highlight_query.clone(),
                ranges: layer.ranges.clone(),
                byte_range: layer.byte_range.clone(),
                tree: layer.tree.clone(),
                combined: layer.combined,
                dirty: layer.dirty,
            })
            .chain(deferred.iter().filter_map(|entry| {
                Some(ReusableInjectionLayer {
                    language_name: entry.language_name.clone(),
                    highlight_query: entry.highlight_query.clone(),
                    ranges: entry.ranges.clone(),
                    byte_range: entry.byte_range.clone(),
                    tree: entry.old_tree.clone()?,
                    combined: false,
                    dirty: true,
                })
            }))
            .collect()
    }

    /// Returns the language name for this highlighter.
    pub fn language(&self) -> &SharedString {
        &self.language
    }

    /// Returns a reference to the current text.
    pub fn text(&self) -> &Rope {
        &self.text
    }

    /// Highlight the given text, returning a map from byte ranges to highlight captures.
    ///
    /// Uses incremental parsing by `edit` to efficiently update the highlighter's state.
    /// When `timeout` is `Some`, aborts if parsing exceeds the given duration
    /// and returns `false`. On timeout the old tree is preserved so highlighting
    /// still works with stale data, but `self.text` is updated so that the
    /// caller can send the current text to a background parse. The injections
    /// query gets the same budget: past it the new tree is kept, the edited
    /// injection layers stay in place and `false` asks for the background parse.
    /// When `timeout` is `None`, parsing runs to completion and always returns `true`;
    /// this includes the injection layers, which otherwise each get a fixed budget.
    pub fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        timeout: Option<Duration>,
    ) -> bool {
        self.update_edits(edit.as_slice(), text, timeout)
    }

    /// Like [`Self::update`] for several edits, in the order they were applied
    /// to reach `text`: the tree takes every edit, then reparses once. No
    /// edits means the change is unknown, as `None` does for `update`.
    pub(crate) fn update_edits(
        &mut self,
        edits: &[InputEdit],
        text: &Rope,
        timeout: Option<Duration>,
    ) -> bool {
        if self.text.eq(text) {
            return true;
        }
        self.invalidate_cache();

        // If there's no grammar for the language, just update the text.
        if self.parser.language().is_none() {
            self.text = text.clone();
            return true;
        }

        let edits_were_empty = edits.is_empty();
        let full_edit;
        let edits = if edits_were_empty {
            self.edit_injection_layers(None);
            full_edit = [InputEdit {
                start_byte: 0,
                old_end_byte: 0,
                new_end_byte: text.len(),
                start_position: Point::new(0, 0),
                old_end_position: Point::new(0, 0),
                new_end_position: Point::new(0, 0),
            }];
            &full_edit[..]
        } else {
            for edit in edits {
                self.edit_injection_layers(Some(edit));
            }
            edits
        };

        let had_tree = self.tree.is_some();
        let mut old_tree = self
            .tree
            .take()
            .unwrap_or_else(|| self.parser.parse("", None).unwrap());
        for edit in edits {
            old_tree.edit(edit);
        }

        let mut timed_out = false;
        let start = Instant::now();
        let mut progress = |_: &tree_sitter::ParseState| -> ControlFlow<()> {
            let Some(budget) = timeout else {
                return ControlFlow::Continue(());
            };

            if start.elapsed() > budget {
                timed_out = true;
                return ControlFlow::Break(()); // Cancel execution
            }

            ControlFlow::Continue(())
        };

        let options = ParseOptions::new().progress_callback(&mut progress);
        let new_tree = self.parser.parse_with_options(
            &mut move |offset, _| parse_input_bytes(text, offset),
            Some(&old_tree),
            Some(options),
        );

        if timed_out || new_tree.is_none() {
            // Reset the parser so the next edit does not attempt to resume this
            // cancelled parse on different text.
            self.parser.reset();
            // Restore the old tree so highlighting continues with stale data.
            self.tree = Some(old_tree);
            self.text = text.clone();
            return false;
        }

        let new_tree = new_tree.unwrap();
        let host_changed_ranges =
            if had_tree && !edits_were_empty && self.injections_query.is_some() {
                let changed = collect_changed_ranges(&old_tree, &new_tree);
                self.mark_dirty_injection_layers(&changed);
                if !changed.is_empty() {
                    self.pending_dirty_ranges.extend(changed.iter().cloned());
                    merge_ranges(&mut self.pending_dirty_ranges);
                }
                changed
            } else {
                Vec::new()
            };

        self.tree = Some(new_tree.clone());
        self.text = text.clone();
        // A bounded parse keeps the fixed per-layer budget; an unbounded one
        // lets every layer run to completion like the host grammar.
        let injection_timeout = timeout.map(|_| INJECTION_PARSE_TIMEOUT);
        let remaining_budget = timeout.map(|budget| budget.saturating_sub(start.elapsed()));
        self.update_injection_layers(
            &new_tree,
            &host_changed_ranges,
            injection_timeout,
            remaining_budget,
        )
    }

    /// Returns the data needed to compute injection layers on a background thread.
    /// Returns `None` if this language has no injections.
    pub(crate) fn injection_parse_data(&self) -> Option<InjectionParseData> {
        let query = self.injections_query.clone()?;
        Some(InjectionParseData {
            query,
            old_layers: self.reusable_injection_layers(),
            registry_generation: self.registry_generation,
        })
    }

    /// Compute injection layers from a freshly-parsed main tree.
    /// This is pure computation with no side effects and is safe to run on a
    /// background thread.
    ///
    /// `timeout` bounds the parse of each layer; a layer past it is dropped.
    /// `None` parses every layer to completion.
    ///
    /// `query_budget` bounds the total wall time of the injections pass
    /// (querying and layer parsing combined). Past it this returns `None`.
    /// `None` runs the pass to completion.
    ///
    /// Non-combined matches past [`MAX_NON_COMBINED_INJECTION_PARSES`] are
    /// returned unparsed, for [`Self::styles`] to parse when it reaches them.
    #[cfg(test)]
    pub(crate) fn compute_injection_layers(
        data: InjectionParseData,
        tree: &Tree,
        text: &Rope,
        timeout: Option<Duration>,
        query_budget: Option<Duration>,
    ) -> Option<ComputedInjections> {
        Self::compute_injection_layers_with_changed_ranges(
            data,
            tree,
            text,
            &[],
            timeout,
            query_budget,
        )
    }

    /// Like [`Self::compute_injection_layers`], additionally invalidating any
    /// old injection layer intersecting `host_changed_ranges` (from
    /// `old_tree.changed_ranges(tree)`).
    pub(crate) fn compute_injection_layers_with_changed_ranges(
        data: InjectionParseData,
        tree: &Tree,
        text: &Rope,
        host_changed_ranges: &[Range<usize>],
        timeout: Option<Duration>,
        query_budget: Option<Duration>,
    ) -> Option<ComputedInjections> {
        let current_registry_generation = LanguageRegistry::singleton().generation();
        let mut old_layers = if data.registry_generation == current_registry_generation {
            data.old_layers
        } else {
            Vec::new()
        };
        let views: Vec<OldLayerView<'_>> = old_layers
            .iter()
            .enumerate()
            .map(|(ix, layer)| OldLayerView {
                language_name: &layer.language_name,
                highlight_query: &layer.highlight_query,
                ranges: &layer.ranges,
                tree: &layer.tree,
                combined: layer.combined,
                dirty: layer.dirty,
                reusable_index: Some(ix),
            })
            .collect();

        let plan = Self::compute_injection_plan(
            &data.query,
            &views,
            tree,
            text,
            host_changed_ranges,
            timeout,
            query_budget,
            current_registry_generation,
        )?;
        drop(views);

        let mut old_slots: Vec<Option<ReusableInjectionLayer>> =
            old_layers.drain(..).map(Some).collect();
        let mut layers = Vec::with_capacity(plan.layers.len());
        for planned in plan.layers {
            match planned {
                PlannedLayer::Reused {
                    old_index,
                    match_byte_range,
                } => {
                    if let Some(old) = old_slots[old_index].take() {
                        layers.push(InjectionLayer {
                            language_name: old.language_name,
                            highlight_query: old.highlight_query,
                            ranges: old.ranges,
                            byte_range: old.byte_range,
                            match_byte_range,
                            prefix_max_end: 0,
                            tree: old.tree,
                            combined: old.combined,
                            dirty: false,
                        });
                    }
                }
                PlannedLayer::Parsed(layer) => layers.push(layer),
            }
        }
        layers.sort_by_key(|layer| layer.byte_range.start);
        recompute_layer_prefix_max(&mut layers, 0);

        Some(ComputedInjections {
            layers,
            deferred: plan.deferred,
            timeout,
            combined_entries: plan.combined_entries,
            combined_truncated: plan.combined_truncated,
            has_guarded_pattern_layer: plan.has_guarded_pattern_layer,
            max_deferred_match_lead: plan.max_deferred_match_lead,
            registry_generation: plan.registry_generation,
            complete: true,
        })
    }

    fn resolve_injection_language(
        language_name: &str,
        query_cache: &mut HashMap<SharedString, Arc<CompiledHighlightQuery>>,
    ) -> Option<(SharedString, Arc<CompiledHighlightQuery>)> {
        let config = LanguageRegistry::singleton().language(language_name)?;
        if let Some(query) = query_cache.get(&config.name) {
            return Some((config.name, query.clone()));
        }

        let grammar = LanguageRegistry::singleton().grammar(language_name).ok()?;
        let query = match Query::new(&grammar, &config.highlights) {
            Ok(query) => Arc::new(CompiledHighlightQuery::new(query)),
            Err(error) => {
                tracing::error!(
                    "failed to build injection query for {:?}: {:?}",
                    config.name,
                    error
                );
                return None;
            }
        };
        query_cache.insert(config.name.clone(), query.clone());
        Some((config.name, query))
    }

    #[allow(clippy::type_complexity)]
    fn resolve_match_language(
        compiled: &CompiledInjectionsQuery,
        query_match: &tree_sitter::QueryMatch<'_, '_>,
        text: &Rope,
        highlight_queries: &mut HashMap<SharedString, Arc<CompiledHighlightQuery>>,
        resolved_languages: &mut HashMap<
            SharedString,
            Option<(SharedString, Arc<CompiledHighlightQuery>)>,
        >,
        pattern_resolved: &mut [Option<Option<(SharedString, Arc<CompiledHighlightQuery>)>>],
    ) -> Option<(SharedString, Arc<CompiledHighlightQuery>)> {
        let pattern = &compiled.patterns[query_match.pattern_index];
        if let Some(static_lang) = &pattern.language {
            if let Some(cached) = &pattern_resolved[query_match.pattern_index] {
                return cached.clone();
            }
            let resolved = if let Some(resolved) = resolved_languages.get(static_lang) {
                resolved.clone()
            } else {
                let resolved = Self::resolve_injection_language(static_lang, highlight_queries);
                resolved_languages.insert(static_lang.clone(), resolved.clone());
                resolved
            };
            pattern_resolved[query_match.pattern_index] = Some(resolved.clone());
            return resolved;
        }

        let raw_language_name = query_match
            .captures()
            .iter()
            .find(|cap| Some(cap.index) == compiled.language_capture_index)
            .and_then(|capture| captured_injection_language(text, capture.node.byte_range()))?;
        if let Some(resolved) = resolved_languages.get(&raw_language_name) {
            resolved.clone()
        } else {
            let resolved = Self::resolve_injection_language(&raw_language_name, highlight_queries);
            resolved_languages.insert(raw_language_name, resolved.clone());
            resolved
        }
    }

    /// Compute a full injection plan without mutating `old_layers` so a budget
    /// timeout leaves existing layers completely untouched and avoids cloning
    /// trees on the synchronous path.
    #[allow(clippy::too_many_arguments)]
    fn compute_injection_plan(
        compiled: &CompiledInjectionsQuery,
        old_layers: &[OldLayerView<'_>],
        tree: &Tree,
        text: &Rope,
        host_changed_ranges: &[Range<usize>],
        timeout: Option<Duration>,
        query_budget: Option<Duration>,
        registry_generation: u64,
    ) -> Option<ComputedInjectionPlan> {
        struct CombinedRanges {
            ranges: Vec<tree_sitter::Range>,
            entries: Vec<CombinedMatchEntry>,
            byte_count: usize,
            truncated: bool,
        }

        impl CombinedRanges {
            /// Ranges are already filtered by `should_include_injection_range`
            /// before being pushed here; this only enforces the count/byte caps.
            fn push_limited(
                &mut self,
                match_byte_range: Range<usize>,
                ranges: SmallVec<[tree_sitter::Range; 1]>,
            ) {
                let mut admitted: SmallVec<[tree_sitter::Range; 1]> = SmallVec::new();
                for range in ranges {
                    if self.ranges.len() >= MAX_INJECTION_RANGES {
                        self.truncated = true;
                        break;
                    }

                    let range_len = injection_range_len(&range);
                    if self.byte_count.saturating_add(range_len) > MAX_INJECTION_BYTES {
                        self.truncated = true;
                        break;
                    }

                    self.byte_count += range_len;
                    self.ranges.push(range);
                    admitted.push(range);
                }
                if !admitted.is_empty() && !self.truncated {
                    self.entries.push(CombinedMatchEntry {
                        match_byte_range,
                        ranges: admitted,
                    });
                }
            }
        }

        if query_budget.is_some_and(|budget| budget.is_zero()) {
            return None;
        }

        let root_node = tree.root_node();
        let total_start = Instant::now();
        let query_timed_out = Cell::new(false);
        let mut query_progress = |_: &QueryCursorState| -> ControlFlow<()> {
            if let Some(budget) = query_budget
                && total_start.elapsed() > budget
            {
                query_timed_out.set(true);
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        };
        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches_with_options(
            &compiled.query,
            root_node,
            TextProvider::new(text),
            QueryCursorOptions::new().progress_callback(&mut query_progress),
        );

        let mut combined_ranges: HashMap<SharedString, CombinedRanges> = HashMap::new();
        // Old layers were edited along with the text, so a non-combined layer
        // whose content did not change keeps exactly the same ranges and can
        // be reused directly without re-parsing.
        let mut old_non_combined: HashMap<(SharedString, LayerRangesKey), usize> =
            HashMap::with_capacity(old_layers.len());
        let mut old_combined: HashMap<SharedString, usize> = HashMap::new();
        // Query objects are relatively expensive. Reuse one Arc per language
        // from the previous parse and compile only languages present in this
        // document, rather than eagerly retaining every registered grammar.
        let mut highlight_queries: HashMap<SharedString, Arc<CompiledHighlightQuery>> =
            HashMap::new();
        for (ix, layer) in old_layers.iter().enumerate() {
            highlight_queries
                .entry(layer.language_name.clone())
                .or_insert_with(|| layer.highlight_query.clone());
            if layer.combined {
                old_combined.insert(layer.language_name.clone(), ix);
            } else {
                old_non_combined.insert(
                    (
                        layer.language_name.clone(),
                        LayerRangesKey::from_ranges(layer.ranges),
                    ),
                    ix,
                );
            }
        }

        // Cache raw names as well as canonical queries. Otherwise every fence with the
        // same info string would lock the registry and clone its language configuration.
        let mut resolved_languages: HashMap<
            SharedString,
            Option<(SharedString, Arc<CompiledHighlightQuery>)>,
        > = HashMap::new();
        let mut pattern_resolved: Vec<Option<Option<(SharedString, Arc<CompiledHighlightQuery>)>>> =
            vec![None; compiled.patterns.len()];
        let mut parsers: HashMap<SharedString, Option<Parser>> = HashMap::new();

        let mut planned_layers = Vec::new();
        let mut deferred = Vec::new();
        let mut non_combined_parses = 0usize;
        let mut has_guarded_pattern_layer = false;

        while let Some(query_match) = matches.next() {
            if let Some(budget) = query_budget
                && total_start.elapsed() > budget
            {
                query_timed_out.set(true);
                break;
            }

            let pattern = &compiled.patterns[query_match.pattern_index];
            let combined = pattern.combined;

            // Skip rather than break, so later combined ranges are still collected.
            if !combined
                && old_non_combined.is_empty()
                && non_combined_parses >= MAX_NON_COMBINED_INJECTION_PARSES
                && deferred.len() >= MAX_DEFERRED_INJECTIONS
            {
                continue;
            }

            let Some((language_name, highlight_query)) = Self::resolve_match_language(
                compiled,
                query_match,
                text,
                &mut highlight_queries,
                &mut resolved_languages,
                &mut pattern_resolved,
            ) else {
                continue;
            };

            let mut ranges: SmallVec<[tree_sitter::Range; 1]> = query_match
                .captures()
                .iter()
                .filter(|cap| Some(cap.index) == compiled.content_capture_index)
                .map(|capture| capture.node.range())
                .collect();

            if ranges.is_empty() {
                continue;
            }
            ranges.retain(|range| should_include_injection_range(&language_name, range, text));
            if ranges.is_empty() {
                continue;
            }
            sort_injection_ranges(&mut ranges);

            let Some(byte_range) = bounding_byte_range(&ranges) else {
                continue;
            };
            let match_byte_range =
                compute_match_byte_range(query_match, pattern.root_kind, &byte_range);
            if pattern.anchored_guard.is_some() {
                has_guarded_pattern_layer = true;
            }

            if combined {
                combined_ranges
                    .entry(language_name)
                    .or_insert_with(|| CombinedRanges {
                        ranges: Vec::new(),
                        entries: Vec::new(),
                        byte_count: 0,
                        truncated: false,
                    })
                    .push_limited(match_byte_range, ranges);
            } else {
                if !injection_ranges_within_limits(&ranges) {
                    continue;
                }

                let old_entry = old_non_combined
                    .remove(&(language_name.clone(), LayerRangesKey::from_ranges(&ranges)))
                    .map(|ix| &old_layers[ix]);

                if let Some(old) = old_entry
                    && let Some(reusable_index) = old.reusable_index
                    && !old.dirty
                    && old.ranges == ranges.as_slice()
                    && !intersects_dirty_ranges(&byte_range, host_changed_ranges)
                    && !intersects_dirty_ranges(&match_byte_range, host_changed_ranges)
                {
                    planned_layers.push(PlannedLayer::Reused {
                        old_index: reusable_index,
                        match_byte_range,
                    });
                    continue;
                }

                if non_combined_parses >= MAX_NON_COMBINED_INJECTION_PARSES {
                    if deferred.len() < MAX_DEFERRED_INJECTIONS {
                        deferred.push(DeferredInjection {
                            language_name,
                            highlight_query,
                            ranges: ranges.into_vec(),
                            byte_range,
                            match_byte_range,
                            prefix_max_end: 0,
                            old_tree: old_entry.map(|old| old.tree.clone()),
                        });
                    }
                    continue;
                }

                let (effective_timeout, bounded_by_query_budget) =
                    match Self::remaining_layer_timeout(total_start, query_budget, timeout) {
                        Some(pair) => pair,
                        None => {
                            query_timed_out.set(true);
                            break;
                        }
                    };

                non_combined_parses += 1;
                match Self::parse_injection_layer(
                    &language_name,
                    highlight_query,
                    ranges.into_vec(),
                    match_byte_range,
                    old_entry.map(|old| old.tree),
                    false,
                    text,
                    effective_timeout,
                    &mut parsers,
                ) {
                    LayerParseOutcome::Parsed(layer) => {
                        planned_layers.push(PlannedLayer::Parsed(layer));
                    }
                    LayerParseOutcome::TimedOut => {
                        if bounded_by_query_budget
                            || query_budget.is_some_and(|budget| total_start.elapsed() > budget)
                        {
                            query_timed_out.set(true);
                            break;
                        }
                    }
                    LayerParseOutcome::Failed => {}
                }
            }
        }
        drop(matches);
        if query_timed_out.get()
            || query_budget.is_some_and(|budget| total_start.elapsed() > budget)
        {
            return None;
        }

        let mut combined_entries: HashMap<SharedString, Vec<CombinedMatchEntry>> = HashMap::new();
        let mut combined_truncated = false;
        for (language_name, combined) in combined_ranges {
            if combined.truncated {
                combined_truncated = true;
            }
            let mut ranges = combined.ranges;
            if ranges.is_empty() {
                continue;
            }
            sort_injection_ranges(&mut ranges);
            let raw_len = ranges.len();
            ranges = normalize_combined_injection_ranges(&language_name, ranges);
            if ranges.is_empty() {
                continue;
            }
            if ranges.len() < raw_len {
                combined_truncated = true;
            }
            if !combined_truncated {
                let mut entries = combined.entries;
                entries.sort_by_key(|entry| entry.match_byte_range.start);
                combined_entries.insert(language_name.clone(), entries);
            }

            let Some(byte_range) = bounding_byte_range(&ranges) else {
                continue;
            };
            let old_entry = old_combined.get(&language_name).map(|&ix| &old_layers[ix]);
            if let Some(old) = old_entry
                && let Some(reusable_index) = old.reusable_index
                && !old.dirty
                && old.ranges == ranges.as_slice()
                && !intersects_dirty_ranges(&byte_range, host_changed_ranges)
            {
                planned_layers.push(PlannedLayer::Reused {
                    old_index: reusable_index,
                    match_byte_range: byte_range,
                });
                continue;
            }

            let Some(highlight_query) = highlight_queries.get(&language_name).cloned() else {
                continue;
            };
            let (effective_timeout, bounded_by_query_budget) =
                Self::remaining_layer_timeout(total_start, query_budget, timeout)?;
            match Self::parse_injection_layer(
                &language_name,
                highlight_query,
                ranges,
                byte_range,
                old_entry.map(|old| old.tree),
                true,
                text,
                effective_timeout,
                &mut parsers,
            ) {
                LayerParseOutcome::Parsed(layer) => {
                    planned_layers.push(PlannedLayer::Parsed(layer));
                }
                LayerParseOutcome::TimedOut => {
                    if bounded_by_query_budget
                        || query_budget.is_some_and(|budget| total_start.elapsed() > budget)
                    {
                        return None;
                    }
                }
                LayerParseOutcome::Failed => {}
            }
        }

        deferred.sort_by_key(|entry| entry.byte_range.start);
        recompute_deferred_prefix_max(&mut deferred, 0);
        let max_deferred_match_lead = deferred
            .iter()
            .map(|entry| {
                entry
                    .byte_range
                    .start
                    .saturating_sub(entry.match_byte_range.start)
            })
            .max()
            .unwrap_or(0);

        Some(ComputedInjectionPlan {
            layers: planned_layers,
            deferred,
            combined_entries: if combined_truncated {
                HashMap::new()
            } else {
                combined_entries
            },
            combined_truncated,
            has_guarded_pattern_layer,
            max_deferred_match_lead,
            registry_generation,
        })
    }

    /// Compute the effective timeout for one injection layer parse given the
    /// total pass budget `query_budget` and per-layer `timeout`. Returns `None`
    /// when `query_budget` is already exhausted, or
    /// `Some((effective_timeout, bounded_by_query_budget))`.
    fn remaining_layer_timeout(
        total_start: Instant,
        query_budget: Option<Duration>,
        timeout: Option<Duration>,
    ) -> Option<(Option<Duration>, bool)> {
        let Some(budget) = query_budget else {
            return Some((timeout, false));
        };
        let remaining = budget.checked_sub(total_start.elapsed())?;
        if remaining.is_zero() {
            return None;
        }
        match timeout {
            Some(per_layer) if per_layer <= remaining => Some((Some(per_layer), false)),
            _ => Some((Some(remaining), true)),
        }
    }

    /// Parse one injection layer over the given included ranges, reusing a
    /// parser from `parsers`. `old_tree`, when given, has been edited to match `text`.
    #[allow(clippy::too_many_arguments)]
    fn parse_injection_layer(
        language_name: &SharedString,
        highlight_query: Arc<CompiledHighlightQuery>,
        ranges: Vec<tree_sitter::Range>,
        match_byte_range: Range<usize>,
        old_tree: Option<&Tree>,
        combined: bool,
        text: &Rope,
        timeout: Option<Duration>,
        parsers: &mut HashMap<SharedString, Option<Parser>>,
    ) -> LayerParseOutcome {
        #[cfg(test)]
        INJECTION_LAYER_PARSES.with(|parses| parses.set(parses.get() + 1));
        let Some(parser) = get_or_init_parser(language_name, parsers) else {
            return LayerParseOutcome::Failed;
        };
        if parser.set_included_ranges(&ranges).is_err() {
            return LayerParseOutcome::Failed;
        }
        let parse_start = Instant::now();
        let mut timed_out = false;
        let mut progress = |_: &tree_sitter::ParseState| -> ControlFlow<()> {
            let Some(budget) = timeout else {
                return ControlFlow::Continue(());
            };

            if parse_start.elapsed() > budget {
                timed_out = true;
                return ControlFlow::Break(());
            }

            ControlFlow::Continue(())
        };
        let options = ParseOptions::new().progress_callback(&mut progress);

        let new_tree = parser.parse_with_options(
            &mut |offset, _| parse_input_bytes(text, offset),
            old_tree,
            Some(options),
        );
        if timed_out {
            // A cancelled parser keeps its unfinished stack until reset.
            parser.reset();
            return LayerParseOutcome::TimedOut;
        }
        let Some(new_tree) = new_tree else {
            parser.reset();
            return LayerParseOutcome::Failed;
        };

        let Some(byte_range) = bounding_byte_range(&ranges) else {
            return LayerParseOutcome::Failed;
        };
        LayerParseOutcome::Parsed(InjectionLayer {
            language_name: language_name.clone(),
            highlight_query,
            ranges,
            byte_range,
            match_byte_range,
            prefix_max_end: 0,
            tree: new_tree,
            combined,
            dirty: false,
        })
    }

    /// Apply a tree that was parsed on a background thread.
    ///
    /// `injection_layers` must also be pre-computed in the background via
    /// [`compute_injection_layers`] to avoid blocking the main thread.
    pub(crate) fn apply_background_tree(
        &mut self,
        tree: Tree,
        text: &Rope,
        injections: ComputedInjections,
    ) {
        // Only apply if the text still matches what was parsed.
        if !self.text.eq(text) {
            drop_in_background((tree, injections));
            return;
        }

        self.tree = Some(tree);
        self.set_injections(injections);
    }

    fn set_injections(&mut self, injections: ComputedInjections) {
        *self
            .injection_layers
            .get_mut()
            .unwrap_or_else(|e| e.into_inner()) = injections.layers;
        *self
            .deferred_injections
            .get_mut()
            .unwrap_or_else(|e| e.into_inner()) = injections.deferred;
        self.deferred_injection_timeout = injections.timeout;
        self.combined_entries = injections.combined_entries;
        self.combined_truncated = injections.combined_truncated;
        self.has_guarded_pattern_layer = injections.has_guarded_pattern_layer;
        self.max_deferred_match_lead = injections.max_deferred_match_lead;
        self.registry_generation = injections.registry_generation;
        self.injections_complete = injections.complete && self.injections_query.is_some();
        self.pending_dirty_ranges.clear();
        self.invalidate_cache();
    }

    /// Update injection layers after an incremental host reparse. Tries O(dirty)
    /// incremental patching when eligible, falling back to a full pass with
    /// clean-layer reuse.
    fn update_injection_layers(
        &mut self,
        tree: &Tree,
        host_changed_ranges: &[Range<usize>],
        timeout: Option<Duration>,
        query_budget: Option<Duration>,
    ) -> bool {
        if self.injections_query.is_none() {
            self.set_injections(ComputedInjections::default());
            return true;
        }
        if let Some(completed) =
            self.try_patch_injection_layers(tree, host_changed_ranges, timeout, query_budget)
        {
            return completed;
        }
        self.parse_injection_layers_with_changed_ranges(
            tree,
            host_changed_ranges,
            timeout,
            query_budget,
        )
    }

    /// Parse injection layers after the main tree is updated.
    /// pattern: parse once in update, query many times in render.
    ///
    /// Returns `false` when the injections pass ran past `query_budget`; the
    /// current layers, already edited along with the tree, are left in place.
    #[cfg(test)]
    fn parse_injection_layers(
        &mut self,
        tree: &Tree,
        timeout: Option<Duration>,
        query_budget: Option<Duration>,
    ) -> bool {
        self.parse_injection_layers_with_changed_ranges(tree, &[], timeout, query_budget)
    }

    fn parse_injection_layers_with_changed_ranges(
        &mut self,
        tree: &Tree,
        host_changed_ranges: &[Range<usize>],
        timeout: Option<Duration>,
        query_budget: Option<Duration>,
    ) -> bool {
        let Some(compiled) = self.injections_query.clone() else {
            self.set_injections(ComputedInjections::default());
            return true;
        };

        let current_registry_generation = LanguageRegistry::singleton().generation();
        let reuse_valid = self.registry_generation == current_registry_generation;

        let plan = {
            let layers = self
                .injection_layers
                .get_mut()
                .unwrap_or_else(|e| e.into_inner());
            let deferred = self
                .deferred_injections
                .get_mut()
                .unwrap_or_else(|e| e.into_inner());
            let mut views = Vec::new();
            if reuse_valid {
                views.reserve(layers.len());
                for (ix, layer) in layers.iter().enumerate() {
                    views.push(OldLayerView {
                        language_name: &layer.language_name,
                        highlight_query: &layer.highlight_query,
                        ranges: &layer.ranges,
                        tree: &layer.tree,
                        combined: layer.combined,
                        dirty: layer.dirty,
                        reusable_index: Some(ix),
                    });
                }
                for entry in deferred.iter() {
                    if let Some(old_tree) = &entry.old_tree {
                        views.push(OldLayerView {
                            language_name: &entry.language_name,
                            highlight_query: &entry.highlight_query,
                            ranges: &entry.ranges,
                            tree: old_tree,
                            combined: false,
                            dirty: true,
                            reusable_index: None,
                        });
                    }
                }
            }

            Self::compute_injection_plan(
                &compiled,
                &views,
                tree,
                &self.text,
                host_changed_ranges,
                timeout,
                query_budget,
                current_registry_generation,
            )
        };

        let Some(plan) = plan else {
            return false;
        };

        let old_layers = std::mem::take(
            self.injection_layers
                .get_mut()
                .unwrap_or_else(|e| e.into_inner()),
        );
        let mut old_slots: Vec<Option<InjectionLayer>> = old_layers.into_iter().map(Some).collect();
        let mut new_layers = Vec::with_capacity(plan.layers.len());
        for planned in plan.layers {
            match planned {
                PlannedLayer::Reused {
                    old_index,
                    match_byte_range,
                } => {
                    if let Some(mut old) = old_slots[old_index].take() {
                        old.match_byte_range = match_byte_range;
                        old.dirty = false;
                        new_layers.push(old);
                    }
                }
                PlannedLayer::Parsed(layer) => new_layers.push(layer),
            }
        }
        new_layers.sort_by_key(|layer| layer.byte_range.start);
        recompute_layer_prefix_max(&mut new_layers, 0);

        self.set_injections(ComputedInjections {
            layers: new_layers,
            deferred: plan.deferred,
            timeout,
            combined_entries: plan.combined_entries,
            combined_truncated: plan.combined_truncated,
            has_guarded_pattern_layer: plan.has_guarded_pattern_layer,
            max_deferred_match_lead: plan.max_deferred_match_lead,
            registry_generation: plan.registry_generation,
            complete: true,
        });
        true
    }

    /// Incrementally patch injection layers over only the dirty subtrees of
    /// `tree`. Returns `None` when the query or state requires a full pass, or
    /// `Some(completed)` when incremental patching handled the update (`false`
    /// means `query_budget` ran out with existing state left untouched).
    fn try_patch_injection_layers(
        &mut self,
        tree: &Tree,
        host_changed_ranges: &[Range<usize>],
        timeout: Option<Duration>,
        query_budget: Option<Duration>,
    ) -> Option<bool> {
        let compiled = self.injections_query.as_ref()?.clone();
        let meta = compiled.incremental_meta.as_ref()?;
        let current_registry_generation = LanguageRegistry::singleton().generation();
        if !self.injections_complete
            || self.combined_truncated
            || self.registry_generation != current_registry_generation
        {
            return None;
        }
        if query_budget.is_some_and(|budget| budget.is_zero()) {
            return Some(false);
        }

        let root_node = tree.root_node();
        let root_kind_id = root_node.kind_id();

        // Any non-guarded pattern rooted at the document root spans the whole
        // file, so incremental patching cannot narrow the query.
        if meta.local_root_kinds.contains(&root_kind_id) {
            return None;
        }
        let mut extra_local_root_kinds: SmallVec<[u16; 2]> = SmallVec::new();
        for guard in &meta.anchored_guards {
            if guard.root_kind == root_kind_id {
                let guard_active = self.has_guarded_pattern_layer
                    || root_node.named_child(0).is_some_and(|first| {
                        first.kind_id() == guard.first_child_kind
                            && first
                                .named_child(0)
                                .is_some_and(|second| second.kind_id() == guard.second_child_kind)
                    });
                if guard_active {
                    return None;
                }
            } else if !meta.local_root_kinds.contains(&guard.root_kind)
                && !extra_local_root_kinds.contains(&guard.root_kind)
            {
                extra_local_root_kinds.push(guard.root_kind);
            }
        }

        let text_len = self.text.len();
        if text_len == 0 {
            self.set_injections(ComputedInjections {
                timeout,
                registry_generation: current_registry_generation,
                complete: true,
                ..Default::default()
            });
            return Some(true);
        }

        let total_start = Instant::now();
        let is_local_root_kind = |kind_id: u16| -> bool {
            meta.local_root_kinds.contains(&kind_id) || extra_local_root_kinds.contains(&kind_id)
        };

        let clamp_non_empty = |start: usize, end: usize| -> Range<usize> {
            let s = start.min(text_len.saturating_sub(1));
            let e = end.min(text_len).max(s + 1);
            s..e
        };

        // 1. Seed patch ranges from accumulated dirty byte ranges + any dirty
        //    non-combined layers.
        let layers_ref = self
            .injection_layers
            .get_mut()
            .unwrap_or_else(|e| e.into_inner());
        let deferred_ref = self
            .deferred_injections
            .get_mut()
            .unwrap_or_else(|e| e.into_inner());

        let mut patch_ranges: Vec<Range<usize>> =
            Vec::with_capacity(self.pending_dirty_ranges.len() + 2);
        for d in &self.pending_dirty_ranges {
            patch_ranges.push(clamp_non_empty(
                d.start.saturating_sub(1),
                d.end.saturating_add(1),
            ));
        }
        let mut any_dirty_combined = false;
        for layer in layers_ref.iter() {
            if layer.dirty {
                if layer.combined {
                    any_dirty_combined = true;
                } else {
                    patch_ranges.push(clamp_non_empty(
                        layer.match_byte_range.start.min(layer.byte_range.start),
                        layer.match_byte_range.end.max(layer.byte_range.end),
                    ));
                }
            }
        }
        if patch_ranges.is_empty() && !any_dirty_combined {
            self.pending_dirty_ranges.clear();
            return Some(true);
        }
        merge_ranges(&mut patch_ranges);

        // 2. Expand patch ranges to a closed union of pattern-root subtrees
        //    and touching old layers / deferred / combined entries.
        let mut expansion_iters = 0usize;
        loop {
            expansion_iters += 1;
            if expansion_iters > 16 {
                return None;
            }
            let mut changed = false;
            let mut additions: Vec<Range<usize>> = Vec::new();

            for range in &mut patch_ranges {
                for probe in [range.start, range.end.saturating_sub(1)] {
                    let mut node = root_node.descendant_for_byte_range(probe, probe);
                    while let Some(curr) = node {
                        if is_local_root_kind(curr.kind_id()) {
                            let s = curr.start_byte();
                            let e = curr.end_byte();
                            if s < range.start {
                                range.start = s;
                                changed = true;
                            }
                            if e > range.end {
                                range.end = e;
                                changed = true;
                            }
                        }
                        node = curr.parent();
                    }
                }
            }

            let range_contained = |cand: &Range<usize>, containers: &[Range<usize>]| -> bool {
                let ix = containers.partition_point(|r| r.end < cand.start);
                containers
                    .get(ix)
                    .is_some_and(|r| r.start <= cand.start && r.end >= cand.end)
            };

            for layer in layers_ref.iter() {
                if layer.combined {
                    continue;
                }
                let span = layer.match_byte_range.start.min(layer.byte_range.start)
                    ..layer.match_byte_range.end.max(layer.byte_range.end);
                if intersects_dirty_ranges(&span, &patch_ranges)
                    && !range_contained(&span, &patch_ranges)
                {
                    additions.push(clamp_non_empty(span.start, span.end));
                    changed = true;
                }
            }

            if !deferred_ref.is_empty() {
                let lead = self.max_deferred_match_lead;
                for pr in &patch_ranges {
                    let start_ix =
                        deferred_ref.partition_point(|entry| entry.prefix_max_end < pr.start);
                    let stop_byte = pr.end.saturating_add(lead);
                    for entry in &deferred_ref[start_ix..] {
                        if entry.byte_range.start > stop_byte {
                            break;
                        }
                        let span = entry.match_byte_range.start.min(entry.byte_range.start)
                            ..entry.match_byte_range.end.max(entry.byte_range.end);
                        if ranges_touch(&span, pr) && !range_contained(&span, &patch_ranges) {
                            additions.push(clamp_non_empty(span.start, span.end));
                            changed = true;
                        }
                    }
                }
            }

            for entries in self.combined_entries.values() {
                for entry in entries {
                    let span = &entry.match_byte_range;
                    if intersects_dirty_ranges(span, &patch_ranges)
                        && !range_contained(span, &patch_ranges)
                    {
                        additions.push(clamp_non_empty(span.start, span.end));
                        changed = true;
                    }
                }
            }

            if !changed {
                break;
            }
            patch_ranges.extend(additions);
            merge_ranges(&mut patch_ranges);

            let total_patch_bytes: usize = patch_ranges.iter().map(|r| r.end - r.start).sum();
            if total_patch_bytes > text_len / 2 {
                return None;
            }
        }

        // 3. Collect existing layers / deferred / combined entries inside
        //    `patch_ranges` (read-only until commit so timeout is atomic).
        let mut old_patch_layers: HashMap<(SharedString, LayerRangesKey), (usize, bool)> =
            HashMap::new();
        let mut old_patch_deferred_trees: HashMap<(SharedString, LayerRangesKey), usize> =
            HashMap::new();
        let mut removed_layer_indices: Vec<usize> = Vec::new();
        let mut old_combined_layer_indices: HashMap<SharedString, usize> = HashMap::new();
        let mut highlight_queries: HashMap<SharedString, Arc<CompiledHighlightQuery>> =
            HashMap::new();

        for (ix, layer) in layers_ref.iter().enumerate() {
            highlight_queries
                .entry(layer.language_name.clone())
                .or_insert_with(|| layer.highlight_query.clone());
            if layer.combined {
                old_combined_layer_indices.insert(layer.language_name.clone(), ix);
                continue;
            }
            let span = layer.match_byte_range.start.min(layer.byte_range.start)
                ..layer.match_byte_range.end.max(layer.byte_range.end);
            if layer.dirty || intersects_dirty_ranges(&span, &patch_ranges) {
                removed_layer_indices.push(ix);
                old_patch_layers.insert(
                    (
                        layer.language_name.clone(),
                        LayerRangesKey::from_ranges(&layer.ranges),
                    ),
                    (ix, layer.dirty),
                );
            }
        }

        let mut removed_deferred_indices: Vec<usize> = Vec::new();
        if !deferred_ref.is_empty() {
            let lead = self.max_deferred_match_lead;
            for pr in &patch_ranges {
                let start_ix =
                    deferred_ref.partition_point(|entry| entry.prefix_max_end < pr.start);
                let stop_byte = pr.end.saturating_add(lead);
                for (offset, entry) in deferred_ref[start_ix..].iter().enumerate() {
                    if entry.byte_range.start > stop_byte {
                        break;
                    }
                    let ix = start_ix + offset;
                    let span = entry.match_byte_range.start.min(entry.byte_range.start)
                        ..entry.match_byte_range.end.max(entry.byte_range.end);
                    if ranges_touch(&span, pr)
                        && removed_deferred_indices.last().copied() != Some(ix)
                    {
                        removed_deferred_indices.push(ix);
                        highlight_queries
                            .entry(entry.language_name.clone())
                            .or_insert_with(|| entry.highlight_query.clone());
                        if entry.old_tree.is_some() {
                            old_patch_deferred_trees.insert(
                                (
                                    entry.language_name.clone(),
                                    LayerRangesKey::from_ranges(&entry.ranges),
                                ),
                                ix,
                            );
                        }
                    }
                }
            }
        }

        // 4. Query ONLY `patch_ranges` on `tree`.
        let mut resolved_languages: HashMap<
            SharedString,
            Option<(SharedString, Arc<CompiledHighlightQuery>)>,
        > = HashMap::new();
        let mut pattern_resolved: Vec<Option<Option<(SharedString, Arc<CompiledHighlightQuery>)>>> =
            vec![None; compiled.patterns.len()];
        let mut parsers: HashMap<SharedString, Option<Parser>> = HashMap::new();

        let mut kept_old_layer_indices: Vec<(usize, Range<usize>)> = Vec::new();
        let mut new_parsed_layers: Vec<InjectionLayer> = Vec::new();
        let mut new_deferred: Vec<DeferredInjection> = Vec::new();
        let mut added_combined_entries: HashMap<SharedString, Vec<CombinedMatchEntry>> =
            HashMap::new();
        let mut non_combined_parses = 0usize;
        let query_timed_out = Cell::new(false);

        let mut cursor = QueryCursor::new();
        for patch in &patch_ranges {
            if let Some(budget) = query_budget
                && total_start.elapsed() > budget
            {
                return Some(false);
            }
            // Note: `patch.end > 0` always holds because `text_len > 0` and
            // `clamp_non_empty` ensures `start < end`.
            cursor.set_byte_range(patch.clone());
            let mut query_progress = |_: &QueryCursorState| -> ControlFlow<()> {
                if let Some(budget) = query_budget
                    && total_start.elapsed() > budget
                {
                    query_timed_out.set(true);
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            };
            let mut matches = cursor.matches_with_options(
                &compiled.query,
                root_node,
                TextProvider::new(&self.text),
                QueryCursorOptions::new().progress_callback(&mut query_progress),
            );

            while let Some(query_match) = matches.next() {
                if let Some(budget) = query_budget
                    && total_start.elapsed() > budget
                {
                    query_timed_out.set(true);
                    break;
                }

                let pattern = &compiled.patterns[query_match.pattern_index];
                let combined = pattern.combined;

                let Some((language_name, highlight_query)) = Self::resolve_match_language(
                    &compiled,
                    query_match,
                    &self.text,
                    &mut highlight_queries,
                    &mut resolved_languages,
                    &mut pattern_resolved,
                ) else {
                    continue;
                };

                let mut ranges: SmallVec<[tree_sitter::Range; 1]> = query_match
                    .captures()
                    .iter()
                    .filter(|cap| Some(cap.index) == compiled.content_capture_index)
                    .map(|capture| capture.node.range())
                    .collect();
                if ranges.is_empty() {
                    continue;
                }
                ranges.retain(|range| {
                    should_include_injection_range(&language_name, range, &self.text)
                });
                if ranges.is_empty() {
                    continue;
                }
                sort_injection_ranges(&mut ranges);

                let Some(byte_range) = bounding_byte_range(&ranges) else {
                    continue;
                };
                let match_byte_range =
                    compute_match_byte_range(query_match, pattern.root_kind, &byte_range);
                // Ignore any match strictly outside `patch` (cannot happen for
                // non-combined rooted patterns, but keeps boundaries airtight).
                if !ranges_overlap(&match_byte_range, patch) && !ranges_overlap(&byte_range, patch)
                {
                    continue;
                }

                if combined {
                    added_combined_entries
                        .entry(language_name)
                        .or_default()
                        .push(CombinedMatchEntry {
                            match_byte_range,
                            ranges,
                        });
                } else {
                    if !injection_ranges_within_limits(&ranges) {
                        continue;
                    }
                    let key = (language_name.clone(), LayerRangesKey::from_ranges(&ranges));
                    let old_tree = if let Some((old_ix, old_dirty)) = old_patch_layers.remove(&key)
                    {
                        let old = &layers_ref[old_ix];
                        if !old_dirty
                            && old.ranges.as_slice() == ranges.as_slice()
                            && !intersects_dirty_ranges(&byte_range, host_changed_ranges)
                            && !intersects_dirty_ranges(&match_byte_range, host_changed_ranges)
                        {
                            kept_old_layer_indices.push((old_ix, match_byte_range));
                            continue;
                        }
                        Some(&old.tree)
                    } else if let Some(def_ix) = old_patch_deferred_trees.remove(&key) {
                        deferred_ref[def_ix].old_tree.as_ref()
                    } else {
                        None
                    };

                    if non_combined_parses >= MAX_NON_COMBINED_INJECTION_PARSES {
                        if deferred_ref
                            .len()
                            .saturating_sub(removed_deferred_indices.len())
                            + new_deferred.len()
                            < MAX_DEFERRED_INJECTIONS
                        {
                            new_deferred.push(DeferredInjection {
                                language_name,
                                highlight_query,
                                ranges: ranges.into_vec(),
                                byte_range,
                                match_byte_range,
                                prefix_max_end: 0,
                                old_tree: old_tree.cloned(),
                            });
                        }
                        continue;
                    }

                    let (effective_timeout, bounded_by_query_budget) =
                        match Self::remaining_layer_timeout(total_start, query_budget, timeout) {
                            Some(pair) => pair,
                            None => {
                                query_timed_out.set(true);
                                break;
                            }
                        };
                    non_combined_parses += 1;
                    match Self::parse_injection_layer(
                        &language_name,
                        highlight_query,
                        ranges.into_vec(),
                        match_byte_range,
                        old_tree,
                        false,
                        &self.text,
                        effective_timeout,
                        &mut parsers,
                    ) {
                        LayerParseOutcome::Parsed(layer) => new_parsed_layers.push(layer),
                        LayerParseOutcome::TimedOut => {
                            if bounded_by_query_budget
                                || query_budget.is_some_and(|budget| total_start.elapsed() > budget)
                            {
                                query_timed_out.set(true);
                                break;
                            }
                        }
                        LayerParseOutcome::Failed => {}
                    }
                }
            }
            drop(matches);
            if query_timed_out.get()
                || query_budget.is_some_and(|budget| total_start.elapsed() > budget)
            {
                return Some(false);
            }
        }

        // 5. Incrementally update any affected combined layers.
        let mut combined_languages: SmallVec<[SharedString; 2]> = SmallVec::new();
        for lang in self.combined_entries.keys() {
            combined_languages.push(lang.clone());
        }
        for lang in added_combined_entries.keys() {
            if !combined_languages.contains(lang) {
                combined_languages.push(lang.clone());
            }
        }

        let mut patched_combined_entries: HashMap<SharedString, Vec<CombinedMatchEntry>> =
            HashMap::new();
        let mut patched_combined_layers: Vec<(Option<usize>, Option<InjectionLayer>)> = Vec::new();
        let mut newly_truncated_combined = false;

        for lang in combined_languages {
            let old_entries = self.combined_entries.get(&lang);
            let added = added_combined_entries.remove(&lang).unwrap_or_default();
            let old_layer_ix = old_combined_layer_indices.get(&lang).copied();
            let old_layer_dirty = old_layer_ix.is_some_and(|ix| layers_ref[ix].dirty);

            let mut any_removed = false;
            if let Some(entries) = old_entries {
                for entry in entries {
                    if intersects_dirty_ranges(&entry.match_byte_range, &patch_ranges) {
                        any_removed = true;
                        break;
                    }
                }
            }
            if !any_removed && added.is_empty() && !old_layer_dirty {
                continue;
            }

            let mut merged_entries: Vec<CombinedMatchEntry> = Vec::new();
            if let Some(entries) = old_entries {
                merged_entries.reserve(entries.len() + added.len());
                for entry in entries {
                    if !intersects_dirty_ranges(&entry.match_byte_range, &patch_ranges) {
                        merged_entries.push(entry.clone());
                    }
                }
            }
            merged_entries.extend(added);
            merged_entries.sort_by_key(|entry| entry.match_byte_range.start);

            let mut raw_ranges: Vec<tree_sitter::Range> = Vec::new();
            let mut byte_count = 0usize;
            for entry in &merged_entries {
                for &range in &entry.ranges {
                    if raw_ranges.len() >= MAX_INJECTION_RANGES {
                        newly_truncated_combined = true;
                        break;
                    }
                    let range_len = injection_range_len(&range);
                    if byte_count.saturating_add(range_len) > MAX_INJECTION_BYTES {
                        newly_truncated_combined = true;
                        break;
                    }
                    byte_count += range_len;
                    raw_ranges.push(range);
                }
            }

            sort_injection_ranges(&mut raw_ranges);
            let raw_len = raw_ranges.len();
            let normalized = normalize_combined_injection_ranges(&lang, raw_ranges);
            if normalized.len() < raw_len {
                newly_truncated_combined = true;
            }

            if normalized.is_empty() {
                patched_combined_entries.insert(lang, Vec::new());
                if let Some(old_ix) = old_layer_ix {
                    patched_combined_layers.push((Some(old_ix), None));
                }
                continue;
            }

            let Some(byte_range) = bounding_byte_range(&normalized) else {
                continue;
            };
            let Some(highlight_query) = highlight_queries.get(&lang).cloned() else {
                continue;
            };
            let (effective_timeout, bounded_by_query_budget) =
                match Self::remaining_layer_timeout(total_start, query_budget, timeout) {
                    Some(pair) => pair,
                    None => return Some(false),
                };
            let old_tree = old_layer_ix.map(|ix| &layers_ref[ix].tree);
            match Self::parse_injection_layer(
                &lang,
                highlight_query,
                normalized,
                byte_range,
                old_tree,
                true,
                &self.text,
                effective_timeout,
                &mut parsers,
            ) {
                LayerParseOutcome::Parsed(layer) => {
                    patched_combined_entries.insert(lang, merged_entries);
                    patched_combined_layers.push((old_layer_ix, Some(layer)));
                }
                LayerParseOutcome::TimedOut => {
                    if bounded_by_query_budget
                        || query_budget.is_some_and(|budget| total_start.elapsed() > budget)
                    {
                        return Some(false);
                    }
                    patched_combined_entries.insert(lang, merged_entries);
                    if let Some(old_ix) = old_layer_ix {
                        patched_combined_layers.push((Some(old_ix), None));
                    }
                }
                LayerParseOutcome::Failed => {
                    patched_combined_entries.insert(lang, merged_entries);
                    if let Some(old_ix) = old_layer_ix {
                        patched_combined_layers.push((Some(old_ix), None));
                    }
                }
            }
        }

        // 6. Commit atomically now that all queries and parses succeeded.
        for (old_ix, match_byte_range) in &kept_old_layer_indices {
            layers_ref[*old_ix].match_byte_range = match_byte_range.clone();
            layers_ref[*old_ix].dirty = false;
        }
        // Mark which removed indices are actually deleted (not kept) plus replaced combined layers.
        let mut to_remove_layers: Vec<usize> = removed_layer_indices
            .into_iter()
            .filter(|ix| {
                !kept_old_layer_indices
                    .iter()
                    .any(|(kept_ix, _)| kept_ix == ix)
            })
            .collect();
        for (old_ix, new_layer) in patched_combined_layers {
            if let Some(old_ix) = old_ix {
                to_remove_layers.push(old_ix);
            }
            if let Some(layer) = new_layer {
                new_parsed_layers.push(layer);
            }
        }
        to_remove_layers.sort_unstable();
        to_remove_layers.dedup();

        let mut earliest_layer_change = layers_ref.len();
        if let Some(&first_rm) = to_remove_layers.first() {
            earliest_layer_change = earliest_layer_change.min(first_rm);
            remove_sorted_indices(layers_ref, &to_remove_layers);
        }
        for layer in new_parsed_layers {
            let ix = layers_ref
                .partition_point(|existing| existing.byte_range.start <= layer.byte_range.start);
            earliest_layer_change = earliest_layer_change.min(ix);
            layers_ref.insert(ix, layer);
        }
        recompute_layer_prefix_max(layers_ref, earliest_layer_change);

        removed_deferred_indices.sort_unstable();
        removed_deferred_indices.dedup();
        let mut earliest_deferred_change = deferred_ref.len();
        if let Some(&first_rm) = removed_deferred_indices.first() {
            earliest_deferred_change = earliest_deferred_change.min(first_rm);
            remove_sorted_indices(deferred_ref, &removed_deferred_indices);
        }
        for entry in new_deferred {
            let lead = entry
                .byte_range
                .start
                .saturating_sub(entry.match_byte_range.start);
            self.max_deferred_match_lead = self.max_deferred_match_lead.max(lead);
            let ix = deferred_ref
                .partition_point(|existing| existing.byte_range.start <= entry.byte_range.start);
            earliest_deferred_change = earliest_deferred_change.min(ix);
            deferred_ref.insert(ix, entry);
        }
        recompute_deferred_prefix_max(deferred_ref, earliest_deferred_change);

        if newly_truncated_combined {
            self.combined_entries.clear();
            self.combined_truncated = true;
        } else {
            for (lang, entries) in patched_combined_entries {
                if entries.is_empty() {
                    self.combined_entries.remove(&lang);
                } else {
                    self.combined_entries.insert(lang, entries);
                }
            }
        }
        self.deferred_injection_timeout = timeout;
        self.pending_dirty_ranges.clear();
        self.invalidate_cache();
        Some(true)
    }

    /// Parse the deferred injections that overlap `range`, at most
    /// [`MAX_DEFERRED_PARSES_PER_CALL`] of them and only while the call is
    /// within [`DEFERRED_PARSE_BUDGET`]. Returns how many were parsed.
    #[cfg(test)]
    fn parse_deferred_injections(&self, range: &Range<usize>) -> usize {
        self.parse_deferred_injections_for_range(range).parsed
    }

    fn parse_deferred_injections_for_range(&self, range: &Range<usize>) -> DeferredParseOutcome {
        let mut deferred = lock(&self.deferred_injections);
        if deferred.is_empty() {
            return DeferredParseOutcome {
                #[cfg(test)]
                parsed: 0,
                has_more_in_range: false,
            };
        }
        let start_ix = deferred.partition_point(|entry| entry.prefix_max_end <= range.start);
        if start_ix == deferred.len() || deferred[start_ix].byte_range.start >= range.end {
            return DeferredParseOutcome {
                #[cfg(test)]
                parsed: 0,
                has_more_in_range: false,
            };
        }

        let start = Instant::now();
        let mut parsed = Vec::new();
        let mut new_layers = Vec::new();
        let mut parsers: HashMap<SharedString, Option<Parser>> = HashMap::new();
        let mut has_more_in_range = false;

        // Entries are sorted by start byte; `prefix_max_end` skips every prefix
        // entry guaranteed to end at or before `range.start`.
        for (offset, entry) in deferred[start_ix..].iter().enumerate() {
            if entry.byte_range.start >= range.end {
                break;
            }
            if entry.byte_range.end <= range.start {
                continue;
            }
            if parsed.len() >= MAX_DEFERRED_PARSES_PER_CALL
                || start.elapsed() >= DEFERRED_PARSE_BUDGET
            {
                has_more_in_range = true;
                break;
            }
            let ix = start_ix + offset;
            parsed.push(ix);
            // A layer past its budget is dropped, as in `update`.
            if let LayerParseOutcome::Parsed(layer) = Self::parse_injection_layer(
                &entry.language_name,
                entry.highlight_query.clone(),
                entry.ranges.clone(),
                entry.match_byte_range.clone(),
                entry.old_tree.as_ref(),
                false,
                &self.text,
                self.deferred_injection_timeout,
                &mut parsers,
            ) {
                new_layers.push(layer);
            }
        }
        if parsed.is_empty() {
            return DeferredParseOutcome {
                #[cfg(test)]
                parsed: 0,
                has_more_in_range,
            };
        }

        let first_rm = parsed[0];
        remove_sorted_indices(&mut deferred, &parsed);
        recompute_deferred_prefix_max(&mut deferred, first_rm);
        drop(deferred);

        let added_layers = !new_layers.is_empty();
        let mut layers = lock(&self.injection_layers);
        let mut earliest_insert = layers.len();
        for layer in new_layers {
            let ix = layers
                .partition_point(|existing| existing.byte_range.start <= layer.byte_range.start);
            earliest_insert = earliest_insert.min(ix);
            layers.insert(ix, layer);
        }
        recompute_layer_prefix_max(&mut layers, earliest_insert);
        if added_layers {
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
        drop(layers);
        DeferredParseOutcome {
            #[cfg(test)]
            parsed: parsed.len(),
            has_more_in_range,
        }
    }

    /// Match the visible ranges of nodes in the Tree for highlighting.
    fn match_styles(&self, range: Range<usize>) -> Vec<HighlightItem> {
        let mut highlights = vec![];
        let Some(tree) = &self.tree else {
            return highlights;
        };

        let Some(query) = &self.query else {
            return highlights;
        };

        let root_node = tree.root_node();
        let source = &self.text;
        let mut scratch = lock(&self.scratch);
        let query_cursor = scratch.query_cursor.get_or_insert_with(QueryCursor::new);

        query_cursor.set_byte_range(range.clone());
        let mut matches = query_cursor.matches(query, root_node, TextProvider::new(source));

        while let Some(query_match) = matches.next() {
            for cap in query_match.captures() {
                let Some(highlight_name) = self.capture_names.get(cap.index as usize) else {
                    continue;
                };

                let node_range: Range<usize> = cap.node.start_byte()..cap.node.end_byte();

                // Keep the first capture when consecutive captures share the same
                // node range (e.g. "property" followed by "string" on 213..220).
                if highlights
                    .last()
                    .is_some_and(|last| last.range == node_range)
                {
                    continue;
                }
                highlights.push(HighlightItem::new(node_range, highlight_name.clone()));
            }
        }
        drop(matches);

        // Injected languages are more specific than the host language. Keep
        // them last so their colors win over broad Markdown captures such as
        // `fenced_code_block @text.literal`.
        let layers = lock(&self.injection_layers);
        let start_ix = layers.partition_point(|layer| layer.prefix_max_end <= range.start);
        let mut last_layer_start = 0;
        for layer in &layers[start_ix..] {
            debug_assert!(layer.byte_range.start >= last_layer_start);
            last_layer_start = layer.byte_range.start;

            if layer.byte_range.end <= range.start {
                continue;
            }

            // Layers are sorted by start byte in compute_injection_layers.
            if layer.byte_range.start >= range.end {
                break;
            }

            let compiled = &layer.highlight_query;
            query_cursor.set_byte_range(range.clone());

            let mut matches = query_cursor.matches(
                &compiled.query,
                layer.tree.root_node(),
                TextProvider::new(&self.text),
            );

            let mut last_end = 0usize;
            while let Some(m) = matches.next() {
                let allow_overlapping_captures = compiled
                    .allow_overlap_patterns
                    .get(m.pattern_index)
                    .copied()
                    .unwrap_or(false);

                for cap in m.captures() {
                    let node_range = cap.node.start_byte()..cap.node.end_byte();

                    if !allow_overlapping_captures && node_range.start < last_end {
                        continue;
                    }

                    if let Some(highlight_name) = compiled.capture_names.get(cap.index as usize) {
                        if !allow_overlapping_captures {
                            last_end = node_range.end;
                        }
                        highlights.push(HighlightItem::new(node_range, highlight_name.clone()));
                    }
                }
            }
        }

        // DO NOT REMOVE THIS PRINT, it's useful for debugging
        // for item in highlights {
        //     println!("item: {:?}", item);
        // }

        highlights
    }

    /// Parses `text` without reusing a tree from unrelated text and returns
    /// every capture in precedence order: later captures override earlier ones.
    ///
    /// Injected languages are skipped: building their layers compiles a query
    /// on every parse, which dominates the cost of many short fragments.
    pub(crate) fn capture_names(&mut self, text: &Rope) -> Vec<(Range<usize>, SharedString)> {
        self.tree = None;
        self.text = Rope::new();
        self.edit_injection_layers(None);
        self.invalidate_cache();
        let injections_query = self.injections_query.take();
        self.update(None, text, None);
        self.injections_query = injections_query;
        self.injections_complete = false;
        self.match_styles(0..text.len())
            .into_iter()
            .map(|item| (item.range, item.name))
            .collect()
    }

    /// Returns the syntax highlight styles for a range of text.
    ///
    /// The argument `range` is the range of bytes in the text to highlight.
    ///
    /// Returns a vector of tuples where each tuple contains:
    /// - A byte range relative to the text
    /// - The corresponding highlight style for that range
    ///
    /// # Example
    ///
    /// ```no_run
    /// # mod gpui_kit { pub extern crate gpui_component as component; }
    /// use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};
    /// use ropey::Rope;
    ///
    /// let code = "fn main() {\n    println!(\"Hello\");\n}";
    /// let rope = Rope::from_str(code);
    /// let mut highlighter = SyntaxHighlighter::new("rust");
    /// highlighter.update(None, &rope, None);
    ///
    /// let theme = HighlightTheme::default_dark();
    /// let range = 0..code.len();
    /// let styles = highlighter.styles(&range, &*theme);
    /// ```
    pub fn styles(
        &self,
        range: &Range<usize>,
        theme: &dyn gpui_base::input::HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let Some(tree) = &self.tree else {
            return vec![(range.start..range.end, HighlightStyle::default())];
        };
        let Some(query) = &self.query else {
            return vec![(range.start..range.end, HighlightStyle::default())];
        };

        // Check the viewport capture cache before touching `deferred_injections`.
        // `cached_key` is only populated once no unparsed deferred injections
        // remain overlapping `range`, so a cache hit is guaranteed complete.
        {
            let generation = self.generation.load(Ordering::Acquire);
            let mut scratch = lock(&self.scratch);
            if scratch
                .cached_key
                .as_ref()
                .is_some_and(|(cached_gen, cached_range)| {
                    *cached_gen == generation && cached_range == range
                })
            {
                let StyleScratch {
                    captures,
                    cached_names,
                    cached_output_len,
                    palette,
                    endpoints,
                    ..
                } = &mut *scratch;
                if captures.is_empty() {
                    return vec![(range.start..range.end, HighlightStyle::default())];
                }
                palette.clear();
                palette.extend(
                    cached_names
                        .iter()
                        .map(|name| theme.style(name.as_ref()).unwrap_or_default()),
                );
                let styles =
                    sweep_sorted_endpoints(range, endpoints, (*cached_output_len).max(1), |ix| {
                        palette[captures[ix].1 as usize]
                    });
                *cached_output_len = styles.len();
                return styles;
            }
        }

        let has_more_deferred = self
            .parse_deferred_injections_for_range(range)
            .has_more_in_range;
        let generation = self.generation.load(Ordering::Acquire);

        let mut scratch = lock(&self.scratch);
        let StyleScratch {
            query_cursor,
            captures,
            cached_names,
            cached_key,
            cached_output_len,
            capture_to_slot,
            palette,
            endpoints,
        } = &mut *scratch;

        if !has_more_deferred
            && cached_key
                .as_ref()
                .is_some_and(|(cached_gen, cached_range)| {
                    *cached_gen == generation && cached_range == range
                })
        {
            if captures.is_empty() {
                return vec![(range.start..range.end, HighlightStyle::default())];
            }
            palette.clear();
            palette.extend(
                cached_names
                    .iter()
                    .map(|name| theme.style(name.as_ref()).unwrap_or_default()),
            );
            let styles =
                sweep_sorted_endpoints(range, endpoints, (*cached_output_len).max(1), |ix| {
                    palette[captures[ix].1 as usize]
                });
            *cached_output_len = styles.len();
            return styles;
        }

        let query_cursor = query_cursor.get_or_insert_with(QueryCursor::new);

        captures.clear();
        cached_names.clear();
        palette.clear();
        capture_to_slot.clear();
        capture_to_slot.resize(self.capture_names.len(), 0);

        let mut boundary = FastCharBoundary::new(&self.text);

        // Query host tree first (lower precedence than injection layers).
        query_cursor.set_byte_range(range.clone());
        let mut matches =
            query_cursor.matches(query, tree.root_node(), TextProvider::new(&self.text));
        let mut last_raw_range: Option<Range<usize>> = None;
        while let Some(query_match) = matches.next() {
            for cap in query_match.captures() {
                let cap_ix = cap.index as usize;
                let Some(highlight_name) = self.capture_names.get(cap_ix) else {
                    continue;
                };

                let node_range = cap.node.start_byte()..cap.node.end_byte();
                // Keep the first capture when consecutive captures share the same
                // raw node range, matching `match_styles`.
                if last_raw_range.as_ref() == Some(&node_range) {
                    continue;
                }
                last_raw_range = Some(node_range.clone());

                let Some(clipped) = clip_highlight_range(&mut boundary, node_range, range) else {
                    continue;
                };

                let slot = resolve_capture_slot(
                    &mut capture_to_slot[cap_ix],
                    highlight_name,
                    cached_names,
                    palette,
                    theme,
                );
                captures.push((clipped, slot));
            }
        }
        drop(matches);

        // Query pre-parsed injection layers last so their styles override
        // broader host captures (e.g. `fenced_code_block @text.literal`).
        {
            let layers = lock(&self.injection_layers);
            let start_ix = layers.partition_point(|layer| layer.prefix_max_end <= range.start);
            let mut injection_slots: SmallVec<[(*const CompiledHighlightQuery, usize); 4]> =
                SmallVec::new();
            let mut last_layer_start = 0;

            for layer in &layers[start_ix..] {
                debug_assert!(layer.byte_range.start >= last_layer_start);
                last_layer_start = layer.byte_range.start;

                if layer.byte_range.end <= range.start {
                    continue;
                }
                // Layers are sorted by start byte in compute_injection_layers.
                if layer.byte_range.start >= range.end {
                    break;
                }

                let compiled = &layer.highlight_query;
                let query_ptr = Arc::as_ptr(compiled);
                let slot_base = if let Some(&(_, base)) =
                    injection_slots.iter().find(|&&(ptr, _)| ptr == query_ptr)
                {
                    base
                } else {
                    let base = capture_to_slot.len();
                    capture_to_slot.resize(base + compiled.capture_names.len(), 0);
                    injection_slots.push((query_ptr, base));
                    base
                };

                query_cursor.set_byte_range(range.clone());
                let mut matches = query_cursor.matches(
                    &compiled.query,
                    layer.tree.root_node(),
                    TextProvider::new(&self.text),
                );

                let mut last_end = 0usize;
                while let Some(m) = matches.next() {
                    let allow_overlapping_captures = compiled
                        .allow_overlap_patterns
                        .get(m.pattern_index)
                        .copied()
                        .unwrap_or(false);

                    for cap in m.captures() {
                        let node_range = cap.node.start_byte()..cap.node.end_byte();
                        if !allow_overlapping_captures && node_range.start < last_end {
                            continue;
                        }

                        let cap_ix = cap.index as usize;
                        let Some(highlight_name) = compiled.capture_names.get(cap_ix) else {
                            continue;
                        };
                        if !allow_overlapping_captures {
                            last_end = node_range.end;
                        }

                        let Some(clipped) = clip_highlight_range(&mut boundary, node_range, range)
                        else {
                            continue;
                        };

                        let slot = resolve_capture_slot(
                            &mut capture_to_slot[slot_base + cap_ix],
                            highlight_name,
                            cached_names,
                            palette,
                            theme,
                        );
                        captures.push((clipped, slot));
                    }
                }
            }
        }

        // If the matched styles is empty, return a default range.
        if captures.is_empty() {
            endpoints.clear();
            if !has_more_deferred && self.generation.load(Ordering::Acquire) == generation {
                *cached_key = Some((generation, range.clone()));
                *cached_output_len = 1;
            } else {
                *cached_key = None;
                *cached_output_len = 0;
            }
            scratch.trim_excess();
            return vec![(range.start..range.end, HighlightStyle::default())];
        }

        let styles = sweep_unique_styles(
            range,
            captures.len(),
            |ix| captures[ix].0.clone(),
            |ix| palette[captures[ix].1 as usize],
            endpoints,
        );
        if !has_more_deferred
            && self.generation.load(Ordering::Acquire) == generation
            && captures.len() <= MAX_SCRATCH_CAPTURES
        {
            *cached_key = Some((generation, range.clone()));
            *cached_output_len = styles.len();
        } else {
            *cached_key = None;
            *cached_output_len = 0;
        }
        scratch.trim_excess();

        // NOTE: DO NOT remove this comment, it is used for debugging.
        // for style in &styles {
        //     println!("---- style: {:?} - {:?}", style.0, style.1.color);
        // }
        // println!("--------------------------------");

        styles
    }
}

impl Drop for SyntaxHighlighter {
    /// Freeing the syntax trees of a large document takes tens of milliseconds, so they are
    /// freed off the thread that replaces the document.
    fn drop(&mut self) {
        let trees = (
            self.tree.take(),
            std::mem::take(
                self.injection_layers
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner()),
            ),
            std::mem::take(
                self.deferred_injections
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner()),
            ),
        );
        if trees.0.is_some() || !trees.1.is_empty() || !trees.2.is_empty() {
            drop_in_background(trees);
        }
    }
}

/// Drop `value` on a shared background thread, or right here if that thread cannot be started.
fn drop_in_background(value: impl Send + 'static) {
    static DROPPER: OnceLock<Option<mpsc::Sender<Box<dyn Send>>>> = OnceLock::new();
    let dropper = DROPPER.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<Box<dyn Send>>();
        std::thread::Builder::new()
            .name("syntax-tree-drop".into())
            .spawn(move || receiver.into_iter().for_each(drop))
            .ok()?;
        Some(sender)
    });
    if let Some(dropper) = dropper {
        // A failed send hands the value back, and it is dropped here.
        let _ = dropper.send(Box::new(value));
    }
}

const ENDPOINT_START_BIT: usize = 1usize << (usize::BITS - 1);
const ENDPOINT_TOTAL_END_TAG: usize = ENDPOINT_START_BIT - 1;
const ENDPOINT_TOTAL_START_TAG: usize = usize::MAX;

/// Single-pass sweep-line merge of overlapping highlight ranges.
///
/// Sorts `(pos, tag)` endpoints in place (`sort_unstable`, zero auxiliary
/// allocation), tracks whether any style range closed at the previous position
/// instead of building a `BTreeSet`, and merges adjacent equal-style segments
/// directly into the returned vector.
fn sweep_unique_styles(
    total_range: &Range<usize>,
    len: usize,
    mut range_at: impl FnMut(usize) -> Range<usize>,
    style_at: impl FnMut(usize) -> HighlightStyle,
    endpoints: &mut Vec<(usize, usize)>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    debug_assert!(len < ENDPOINT_TOTAL_END_TAG);
    endpoints.clear();
    endpoints.reserve(len * 2 + 2);
    endpoints.push((total_range.start, ENDPOINT_TOTAL_START_TAG));
    for i in 0..len {
        let range = range_at(i);
        if !range.is_empty() {
            endpoints.push((range.start, ENDPOINT_START_BIT | i));
            endpoints.push((range.end, i));
        }
    }

    if endpoints.len() == 1 {
        endpoints.clear();
        return Vec::new();
    }

    endpoints.push((total_range.end, ENDPOINT_TOTAL_END_TAG));

    // Sort by position, closing ended ranges before opening new ones at the
    // same position and keeping input index order among ties.
    endpoints.sort_unstable();

    sweep_sorted_endpoints(
        total_range,
        endpoints,
        len.saturating_add(len / 2).saturating_add(2),
        style_at,
    )
}

fn sweep_sorted_endpoints(
    total_range: &Range<usize>,
    endpoints: &[(usize, usize)],
    initial_capacity: usize,
    mut style_at: impl FnMut(usize) -> HighlightStyle,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut merged: Vec<(Range<usize>, HighlightStyle)> = Vec::with_capacity(initial_capacity);
    let mut active_styles: SmallVec<[usize; 8]> = SmallVec::new();
    let mut last_pos = total_range.start;
    // True when at least one non-boundary style range ended at `last_pos`.
    let mut significant_boundary = false;

    for &(pos, tag) in endpoints {
        if pos > last_pos {
            let combined_style = match active_styles.as_slice() {
                [] => HighlightStyle::default(),
                &[idx] => style_at(idx),
                indices => {
                    let mut combined = HighlightStyle::default();
                    for &idx in indices {
                        merge_highlight_style(&mut combined, &style_at(idx));
                    }
                    combined
                }
            };

            if !significant_boundary
                && let Some((last_range, last_style)) = merged.last_mut()
                && last_range.end == last_pos
                && *last_style == combined_style
            {
                last_range.end = pos;
            } else {
                merged.push((last_pos..pos, combined_style));
            }
            significant_boundary = false;
        }

        if tag != ENDPOINT_TOTAL_START_TAG && tag != ENDPOINT_TOTAL_END_TAG {
            if (tag & ENDPOINT_START_BIT) != 0 {
                active_styles.push(tag & !ENDPOINT_START_BIT);
            } else {
                let style_idx = tag;
                if active_styles.last() == Some(&style_idx) {
                    active_styles.pop();
                } else if let Some(pos) = active_styles.iter().rposition(|&i| i == style_idx) {
                    active_styles.remove(pos);
                }
                significant_boundary = true;
            }
        }

        last_pos = pos;
    }

    merged
}

/// To merge intersection ranges, let the subsequent range cover
/// the previous overlapping range and split the previous range.
///
/// From:
///
/// AA
///   BBB
///    CCCCC
///      DD
///         EEEE
///
/// To:
///
/// AABCCDDCEEEE
#[cfg(test)]
pub(crate) fn unique_styles(
    total_range: &Range<usize>,
    styles: Vec<(Range<usize>, HighlightStyle)>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if styles.is_empty() {
        return styles;
    }

    let mut endpoints = Vec::with_capacity(styles.len() * 2 + 2);
    sweep_unique_styles(
        total_range,
        styles.len(),
        |ix| styles[ix].0.clone(),
        |ix| styles[ix].1,
        &mut endpoints,
    )
}

/// Merge other style (Other on top)
fn merge_highlight_style(style: &mut HighlightStyle, other: &HighlightStyle) {
    if let Some(color) = other.color {
        style.color = Some(color);
    }
    if let Some(font_weight) = other.font_weight {
        style.font_weight = Some(font_weight);
    }
    if let Some(font_style) = other.font_style {
        style.font_style = Some(font_style);
    }
    if let Some(background_color) = other.background_color {
        style.background_color = Some(background_color);
    }
    if let Some(underline) = other.underline {
        style.underline = Some(underline);
    }
    if let Some(strikethrough) = other.strikethrough {
        style.strikethrough = Some(strikethrough);
    }
    if let Some(fade_out) = other.fade_out {
        style.fade_out = Some(fade_out);
    }
}

#[cfg(test)]
mod tests {
    use gpui::Hsla;

    use super::*;
    use crate::Colorize as _;

    fn color_style(color: Hsla) -> HighlightStyle {
        let mut style = HighlightStyle::default();
        style.color = Some(color);
        style
    }

    #[test]
    fn test_parse_input_bytes_inside_multibyte_char() {
        // Stale trees make tree-sitter read from offsets inside a character;
        // the read callback must return bytes instead of panicking.
        let rope = Rope::from("let s = \"你好\";");
        let start = "let s = \"".len();
        assert_eq!(
            parse_input_bytes(&rope, start + 1),
            &"你好\";".as_bytes()[1..]
        );
        assert_eq!(parse_input_bytes(&rope, rope.len()), b"");
        assert_eq!(parse_input_bytes(&rope, rope.len() + 4), b"");
    }

    #[test]
    fn test_injection_ranges_inside_multibyte_char() {
        // Injection ranges come from a tree that can be stale relative to the
        // text, so they may start or end inside a character (#3315).
        let rope = Rope::from("# 你\n*a*");
        let inside = "# ".len() + 1;

        assert!(!markdown_inline_range_has_trigger(
            &rope,
            inside..inside + 1
        ));
        assert!(markdown_inline_range_has_trigger(&rope, inside..rope.len()));
        assert!(markdown_inline_range_has_trigger(
            &rope,
            inside..rope.len() + 4
        ));
        assert!(!markdown_inline_range_has_trigger(
            &rope,
            rope.len() + 1..rope.len() + 4
        ));

        assert_eq!(captured_injection_language(&rope, inside..rope.len()), None);
        assert_eq!(
            captured_injection_language(&rope, "# ".len()..inside + 2),
            Some("你".into())
        );
    }

    /// Component tags in TSX get the type colour, not the variable colour
    /// (#5010); lowercase tags stay tags.
    #[test]
    #[cfg(feature = "tree-sitter-tsx")]
    fn test_tsx_component_tags_are_types() {
        let mut highlighter = SyntaxHighlighter::new("tsx");
        let code = "const a = <div><Banner x={1} /><Menu.Item>t</Menu.Item></div>;\n";
        let rope = Rope::from(code);
        highlighter.update(None, &rope, None);
        let items = highlighter.match_styles(0..rope.len());
        let name_at = |needle: &str| {
            let start = code.find(needle).unwrap();
            items
                .iter()
                .find(|item| item.range.start == start)
                .map(|item| item.name.to_string())
        };
        assert_eq!(name_at("Banner").as_deref(), Some("type"));
        assert_eq!(name_at("Menu.Item").as_deref(), Some("type"));
        assert_eq!(name_at("div").as_deref(), Some("tag"));
    }

    #[test]
    fn test_plain_text_never_parses() {
        // "text" has no grammar, the highlighter shouldn't parse.
        let mut highlighter = SyntaxHighlighter::new("text");
        let rope = Rope::from("hello {\"a\": 1}\nworld");
        assert!(highlighter.update(None, &rope, None));
        assert!(highlighter.tree().is_none());
        assert_eq!(highlighter.text().to_string(), rope.to_string());

        let theme = HighlightTheme::default_dark();
        let styles = highlighter.styles(&(0..rope.len()), theme.as_ref());
        assert_eq!(styles, vec![(0..rope.len(), HighlightStyle::default())]);

        // Unregistered languages fall back to plain text.
        let mut highlighter = SyntaxHighlighter::new("no-such-language");
        assert!(highlighter.update(None, &rope, None));
        assert!(highlighter.tree().is_none());
    }

    /// While a background reparse is pending (sync-parse timeout, or the
    /// large-text `edit_tree` path), `styles()` serves ranges from a stale
    /// tree. Those must still land on char boundaries of the current text,
    /// or text shaping panics on multi-byte characters.
    #[cfg(feature = "tree-sitter-languages")]
    #[test]
    fn test_stale_tree_styles_snap_to_char_boundaries() {
        let mut highlighter = SyntaxHighlighter::new("markdown");
        let old = Rope::from("# hello world\n*emphasis* and `code` here\n");
        assert!(highlighter.update(None, &old, None));
        assert!(highlighter.tree().is_some());

        // Swap the text without reparsing: the tree is now stale and its node
        // offsets point into the middle of the new text's CJK characters.
        let new = Rope::from("# 你好，世界\n你好，*世界* 与 `代码`\n");
        highlighter.edit_tree(None, &new);

        let theme = HighlightTheme::default_dark();
        let styles = highlighter.styles(&(0..new.len()), theme.as_ref());
        assert!(!styles.is_empty());
        for (range, _) in &styles {
            assert!(
                new.is_char_boundary(range.start) && new.is_char_boundary(range.end),
                "style range {range:?} is not on char boundaries of the current text"
            );
        }
    }

    #[cfg(feature = "tree-sitter-languages")]
    fn has_highlight_covering(
        highlights: &[HighlightItem],
        source: &str,
        text: &str,
        highlight_name: &str,
    ) -> bool {
        let start = source.find(text).expect("text should exist in source");
        let end = start + text.len();
        highlights.iter().any(|item| {
            item.name.as_ref() == highlight_name
                && item.range.start <= start
                && item.range.end >= end
        })
    }

    #[track_caller]
    fn assert_unique_styles(
        range: Range<usize>,
        left: Vec<(Range<usize>, HighlightStyle)>,
        right: Vec<(Range<usize>, HighlightStyle)>,
    ) {
        fn color_name(c: Option<Hsla>) -> String {
            match c {
                Some(c) => {
                    if c == gpui::red() {
                        "red".to_string()
                    } else if c == gpui::green() {
                        "green".to_string()
                    } else if c == gpui::blue() {
                        "blue".to_string()
                    } else {
                        c.to_hex()
                    }
                }
                None => "clean".to_string(),
            }
        }

        let left = unique_styles(&range, left);
        if left.len() != right.len() {
            println!("\n---------------------------------------------");
            for (range, style) in left.iter() {
                println!("({:?}, {})", range, color_name(style.color));
            }
            println!("---------------------------------------------");
            panic!("left {} styles, right {} styles", left.len(), right.len());
        }
        for (left, right) in left.into_iter().zip(right) {
            if left.1.color != right.1.color || left.0 != right.0 {
                panic!(
                    "\n left: ({:?}, {})\nright: ({:?}, {})\n",
                    left.0,
                    color_name(left.1.color),
                    right.0,
                    color_name(right.1.color)
                );
            }
        }
    }

    /// A C-shaped sample highlights through "cpp": the C++ grammar is a
    /// superset of the C grammar's node types, but tree-sitter-cpp's own
    /// query covers only the C++-specific nodes, so the C query must be
    /// chained under it for comments, strings, numbers and primitive
    /// types to capture. The C++-specific rules keep winning where the
    /// two queries overlap: a template function's name stays a function,
    /// not the variable the C query's identifier rule would make it.
    /// Swift, C#, Protocol Buffers and CMake were registered with empty
    /// highlights, so their comments and strings stayed plain.
    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_shipped_queries_highlight_swift_csharp_proto_and_cmake() {
        let samples = [
            #[cfg(not(target_family = "wasm"))]
            (
                "swift",
                "// a comment\nlet s = \"hi\"\n",
                "// a comment",
                "hi",
            ),
            #[cfg(not(target_family = "wasm"))]
            (
                "csharp",
                "// a comment\nvar s = \"hi\";\n",
                "// a comment",
                "hi",
            ),
            (
                "proto",
                "// a comment\nimport \"other.proto\";\n",
                "// a comment",
                "other.proto",
            ),
            #[cfg(not(target_family = "wasm"))]
            (
                "cmake",
                // Not on the first line: the grammar's shebang rule there depends on a
                // Neovim-only predicate.
                "set(NAME \"hi\")\n# a comment\n",
                "# a comment",
                "hi",
            ),
        ];
        for (language, code, comment, string) in samples {
            let rope = Rope::from_str(code);
            let mut highlighter = SyntaxHighlighter::new(language);
            highlighter.update(None, &rope, None);
            let highlights = highlighter.match_styles(0..code.len());
            assert!(
                has_highlight_covering(&highlights, code, comment, "comment"),
                "{language}: the comment should be highlighted"
            );
            assert!(
                has_highlight_covering(&highlights, code, string, "string"),
                "{language}: the string's text should be highlighted"
            );
        }
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_cpp_highlights_c_shaped_constructs() {
        let cpp = "template <typename T> T identity(T x) { return x; }\nchar *s = \"hi\";\n/* a comment */ int n = 7;\n";

        let rope = Rope::from_str(cpp);
        let mut highlighter = SyntaxHighlighter::new("cpp");
        highlighter.update(None, &rope, None);

        let highlights = highlighter.match_styles(0..cpp.len());
        assert!(
            has_highlight_covering(&highlights, cpp, "/* a comment */", "comment"),
            "C-style comments should be highlighted through the C++ grammar"
        );
        assert!(
            has_highlight_covering(&highlights, cpp, "\"hi\"", "string"),
            "C-style string literals should be highlighted through the C++ grammar"
        );
        assert!(
            has_highlight_covering(&highlights, cpp, "7", "number"),
            "C-style numbers should be highlighted through the C++ grammar"
        );
        assert!(
            has_highlight_covering(&highlights, cpp, "identity", "function"),
            "the C++ query's template-function rule should keep capturing"
        );

        // Through a theme, the sample is styled per token instead of as
        // one unstyled range, and the chain does not disturb the
        // C++-specific captures: the template function's name keeps the
        // function colour where the C query's identifier rule captures
        // the same node as a variable (Default Light colours the two
        // differently), and a C++-only keyword keeps its colour.
        let theme = HighlightTheme::default_light();
        let styles = highlighter.styles(&(0..cpp.len()), theme.as_ref());
        let color_of = |text: &str| {
            let start = cpp.find(text).unwrap();
            styles
                .iter()
                .find(|(range, _)| range.start <= start && range.end >= start + text.len())
                .and_then(|(_, style)| style.color)
        };
        let theme_color = |name: &str| theme.style(name).and_then(|style| style.color);
        assert_eq!(
            color_of("/* a comment */"),
            theme_color("comment"),
            "the comment is styled with the theme's comment colour"
        );
        assert_eq!(
            color_of("\"hi\""),
            theme_color("string"),
            "the string literal is styled with the theme's string colour"
        );
        assert_eq!(
            color_of("7"),
            theme_color("number"),
            "the number is styled with the theme's number colour"
        );
        assert_eq!(
            color_of("identity"),
            theme_color("function"),
            "the template function's name keeps the function colour, not the variable colour the C query's identifier rule would give it"
        );
        assert_eq!(
            color_of("typename"),
            theme_color("keyword"),
            "the C++-only keyword keeps its colour through the chain"
        );
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_html_style_injects_css_highlights() {
        let html = r#"<style>
.card { color: #336699; }
</style>
"#;

        let rope = Rope::from_str(html);
        let mut highlighter = SyntaxHighlighter::new("html");
        highlighter.update(None, &rope, None);

        let highlights = highlighter.match_styles(0..html.len());

        assert!(
            has_highlight_covering(&highlights, html, "color", "property"),
            "CSS property names inside style elements should be highlighted"
        );
        assert!(
            has_highlight_covering(&highlights, html, "#336699", "string.special"),
            "CSS color values inside style elements should be highlighted"
        );
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_html_script_injects_javascript_highlights() {
        let html = r#"<script>
const answer = 42;
console.log(answer);
</script>
"#;

        let rope = Rope::from_str(html);
        let mut highlighter = SyntaxHighlighter::new("html");
        highlighter.update(None, &rope, None);

        let highlights = highlighter.match_styles(0..html.len());

        assert!(
            has_highlight_covering(&highlights, html, "const", "keyword"),
            "JavaScript keywords inside script elements should be highlighted"
        );
        assert!(
            has_highlight_covering(&highlights, html, "answer", "variable"),
            "JavaScript identifiers inside script elements should be highlighted"
        );
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_kotlin_highlights_string_templates() {
        let kotlin = "fun greet(name: String) = \"hi $name, ${name.length}\"\n";

        let rope = Rope::from_str(kotlin);
        let mut highlighter = SyntaxHighlighter::new("kotlin");
        highlighter.update(None, &rope, None);

        let highlights = highlighter.match_styles(0..kotlin.len());

        assert!(
            has_highlight_covering(&highlights, kotlin, "fun", "keyword"),
            "Kotlin keywords should be highlighted"
        );
        assert!(
            has_highlight_covering(&highlights, kotlin, "$", "punctuation.special"),
            "A string template's `$` should be highlighted"
        );
        assert!(
            has_highlight_covering(&highlights, kotlin, "${", "punctuation.special"),
            "A string template's `${{` should be highlighted"
        );
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_markdown_fenced_code_injects_captured_language() {
        let markdown = "```rs\nfn first() {}\n```\n\n```rust\nfn second() {}\n```\n";
        let rope = Rope::from_str(markdown);
        let mut highlighter = SyntaxHighlighter::new("markdown");

        assert!(highlighter.update(None, &rope, None));

        let layers = highlighter.injection_layers.lock().unwrap();
        let rust_layers = layers
            .iter()
            .filter(|layer| layer.language_name.as_ref() == "rust")
            .collect::<Vec<_>>();
        assert_eq!(rust_layers.len(), 2);
        assert!(
            Arc::ptr_eq(
                &rust_layers[0].highlight_query,
                &rust_layers[1].highlight_query
            ),
            "fences using the same canonical language should share one highlight query"
        );
        drop(layers);

        let highlights = highlighter.match_styles(0..markdown.len());
        for function in ["first", "second"] {
            assert!(
                has_highlight_covering(&highlights, markdown, function, "function"),
                "Rust function {function:?} should be highlighted inside its fence"
            );
        }

        let theme = HighlightTheme::default_dark();
        let styles = highlighter.styles(&(0..markdown.len()), theme.as_ref());
        let keyword_start = markdown.find("fn first").unwrap();
        let keyword_color = theme.style("keyword").and_then(|style| style.color);
        assert!(styles.iter().any(|(range, style)| {
            range.start <= keyword_start
                && range.end >= keyword_start + 2
                && style.color == keyword_color
        }));
    }

    /// Injection layers are edited along with the text and reused as old
    /// trees. Every edit must highlight exactly like a from-scratch parse.
    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_incremental_injection_layers_match_fresh_parse() {
        fn point_at(text: &str, offset: usize) -> Point {
            let before = &text[..offset];
            let row = before.matches('\n').count();
            let column = offset - before.rfind('\n').map_or(0, |ix| ix + 1);
            Point::new(row, column)
        }

        let mut source = String::from(
            "# Title\n\nSome *emphasis* and `code`.\n\n```rust\nfn first() {}\n```\n\n\
             More **bold** text.\n\n```html\n<b>x</b>\n```\n",
        );
        let mut highlighter = SyntaxHighlighter::new("markdown");
        assert!(highlighter.update(None, &Rope::from_str(&source), None));

        let theme = HighlightTheme::default_dark();
        for (target, replacement) in [
            // Before every layer, shifting all of them.
            ("# Title", "# Longer title"),
            // Inside a fence.
            ("fn first", "fn renamed_first"),
            // Inside the combined inline text.
            ("*emphasis*", "*more emphasis*"),
            // Adds a new inline range to the combined layer.
            ("text.", "text with `span`."),
            // Inside the last fence, adding a line.
            ("<b>x</b>", "<i>y</i>\n<b>x</b>"),
            // A deletion before every layer.
            ("# Longer title\n\n", ""),
        ] {
            let start = source.find(target).expect("target should exist in source");
            let end = start + target.len();
            let new_source = format!("{}{}{}", &source[..start], replacement, &source[end..]);
            let new_end = start + replacement.len();
            let edit = InputEdit {
                start_byte: start,
                old_end_byte: end,
                new_end_byte: new_end,
                start_position: point_at(&source, start),
                old_end_position: point_at(&source, end),
                new_end_position: point_at(&new_source, new_end),
            };
            source = new_source;

            let rope = Rope::from_str(&source);
            assert!(highlighter.update(Some(edit), &rope, None));
            let mut fresh = SyntaxHighlighter::new("markdown");
            assert!(fresh.update(None, &rope, None));
            assert_eq!(
                highlighter.styles(&(0..rope.len()), theme.as_ref()),
                fresh.styles(&(0..rope.len()), theme.as_ref()),
                "styles differ after replacing {target:?} with {replacement:?}"
            );
        }
    }

    /// The injections query walks the whole tree. Past its budget the pass
    /// gives up, keeps the current layers and reports an incomplete update,
    /// so the caller moves the work to the background parse.
    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_injection_query_past_budget_keeps_layers() {
        let source = (0..500)
            .map(|i| format!("fn f{i}() {{ println!(\"{{}}\", {i}); }}\n"))
            .collect::<String>();
        let rope = Rope::from_str(&source);
        let mut highlighter = SyntaxHighlighter::new("rust");
        assert!(highlighter.update(None, &rope, None));
        let layer_count = highlighter.injection_layers.lock().unwrap().len();
        assert!(layer_count > 0, "every macro should inject a layer");

        let tree = highlighter.tree().cloned().unwrap();
        assert!(!highlighter.parse_injection_layers(&tree, None, Some(Duration::ZERO)));
        assert_eq!(
            highlighter.injection_layers.lock().unwrap().len(),
            layer_count
        );

        let data = highlighter.injection_parse_data().unwrap();
        let injections =
            SyntaxHighlighter::compute_injection_layers(data, &tree, &rope, None, None)
                .expect("an unbounded query completes");
        assert_eq!(injections.layers.len(), layer_count);
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_markdown_unknown_fence_language_does_not_allocate_layer() {
        let markdown = "```not-a-registered-language\nplain content\n```\n";
        let rope = Rope::from_str(markdown);
        let mut highlighter = SyntaxHighlighter::new("markdown");

        assert!(highlighter.update(None, &rope, None));
        assert!(
            highlighter
                .injection_layers
                .lock()
                .unwrap()
                .iter()
                .all(|layer| { layer.language_name.as_ref() != "not-a-registered-language" })
        );
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_markdown_fenced_code_highlights_blocks_beyond_previous_limit() {
        const FENCE_COUNT: usize = 384;
        const _: () = assert!(FENCE_COUNT <= MAX_NON_COMBINED_INJECTION_PARSES);
        let markdown = (0..FENCE_COUNT)
            .map(|i| format!("```rust\nfn function_{i}() {{}}\n```\n"))
            .collect::<String>();
        let rope = Rope::from_str(&markdown);
        let mut highlighter = SyntaxHighlighter::new("markdown");

        assert!(highlighter.update(None, &rope, None));
        assert_eq!(
            highlighter.injection_layers.lock().unwrap().len(),
            FENCE_COUNT
        );
        assert!(
            highlighter
                .injection_layers
                .lock()
                .unwrap()
                .iter()
                .all(|layer| layer.language_name.as_ref() == "rust")
        );

        let highlights = highlighter.match_styles(0..markdown.len());
        assert!(has_highlight_covering(
            &highlights,
            &markdown,
            "function_383",
            "function"
        ));
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_markdown_fenced_code_injection_layers_are_bounded() {
        const FENCE_COUNT: usize = MAX_NON_COMBINED_INJECTION_PARSES + 128;
        // The paragraph trails the fences so the combined match is only reached
        // once the non-combined budget is already exhausted.
        let markdown = format!(
            "{}\nparagraph *inline*\n",
            (0..FENCE_COUNT)
                .map(|i| format!("```rust\nfn function_{i}() {{}}\n```\n"))
                .collect::<String>()
        );
        let rope = Rope::from_str(&markdown);
        let mut highlighter = SyntaxHighlighter::new("markdown");

        assert!(highlighter.update(None, &rope, None));
        assert_eq!(
            highlighter
                .injection_layers
                .lock()
                .unwrap()
                .iter()
                .filter(|layer| layer.language_name.as_ref() == "rust")
                .count(),
            MAX_NON_COMBINED_INJECTION_PARSES
        );
        assert!(
            highlighter
                .injection_layers
                .lock()
                .unwrap()
                .iter()
                .any(|layer| layer.language_name.as_ref() == "markdown_inline"),
            "the non-combined budget should not starve combined injection layers"
        );

        let highlights = highlighter.match_styles(0..markdown.len());
        assert!(has_highlight_covering(
            &highlights,
            &markdown,
            "function_0",
            "function"
        ));
        assert!(
            !has_highlight_covering(
                &highlights,
                &markdown,
                &format!("function_{}", FENCE_COUNT - 1),
                "function"
            ),
            "fences past the budget are left unparsed until styles reaches them"
        );
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_markdown_deferred_fences_highlight_when_styled() {
        const DEFERRED: usize = MAX_DEFERRED_PARSES_PER_CALL + 64;
        const FENCE_COUNT: usize = MAX_NON_COMBINED_INJECTION_PARSES + DEFERRED;
        let markdown = (0..FENCE_COUNT)
            .map(|i| format!("```rust\nfn function_{i}() {{}}\n```\n"))
            .collect::<String>();
        let rope = Rope::from_str(&markdown);
        let mut highlighter = SyntaxHighlighter::new("markdown");
        assert!(highlighter.update(None, &rope, None));
        assert_eq!(
            highlighter.deferred_injections.lock().unwrap().len(),
            DEFERRED
        );

        let theme = HighlightTheme::default_dark();
        let keyword_color = theme.style("keyword").and_then(|style| style.color);
        let has_keyword_at = |styles: &[(Range<usize>, HighlightStyle)], offset: usize| {
            styles.iter().any(|(range, style)| {
                range.start <= offset && range.end >= offset + 2 && style.color == keyword_color
            })
        };

        // The last fence is past the parse budget, and `styles` parses it.
        let last = format!("fn function_{}", FENCE_COUNT - 1);
        let last_start = markdown.find(&last).unwrap();
        let tail = last_start..markdown.len();
        let styles = highlighter.styles(&tail, theme.as_ref());
        assert!(has_keyword_at(&styles, last_start));
        assert_eq!(
            highlighter.deferred_injections.lock().unwrap().len(),
            DEFERRED - 1
        );

        // One call parses a bounded number of deferred layers.
        let parsed = highlighter.parse_deferred_injections(&(0..markdown.len()));
        assert!(parsed > 0 && parsed <= MAX_DEFERRED_PARSES_PER_CALL);
        assert_eq!(
            highlighter.deferred_injections.lock().unwrap().len(),
            DEFERRED - 1 - parsed
        );
        let layers = highlighter.injection_layers.lock().unwrap();
        assert!(
            layers
                .windows(2)
                .all(|pair| pair[0].byte_range.start <= pair[1].byte_range.start)
        );
        drop(layers);

        // An edit before every fence shifts the deferred ones, and the tail
        // still highlights like a fresh parse.
        let edit = InputEdit {
            start_byte: 0,
            old_end_byte: 0,
            new_end_byte: 1,
            start_position: Point::new(0, 0),
            old_end_position: Point::new(0, 0),
            new_end_position: Point::new(1, 0),
        };
        let markdown = format!("\n{markdown}");
        let rope = Rope::from_str(&markdown);
        assert!(highlighter.update(Some(edit), &rope, None));
        let mut fresh = SyntaxHighlighter::new("markdown");
        assert!(fresh.update(None, &rope, None));
        let tail = (tail.start + 1)..markdown.len();
        let styles = highlighter.styles(&tail, theme.as_ref());
        assert!(has_keyword_at(&styles, tail.start));
        assert_eq!(styles, fresh.styles(&tail, theme.as_ref()));
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_php_combined_injection_closing_tags() {
        let php_code = r#"<?php
$x = 1;
?>
<html>
<body>
  <h1><?php echo "Hello"; ?></h1>
  <ul>
    <?php foreach ($items as $item): ?>
      <li><?php echo $item; ?></li>
    <?php endforeach; ?>
  </ul>
</body>
</html>
"#;

        let rope = Rope::from_str(php_code);
        let mut highlighter = SyntaxHighlighter::new("php");
        highlighter.update(None, &rope, None);

        let full_range = 0..php_code.len();
        let highlights = highlighter.match_styles(full_range);

        // Verify all closing HTML tags are highlighted
        let closing_tags = ["</h1>", "</li>", "</ul>", "</body>", "</html>"];
        for tag in closing_tags {
            let pos = php_code.find(tag).unwrap();
            let tag_name_start = pos + 2; // after "</"
            let tag_name_end = tag_name_start + tag.len() - 3; // before ">"

            let has_highlight = highlights
                .iter()
                .any(|item| item.range.start <= tag_name_start && item.range.end >= tag_name_end);

            assert!(
                has_highlight,
                "closing tag {} at byte {} should be highlighted",
                tag, pos
            );
        }
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_embedded_templates_inject_their_own_language() {
        for (lang, code, embedded) in [
            (
                "erb",
                "<% unless admin? %><b>Hi</b><% end %>",
                ["html", "ruby"],
            ),
            (
                "ejs",
                "<% if (admin) { %><b>Hi</b><% } %>",
                ["html", "javascript"],
            ),
        ] {
            let mut highlighter = SyntaxHighlighter::new(lang);
            highlighter.update(None, &Rope::from_str(code), None);
            let mut languages = highlighter
                .injection_layers
                .lock()
                .unwrap()
                .iter()
                .map(|layer| layer.language_name.to_string())
                .collect::<Vec<_>>();
            languages.sort();
            languages.dedup();
            assert_eq!(languages, embedded, "{lang}");
        }
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_markdown_inline_injection_layers_are_bounded() {
        let markdown = (0..(MAX_INJECTION_RANGES + 1024))
            .map(|i| format!("paragraph {i} *x*\n\n"))
            .collect::<String>();
        let rope = Rope::from_str(markdown.as_str());
        let mut highlighter = SyntaxHighlighter::new("markdown");

        assert!(highlighter.update(None, &rope, None));
        assert!(
            highlighter.injection_layers.lock().unwrap().len() <= 1,
            "markdown_inline should be combined instead of one layer per inline node"
        );

        if let Some(layer) = highlighter
            .injection_layers
            .lock()
            .unwrap()
            .iter()
            .find(|layer| layer.language_name.as_ref() == "markdown_inline")
        {
            assert!(layer.ranges.len() <= MAX_INJECTION_RANGES);
            assert!(injection_ranges_byte_count(&layer.ranges) <= MAX_INJECTION_BYTES);
        }

        let plain_markdown = (0..1024)
            .map(|i| format!("paragraph {i} plain\n\n"))
            .collect::<String>();
        let plain_rope = Rope::from_str(plain_markdown.as_str());
        let mut plain_highlighter = SyntaxHighlighter::new("markdown");

        assert!(plain_highlighter.update(None, &plain_rope, None));
        assert!(
            plain_highlighter
                .injection_layers
                .lock()
                .unwrap()
                .iter()
                .all(|layer| layer.language_name.as_ref() != "markdown_inline"),
            "plain inline ranges should not create markdown_inline injection layers"
        );
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_markdown_inline_injection_without_timeout_runs_to_completion() {
        fn emphasis_of_b(markdown: &str) -> Option<gpui::FontStyle> {
            let rope = Rope::from_str(markdown);
            let mut highlighter = SyntaxHighlighter::new("markdown");
            assert!(highlighter.update(None, &rope, None));
            let b = markdown.find("*b*").unwrap() + 1;
            let theme = HighlightTheme::default_dark();
            highlighter.styles(&(b..b + 1), theme.as_ref())[0]
                .1
                .font_style
        }

        let heading = "# A *b* c\n\n";
        assert_eq!(emphasis_of_b(heading), Some(gpui::FontStyle::Italic));

        // 3000 inline ranges, 180 KB: under the injection count and size
        // limits, but a parse of the combined inline layer well over
        // `INJECTION_PARSE_TIMEOUT`. Without a timeout it must still finish.
        let paragraph = "Some *text* with `code` and a [link](https://example.com).\n\n";
        let long = format!("{heading}{}", paragraph.repeat(3000));
        assert_eq!(emphasis_of_b(&long), Some(gpui::FontStyle::Italic));
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_markdown_inline_code_spans_in_list_items() {
        let markdown = "- `one`\n- `two`\n- `three`\n\nLater `four`\n";
        let rope = Rope::from_str(markdown);
        let mut highlighter = SyntaxHighlighter::new("markdown");
        highlighter.update(None, &rope, None);

        let highlights = highlighter.match_styles(0..markdown.len());
        for text in ["one", "two", "three", "four"] {
            assert!(
                has_highlight_covering(&highlights, markdown, text, "text.code.span"),
                "{text:?} should be highlighted as a code span"
            );
        }

        let prose_start = markdown.find("Later").unwrap();
        let prose_end = prose_start + "Later".len();
        assert!(
            !highlights.iter().any(|item| {
                item.name.as_ref() == "text.code.span"
                    && item.range.start <= prose_start
                    && item.range.end >= prose_end
            }),
            "plain prose after the list should not be highlighted as a code span"
        );
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_highlight_allow_overlap_property_combines_nested_captures() {
        let markdown = "This has **_bold and italic_** and **bold _with_ italic** text.";
        let rope = Rope::from_str(markdown);
        let mut highlighter = SyntaxHighlighter::new("markdown");
        highlighter.update(None, &rope, None);

        let theme = HighlightTheme::default_dark();
        let styles = highlighter.styles(&(0..markdown.len()), theme.as_ref());
        for text in ["bold and italic", "with"] {
            let start = markdown.find(text).unwrap();
            let end = start + text.len();

            assert!(
                styles.iter().any(|(range, style)| {
                    range.start <= start
                        && range.end >= end
                        && style.font_weight == Some(gpui::FontWeight::BOLD)
                        && style.font_style == Some(gpui::FontStyle::Italic)
                }),
                "{text:?} should combine bold and italic styles"
            );
        }

        let highlights = highlighter.match_styles(0..markdown.len());
        let delimiter_start = markdown.find("_with_").unwrap();
        let delimiter_end = delimiter_start + "_".len();

        assert!(
            highlights.iter().any(|item| {
                item.name.as_ref() == "punctuation.delimiter"
                    && item.range.start <= delimiter_start
                    && item.range.end >= delimiter_end
            }),
            "overlap-enabled captures should not hide nested delimiter highlights"
        );
    }

    #[test]
    fn test_unique_styles() {
        let red = color_style(gpui::red());
        let green = color_style(gpui::green());
        let blue = color_style(gpui::blue());
        let clean = HighlightStyle::default();

        assert_unique_styles(
            0..65,
            vec![
                (2..10, clean),
                (2..10, clean),
                (5..11, red),
                (2..6, clean),
                (10..15, green),
                (15..30, clean),
                (29..35, blue),
                (35..40, green),
                (45..60, blue),
            ],
            vec![
                (0..5, clean),
                (5..6, red),
                (6..10, red),
                (10..11, green),
                (11..15, green),
                (15..29, clean),
                (29..30, blue),
                (30..35, blue),
                (35..40, green),
                (40..45, clean),
                (45..60, blue),
                (60..65, clean),
            ],
        );

        assert_unique_styles(
            0..10,
            vec![(2..2, red), (4..6, green)],
            vec![(0..4, clean), (4..6, green), (6..10, clean)],
        );
    }

    #[test]
    fn test_unique_styles_matches_reference_sweep() {
        use std::collections::BTreeSet;

        fn reference_unique_styles(
            total_range: &Range<usize>,
            styles: Vec<(Range<usize>, HighlightStyle)>,
        ) -> Vec<(Range<usize>, HighlightStyle)> {
            let styles: Vec<_> = styles
                .into_iter()
                .filter(|(range, _)| !range.is_empty())
                .collect();
            if styles.is_empty() {
                return styles;
            }
            let mut intervals: Vec<(usize, bool, usize)> = Vec::with_capacity(styles.len() * 2 + 2);
            for (i, (range, _)) in styles.iter().enumerate() {
                intervals.push((range.start, true, i));
                intervals.push((range.end, false, i));
            }
            intervals.push((total_range.start, true, usize::MAX));
            intervals.push((total_range.end, false, usize::MAX));
            intervals.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

            let mut significant_intervals: BTreeSet<usize> = BTreeSet::new();
            for (range, _) in &styles {
                significant_intervals.insert(range.end);
            }

            let mut result: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
            let mut active_styles: Vec<usize> = Vec::new();
            let mut last_pos = total_range.start;

            for (pos, is_start, style_idx) in intervals {
                let is_boundary = style_idx == usize::MAX;
                if pos > last_pos {
                    let combined_style = if active_styles.is_empty() {
                        HighlightStyle::default()
                    } else {
                        let mut combined = HighlightStyle::default();
                        for &idx in &active_styles {
                            merge_highlight_style(&mut combined, &styles[idx].1);
                        }
                        combined
                    };
                    result.push((last_pos..pos, combined_style));
                }
                if !is_boundary {
                    if is_start {
                        active_styles.push(style_idx);
                    } else {
                        active_styles.retain(|&i| i != style_idx);
                    }
                }
                last_pos = pos;
            }

            let mut merged: Vec<(Range<usize>, HighlightStyle)> = Vec::with_capacity(result.len());
            for (range, style) in result {
                if let Some((last_range, last_style)) = merged.last_mut()
                    && last_range.end == range.start
                    && *last_style == style
                    && !significant_intervals.contains(&range.start)
                {
                    last_range.end = range.end;
                    continue;
                }
                merged.push((range, style));
            }
            merged
        }

        let bold = HighlightStyle {
            font_weight: Some(gpui::FontWeight::BOLD),
            ..Default::default()
        };
        let italic = HighlightStyle {
            font_style: Some(gpui::FontStyle::Italic),
            ..Default::default()
        };
        let palette = [
            HighlightStyle::default(),
            color_style(gpui::red()),
            color_style(gpui::green()),
            color_style(gpui::blue()),
            bold,
            italic,
        ];

        // Deterministic xorshift64 fuzz across overlapping, nested, touching,
        // duplicate, empty, and out-of-range inputs.
        let mut seed = 0x5EED_CAFE_BABEu64;
        let mut next_u64 = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        for case in 0..200 {
            let total_start = (next_u64() % 12) as usize;
            let total_end = total_start + (next_u64() % 48) as usize;
            let total_range = total_start..total_end;
            let count = (next_u64() % 24) as usize;
            let mut input = Vec::with_capacity(count);
            for _ in 0..count {
                let a = (next_u64() % 64) as usize;
                let b = a + (next_u64() % 20) as usize;
                let style = palette[(next_u64() as usize) % palette.len()];
                input.push((a..b, style));
            }

            let expected = reference_unique_styles(&total_range, input.clone());
            let actual = unique_styles(&total_range, input);
            assert_eq!(actual, expected, "mismatch on fuzz case {case}");
        }
    }

    #[test]
    fn test_fast_char_boundary_matches_clip_offset() {
        let ascii = Rope::from("fn main() { println!(\"hello\"); }\n".repeat(40).as_str());
        let unicode = Rope::from(
            "// café 中文 🚀 emoji ✨\nlet text = \"你好世界🎉\";\n"
                .repeat(40)
                .as_str(),
        );

        for rope in [&ascii, &unicode] {
            let mut fast = FastCharBoundary::new(rope);
            for offset in 0..=(rope.len() + 8) {
                assert_eq!(
                    fast.clip(offset, Bias::Left),
                    rope.clip_offset(offset, Bias::Left),
                    "Bias::Left mismatch at offset {offset}"
                );
                assert_eq!(
                    fast.clip(offset, Bias::Right),
                    rope.clip_offset(offset, Bias::Right),
                    "Bias::Right mismatch at offset {offset}"
                );
            }
            // Reverse order exercises backward chunk switches.
            for offset in (0..=(rope.len() + 8)).rev() {
                assert_eq!(
                    fast.clip(offset, Bias::Left),
                    rope.clip_offset(offset, Bias::Left)
                );
            }
        }
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_styles_cache_handles_theme_switch_edits_and_injections() {
        struct CustomResolver;
        impl gpui_base::input::HighlightStyleResolver for CustomResolver {
            fn style(&self, name: &str) -> Option<HighlightStyle> {
                match name {
                    "keyword" => Some(color_style(gpui::red())),
                    "function" => Some(color_style(gpui::green())),
                    "string" => Some(color_style(gpui::blue())),
                    _ => None,
                }
            }
        }

        let source = "# Heading *italic*\n\n```rust\nfn alpha() { let s = \"hi\"; }\n```\n\n\
                      ```rust\nfn beta() { let t = \"yo\"; }\n```\n\n\
                      ```json\n{\"k\": \"v\"}\n```\n";
        let rope = Rope::from_str(source);
        let mut highlighter = SyntaxHighlighter::new("markdown");
        assert!(highlighter.update(None, &rope, None));

        let dark = HighlightTheme::default_dark();
        let light = HighlightTheme::default_light();
        let custom = CustomResolver;
        let full = 0..rope.len();

        // Populate cache with dark theme, then verify cache hit with dark,
        // light, and custom resolvers all match a fresh highlighter.
        let mut fresh = SyntaxHighlighter::new("markdown");
        assert!(fresh.update(None, &rope, None));

        let first_dark = highlighter.styles(&full, dark.as_ref());
        assert_eq!(first_dark, fresh.styles(&full, dark.as_ref()));
        assert_eq!(highlighter.styles(&full, dark.as_ref()), first_dark);
        assert_eq!(
            highlighter.styles(&full, light.as_ref()),
            fresh.styles(&full, light.as_ref())
        );
        assert_eq!(
            highlighter.styles(&full, &custom),
            fresh.styles(&full, &custom)
        );

        // Scrolling to a sub-range and back keeps exact results.
        let sub = source.find("```rust").unwrap()..source.find("```json").unwrap();
        assert_eq!(
            highlighter.styles(&sub, dark.as_ref()),
            fresh.styles(&sub, dark.as_ref())
        );
        assert_eq!(highlighter.styles(&full, dark.as_ref()), first_dark);

        // Editing invalidates cached captures immediately.
        let edited = source.replace("fn alpha()", "fn renamed_alpha()");
        let edited_rope = Rope::from_str(&edited);
        assert!(highlighter.update(None, &edited_rope, None));
        let mut fresh_edited = SyntaxHighlighter::new("markdown");
        assert!(fresh_edited.update(None, &edited_rope, None));
        assert_eq!(
            highlighter.styles(&(0..edited_rope.len()), dark.as_ref()),
            fresh_edited.styles(&(0..edited_rope.len()), dark.as_ref())
        );

        // `edit_tree` without reparse also invalidates cached captures.
        let stale_rope = Rope::from_str("# 你好世界\n");
        highlighter.edit_tree(None, &stale_rope);
        let stale_styles = highlighter.styles(&(0..stale_rope.len()), dark.as_ref());
        for (range, _) in &stale_styles {
            assert!(
                stale_rope.is_char_boundary(range.start) && stale_rope.is_char_boundary(range.end)
            );
        }
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_styles_cache_invalidates_after_deferred_injection_parse() {
        const DEFERRED: usize = MAX_DEFERRED_PARSES_PER_CALL + 16;
        const FENCE_COUNT: usize = MAX_NON_COMBINED_INJECTION_PARSES + DEFERRED;
        let markdown = (0..FENCE_COUNT)
            .map(|i| format!("```rust\nfn func_{i}() {{}}\n```\n"))
            .collect::<String>();
        let rope = Rope::from_str(&markdown);
        let mut highlighter = SyntaxHighlighter::new("markdown");
        assert!(highlighter.update(None, &rope, None));

        let theme = HighlightTheme::default_dark();
        let full = 0..markdown.len();

        // First call parses one batch of deferred layers; second call parses
        // the remaining batch and must invalidate the cached captures for `full`.
        let first = highlighter.styles(&full, theme.as_ref());
        let second = highlighter.styles(&full, theme.as_ref());
        assert_ne!(
            first, second,
            "second call parsing remaining deferred layers must not serve stale cached captures"
        );

        let last_fn = markdown
            .find(&format!("fn func_{}", FENCE_COUNT - 1))
            .unwrap();
        let keyword_color = theme.style("keyword").and_then(|s| s.color);
        assert!(second.iter().any(|(range, style)| {
            range.start <= last_fn && range.end >= last_fn + 2 && style.color == keyword_color
        }));
    }
    #[test]
    fn values_dropped_in_the_background_are_freed_on_another_thread() {
        struct ReportsDropThread(std::sync::mpsc::Sender<std::thread::ThreadId>);
        impl Drop for ReportsDropThread {
            fn drop(&mut self) {
                let _ = self.0.send(std::thread::current().id());
            }
        }

        let (sender, receiver) = std::sync::mpsc::channel();
        super::drop_in_background(ReportsDropThread(sender));
        let dropped_on = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_ne!(dropped_on, std::thread::current().id());
    }

    #[cfg(feature = "tree-sitter-languages")]
    fn apply_replacement_edit(source: &mut String, target: &str, replacement: &str) -> InputEdit {
        fn point_at(text: &str, offset: usize) -> Point {
            let before = &text[..offset];
            let row = before.matches('\n').count();
            let column = offset - before.rfind('\n').map_or(0, |ix| ix + 1);
            Point::new(row, column)
        }

        let start = source.find(target).expect("target should exist in source");
        let end = start + target.len();
        let new_source = format!("{}{}{}", &source[..start], replacement, &source[end..]);
        let new_end = start + replacement.len();
        let edit = InputEdit {
            start_byte: start,
            old_end_byte: end,
            new_end_byte: new_end,
            start_position: point_at(source, start),
            old_end_position: point_at(source, end),
            new_end_position: point_at(&new_source, new_end),
        };
        *source = new_source;
        edit
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_incremental_injection_patching_matches_fresh_parse_across_languages() {
        let theme = HighlightTheme::default_dark();
        let cases: &[(&str, &str, &[(&str, &str)])] = &[
            (
                "rust",
                "fn a() {\n    let x = 1; println!(\"hi {}\", x);\n    outer!(inner!(1 + 2));\n    foo(3);\n}\n",
                &[
                    // Same-line edit before macro (column shift)
                    ("let x = 1;", "let x = 100;"),
                    // Edit inside macro
                    ("\"hi {}\"", "\"hello {}\""),
                    // Edit at exact right boundary of macro token_tree
                    ("x);", "x) ;"),
                    // Create a new macro from a call
                    ("foo(3)", "foo!(3)"),
                    // Edit inside nested macro
                    ("1 + 2", "10 + 20"),
                    // Delete a macro back into a call
                    ("foo!(3)", "foo(3)"),
                ],
            ),
            (
                "markdown",
                "# Title\n\nPlain prose line.\n\n```rust\nfn one() {}\n```\n\nSome *italic* text.\n\n```\nfn untagged() {}\n```\n",
                &[
                    // Change fence language info string without touching body
                    ("```rust", "```python"),
                    // Add language to previously untagged fence
                    ("```\nfn untagged", "```rust\nfn untagged"),
                    // Remove language from fence
                    ("```python", "```"),
                    // Add markdown inline trigger to previously plain paragraph
                    ("Plain prose line.", "Plain `code` line."),
                    // Remove inline trigger from paragraph
                    ("Some *italic* text.", "Some italic text."),
                    // Edit inside fence body
                    ("fn untagged()", "fn tagged_fn()"),
                    // Add thematic_break frontmatter at start of document
                    ("# Title", "---\nkey: val\n---\n\n# Title"),
                    // Remove thematic_break frontmatter
                    ("---\nkey: val\n---\n\n", ""),
                ],
            ),
            (
                "javascript",
                "const a = 1;\n/** @param {number} x */\nfunction f(x) { return foo`body { color: red; }`; }\n",
                &[
                    // Edit outside any injection
                    ("const a = 1;", "const a = 42;"),
                    // Edit inside JSDoc
                    ("{number}", "{string}"),
                    // Break JSDoc into plain block comment
                    ("/**", "/*"),
                    // Restore JSDoc
                    ("/* @param", "/** @param"),
                    // Turn untagged template into CSS injection
                    ("foo`", "css`"),
                    // Switch CSS injection to SQL injection
                    ("css`", "sql`"),
                ],
            ),
            (
                "php",
                "<?php $x = 1; ?>\n<div><?php echo $x; ?></div>\n<?php\n/* note */\n$s = <<<HTML\n<b>hi</b>\nHTML;\n",
                &[
                    // Edit PHP outside HTML
                    ("$x = 1;", "$x = 2;"),
                    // Edit combined HTML
                    ("<div>", "<section>"),
                    ("</div>", "</section>"),
                    // Edit inside heredoc
                    ("<b>hi</b>", "<i>bye</i>"),
                ],
            ),
        ];

        for &(lang, initial, edits) in cases {
            let mut source = initial.to_string();
            let mut hl = SyntaxHighlighter::new(lang);
            assert!(hl.update(None, &Rope::from_str(&source), None));

            for &(target, replacement) in edits {
                let edit = apply_replacement_edit(&mut source, target, replacement);
                let rope = Rope::from_str(&source);
                assert!(hl.update(Some(edit), &rope, None));

                let mut fresh = SyntaxHighlighter::new(lang);
                assert!(fresh.update(None, &rope, None));
                assert_eq!(
                    hl.styles(&(0..rope.len()), theme.as_ref()),
                    fresh.styles(&(0..rope.len()), theme.as_ref()),
                    "{lang}: styles differ after replacing {target:?} with {replacement:?}"
                );
            }
        }
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_dirty_layer_persists_across_edit_tree_and_distant_update() {
        let mut source = String::from(
            "fn first() { println!(\"alpha\"); }\n\
             fn middle() { println!(\"beta\"); }\n\
             fn last() { println!(\"gamma\"); }\n",
        );
        let mut hl = SyntaxHighlighter::new("rust");
        assert!(hl.update(None, &Rope::from_str(&source), None));

        // Edit inside the first macro via `edit_tree` (no reparse yet, as on >256 KB
        // files or after a timed-out parse).
        let edit1 = apply_replacement_edit(&mut source, "\"alpha\"", "12345");
        let rope1 = Rope::from_str(&source);
        hl.edit_tree(Some(edit1), &rope1);

        // Now perform a distant edit inside the last macro and complete the parse.
        // The first macro must still be recognized as dirty and re-parsed.
        let edit2 = apply_replacement_edit(&mut source, "\"gamma\"", "\"omega\"");
        let rope2 = Rope::from_str(&source);
        assert!(hl.update(Some(edit2), &rope2, None));

        let theme = HighlightTheme::default_dark();
        let mut fresh = SyntaxHighlighter::new("rust");
        assert!(fresh.update(None, &rope2, None));
        assert_eq!(
            hl.styles(&(0..rope2.len()), theme.as_ref()),
            fresh.styles(&(0..rope2.len()), theme.as_ref()),
            "dirty layer from earlier `edit_tree` must be re-parsed on subsequent update"
        );
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_sync_budget_includes_layer_parse_time() {
        // 512 macros that take tens of milliseconds to parse from scratch.
        let source = (0..512)
            .map(|i| {
                format!(
                    "fn f_{i}(a: usize) {{ call_{i}!(let x = a + {i}; let y = x * 2; x + y); }}\n"
                )
            })
            .collect::<String>();
        let rope = Rope::from_str(&source);
        let mut hl = SyntaxHighlighter::new("rust");
        assert!(hl.update(None, &rope, None));
        let tree = hl.tree().cloned().unwrap();

        // Build fresh parse data with NO reusable old layers so every match must parse.
        let mut data = hl.injection_parse_data().unwrap();
        data.old_layers.clear();
        INJECTION_LAYER_PARSES.with(|parses| parses.set(0));
        let result = SyntaxHighlighter::compute_injection_layers(
            data,
            &tree,
            &rope,
            Some(INJECTION_PARSE_TIMEOUT),
            Some(Duration::from_micros(50)),
        );
        assert!(
            result.is_none(),
            "cold parse of 512 macros must abort once total time exceeds query_budget"
        );
        // Count the layers parsed rather than timing the pass: wall time on
        // shared CI runners varies too much for a millisecond bound.
        let parses = INJECTION_LAYER_PARSES.with(Cell::get);
        assert!(
            parses <= 8,
            "budget abort should stop parsing layers promptly, not parse all 512 (parsed {parses})"
        );
    }

    #[test]
    #[cfg(feature = "tree-sitter-languages")]
    fn test_deferred_prefix_index_serves_tail_cache_and_parses_on_scroll() {
        const DEFERRED: usize = 64;
        const FENCE_COUNT: usize = MAX_NON_COMBINED_INJECTION_PARSES + DEFERRED;
        let mut markdown = (0..FENCE_COUNT)
            .map(|i| format!("```rust\nfn func_{i}() {{}}\n```\n"))
            .collect::<String>();
        let tail_start = markdown.len();
        markdown.push_str("\n# Tail Heading\nPlain tail text.\n");

        let rope = Rope::from_str(&markdown);
        let mut hl = SyntaxHighlighter::new("markdown");
        assert!(hl.update(None, &rope, None));
        assert_eq!(hl.deferred_injections.lock().unwrap().len(), DEFERRED);

        let theme = HighlightTheme::default_dark();
        let tail = tail_start..markdown.len();

        // Styling the tail leaves all deferred entries intact and populates the cache.
        let tail_styles_1 = hl.styles(&tail, theme.as_ref());
        assert_eq!(hl.deferred_injections.lock().unwrap().len(), DEFERRED);
        let gen_after_tail = hl.generation.load(Ordering::Acquire);
        let tail_styles_2 = hl.styles(&tail, theme.as_ref());
        assert_eq!(tail_styles_1, tail_styles_2);
        assert_eq!(hl.generation.load(Ordering::Acquire), gen_after_tail);

        // Scrolling back onto the last deferred fence parses it via the prefix index.
        let last_fn = markdown
            .find(&format!("fn func_{}", FENCE_COUNT - 1))
            .unwrap();
        let fence_range = last_fn..(last_fn + 24).min(markdown.len());
        let fence_styles = hl.styles(&fence_range, theme.as_ref());
        assert_eq!(hl.deferred_injections.lock().unwrap().len(), DEFERRED - 1);
        let keyword_color = theme.style("keyword").and_then(|s| s.color);
        assert!(fence_styles.iter().any(|(range, style)| {
            range.start <= last_fn && range.end >= last_fn + 2 && style.color == keyword_color
        }));
    }
}
