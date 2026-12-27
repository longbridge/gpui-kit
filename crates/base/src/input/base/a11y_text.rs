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
//! layout and are given only while that layout holds exactly the current text, so a run is
//! never described with another text's geometry; the next frame brings them. A multi-line
//! editor gets one run per line (a line keeps its line break), without character positions:
//! its layout covers only the visible, possibly wrapped, lines.
use super::{
    InputBaseState,
    kind::InputModeKind,
    rope_ext::{next_grapheme_boundary, previous_grapheme_boundary},
};
use crate::input::{Rope, RopeExt as _};
use gpui::{Bounds, Context, Pixels, Window, accesskit};
use std::{cell::RefCell, rc::Rc};
use sum_tree::Bias;
use unicode_segmentation::UnicodeSegmentation as _;

/// Multi-line editors above this many UTF-8 bytes expose only an excerpt around
/// the caret, without the full value or whole-document SetValue, so assistive
/// technology does not copy multi-megabyte documents every frame (#4086).
pub(super) const FULL_ACCESSIBILITY_TEXT_LIMIT: usize = 1024 * 1024;

// Keep the number of possible text nodes bounded even for mostly empty lines.
const MAX_ACCESSIBILITY_EXCERPT_BYTES: usize = 4 * 1024;

impl<M: InputModeKind> InputBaseState<M> {
    fn accessibility_text_limit(&self) -> Option<usize> {
        self.is_multi_line()
            .then_some(FULL_ACCESSIBILITY_TEXT_LIMIT)
    }

    pub(super) fn exposes_full_accessibility_text(&self) -> bool {
        self.accessibility_text_limit()
            .is_none_or(|limit| self.text.len() <= limit)
    }

    /// The runs for this frame, or None where the field gives no text: no accessibility
    /// client, or a masked or unexposed value.
    /// `full_text` shares the copy made for the accessible value. Large bounded
    /// fields copy only their excerpt and leave the full value absent.
    pub(super) fn accessibility_text_runs(
        &mut self,
        full_text: Option<&str>,
        window: &Window,
    ) -> Option<A11yTextRuns> {
        let accessibility = self.accessibility.as_ref()?;
        if !window.is_a11y_active() || !accessibility.value_exposed() || self.masked {
            return None;
        }
        let range = self.selected_range();
        let selection = if self.is_selection_reversed() {
            (range.end, range.start)
        } else {
            (range.start, range.end)
        };
        let scale = window.scale_factor();
        let Some(text) = full_text else {
            self.a11y_text_cache = None;
            let limit = self.accessibility_text_limit()?;
            return capture_excerpt(&self.text, selection, limit, scale);
        };
        if self.is_multi_line() {
            // Multi-line runs carry no character positions, so they depend only on the
            // text and can be kept between frames.
            return A11yTextCache::runs(&mut self.a11y_text_cache, text, Some(selection), scale);
        }
        // The previous frame's layout describes this text only while its one line has
        // exactly this text's length.
        let has_layout = !self.is_multi_line()
            && self.last_layout.as_ref().is_some_and(|layout| {
                layout.lines.len() == 1
                    && layout.visible_line_byte_offsets.first() == Some(&0)
                    && layout.lines[0].len() == text.len()
            });
        A11yTextRuns::capture(text, Some(selection), scale, |bytes| {
            has_layout.then(|| self.range_to_bounds(&bytes)).flatten()
        })
    }

    /// Select what an assistive client asks for, given in positions of the `runs` that
    /// described the text at `revision`.
    pub(super) fn handle_accessibility_set_text_selection(
        &mut self,
        data: Option<&accesskit::ActionData>,
        runs: &A11yTextRuns,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(accesskit::ActionData::SetTextSelection(selection)) = data else {
            return;
        };
        // The positions mean nothing in a text that changed after its runs were given, and
        // a composition has a caret of its own.
        if self.document_revision != revision || self.masked || self.is_composing() {
            return;
        }
        let offset_of = |position| {
            let offset = runs.byte_offset(position)?;
            // An excerpt can start or end inside a character.
            let previous = previous_grapheme_boundary(&self.text, offset);
            if next_grapheme_boundary(&self.text, previous) == offset {
                Some(offset)
            } else {
                Some(previous)
            }
        };
        let (Some(anchor), Some(focus)) = (offset_of(selection.anchor), offset_of(selection.focus))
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
    (anchor, focus): (usize, usize),
    limit: usize,
    scale: f32,
) -> Option<A11yTextRuns> {
    let budget = limit.min(MAX_ACCESSIBILITY_EXCERPT_BYTES);
    let before = budget / 2;
    let focus = text.clip_offset(focus, Bias::Left);
    let start = text.clip_offset(focus.saturating_sub(before), Bias::Right);
    let end = text.clip_offset(focus.saturating_add(budget - before), Bias::Left);
    let selection = (anchor.clamp(start, end) - start, focus - start);
    let excerpt = text.slice(start..end).to_string();
    let mut runs = A11yTextRuns::capture(&excerpt, Some(selection), scale, |_| None)?;
    runs.base = start;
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

/// The field's text runs and its selection, as character positions in those runs.
pub(crate) struct A11yTextRuns {
    runs: Vec<Rc<Run>>,
    /// The index of each run's first character in the whole text.
    starts: Vec<usize>,
    /// The (anchor, focus) character indices, or None where nothing is selected and there
    /// is no caret, as in read-only text.
    selection: Option<(usize, usize)>,
    /// The byte offset of the first run in the field's text, past 0 for an excerpt.
    base: usize,
    /// Each run's node, as last pushed.
    ids: RefCell<Vec<accesskit::NodeId>>,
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
    bounds_of: impl Fn(std::ops::Range<usize>) -> Option<Bounds<Pixels>>,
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
    scale: f32,
    lines: Vec<Line>,
}

impl A11yTextCache {
    /// The runs of `text`, reusing the lines before and after its difference from the
    /// previous text.
    pub(super) fn runs(
        cache: &mut Option<Self>,
        text: &str,
        selection: Option<(usize, usize)>,
        scale: f32,
    ) -> Option<A11yTextRuns> {
        let lines = match cache.take() {
            Some(old) if old.scale == scale => old.update(text, scale),
            _ => capture_lines(text, 0, scale, |_| None),
        };
        let Some(lines) = lines else {
            return None;
        };
        let runs = A11yTextRuns::from_lines(&lines, text, selection, scale);
        *cache = Some(Self {
            text: text.to_owned(),
            scale,
            lines,
        });
        Some(runs)
    }

    fn update(self, text: &str, scale: f32) -> Option<Vec<Line>> {
        let old = self.text.as_bytes();
        let new = text.as_bytes();
        if old == new {
            return Some(self.lines);
        }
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
        let middle = capture_lines(&text[head..middle_end], head, scale, |_| None)?;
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
        bounds_of: impl Fn(std::ops::Range<usize>) -> Option<Bounds<Pixels>>,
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
        let mut runs = Vec::new();
        let mut starts = Vec::new();
        let mut start = 0;
        for line in lines {
            for run in &line.runs {
                runs.push(run.clone());
                starts.push(start);
                start += run.len();
            }
        }
        if runs.last().is_none_or(|run| run.ends_line()) {
            // An empty field, or a text ending in a line break, still has a caret after its
            // last character, and a caret needs a run to sit in.
            runs.push(Rc::new(Run::new(&[], false, scale)));
            starts.push(start);
        }
        Self {
            runs,
            starts,
            selection: selection.map(|(anchor, focus)| {
                (
                    character_index(lines, text, anchor),
                    character_index(lines, text, focus),
                )
            }),
            base: 0,
            ids: RefCell::default(),
        }
    }

    /// The byte offset of `position` in the field's text, or None where these runs have no
    /// such position.
    fn byte_offset(&self, position: accesskit::TextPosition) -> Option<usize> {
        let index = self
            .ids
            .borrow()
            .iter()
            .position(|id| *id == position.node)?;
        let characters = self.runs[index]
            .character_lengths
            .get(..position.character_index)?;
        let before: usize = self.runs[..index].iter().map(|run| run.text.len()).sum();
        let within: usize = characters.iter().map(|&length| usize::from(length)).sum();
        Some(self.base + before + within)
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

    pub(crate) fn push(&self, builder: &mut gpui::A11ySubtreeBuilder) {
        let ids: Vec<_> = (0..self.runs.len())
            // An excerpt follows the caret: in another excerpt the same index is another place.
            .map(|index| builder.synthetic_node_id(("text-run", self.base, index)))
            .collect();
        let selection = self
            .selection
            .map(|(anchor, focus)| accesskit::TextSelection {
                anchor: position(self, &ids, anchor),
                focus: position(self, &ids, focus),
            });
        let mut previous_continues = false;
        for (index, run) in self.runs.iter().enumerate() {
            let id = ids[index];
            let mut node = accesskit::Node::new(accesskit::Role::TextRun);
            node.set_text_direction(accesskit::TextDirection::LeftToRight);
            if run.continues {
                node.set_next_on_line(ids[index + 1]);
            }
            if previous_continues {
                node.set_previous_on_line(ids[index - 1]);
            }
            previous_continues = run.continues;
            node.set_value(run.text.as_str());
            node.set_character_lengths(run.character_lengths.as_slice());
            node.set_word_starts(run.word_starts.as_slice());
            if let Some((positions, widths)) = &run.geometry {
                node.set_character_positions(positions.as_slice());
                node.set_character_widths(widths.as_slice());
            }
            if let Some(bounds) = run.bounds {
                node.set_bounds(bounds);
            }
            builder.push_child(id, node);
        }
        if let Some(selection) = selection {
            builder.parent_node().set_text_selection(selection);
        }
        self.ids.replace(ids);
    }
}

impl Run {
    fn new(chunk: &[Grapheme<'_>], has_geometry: bool, scale: f32) -> Self {
        let text: String = chunk.iter().map(|g| g.text).collect();
        let character_lengths = chunk.iter().map(|g| g.text.len() as u8).collect();
        let word_starts = chunk
            .iter()
            .enumerate()
            .filter(|(_, g)| g.is_word_start)
            .map(|(index, _)| index as u8)
            .collect();
        let bounds: Option<Vec<Bounds<Pixels>>> =
            has_geometry.then(|| chunk.iter().filter_map(|g| g.bounds).collect());
        let run_bounds = bounds.as_ref().and_then(|all| union(all, scale));
        let geometry = bounds.zip(run_bounds).map(|(all, run)| {
            let positions = all
                .iter()
                .map(|b| f32::from(b.origin.x) * scale - run.x0 as f32)
                .collect();
            let widths = all
                .iter()
                .map(|b| f32::from(b.size.width) * scale)
                .collect();
            (positions, widths)
        });
        Self {
            text,
            character_lengths,
            word_starts,
            geometry,
            bounds: run_bounds,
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

fn is_line_break(grapheme: &str) -> bool {
    matches!(grapheme, "\n" | "\r\n" | "\r")
}

/// The grapheme index at byte `offset`, counting a grapheme the offset falls inside as before it.
/// Whole lines before the offset are counted from their lengths, not split again.
fn character_index(lines: &[Line], text: &str, offset: usize) -> usize {
    let mut bytes = 0;
    let mut characters = 0;
    for line in lines {
        if bytes + line.bytes >= offset {
            break;
        }
        bytes += line.bytes;
        characters += line.characters;
    }
    let rest = &text[bytes..];
    characters
        + rest
            .grapheme_indices(true)
            .take_while(|(start, _)| bytes + *start < offset)
            .count()
}

/// The position of the `index`-th character of the whole text, in its run. An index at the
/// end of a run that does not end in a line break sits at that run's end, never at the start
/// of the next run; after a line break it sits at the start of the next line.
fn position(
    runs: &A11yTextRuns,
    ids: &[accesskit::NodeId],
    index: usize,
) -> accesskit::TextPosition {
    let last = runs.runs.len() - 1;
    let run = runs
        .runs
        .iter()
        .zip(&runs.starts)
        .position(|(run, start)| {
            let end = start + run.len();
            index < end || (index == end && !run.ends_line())
        })
        .unwrap_or(last);
    accesskit::TextPosition {
        node: ids[run],
        character_index: index
            .saturating_sub(runs.starts[run])
            .min(runs.runs[run].len()),
    }
}

/// The physical-pixel rectangle around every bounds in `all`.
fn union(all: &[Bounds<Pixels>], scale: f32) -> Option<accesskit::Rect> {
    let first = all.first()?;
    let mut rect = *first;
    for bounds in &all[1..] {
        rect = rect.union(bounds);
    }
    Some(accesskit::Rect {
        x0: f64::from(f32::from(rect.origin.x) * scale),
        y0: f64::from(f32::from(rect.origin.y) * scale),
        x1: f64::from(f32::from(rect.origin.x + rect.size.width) * scale),
        y1: f64::from(f32::from(rect.origin.y + rect.size.height) * scale),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{InputAccessibility, InputState, TextareaState};
    use gpui::{EntityInputHandler as _, TestAppContext};
    use std::ops::Range;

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
        let ids: Vec<_> = (0..runs.runs.len() as u64).map(accesskit::NodeId).collect();
        let p = position(runs, &ids, index);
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
        let runs = capture_excerpt(&text, (text.len(), focus), 16 * 1024, 1.).unwrap();
        let excerpt = runs.text();
        assert!(excerpt.len() <= MAX_ACCESSIBILITY_EXCERPT_BYTES);
        assert!(excerpt.ends_with('🦀'));
        let (anchor, focus) = runs.selection().unwrap();
        assert_eq!(anchor, excerpt.graphemes(true).count());
        assert_eq!(excerpt.graphemes(true).nth(focus), Some("h"));
    }

    fn describe(runs: &A11yTextRuns) -> Vec<(String, Vec<u8>, Vec<u8>, bool, usize)> {
        runs.runs
            .iter()
            .zip(&runs.starts)
            .map(|(run, start)| {
                (
                    run.text.clone(),
                    run.character_lengths.clone(),
                    run.word_starts.clone(),
                    run.continues,
                    *start,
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
            let cached = A11yTextCache::runs(&mut cache, text, selection, 1.0).unwrap();
            let fresh = A11yTextRuns::capture(text, selection, 1.0, |_| None).unwrap();
            assert_eq!(describe(&cached), describe(&fresh), "{text:?}");
            assert_eq!(cached.selection, fresh.selection, "{text:?}");
        }
    }

    #[test]
    fn an_unchanged_line_keeps_its_runs_across_an_edit() {
        let mut cache = None;
        let before = A11yTextCache::runs(&mut cache, "a\nb\nc\n", None, 1.0).unwrap();
        let after = A11yTextCache::runs(&mut cache, "a\nbX\nc\n", None, 1.0).unwrap();
        assert!(Rc::ptr_eq(&before.runs[0], &after.runs[0]));
        assert!(!Rc::ptr_eq(&before.runs[1], &after.runs[1]));
        assert!(Rc::ptr_eq(&before.runs[2], &after.runs[2]));
    }

    fn number_nodes(runs: &A11yTextRuns) {
        let ids = (0..runs.runs.len() as u64).map(accesskit::NodeId).collect();
        runs.ids.replace(ids);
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
        let full_text = state
            .exposes_full_accessibility_text()
            .then(|| state.text.to_string());
        let runs = state
            .accessibility_text_runs(full_text.as_deref(), window)
            .unwrap();
        number_nodes(&runs);
        let data = request(anchor, focus);
        let revision = state.document_revision;
        state.handle_accessibility_set_text_selection(Some(&data), &runs, revision, cx);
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
        let runs = capture(&text, (0, 0));
        number_nodes(&runs);
        let starts = text.grapheme_indices(true).map(|(start, _)| start);
        for (index, offset) in starts.chain([text.len()]).enumerate() {
            let position = position(&runs, &runs.ids.borrow(), index);
            assert_eq!(runs.byte_offset(position), Some(offset), "{position:?}");
        }
        // The end of a full run is the start of the run that continues its line.
        assert_eq!(
            runs.byte_offset(at_character(2, RUN_CHARACTERS)),
            runs.byte_offset(at_character(3, 0))
        );
        assert_eq!(runs.byte_offset(at_character(0, 5)), None);
        assert_eq!(runs.byte_offset(at_character(99, 0)), None);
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

                let runs = capture("one two", (0, 0));
                number_nodes(&runs);
                let data = request((0, 1), (0, 6));
                let revision = state.document_revision;
                state.set_masked(true, window, cx);
                let before = state.selected_range();
                state.handle_accessibility_set_text_selection(Some(&data), &runs, revision, cx);
                assert_eq!(state.selected_range(), before);
                state.set_masked(false, window, cx);

                state.set_value("two one", window, cx);
                let before = state.selected_range();
                state.handle_accessibility_set_text_selection(Some(&data), &runs, revision, cx);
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
                let runs = state.accessibility_text_runs(None, window).unwrap();
                let (run, _) = at(&runs, focus(&runs));
                select(state, (run as u64, 1), (run as u64 + 1, 1), window, cx);
                let expected = middle + line.len() - 1..middle + line.len() * 2 - 1;
                assert_eq!(state.selected_range(), expected);

                // The excerpt starts inside a family: the caret goes before all of it.
                state.set_selected_range(middle..middle, cx);
                let start = state.accessibility_text_runs(None, window).unwrap().base;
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
        let kept = run_ids_at(middle);
        assert!(!kept.is_empty());
        assert!(kept.is_disjoint(&run_ids_at(middle + line.len())));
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
