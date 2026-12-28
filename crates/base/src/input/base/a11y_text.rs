//! An input's or a text view's text as AccessKit text runs.
//!
//! AccessKit gives an assistive client a field's text, caret and selection only when the
//! field's node has `Role::TextRun` children (`accesskit_consumer` `supports_text_ranges`):
//! the macOS adapter then answers `AXNumberOfCharacters`, `AXSelectedTextRange` and the text
//! range calls, the AT-SPI adapter offers the Text interface, and the UIA adapter offers the
//! Text pattern. Without runs a screen reader cannot read what was typed.
//!
//! The runs are captured at render time from the editor's text and active selection and
//! pushed as synthetic children with `a11y_synthetic_children`. A character is a grapheme
//! cluster, as the editor moves its caret. Character positions come from the previous frame's
//! layout and are given only while that layout is as long as the current text; otherwise the
//! next frame brings them. A multi-line editor gets one run per line (a line keeps its line
//! break), without character positions: its layout covers only the visible, possibly wrapped,
//! lines.
use super::{
    InputBaseState,
    kind::InputModeKind,
    rope_ext::{next_grapheme_boundary, previous_grapheme_boundary},
};
use crate::input::{FoldRange, Rope, RopeExt as _};
use gpui::{Bounds, Context, Pixels, Window, accesskit, point, px};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    rc::Rc,
};
use sum_tree::Bias;
use unicode_segmentation::UnicodeSegmentation as _;

/// Multi-line editors above this many UTF-8 bytes expose only an excerpt around
/// the caret, without the full value or whole-document SetValue, so assistive
/// technology does not copy multi-megabyte documents every frame (#4086).
pub(super) const FULL_ACCESSIBILITY_TEXT_LIMIT: usize = 1024 * 1024;

// Keep the number of possible text nodes bounded even for mostly empty lines.
const MAX_ACCESSIBILITY_EXCERPT_BYTES: usize = 4 * 1024;

/// Hidden buffer bytes and the offset where the next visible line starts
/// in the text given to the client.
struct Hidden {
    bytes: Range<usize>,
    visible: usize,
}

static NO_FOLDS: A11yFolds = A11yFolds {
    revision: 0,
    version: 0,
    key: 0,
    hidden: Vec::new(),
};

pub(super) struct A11yFolds {
    revision: u64,
    version: usize,
    key: u64,
    hidden: Vec<Hidden>,
}

impl A11yFolds {
    fn new<M: InputModeKind>(state: &InputBaseState<M>) -> Self {
        let folds = state.display_map.folded_ranges();
        let mut hidden: Vec<Hidden> = Vec::new();
        let mut skipped = 0;
        for fold in folds {
            let Range { start, end } = state.hidden_bytes(fold);
            if start >= end {
                continue;
            }
            // Merge touching spans so a hidden caret goes back to a visible header.
            if let Some(last) = hidden.last_mut()
                && start <= last.bytes.end
            {
                skipped += end.saturating_sub(last.bytes.end);
                last.bytes.end = last.bytes.end.max(end);
            } else {
                hidden.push(Hidden {
                    bytes: start..end,
                    visible: start - skipped,
                });
                skipped += end - start;
            }
        }
        // An edit outside the folds can bump the version. Keep node ids
        // stable while the same lines are folded.
        let mut hasher = DefaultHasher::new();
        folds.hash(&mut hasher);
        Self {
            revision: state.document_revision,
            version: state.display_map.fold_version(),
            key: hasher.finish(),
            hidden,
        }
    }

    fn visible_offset(&self, text: &Rope, offset: usize) -> usize {
        let ix = self.hidden.partition_point(|h| h.bytes.start <= offset);
        let Some(last) = self.hidden[..ix].last() else {
            return offset;
        };
        if offset < last.bytes.end {
            let header = previous_grapheme_boundary(text, last.bytes.start);
            last.visible - (last.bytes.start - header)
        } else {
            last.visible + (offset - last.bytes.end)
        }
    }

    fn buffer_offset(&self, offset: usize) -> usize {
        let ix = self.hidden.partition_point(|h| h.visible <= offset);
        self.hidden[..ix]
            .last()
            .map_or(offset, |last| last.bytes.end + (offset - last.visible))
    }

    /// Copy only the visible spans intersecting the requested excerpt.
    fn slice(&self, text: &Rope, bytes: Range<usize>) -> String {
        let mut start = self.buffer_offset(bytes.start);
        let mut result = String::with_capacity(bytes.len());
        let ix = self.hidden.partition_point(|h| h.visible <= bytes.start);
        for span in &self.hidden[ix..] {
            if span.visible >= bytes.end {
                break;
            }
            result.extend(text.slice(start..span.bytes.start).chunks());
            start = span.bytes.end;
        }
        let end = start + (bytes.len() - result.len());
        result.extend(text.slice(start..end).chunks());
        result
    }
}

impl<M: InputModeKind> InputBaseState<M> {
    fn accessibility_text_limit(&self) -> Option<usize> {
        self.is_multi_line()
            .then_some(FULL_ACCESSIBILITY_TEXT_LIMIT)
    }

    fn exposes_full_accessibility_text(&self) -> bool {
        self.accessibility_text_limit()
            .is_none_or(|limit| self.text.len() <= limit)
    }

    // The first and last lines of a fold stay visible.
    fn hidden_bytes(&self, fold: &FoldRange) -> Range<usize> {
        let first = fold.start_line.saturating_add(1);
        self.text.line_start_offset(first)..self.text.line_start_offset(fold.end_line)
    }

    pub(super) fn allows_accessibility_set_value(&self) -> bool {
        self.is_editable()
            && self.exposes_full_accessibility_text()
            && self
                .display_map
                .folded_ranges()
                .iter()
                .all(|fold| self.hidden_bytes(fold).is_empty())
    }

    fn refresh_accessibility_folds(&mut self) {
        if self.display_map.folded_ranges().is_empty() {
            self.a11y_folds = None;
        } else if self.a11y_folds.as_ref().is_none_or(|folds| {
            folds.revision != self.document_revision
                || folds.version != self.display_map.fold_version()
        }) {
            self.a11y_folds = Some(Box::new(A11yFolds::new(self)));
        }
    }

    /// The value and runs describe the same text, with folded lines left out.
    pub(super) fn accessibility_text(
        &mut self,
        window: &Window,
    ) -> (Option<String>, Option<A11yTextRuns>) {
        if !self
            .accessibility
            .as_ref()
            .is_some_and(|a| a.value_exposed())
            || self.masked
        {
            return (None, None);
        }
        let active = window.is_a11y_active();
        if !active && !cfg!(feature = "test-support") {
            return (None, None);
        }
        self.refresh_accessibility_folds();
        let folds = self.a11y_folds.as_deref().unwrap_or(&NO_FOLDS);
        let value = self.exposes_full_accessibility_text().then(|| {
            if folds.hidden.is_empty() {
                self.text.to_string()
            } else {
                folds.slice(
                    &self.text,
                    0..folds.visible_offset(&self.text, self.text.len()),
                )
            }
        });
        if !active {
            return (value, None);
        }
        let range = self.selected_range();
        let selection = if self.is_selection_reversed() {
            (range.end, range.start)
        } else {
            (range.start, range.end)
        };
        let selection = map_ends(selection, |offset| folds.visible_offset(&self.text, offset));
        let scale = window.scale_factor();
        let mut runs = match value.as_deref() {
            None => {
                let runs = capture_excerpt(
                    &self.text,
                    folds,
                    selection,
                    FULL_ACCESSIBILITY_TEXT_LIMIT,
                    scale,
                );
                self.a11y_text_cache = None;
                runs
            }
            Some(text) if self.is_multi_line() => {
                A11yTextCache::runs(&mut self.a11y_text_cache, text, Some(selection), folds.key)
            }
            Some(text) => self.single_line_runs(text, selection, scale),
        };
        if let Some(runs) = &mut runs {
            runs.fold_key = folds.key;
        }
        (value, runs)
    }

    fn single_line_runs(
        &self,
        text: &str,
        selection: (usize, usize),
        scale: f32,
    ) -> Option<A11yTextRuns> {
        // A previous layout of another length is not of this text. One of the same length is
        // taken for it, which can be wrong until the next frame after an edit.
        let layout = self.last_layout.as_ref().filter(|layout| {
            layout.lines.len() == 1
                && layout.visible_line_byte_offsets.first() == Some(&0)
                && layout.lines[0].len() == text.len()
        });
        let Some((layout, bounds)) = layout.zip(self.last_bounds) else {
            return A11yTextRuns::capture(text, Some(selection), scale, |_| None);
        };
        let edge = |offset| {
            let (_, _, position) = self.line_and_position_for_offset(offset);
            Some(bounds.origin + position?)
        };
        // Each character starts where the one before it ends.
        let mut last = None;
        A11yTextRuns::capture(text, Some(selection), scale, |bytes| {
            let start = last.take().or_else(|| edge(bytes.start))?;
            let end = edge(bytes.end)?;
            last = Some(end);
            let end = end + point(px(0.), layout.line_height);
            Some(Bounds::from_corners(start, end))
        })
    }

    /// Select what an assistive client asks for, in positions of the runs it was `given`.
    /// Reuse the lines of a full multi-line field. Only excerpts and single lines need
    /// to be captured again.
    pub(super) fn handle_accessibility_set_text_selection(
        &mut self,
        data: Option<&accesskit::ActionData>,
        given: Option<GivenRuns>,
        cx: &mut Context<Self>,
    ) {
        let (Some(accesskit::ActionData::SetTextSelection(selection)), Some(given)) = (data, given)
        else {
            return;
        };
        // The positions mean nothing in a text that changed after its runs were given, and
        // a composition has a caret of its own.
        if self.document_revision != given.revision || self.masked || self.is_composing() {
            return;
        }
        self.refresh_accessibility_folds();
        let folds = self.a11y_folds.as_deref().unwrap_or(&NO_FOLDS);
        if folds.key != given.fold_key {
            return;
        }
        let cache = self.a11y_text_cache.as_ref().filter(|cache| {
            given.start == 0 && given.end == cache.text.len() && given.fold_key == cache.fold_key
        });
        // The caret may have moved since, so use the exact excerpt the client saw.
        let runs = if cache.is_none() {
            capture_range(&self.text, folds, given.start..given.end, None, 1.)
        } else {
            None
        };
        let offset_of = |position| {
            let offset = match cache {
                Some(cache) => cache.byte_offset(given.first_node, position)?,
                None => runs.as_ref()?.byte_offset(given.first_node, position)?,
            };
            let offset = folds.buffer_offset(offset);
            if cache.is_some() {
                return Some(offset);
            }
            // An excerpt can start or end inside a character.
            let previous = previous_grapheme_boundary(&self.text, offset);
            if next_grapheme_boundary(&self.text, previous) == offset {
                Some(offset)
            } else {
                Some(previous)
            }
        };
        let (Some(anchor), Some(focus)) = map_ends((selection.anchor, selection.focus), offset_of)
        else {
            return;
        };
        let range = anchor.min(focus)..anchor.max(focus);
        self.set_selected_range_with_direction(range, focus < anchor, cx);
        self.scroll_to(self.cursor(), None, cx);
    }
}

fn capture_excerpt(
    text: &Rope,
    folds: &A11yFolds,
    (anchor, focus): (usize, usize),
    limit: usize,
    scale: f32,
) -> Option<A11yTextRuns> {
    let budget = limit.min(MAX_ACCESSIBILITY_EXCERPT_BYTES);
    let before = budget / 2;
    let clip = |offset, bias| {
        let buffer = folds.buffer_offset(offset);
        text.clip_offset(buffer, bias) - (buffer - offset)
    };
    let focus = clip(focus, Bias::Left);
    // Start on a step, so that the runs keep their nodes while the caret moves inside it.
    let step = (before / 2).max(1);
    let start = focus.saturating_sub(before).next_multiple_of(step);
    let start = clip(start, Bias::Right);
    let end = clip(focus.saturating_add(budget - before), Bias::Left);
    let selection = (anchor.clamp(start, end) - start, focus - start);
    capture_range(text, folds, start..end, Some(selection), scale)
}

/// The runs of `bytes` of the text, without geometry. `selection` counts from their start.
fn capture_range(
    text: &Rope,
    folds: &A11yFolds,
    bytes: Range<usize>,
    selection: Option<(usize, usize)>,
    scale: f32,
) -> Option<A11yTextRuns> {
    let excerpt = folds.slice(text, bytes.clone());
    let mut runs = A11yTextRuns::capture(&excerpt, selection, scale, |_| None)?;
    runs.bytes = bytes;
    Some(runs)
}

/// AccessKit's per-run lists hold `u8`s, so a run holds at most this many characters.
const RUN_CHARACTERS: usize = u8::MAX as usize;

/// One run's share of the field's text.
struct Run {
    text: String,
    character_lengths: Vec<u8>,
    word_starts: Vec<u8>,
    /// Each character's left edge and advance, in physical pixels, relative to `bounds.x0`.
    geometry: Option<(Vec<f32>, Vec<f32>)>,
    bounds: Option<accesskit::Rect>,
    /// Whether the next run continues this run's line (a line longer than one run).
    continues: bool,
}

/// One line of the text, its break included, as the runs that describe it.
struct Line {
    bytes: usize,
    characters: usize,
    runs: Vec<Rc<Run>>,
}

/// What positions in the runs a client was given mean: `start..end` of the text at
/// `revision`, in nodes counting up from `first_node`.
#[derive(Clone, Copy)]
pub(super) struct GivenRuns {
    first_node: accesskit::NodeId,
    revision: u64,
    fold_key: u64,
    start: usize,
    end: usize,
}

/// The field's text runs and its selection, as character positions in those runs.
pub(crate) struct A11yTextRuns {
    runs: Vec<Rc<Run>>,
    fold_key: u64,
    /// The (anchor, focus) character indices, or None where nothing is selected and there
    /// is no caret, as in read-only text.
    selection: Option<(usize, usize)>,
    /// The bytes of the field's text these runs describe: all of it, or an excerpt.
    bytes: Range<usize>,
}

/// One grapheme of the field: its bytes in the text and, when known, its laid-out bounds.
pub(crate) struct Grapheme<'a> {
    pub(crate) text: &'a str,
    pub(crate) is_word_start: bool,
    pub(crate) bounds: Option<Bounds<Pixels>>,
}

/// Split `text`, which starts at byte `base` of the whole text and at a line start, into
/// lines of runs. None where a grapheme is too long to describe.
fn capture_lines(
    text: &str,
    base: usize,
    scale: f32,
    mut bounds_of: impl FnMut(Range<usize>) -> Option<Bounds<Pixels>>,
) -> Option<Vec<Line>> {
    // Stream the text one line at a time: only the current line's graphemes are held, so
    // a large document costs its runs, not a record per grapheme of the whole text.
    let mut lines = Vec::new();
    let mut line: Vec<Grapheme<'_>> = Vec::new();
    let mut line_bytes = 0;
    let mut was_space = true;
    let flush = |line: &mut Vec<Grapheme<'_>>, lines: &mut Vec<Line>, bytes: &mut usize| {
        if line.is_empty() {
            return;
        }
        let has_geometry = line.iter().all(|g| g.bounds.is_some());
        let count = line.len().div_ceil(RUN_CHARACTERS);
        let runs = line
            .chunks(RUN_CHARACTERS)
            .enumerate()
            .map(|(index, chunk)| {
                let mut run = Run::new(chunk, has_geometry, scale);
                run.continues = index + 1 < count;
                Rc::new(run)
            })
            .collect();
        lines.push(Line {
            bytes: std::mem::take(bytes),
            characters: line.len(),
            runs,
        });
        line.clear();
    };
    for (offset, grapheme) in text.grapheme_indices(true) {
        // A grapheme longer than a u8 of bytes cannot be described; expose nothing rather
        // than a run whose lengths do not add up to its text.
        if grapheme.len() > usize::from(u8::MAX) {
            return None;
        }
        let offset = base + offset;
        // A word starts at the first character after whitespace, so trailing whitespace
        // stays with the word before it (AccessKit's `word_starts` convention).
        let is_space = grapheme.chars().all(char::is_whitespace);
        let is_word_start = was_space && !is_space && offset != 0;
        was_space = is_space;
        line_bytes += grapheme.len();
        line.push(Grapheme {
            text: grapheme,
            is_word_start,
            bounds: bounds_of(offset..offset + grapheme.len()),
        });
        if is_line_break(grapheme) {
            flush(&mut line, &mut lines, &mut line_bytes);
        }
    }
    flush(&mut line, &mut lines, &mut line_bytes);
    Some(lines)
}

/// A multi-line field's lines kept between frames, so an edit splits only the lines it
/// touched into characters again, not the whole document (#4791).
#[derive(Default)]
pub(super) struct A11yTextCache {
    text: String,
    fold_key: u64,
    lines: Vec<Line>,
}

impl A11yTextCache {
    /// The runs of `text`, reusing the lines before and after its difference from the
    /// previous text.
    pub(super) fn runs(
        cache: &mut Option<Self>,
        text: &str,
        selection: Option<(usize, usize)>,
        fold_key: u64,
    ) -> Option<A11yTextRuns> {
        // Multi-line runs have no geometry, so the window scale is immaterial.
        if cache.as_ref().is_none_or(|old| old.text != text) {
            let lines = match cache.take() {
                Some(old) => old.update(text),
                None => capture_lines(text, 0, 1., |_| None),
            }?;
            *cache = Some(Self {
                text: text.to_owned(),
                fold_key,
                lines,
            });
        }
        let cache = cache.as_mut()?;
        cache.fold_key = fold_key;
        Some(A11yTextRuns::from_lines(&cache.lines, text, selection, 1.))
    }

    fn byte_offset(
        &self,
        first_node: accesskit::NodeId,
        position: accesskit::TextPosition,
    ) -> Option<usize> {
        let mut index = usize::try_from(position.node.0.wrapping_sub(first_node.0)).ok()?;
        let mut offset = 0;
        for line in &self.lines {
            if index < line.runs.len() {
                return Some(offset + run_offset(&line.runs, index, position.character_index)?);
            }
            index -= line.runs.len();
            offset += line.bytes;
        }
        // from_lines adds an empty run for the caret after a final line break.
        (index == 0
            && position.character_index == 0
            && (self.text.is_empty() || self.text.ends_with(['\n', '\r'])))
        .then_some(offset)
    }

    fn update(self, text: &str) -> Option<Vec<Line>> {
        let old = self.text.as_bytes();
        let new = text.as_bytes();
        let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let room = old.len().min(new.len()) - prefix;
        let suffix = old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take(room)
            .take_while(|(a, b)| a == b)
            .count();
        // Keep a leading line only while the byte after it is unchanged too, so a "\r" at
        // its end cannot join a following "\n" in the new text. Keep a trailing line only
        // while the byte before it, its line break, is unchanged.
        let mut lines = self.lines.into_iter().peekable();
        let mut kept = Vec::new();
        let mut head = 0;
        while let Some(line) = lines.next_if(|line| head + line.bytes < prefix) {
            head += line.bytes;
            kept.push(line);
        }
        let rest: Vec<Line> = lines.collect();
        let old_tail_start = old.len() - suffix;
        let mut tail_bytes = 0;
        let mut tail = rest.len();
        while tail > 0 {
            let start = old.len() - tail_bytes - rest[tail - 1].bytes;
            if start <= old_tail_start || start <= head {
                break;
            }
            tail -= 1;
            tail_bytes += rest[tail].bytes;
        }
        let middle_end = new.len() - tail_bytes;
        let middle = capture_lines(&text[head..middle_end], head, 1., |_| None)?;
        kept.extend(middle);
        kept.extend(rest.into_iter().skip(tail));
        Some(kept)
    }
}

impl A11yTextRuns {
    /// `selection` is the active selection as byte offsets (anchor, focus), or None; `bounds_of`
    /// gives a byte range's laid-out bounds in window coordinates, or None.
    pub(crate) fn capture(
        text: &str,
        selection: Option<(usize, usize)>,
        scale: f32,
        bounds_of: impl FnMut(Range<usize>) -> Option<Bounds<Pixels>>,
    ) -> Option<Self> {
        let lines = capture_lines(text, 0, scale, bounds_of)?;
        Some(Self::from_lines(&lines, text, selection, scale))
    }

    fn from_lines(
        lines: &[Line],
        text: &str,
        selection: Option<(usize, usize)>,
        scale: f32,
    ) -> Self {
        let mut runs = Vec::with_capacity(lines.len() + 1);
        for line in lines {
            runs.extend_from_slice(&line.runs);
        }
        if runs.last().is_none_or(|run| run.ends_line()) {
            // An empty field, or a text ending in a line break, still has a caret after its
            // last character, and a caret needs a run to sit in.
            runs.push(Rc::new(Run::new(&[], false, scale)));
        }
        Self {
            runs,
            selection: selection.map(|(anchor, focus)| {
                map_ends((anchor, focus), |end| character_index(lines, end))
            }),
            bytes: 0..text.len(),
            fold_key: 0,
        }
    }

    /// The byte offset of `position` in the field's text, or None where these runs have no
    /// such position.
    fn byte_offset(
        &self,
        first_node: accesskit::NodeId,
        position: accesskit::TextPosition,
    ) -> Option<usize> {
        let index = position.node.0.wrapping_sub(first_node.0);
        let index = usize::try_from(index).ok()?;
        Some(self.bytes.start + run_offset(&self.runs, index, position.character_index)?)
    }

    /// The whole text, as the runs hold it.
    #[cfg(test)]
    pub(crate) fn text(&self) -> String {
        self.runs.iter().map(|run| run.text.as_str()).collect()
    }

    /// The (anchor, focus) character indices of the selection, if any.
    #[cfg(test)]
    pub(crate) fn selection(&self) -> Option<(usize, usize)> {
        self.selection
    }

    /// Returns the first run's node. The nodes of the other runs count up from it.
    pub(crate) fn push(&self, builder: &mut gpui::A11ySubtreeBuilder) -> accesskit::NodeId {
        // An excerpt follows the caret: in another excerpt the same index is another place.
        let first_node = if self.fold_key == 0 {
            builder.synthetic_node_id(self.bytes.start)
        } else {
            builder.synthetic_node_id((self.bytes.start, self.fold_key))
        };
        let mut previous_continues = false;
        for (index, run) in self.runs.iter().enumerate() {
            let id = run_node(first_node, index);
            let mut node = accesskit::Node::new(accesskit::Role::TextRun);
            node.set_text_direction(accesskit::TextDirection::LeftToRight);
            if run.continues {
                node.set_next_on_line(run_node(first_node, index + 1));
            }
            if previous_continues {
                node.set_previous_on_line(run_node(first_node, index - 1));
            }
            previous_continues = run.continues;
            node.set_value(run.text.as_str());
            // Lists that are not set read as empty.
            if !run.character_lengths.is_empty() {
                node.set_character_lengths(run.character_lengths.as_slice());
                node.set_word_starts(run.word_starts.as_slice());
            }
            if let Some((positions, widths)) = &run.geometry {
                node.set_character_positions(positions.as_slice());
                node.set_character_widths(widths.as_slice());
            }
            if let Some(bounds) = run.bounds {
                node.set_bounds(bounds);
            }
            builder.push_child(id, node);
        }
        if let Some(ends) = self.selection {
            let (anchor, focus) = map_ends(ends, |end| position(self, first_node, end));
            let selection = accesskit::TextSelection { anchor, focus };
            builder.parent_node().set_text_selection(selection);
        }
        first_node
    }

    pub(super) fn given(&self, first_node: accesskit::NodeId, revision: u64) -> GivenRuns {
        GivenRuns {
            first_node,
            revision,
            fold_key: self.fold_key,
            start: self.bytes.start,
            end: self.bytes.end,
        }
    }
}

/// These ids are not reserved. Like ids hashed one by one, they stay apart from others only
/// because the hash is spread over 64 bits.
fn run_node(first_node: accesskit::NodeId, index: usize) -> accesskit::NodeId {
    accesskit::NodeId(first_node.0.wrapping_add(index as u64))
}

impl Run {
    fn new(chunk: &[Grapheme<'_>], has_geometry: bool, scale: f32) -> Self {
        let mut text = String::with_capacity(chunk.len());
        let mut character_lengths = Vec::with_capacity(chunk.len());
        let mut word_starts = Vec::new();
        for (index, grapheme) in chunk.iter().enumerate() {
            text.push_str(grapheme.text);
            character_lengths.push(grapheme.text.len() as u8);
            if grapheme.is_word_start {
                word_starts.push(index as u8);
            }
        }
        let bounds = || chunk.iter().filter_map(|g| g.bounds);
        let run_bounds = has_geometry
            .then(|| bounds().reduce(|all, bounds| all.union(&bounds)))
            .flatten();
        let geometry = run_bounds.map(|run| {
            let left = f32::from(run.origin.x) * scale;
            let mut positions = Vec::with_capacity(chunk.len());
            let mut widths = Vec::with_capacity(chunk.len());
            for bounds in bounds() {
                positions.push(f32::from(bounds.origin.x) * scale - left);
                widths.push(f32::from(bounds.size.width) * scale);
            }
            (positions, widths)
        });
        Self {
            text,
            character_lengths,
            word_starts,
            geometry,
            bounds: run_bounds.map(|bounds| physical_rect(bounds, scale)),
            continues: false,
        }
    }

    fn len(&self) -> usize {
        self.character_lengths.len()
    }

    /// Whether this run ends its line with a line break.
    fn ends_line(&self) -> bool {
        self.text.ends_with(['\n', '\r'])
    }
}

fn run_offset(runs: &[Rc<Run>], index: usize, character: usize) -> Option<usize> {
    let lengths = runs.get(index)?.character_lengths.get(..character)?;
    let before: usize = runs[..index].iter().map(|run| run.text.len()).sum();
    let within: usize = lengths.iter().map(|&length| usize::from(length)).sum();
    Some(before + within)
}

fn is_line_break(grapheme: &str) -> bool {
    matches!(grapheme, "\n" | "\r\n" | "\r")
}

/// The grapheme index at byte `offset`, counting a grapheme the offset falls inside as before it.
/// Whole lines up to the offset are counted from their lengths, not split again.
fn character_index(lines: &[Line], offset: usize) -> usize {
    let mut bytes = 0;
    let mut characters = 0;
    for line in lines {
        if bytes + line.bytes > offset {
            for &length in line.runs.iter().flat_map(|run| &run.character_lengths) {
                if bytes >= offset {
                    return characters;
                }
                bytes += usize::from(length);
                characters += 1;
            }
            break;
        }
        bytes += line.bytes;
        characters += line.characters;
    }
    characters
}

/// The position of the `index`-th character of the whole text, in its run. An index at the
/// end of a run that does not end in a line break sits at that run's end, never at the start
/// of the next run; after a line break it sits at the start of the next line.
fn position(
    runs: &A11yTextRuns,
    first_node: accesskit::NodeId,
    index: usize,
) -> accesskit::TextPosition {
    let mut run = 0;
    let mut character_index = index;
    while run + 1 < runs.runs.len() {
        let length = runs.runs[run].len();
        if character_index < length || (character_index == length && !runs.runs[run].ends_line()) {
            break;
        }
        character_index -= length;
        run += 1;
    }
    accesskit::TextPosition {
        node: run_node(first_node, run),
        character_index: character_index.min(runs.runs[run].len()),
    }
}

/// Both ends of a selection through `map`, once where they are the same.
fn map_ends<I: Copy + PartialEq, T: Copy>((anchor, focus): (I, I), map: impl Fn(I) -> T) -> (T, T) {
    let mapped = map(anchor);
    (mapped, if focus == anchor { mapped } else { map(focus) })
}

/// `rect` in physical pixels.
fn physical_rect(rect: Bounds<Pixels>, scale: f32) -> accesskit::Rect {
    accesskit::Rect {
        x0: f64::from(f32::from(rect.origin.x) * scale),
        y0: f64::from(f32::from(rect.origin.y) * scale),
        x1: f64::from(f32::from(rect.origin.x + rect.size.width) * scale),
        y1: f64::from(f32::from(rect.origin.y + rect.size.height) * scale),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{InputAccessibility, InputState, TextareaState};
    use gpui::{
        AppContext as _, EntityInputHandler as _, InteractiveElement as _, IntoElement,
        ParentElement as _, TestAppContext, div,
    };

    const FIRST_NODE: accesskit::NodeId = accesskit::NodeId(0);

    fn capture(text: &str, selection: (usize, usize)) -> A11yTextRuns {
        A11yTextRuns::capture(text, Some(selection), 1.0, |_| None).unwrap()
    }

    fn anchor(runs: &A11yTextRuns) -> usize {
        runs.selection.unwrap().0
    }

    fn focus(runs: &A11yTextRuns) -> usize {
        runs.selection.unwrap().1
    }

    fn texts(runs: &A11yTextRuns) -> Vec<&str> {
        runs.runs.iter().map(|run| run.text.as_str()).collect()
    }

    fn at(runs: &A11yTextRuns, index: usize) -> (usize, usize) {
        let p = position(runs, FIRST_NODE, index);
        (p.node.0 as usize, p.character_index)
    }

    #[test]
    fn a_single_line_is_one_run() {
        let runs = capture("abc", (1, 1));
        assert_eq!(texts(&runs), ["abc"]);
        assert_eq!(at(&runs, focus(&runs)), (0, 1));
        assert_eq!(at(&runs, 3), (0, 3));
    }

    #[test]
    fn an_empty_text_has_a_run_for_the_caret() {
        let runs = capture("", (0, 0));
        assert_eq!(texts(&runs), [""]);
        assert_eq!(at(&runs, 0), (0, 0));
    }

    #[test]
    fn each_line_is_a_run_keeping_its_break() {
        let runs = capture("ab\ncd\r\ne", (0, 0));
        assert_eq!(texts(&runs), ["ab\n", "cd\r\n", "e"]);
        assert_eq!(runs.runs[1].character_lengths, [1, 1, 2]);
        // After a break the caret is at the next line's start.
        assert_eq!(at(&runs, 3), (1, 0));
        assert_eq!(at(&runs, 2), (0, 2));
        assert_eq!(at(&runs, 6), (2, 0));
        assert_eq!(at(&runs, 7), (2, 1));
    }

    #[test]
    fn a_trailing_break_gets_an_empty_last_line() {
        let runs = capture("ab\n", (3, 3));
        assert_eq!(texts(&runs), ["ab\n", ""]);
        assert_eq!(at(&runs, focus(&runs)), (1, 0));
    }

    #[test]
    fn a_selection_across_lines_maps_both_ends() {
        let text = "one\ntwo";
        // Reversed: anchor after "tw", focus after "o".
        let runs = capture(text, (6, 1));
        assert_eq!(at(&runs, anchor(&runs)), (1, 2));
        assert_eq!(at(&runs, focus(&runs)), (0, 1));
    }

    #[test]
    fn a_long_line_continues_over_runs() {
        let line = "x".repeat(RUN_CHARACTERS + 3);
        let text = format!("{line}\ny");
        let runs = capture(&text, (0, 0));
        assert_eq!(runs.runs.len(), 3);
        assert!(runs.runs[0].continues);
        assert!(!runs.runs[1].continues);
        assert_eq!(runs.runs[1].text, "xxx\n");
        // The end of a full run stays in it.
        assert_eq!(at(&runs, RUN_CHARACTERS), (0, RUN_CHARACTERS));
        assert_eq!(at(&runs, RUN_CHARACTERS + 4), (2, 0));
    }

    #[test]
    fn text_without_a_selection_has_no_caret() {
        let runs = A11yTextRuns::capture("ab\ncd", None, 1.0, |_| None).unwrap();
        assert_eq!(texts(&runs), ["ab\n", "cd"]);
        assert!(runs.selection.is_none());
    }

    #[test]
    fn characters_are_grapheme_clusters() {
        let runs = capture("a🎉\nğ", (0, 0));
        assert_eq!(runs.runs[0].character_lengths, [1, 4, 1]);
        assert_eq!(runs.runs[1].character_lengths, [2]);
    }

    #[test]
    fn a_large_document_is_navigable_from_start_to_end() {
        let lines = 20_000;
        let text: String = (0..lines).map(|i| format!("line {i}\n")).collect();
        let middle = text.find("line 10000\n").unwrap();
        let runs = capture(&text, (middle, middle));
        // One run per line plus the empty last line after the trailing break.
        assert_eq!(runs.runs.len(), lines + 1);
        assert_eq!(runs.runs[0].text, "line 0\n");
        assert_eq!(runs.runs[10_000].text, "line 10000\n");
        assert_eq!(runs.runs[lines - 1].text, format!("line {}\n", lines - 1));
        assert_eq!(at(&runs, 0), (0, 0));
        assert_eq!(at(&runs, focus(&runs)), (10_000, 0));
        assert_eq!(at(&runs, text.len()), (lines, 0));
        // Words keep starting after whitespace across run boundaries.
        assert_eq!(runs.runs[1].word_starts, [0, 5]);
    }

    #[test]
    fn bounded_excerpt_preserves_unicode_and_clips_reversed_selection() {
        let prefix = "界".repeat(3000);
        let focus = prefix.len();
        let text = Rope::from(format!("{prefix}here{}", "🦀".repeat(3000)));
        let runs = capture_excerpt(&text, &NO_FOLDS, (text.len(), focus), 16 * 1024, 1.).unwrap();
        let excerpt = runs.text();
        assert!(excerpt.len() <= MAX_ACCESSIBILITY_EXCERPT_BYTES);
        assert!(excerpt.ends_with('🦀'));
        let (anchor, focus) = runs.selection().unwrap();
        assert_eq!(anchor, excerpt.graphemes(true).count());
        assert_eq!(excerpt.graphemes(true).nth(focus), Some("h"));
    }

    #[test]
    fn an_excerpt_starts_on_a_step() {
        // The steps fall inside a character, which is then left out.
        let text = Rope::from("界".repeat(4000));
        let start = |focus, limit| {
            let runs = capture_excerpt(&text, &NO_FOLDS, (focus, focus), limit, 1.).unwrap();
            let caret = position(&runs, FIRST_NODE, runs.selection.unwrap().1);
            assert_eq!(
                runs.byte_offset(FIRST_NODE, caret),
                Some(focus),
                "limit {limit}"
            );
            runs.bytes.start
        };
        let starts = [0, 3, 2046, 2049, 3072, 3075, 12_000].map(|focus| start(focus, usize::MAX));
        assert_eq!(starts, [0, 0, 0, 1026, 1026, 2049, 10_242]);
        for limit in 0..16 {
            start(300, limit);
        }
    }

    fn describe(runs: &A11yTextRuns) -> Vec<(String, Vec<u8>, Vec<u8>, bool)> {
        runs.runs
            .iter()
            .map(|run| {
                (
                    run.text.clone(),
                    run.character_lengths.clone(),
                    run.word_starts.clone(),
                    run.continues,
                )
            })
            .collect()
    }

    #[test]
    fn cached_runs_after_edits_match_a_fresh_capture() {
        let long = "y".repeat(RUN_CHARACTERS + 10);
        let steps: Vec<String> = vec![
            "one\ntwo three\nfour\n".into(),
            "one\ntwo three\nfour\n".into(),
            "one\ntwoX three\nfour\n".into(),
            "one\ntwoX three\nfour\nfive".into(),
            "one\nfour\nfive".into(),
            "zero\none\nfour\nfive".into(),
            "zero\r\none\nfour\nfive".into(),
            "zero\r\r\none\nfour\nfive".into(),
            "zero\r\none\nfour\nfive\n".into(),
            format!("zero\n{long}\n🎉 ğ\nfive\n"),
            format!("zero\n{long}x\n🎉 ğ\nfive\n"),
            "a\n\n\nb".into(),
            "a\n\nb".into(),
            "".into(),
            "x".into(),
            " x\n x".into(),
            "x\n x".into(),
        ];
        let mut cache = None;
        for text in &steps {
            let selection = Some((text.len() / 2, text.len()));
            let selection = selection.map(|(a, f)| {
                let clip = |o: usize| (0..=o).rev().find(|o| text.is_char_boundary(*o)).unwrap();
                (clip(a), clip(f))
            });
            let cached = A11yTextCache::runs(&mut cache, text, selection, 0).unwrap();
            let fresh = A11yTextRuns::capture(text, selection, 1.0, |_| None).unwrap();
            assert_eq!(describe(&cached), describe(&fresh), "{text:?}");
            assert_eq!(cached.selection, fresh.selection, "{text:?}");
        }
    }

    #[test]
    fn an_unchanged_line_keeps_its_runs_across_an_edit() {
        let mut cache = None;
        let before = A11yTextCache::runs(&mut cache, "a\nb\nc\n", None, 0).unwrap();
        let after = A11yTextCache::runs(&mut cache, "a\nbX\nc\n", None, 0).unwrap();
        assert!(Rc::ptr_eq(&before.runs[0], &after.runs[0]));
        assert!(!Rc::ptr_eq(&before.runs[1], &after.runs[1]));
        assert!(Rc::ptr_eq(&before.runs[2], &after.runs[2]));
    }

    fn at_character(run: u64, character_index: usize) -> accesskit::TextPosition {
        accesskit::TextPosition {
            node: accesskit::NodeId(run),
            character_index,
        }
    }

    /// Ask for a selection from `anchor` to `focus`, each a run and a character in it, in
    /// the runs of the current text.
    fn select<M: InputModeKind>(
        state: &mut InputBaseState<M>,
        anchor: (u64, usize),
        focus: (u64, usize),
        window: &Window,
        cx: &mut Context<InputBaseState<M>>,
    ) {
        let runs = state.accessibility_text(window).1.unwrap();
        let given = runs.given(FIRST_NODE, state.document_revision);
        let data = request(anchor, focus);
        state.handle_accessibility_set_text_selection(Some(&data), Some(given), cx);
    }

    fn request(anchor: (u64, usize), focus: (u64, usize)) -> accesskit::ActionData {
        accesskit::ActionData::SetTextSelection(accesskit::TextSelection {
            anchor: at_character(anchor.0, anchor.1),
            focus: at_character(focus.0, focus.1),
        })
    }

    #[test]
    fn a_position_maps_back_to_its_byte_offset() {
        let long = "é".repeat(RUN_CHARACTERS + 3);
        let text = format!("a👨‍👩‍👧b\nمَرحبا\r\n{long}\n");
        let mut cache = None;
        let runs = A11yTextCache::runs(&mut cache, &text, None, 0).unwrap();
        let cache = cache.unwrap();
        let starts = text.grapheme_indices(true).map(|(start, _)| start);
        for (index, offset) in starts.chain([text.len()]).enumerate() {
            let position = position(&runs, FIRST_NODE, index);
            assert_eq!(cache.byte_offset(FIRST_NODE, position), Some(offset));
            assert_eq!(
                runs.byte_offset(FIRST_NODE, position),
                Some(offset),
                "{position:?}"
            );
        }
        // The end of a full run is the start of the run that continues its line.
        assert_eq!(
            runs.byte_offset(FIRST_NODE, at_character(2, RUN_CHARACTERS)),
            runs.byte_offset(FIRST_NODE, at_character(3, 0))
        );
        assert_eq!(runs.byte_offset(FIRST_NODE, at_character(0, 5)), None);
        assert_eq!(runs.byte_offset(FIRST_NODE, at_character(99, 0)), None);
        assert_eq!(cache.byte_offset(FIRST_NODE, at_character(4, 1)), None);
        assert_eq!(cache.byte_offset(FIRST_NODE, at_character(5, 0)), None);
        assert_eq!(
            cache.byte_offset(FIRST_NODE, at_character(2, RUN_CHARACTERS)),
            cache.byte_offset(FIRST_NODE, at_character(3, 0))
        );
        for text in ["", "ab"] {
            let mut cache = None;
            A11yTextCache::runs(&mut cache, text, None, 0).unwrap();
            let cache = cache.unwrap();
            assert_eq!(cache.byte_offset(FIRST_NODE, at_character(0, 0)), Some(0));
            assert_eq!(cache.byte_offset(FIRST_NODE, at_character(1, 0)), None);
        }
    }

    #[gpui::test]
    fn initial_folds_keep_their_shared_line(cx: &mut TestAppContext) {
        use crate::input::{
            EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter,
        };

        struct Blocks;
        impl InputHighlighter for Blocks {
            fn language(&self) -> gpui::SharedString {
                "blocks".into()
            }
            fn update(
                &mut self,
                _: Option<InputEdit>,
                _: &Rope,
                _: bool,
                _: &mut Window,
                _: &mut Context<EditorState>,
            ) {
            }
            fn styles(
                &self,
                _: &Range<usize>,
                _: &dyn HighlightStyleResolver,
            ) -> Vec<(Range<usize>, gpui::HighlightStyle)> {
                Vec::new()
            }
            fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
                vec![
                    FoldRange::new(0, 2),
                    FoldRange::new(2, 4),
                    FoldRange::new(5, 7),
                ]
            }
        }
        cx.update(crate::init);
        let text = "a\nhidden\nb\nhidden\nc\nd\nhidden\ne";
        let (state, cx) = cx.add_window_view(|window, cx| {
            let mut state = EditorState::new(window, cx)
                .folding(true)
                .default_value(text);
            state.set_accessibility(InputAccessibility::new(Some(
                gpui::Role::MultilineTextInput,
            )));
            state
        });
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.set_highlighter_factory(Rc::new(|_| Some(Box::new(Blocks))), cx);
                state.set_initial_folded_lines([0, 2, 5], cx);
            });
            // The first draw picks up the pending folds even without a client.
            window.draw(cx).clear(cx);
            assert!(!window.is_a11y_active());
            let snapshots = crate::test_support::snapshots(window);
            let field = snapshots
                .iter()
                .find(|node| node.role() == Some(gpui::Role::MultilineTextInput))
                .unwrap();
            assert_eq!(field.value(), Some("a\nb\nc\nd\ne"));
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            state.update(cx, |state, cx| {
                let caret = text.find("b\n").unwrap() + 2;
                state.set_selected_range(caret..caret, cx);
                let runs = state.accessibility_text(window).1.unwrap();
                assert_eq!(runs.selection(), Some((3, 3)));
                select(state, (4, 1), (0, 1), window, cx);
                assert_eq!(state.selections(), [(1..text.len(), true)]);
                let runs = state.accessibility_text(window).1.unwrap();
                assert_eq!(runs.selection(), Some((9, 1)));
            });
        });
    }

    #[gpui::test]
    fn folded_text_follows_the_editor_role(cx: &mut TestAppContext) {
        use crate::input::{EditorState, FoldRange};

        cx.update(crate::init);
        let (editor, cx) = cx.add_window_view(|window, cx| {
            EditorState::new(window, cx)
                .folding(true)
                .default_value("first\nhidden\nlast")
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 2)], cx);
                state.fold_all(cx);
            });
            let role = Some(gpui::Role::MultilineTextInput);
            for role in [role, None, role] {
                editor.update(cx, |state, cx| {
                    state.set_accessibility(InputAccessibility::new(role));
                    cx.notify();
                });
                window.draw(cx).clear(cx);
                let tree = window.debug_a11y_tree_json().unwrap();
                assert_eq!(tree.contains("SetTextSelection"), role.is_some(), "{tree}");
                assert!(!tree.contains("SetValue"), "{tree}");
                let state = editor.read(cx);
                assert_eq!(state.a11y_folds.is_some(), role.is_some());
                let text = state.a11y_text_cache.as_ref().map(|c| c.text.as_str());
                assert_eq!(text, role.map(|_| "first\nlast"));
            }
        });
    }

    #[gpui::test]
    fn overlapping_folds_have_one_visible_header(cx: &mut TestAppContext) {
        use crate::input::{EditorState, FoldRange};

        cx.update(crate::init);
        let (state, cx) = cx.add_window_view(|window, cx| {
            let mut state = EditorState::new(window, cx).folding(true);
            state.set_accessibility(InputAccessibility::new(Some(
                gpui::Role::MultilineTextInput,
            )));
            state
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                for (text, caret, expected) in [
                    ("\na\n\r\nb\nc\nd\n", 5, 0),
                    ("a\r\nb\nc\nd\ne\nf\n", 7, 1),
                    ("界\nb\nc\nd\ne\nf", 8, 1),
                ] {
                    state.set_value(text, window, cx);
                    state.apply_highlighter_fold_candidates(
                        vec![FoldRange::new(0, 3), FoldRange::new(2, 5)],
                        cx,
                    );
                    state.fold_all(cx);
                    state.set_selected_range(caret..caret, cx);
                    let runs = state.accessibility_text(window).1.unwrap();
                    assert_eq!(runs.selection(), Some((expected, expected)));
                    select(state, (1, 0), (1, 0), window, cx);
                    assert_eq!(state.cursor(), state.text.line_start_offset(5));
                }
            });
        });
    }

    #[gpui::test]
    fn a_selection_crosses_a_fold_in_both_directions(cx: &mut TestAppContext) {
        use crate::input::{EditorState, FoldRange};

        cx.update(crate::init);
        let text = "a\r\nhidden\nnested\nmore\nend\n界b\n";
        let (state, cx) = cx.add_window_view(|window, cx| {
            let mut state = EditorState::new(window, cx)
                .folding(true)
                .default_value(text);
            state.set_accessibility(InputAccessibility::new(Some(
                gpui::Role::MultilineTextInput,
            )));
            state
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            state.update(cx, |state, cx| {
                state.set_selected_range(0..0, cx);
                let before = state.a11y_given_runs.borrow().last().unwrap().get();
                let hidden = before.unwrap().first_node.0.wrapping_add(1);
                state.apply_highlighter_fold_candidates(
                    vec![FoldRange::new(0, 5), FoldRange::new(2, 4)],
                    cx,
                );
                state.fold_all(cx);
                let data = request((hidden, 1), (hidden, 1));
                state.handle_accessibility_set_text_selection(Some(&data), before, cx);
                assert_eq!(state.selected_range(), 0..0);
            });
            window.draw(cx).clear(cx);
            let tree = window.debug_a11y_tree_json().unwrap();
            assert!(!tree.contains("hidden"), "{tree}");
            state.update(cx, |state, cx| {
                state.set_selected_range(4..4, cx);
                let (value, runs) = state.accessibility_text(window);
                assert_eq!(value.as_deref(), Some("a\r\n界b\n"));
                assert_eq!(runs.unwrap().selection(), Some((1, 1)));
                let after = text.find('b').unwrap();
                for reversed in [false, true] {
                    let (a, b) = ((0, 1), (1, 1));
                    let (anchor, focus) = if reversed { (b, a) } else { (a, b) };
                    select(state, anchor, focus, window, cx);
                    assert_eq!(state.selections(), [(1..after, reversed)]);
                    let runs = state.accessibility_text(window).1.unwrap();
                    assert_eq!(texts(&runs), ["a\r\n", "界b\n", ""]);
                    assert_eq!(
                        runs.selection(),
                        Some(if reversed { (3, 1) } else { (1, 3) })
                    );
                }
                // The end of the header's break is the start of the next visible line.
                select(state, (0, 2), (1, 0), window, cx);
                assert_eq!(state.cursor(), text.find('界').unwrap());
                assert!(state.selected_range().is_empty());
                select(state, (2, 0), (2, 0), window, cx);
                assert_eq!(state.cursor(), text.len());
                assert!(state.display_map.is_folded_at(0));
                state.unfold_all(cx);
                select(state, (1, 1), (1, 1), window, cx);
                assert_eq!(state.cursor(), 4);
            });
        });
    }

    #[gpui::test]
    fn an_excerpt_skips_folded_lines(cx: &mut TestAppContext) {
        use crate::input::{EditorState, FoldRange};

        cx.update(crate::init);
        let text = format!(
            "a\n{}b\n{}\nhidden\nc",
            "hidden\n".repeat(1000),
            "x".repeat(FULL_ACCESSIBILITY_TEXT_LIMIT)
        );
        let after = text.find('b').unwrap() + 1;
        let (state, cx) = cx.add_window_view(|window, cx| {
            let mut state = EditorState::new(window, cx)
                .folding(true)
                .default_value(text);
            state.set_accessibility(InputAccessibility::new(Some(
                gpui::Role::MultilineTextInput,
            )));
            state
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            state.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(
                    vec![FoldRange::new(0, 1001), FoldRange::new(1002, 1004)],
                    cx,
                );
                state.fold_all(cx);
                state.set_selected_range(0..0, cx);
                let runs = state.accessibility_text(window).1.unwrap();
                assert!(!runs.text().contains("hidden"));
                select(state, (0, 1), (1, 1), window, cx);
                assert_eq!(state.selected_range(), 1..after);
                let runs = state.accessibility_text(window).1.unwrap();
                assert!(!runs.text().contains("hidden"));
                assert_eq!(runs.selection(), Some((1, 3)));

                // One fold lies entirely before this excerpt, another after it.
                state.set_selected_range(20000..20000, cx);
                let runs = state.accessibility_text(window).1.unwrap();
                assert!(runs.bytes.start > 0);
                assert!(runs.text().chars().all(|c| c == 'x'));
                select(state, (0, 1), (1, 0), window, cx);
                let start = runs.bytes.start + 1000 * "hidden\n".len();
                assert_eq!(state.selected_range(), start + 1..start + RUN_CHARACTERS);
            });
        });
    }

    #[gpui::test]
    fn an_assistive_client_sets_the_caret_and_the_selection(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (state, cx) = cx.add_window_view(|window, cx| {
            let lines = "\n".repeat(200);
            let mut state =
                TextareaState::new(window, cx).default_value(format!("one\na👨‍👩‍👧b{lines}end"));
            state.set_accessibility(InputAccessibility::new(Some(
                gpui::Role::MultilineTextInput,
            )));
            state
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let end = state.read_with(cx, |state, _| state.text.len());
        let family = "👨‍👩‍👧".len();
        let mut check = |anchor, focus, expected: Range<usize>, reversed, is_scrolled| {
            cx.update(|window, cx| {
                state.update(cx, |state, cx| {
                    state.add_selection(2..2, cx);
                    select(state, anchor, focus, window, cx);
                    assert_eq!(state.selections(), [(expected, reversed)]);
                });
                window.draw(cx).clear(cx);
                assert!(!state.read(cx).focus_handle.is_focused(window));
            });
            let scrolled = state.read_with(cx, |state, _| state.scroll_offset().y < gpui::px(0.));
            assert_eq!(scrolled, is_scrolled, "the caret end is in view");
        };
        check((1, 2), (1, 2), 5 + family..5 + family, false, false);
        check((0, 1), (1, 2), 1..5 + family, false, false);
        check((1, 2), (0, 1), 1..5 + family, true, false);
        check((0, 0), (201, 3), 0..end, false, true);
        check((201, 3), (0, 0), 0..end, true, false);
    }

    #[gpui::test]
    fn each_character_of_a_single_line_is_where_it_is_laid_out(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = "one 👨‍👩‍👧 مَرحبا";
        let (state, cx) = cx.add_window_view(|window, cx| {
            let mut state = InputState::new(window, cx).default_value(text);
            state.set_accessibility(InputAccessibility::new(Some(gpui::Role::TextInput)));
            state
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            state.update(cx, |state, _| {
                let runs = state.accessibility_text(window).1.unwrap();
                let expected = A11yTextRuns::capture(text, None, window.scale_factor(), |bytes| {
                    state.range_to_bounds(&bytes)
                });
                let expected = &expected.unwrap().runs[0];
                assert!(expected.geometry.is_some());
                assert_eq!(runs.runs[0].geometry, expected.geometry);
                assert_eq!(runs.runs[0].bounds, expected.bounds);
            });
        });
    }

    #[gpui::test]
    fn a_selection_request_is_checked_against_the_live_state(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (state, cx) = cx.add_window_view(|window, cx| {
            let mut state = InputState::new(window, cx).default_value("one two");
            state.set_accessibility(InputAccessibility::new(Some(gpui::Role::TextInput)));
            state
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            state.update(cx, |state, cx| {
                // Selecting needs no editing, as with the mouse.
                state.set_readonly(true, cx);
                select(state, (0, 0), (0, 3), window, cx);
                assert_eq!(state.selected_range(), 0..3);
                state.set_disabled(true, cx);
                select(state, (0, 4), (0, 7), window, cx);
                assert_eq!(state.selected_range(), 4..7);
                select(state, (0, 0), (0, 8), window, cx);
                select(state, (7, 0), (0, 1), window, cx);
                assert_eq!(state.selected_range(), 4..7);

                let data = request((0, 1), (0, 6));
                let data = Some(&data);
                let runs = state.accessibility_text(window).1.unwrap();
                let given = Some(runs.given(FIRST_NODE, state.document_revision));
                state.set_masked(true, window, cx);
                let before = state.selected_range();
                state.handle_accessibility_set_text_selection(data, given, cx);
                assert_eq!(state.selected_range(), before);
                state.set_masked(false, window, cx);

                state.set_value("two one", window, cx);
                let before = state.selected_range();
                state.handle_accessibility_set_text_selection(data, given, cx);
                assert_eq!(state.selected_range(), before);
            });
        });
    }

    #[gpui::test]
    fn a_composition_keeps_its_caret(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (state, cx) = cx.add_window_view(|window, cx| {
            let mut state = InputState::new(window, cx).default_value("one ");
            state.set_accessibility(InputAccessibility::new(Some(gpui::Role::TextInput)));
            state
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            state.update(cx, |state, cx| {
                state.set_selected_range(4..4, cx);
                state.replace_and_mark_text_in_range(None, "ni", None, window, cx);
                select(state, (0, 0), (0, 3), window, cx);
                assert_eq!(state.selected_range(), 6..6);

                state.replace_text_in_range(None, "你", window, cx);
                assert_eq!(state.value(), "one 你");
                select(state, (0, 0), (0, 3), window, cx);
                assert_eq!(state.selected_range(), 0..3);
            });
        });
    }

    #[gpui::test]
    fn a_selection_in_an_excerpt_counts_from_its_start(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let line = "👨‍👩‍👧\n";
        let middle = FULL_ACCESSIBILITY_TEXT_LIMIT / line.len() * line.len();
        let (state, cx) = cx.add_window_view(|window, cx| {
            let text = line.repeat(FULL_ACCESSIBILITY_TEXT_LIMIT / line.len() * 2);
            let mut state = TextareaState::new(window, cx).default_value(text);
            state.set_accessibility(InputAccessibility::new(Some(
                gpui::Role::MultilineTextInput,
            )));
            state
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            state.update(cx, |state, cx| {
                state.set_selected_range(middle..middle, cx);
                let runs = state.accessibility_text(window).1.unwrap();
                let (run, _) = at(&runs, focus(&runs));
                select(state, (run as u64, 1), (run as u64 + 1, 1), window, cx);
                let expected = middle + line.len() - 1..middle + line.len() * 2 - 1;
                assert_eq!(state.selected_range(), expected);

                // The excerpt starts inside a family: the caret goes before all of it.
                state.set_selected_range(middle..middle, cx);
                let runs = state.accessibility_text(window).1.unwrap();
                let start = runs.bytes.start;
                assert_ne!(start % line.len(), 0);
                select(state, (0, 0), (0, 0), window, cx);
                let before = start / line.len() * line.len();
                assert_eq!(state.selected_range(), before..before);
            });
        });

        // A position kept from an excerpt is unknown once the caret has moved it.
        let mut run_ids_at = |caret: usize| {
            cx.update(|window, cx| {
                state.update(cx, |state, cx| state.set_selected_range(caret..caret, cx));
                window.draw(cx).clear(cx);
                let json = window.debug_a11y_tree_json().expect("accessibility tree");
                let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
                let nodes = tree["nodes"].as_object().unwrap().values();
                nodes
                    .filter(|node| node["aria"]["role"] == "TextRun")
                    .map(|node| node["accesskit_id"].to_string())
                    .collect::<std::collections::HashSet<_>>()
            })
        };
        let step = MAX_ACCESSIBILITY_EXCERPT_BYTES / 4;
        let caret = middle.next_multiple_of(step).next_multiple_of(line.len());
        let kept = run_ids_at(caret);
        assert!(!kept.is_empty());
        // Inside a step the runs keep their nodes. Only the excerpt's end moves.
        let last_in_step = caret.next_multiple_of(step) / line.len() * line.len();
        let nearby = run_ids_at(last_in_step);
        assert!(kept.is_subset(&nearby) || nearby.is_subset(&kept));
        assert!(kept.is_disjoint(&run_ids_at(last_in_step + line.len())));
    }

    #[gpui::test]
    fn a_position_counts_in_the_excerpt_it_was_given_for(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (state, cx) = cx.add_window_view(|window, cx| {
            // The first excerpt ends between the letter and its accent.
            let text = "a".repeat(2047) + "e\u{301}" + &"b".repeat(FULL_ACCESSIBILITY_TEXT_LIMIT);
            let mut state = TextareaState::new(window, cx).default_value(text);
            state.set_accessibility(InputAccessibility::new(Some(
                gpui::Role::MultilineTextInput,
            )));
            state
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.set_selected_range(0..0, cx));
            window.draw(cx).clear(cx);
            state.update(cx, |state, cx| {
                let runs = state.accessibility_text(window).1.unwrap();
                assert_eq!(runs.bytes, 0..2048);
                let given = state.a11y_given_runs.borrow().last().unwrap().get();
                let end = position(&runs, given.unwrap().first_node, 2048);
                let beyond = accesskit::TextPosition {
                    character_index: end.character_index + 1,
                    ..end
                };
                // No frame is drawn between the requests, so all of them mean that excerpt.
                for (position, caret, expected) in [
                    (end, 0, 2047),
                    (end, 2, 2047),
                    (end, 100_000, 2047),
                    (beyond, 2, 2),
                ] {
                    state.set_selected_range(caret..caret, cx);
                    let data = accesskit::ActionData::SetTextSelection(accesskit::TextSelection {
                        anchor: position,
                        focus: position,
                    });
                    state.handle_accessibility_set_text_selection(Some(&data), given, cx);
                    assert_eq!(state.selected_range(), expected..expected, "caret {caret}");
                }
            });
        });
    }

    #[gpui::test]
    fn each_view_of_an_input_selects_by_the_runs_it_gave(cx: &mut TestAppContext) {
        struct Twice(gpui::Entity<InputState>);
        impl gpui::Render for Twice {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let view = |id| div().id(id).child(self.0.clone());
                div().child(view("first")).child(view("second"))
            }
        }
        cx.update(crate::init);
        let (root, cx) = cx.add_window_view(|window, cx| {
            Twice(cx.new(|cx| {
                let mut state = InputState::new(window, cx).default_value("one two");
                state.set_accessibility(InputAccessibility::new(Some(gpui::Role::TextInput)));
                state
            }))
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            let state = root.read(cx).0.clone();
            state.update(cx, |state, _| state.a11y_given_runs.borrow_mut().clear());
            window.draw(cx).clear(cx);
            let json = window.debug_a11y_tree_json().expect("accessibility tree");
            let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
            let nodes = tree["nodes"].as_object().unwrap().values();
            let runs: Vec<u64> = nodes
                .filter(|node| node["aria"]["role"] == "TextRun")
                .map(|node| node["accesskit_id"].as_str().unwrap().parse().unwrap())
                .collect();
            assert_eq!(runs.len(), 2);
            for run in runs {
                state.update(cx, |state, cx| {
                    let given = (state.a11y_given_runs.borrow().iter())
                        .filter_map(|given| given.get())
                        .find(|given| given.first_node.0 == run);
                    assert!(given.is_some());
                    state.set_selected_range(0..0, cx);
                    let data = request((run, 2), (run, 2));
                    state.handle_accessibility_set_text_selection(Some(&data), given, cx);
                    assert_eq!(state.selected_range(), 2..2);
                });
            }
        });
    }

    #[gpui::test]
    fn only_a_field_with_runs_offers_text_selection(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (state, cx) = cx.add_window_view(|window, cx| {
            let mut state = InputState::new(window, cx).default_value("secret");
            state.set_accessibility(InputAccessibility::new(Some(gpui::Role::TextInput)));
            state
        });
        cx.simulate_accessibility_activation();
        for masked in [false, true] {
            cx.update(|window, cx| {
                state.update(cx, |state, cx| state.set_masked(masked, window, cx));
                window.draw(cx).clear(cx);
                let tree = window.debug_a11y_tree_json().expect("accessibility tree");
                assert!(tree.contains("SetValue"), "{tree}");
                assert_eq!(tree.contains("SetTextSelection"), !masked, "{tree}");
            });
        }
    }
}
