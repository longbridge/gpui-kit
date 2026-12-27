//! Summed widths, with synthetic shapers standing in for fonts. Advances are exact binary
//! fractions, so sums compare exactly.

use std::cell::Cell;

use unicode_segmentation::UnicodeSegmentation as _;

use super::*;

const ASCII: f64 = 7.125;
const WIDE: f64 = 15.75;
const TAB_STOP: f32 = 28.5;

/// Wide characters take two columns, everything else one.
fn advance(c: char) -> f64 {
    if c >= '\u{3000}' { WIDE } else { ASCII }
}

/// Shaped width of `text` from `x = 0`, with tabs expanded to the next stop.
fn reference(text: &str, tab_stop: f64) -> f64 {
    let mut x = 0.0;
    for c in text.chars() {
        if c == '\t' {
            x = tab_stop * ((x / tab_stop).floor() + 1.0);
        } else {
            x += advance(c);
        }
    }
    x
}

fn shaper(text: &str) -> Pixels {
    px(reference(text, f64::from(TAB_STOP)) as f32)
}

/// Glyph starts of `text` as `measure` shapes it: the width of each prefix, then of the text.
fn starts_from(measure: impl Fn(&str) -> Pixels, text: &str) -> Vec<Pixels> {
    let ends = text.char_indices().map(|(i, c)| i + c.len_utf8());
    std::iter::once(px(0.))
        .chain(ends.map(|end| measure(&text[..end])))
        .collect()
}

fn starts(text: &str) -> Vec<Pixels> {
    starts_from(shaper, text)
}

fn monospace() -> MonospaceWidths {
    let starts = |text: &str| {
        let mut x = 0.0;
        let mut starts = vec![px(0.)];
        for _ in text.chars() {
            x += ASCII;
            starts.push(px(x as f32));
        }
        starts
    };
    let measure = |text: &str| px((text.chars().count() as f64 * ASCII) as f32);
    MonospaceWidths::detect(starts, measure).unwrap()
}

/// Widths of `line` with the default shaper, or `None`.
fn widths_of(chars: &mut CharWidths, line: &str) -> Option<Vec<Pixels>> {
    let monospace = monospace();
    let widths = chars.line_widths(line, &monospace, px(TAB_STOP), &mut shaper, &mut starts)?;
    Some(
        (0..=line.len())
            .filter(|&i| line.is_char_boundary(i))
            .map(|i| widths.width(0..i))
            .collect(),
    )
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % bound
    }
}

fn random_line(rng: &mut Lcg, len: usize) -> String {
    const POOL: &[char] = &[
        'a', 'Z', ' ', '~', '\t', 'é', 'ÿ', 'Ā', 'β', 'Ж', '—', '、', 'あ', 'カ', '中', '한', 'Ａ',
    ];
    (0..len).map(|_| POOL[rng.next(POOL.len())]).collect()
}

#[test]
fn fast_characters_cover_each_row_of_the_table() {
    for c in [
        ' ', '~', 'a', '\t', '¡', '¬', '®', 'ÿ', 'Ā', 'ſ', 'Α', 'Ρ', 'Σ', 'ω', 'Ё', 'А', 'я', 'ё',
        '‐', '‧', '‰', '›', '\u{3000}', '〩', '〰', '〿', 'ぁ', 'ゖ', 'ァ', 'ヺ', 'ー', '㐀', '䶿',
        '一', '鿿', '가', '힣', '！', '｠', '￠', '￦', '←', '→', '⇧', '−', '⋿', '⌀', '⌃', '⌘',
        '⌥', '⏎', '⏴', '⏻', '⏿', '─', '▶', '▾', '●', '◼', '◿',
    ] {
        assert!(is_fast_char(c), "{c:?} should be fast");
    }
}

#[test]
fn characters_that_combine_or_join_are_not_fast() {
    for c in [
        '\r', '\n', '\u{00A0}', '\u{00AD}', '\u{0301}', '\u{3099}', '\u{302A}', '😀', 'ع', 'क',
        '\u{0000}', '\u{007F}', '\u{FE0F}', '⌚', '⌛', '⏩', '⏳', '⏸', '⏺', '◽', '◾', '✕', '☁',
    ] {
        assert!(!is_fast_char(c), "{c:?} should not be fast");
    }
}

/// `fast_wrap` takes the ends of the characters for the ends of the graphemes.
#[test]
fn every_fast_character_is_a_grapheme_next_to_any_other() {
    // One of each kind that the rules for graphemes tell apart, among the fast characters: a
    // control character, Hangul syllables with and without a final consonant, a pictograph, and
    // the rest.
    let kinds = ['\t', '가', '각', '↔', 'a', '中'];
    for c in ('\0'..=char::MAX).filter(|&c| is_fast_char(c)) {
        let text: String = kinds.iter().flat_map(|&kind| [c, kind, c, c]).collect();
        assert!(
            text.graphemes(true).eq(text.split_inclusive(|_| true)),
            "{c:?}"
        );
    }
}

#[test]
fn widths_of_random_ranges_equal_the_reference() {
    let monospace = monospace();
    let mut chars = CharWidths::default();
    let mut rng = Lcg(7);
    for _ in 0..300 {
        let len = 1 + rng.next(40);
        let line = random_line(&mut rng, len);
        let Some(widths) =
            chars.line_widths(&line, &monospace, px(TAB_STOP), &mut shaper, &mut starts)
        else {
            assert!(is_printable_ascii(&line), "{line:?}");
            continue;
        };
        let bounds: Vec<usize> = (0..=line.len())
            .filter(|&i| line.is_char_boundary(i))
            .collect();
        for _ in 0..30 {
            let a = bounds[rng.next(bounds.len())];
            let b = bounds[rng.next(bounds.len())];
            let range = a.min(b)..a.max(b);
            let expected = reference(&line[range.clone()], f64::from(TAB_STOP));
            assert_eq!(
                widths.width(range.clone()),
                px(expected as f32),
                "{line:?} {range:?}"
            );
        }
    }
}

#[test]
fn tabs_count_stops_from_the_start_of_the_range() {
    let monospace = monospace();
    let mut chars = CharWidths::default();
    let line = "\t中\t\tab\t";
    let widths = chars
        .line_widths(line, &monospace, px(TAB_STOP), &mut shaper, &mut starts)
        .unwrap();
    let tab = TAB_STOP as f64;
    // A tab at the start of a range.
    assert_eq!(widths.width(0..1), px(TAB_STOP));
    // Two tabs in a row.
    let (second, third) = (1 + '中'.len_utf8(), 2 + '中'.len_utf8());
    assert_eq!(widths.width(second..third + 1), px((2.0 * tab) as f32));
    // A tab as the last character.
    assert_eq!(widths.width(line.len() - 3..line.len()), px(TAB_STOP));
    // A range with no tab.
    assert_eq!(widths.width(third + 1..third + 3), px((2.0 * ASCII) as f32));
    // The whole line.
    assert_eq!(widths.width(0..line.len()), shaper(line));
}

#[test]
fn a_character_whose_pair_width_differs_is_rejected() {
    let monospace = monospace();
    let mut chars = CharWidths::default();
    let kerned = |text: &str| {
        let base = shaper(text);
        if text.starts_with('Ж') && text.chars().count() > 1 {
            base + px(1.0)
        } else {
            base
        }
    };
    let mut kerned_starts = |text: &str| starts_from(kerned, text);
    let mut kerned = kerned;
    assert!(
        chars
            .line_widths(
                "aЖb",
                &monospace,
                px(TAB_STOP),
                &mut kerned,
                &mut kerned_starts
            )
            .is_none()
    );
    assert_eq!(chars.others.get(&'Ж'), Some(&None));
    // The rejection is remembered, so a second line makes no shaping call.
    let calls = Cell::new(0);
    let mut counted = |text: &str| {
        calls.set(calls.get() + 1);
        shaper(text)
    };
    assert!(
        chars
            .line_widths("Жx", &monospace, px(TAB_STOP), &mut counted, &mut starts)
            .is_none()
    );
    assert_eq!(calls.get(), 0);
}

#[test]
fn a_line_that_differs_from_its_shaped_width_is_rejected_once() {
    let monospace = monospace();
    let mut chars = CharWidths::default();
    let calls = Cell::new(0);
    let mut off = |text: &str| {
        calls.set(calls.get() + 1);
        if text.chars().count() > 8 {
            shaper(text) + px(0.5)
        } else {
            shaper(text)
        }
    };
    let line = "あいうえおかきくけこ";
    assert!(
        chars
            .line_widths(line, &monospace, px(TAB_STOP), &mut off, &mut starts)
            .is_none()
    );
    let first = calls.get();
    assert!(first > 0);
    assert!(
        chars
            .line_widths(line, &monospace, px(TAB_STOP), &mut off, &mut starts)
            .is_none()
    );
    assert_eq!(calls.get(), first);
}

#[test]
fn a_passing_line_shapes_the_line_once_and_its_new_characters_in_one_call() {
    let monospace = monospace();
    let mut chars = CharWidths::default();
    let calls = Cell::new(0);
    let mut counted = |text: &str| {
        calls.set(calls.get() + 1);
        shaper(text)
    };
    let batches = Cell::new(0);
    let mut counted_starts = |text: &str| {
        batches.set(batches.get() + 1);
        starts(text)
    };
    let line = "ab中文中\tx";
    assert!(
        chars
            .line_widths(
                line,
                &monospace,
                px(TAB_STOP),
                &mut counted,
                &mut counted_starts
            )
            .is_some()
    );
    assert_eq!((calls.get(), batches.get()), (1, 1));
    assert_eq!(chars.others.get(&'中'), Some(&Some(WIDE)));
    calls.set(0);
    assert!(
        chars
            .line_widths(line, &monospace, px(TAB_STOP), &mut counted, &mut starts)
            .is_some()
    );
    assert_eq!(calls.get(), 0);
    // Another line with known characters shapes only the line.
    assert!(
        chars
            .line_widths("文中a", &monospace, px(TAB_STOP), &mut counted, &mut starts)
            .is_some()
    );
    assert_eq!(calls.get(), 1);
}

#[test]
fn new_characters_are_measured_sixteen_to_a_shaping_call() {
    let monospace = monospace();
    let mut chars = CharWidths::default();
    let batches = Cell::new(0);
    let mut counted_starts = |text: &str| {
        batches.set(batches.get() + 1);
        starts(text)
    };
    let line: String = ('一'..='鿿').take(2 * BATCH_CHARS + 1).collect();
    let widths = chars
        .line_widths(
            &line,
            &monospace,
            px(TAB_STOP),
            &mut shaper,
            &mut counted_starts,
        )
        .unwrap();
    assert_eq!(widths.width(0..line.len()), shaper(&line));
    assert_eq!(batches.get(), 3);
}

#[test]
fn a_batch_without_one_glyph_per_character_is_measured_character_by_character() {
    let monospace = monospace();
    let mut chars = CharWidths::default();
    let calls = Cell::new(0);
    let mut counted = |text: &str| {
        calls.set(calls.get() + 1);
        shaper(text)
    };
    // A shaper that drops a glyph, as one that draws two characters with one glyph would.
    let mut short_starts = |text: &str| {
        let mut starts = starts(text);
        starts.pop();
        starts
    };
    let line = "中文";
    let widths = chars
        .line_widths(
            line,
            &monospace,
            px(TAB_STOP),
            &mut counted,
            &mut short_starts,
        )
        .unwrap();
    assert_eq!(widths.width(0..line.len()), shaper(line));
    assert_eq!(calls.get(), 2 * 2 + 1);
}

#[test]
fn a_character_rejected_in_a_batch_leaves_the_others_measured() {
    let monospace = monospace();
    let mut chars = CharWidths::default();
    let kerned = |text: &str| {
        let pairs = text.matches("ЖЖ").count();
        shaper(text) + px(pairs as f32)
    };
    let mut kerned_starts = |text: &str| starts_from(kerned, text);
    let mut kerned = kerned;
    assert!(
        chars
            .line_widths(
                "中Ж文",
                &monospace,
                px(TAB_STOP),
                &mut kerned,
                &mut kerned_starts
            )
            .is_none()
    );
    assert_eq!(chars.others.get(&'Ж'), Some(&None));
    assert_eq!(chars.others.get(&'中'), Some(&Some(WIDE)));
    assert_eq!(chars.others.get(&'文'), Some(&Some(WIDE)));
}

#[test]
fn lines_of_ascii_and_tabs_share_one_comparison_with_the_shaper() {
    let monospace = monospace();
    let mut chars = CharWidths::default();
    let calls = Cell::new(0);
    let mut counted = |text: &str| {
        calls.set(calls.get() + 1);
        shaper(text)
    };
    for (line, expected_calls) in [("\tfirst line", 1), ("\t\tsecond\tline", 1), ("x\ty", 1)] {
        assert!(
            chars
                .line_widths(line, &monospace, px(TAB_STOP), &mut counted, &mut starts)
                .is_some()
        );
        assert_eq!(calls.get(), expected_calls, "{line:?}");
    }
    // A line with a wide character is still compared on its own.
    assert!(
        chars
            .line_widths("\t中", &monospace, px(TAB_STOP), &mut counted, &mut starts)
            .is_some()
    );
    assert_eq!(calls.get(), 1 + 1);
}

#[test]
fn a_failed_comparison_keeps_every_line_of_ascii_and_tabs_on_the_shaped_path() {
    let monospace = monospace();
    let mut chars = CharWidths::default();
    let calls = Cell::new(0);
    // A shaper whose tabs are wider than the tab stop arithmetic says.
    let mut wide_tabs = |text: &str| {
        calls.set(calls.get() + 1);
        shaper(text) + px(text.matches('\t').count() as f32)
    };
    for line in ["\tfirst", "\tsecond"] {
        assert!(
            chars
                .line_widths(line, &monospace, px(TAB_STOP), &mut wide_tabs, &mut starts)
                .is_none()
        );
    }
    assert_eq!(calls.get(), 1);
    chars.clear();
    assert!(
        chars
            .line_widths(
                "\tfirst",
                &monospace,
                px(TAB_STOP),
                &mut shaper,
                &mut starts
            )
            .is_some(),
        "clear forgets the failed comparison"
    );
}

/// JSON on one line, as programs write it, with a wide character in each entry.
fn json_line(bytes: usize) -> String {
    let mut line = String::new();
    for id in 0.. {
        if line.len() >= bytes {
            break;
        }
        line.push_str(&format!("{{\"id\":{id},\"name\":\"中文\"}},"));
    }
    line
}

/// Width of `text` with the advances of each word added in `f32`, then the words, as cosmic-text
/// does on Linux. The rounding of each addition adds up over a long text.
fn drifting(text: &str) -> Pixels {
    let mut x = 0_f32;
    for word in text.split_inclusive([' ', '\t']) {
        x += word
            .trim_end_matches('\t')
            .chars()
            .map(advance_in_f32)
            .sum::<f32>();
        if word.ends_with('\t') {
            x = next_tab_stop(f64::from(x), DRIFTING_TAB_STOP) as f32;
        }
    }
    px(x)
}

const DRIFTING_TAB_STOP: f64 = 4.0 * 8.4;

fn advance_in_f32(c: char) -> f32 {
    if c >= '\u{3000}' { 14.0 } else { 8.4 }
}

fn drifting_monospace() -> MonospaceWidths {
    MonospaceWidths::detect(|text| starts_from(drifting, text), drifting).unwrap()
}

#[test]
fn pieces_cover_a_line_and_share_one_character() {
    let mut rng = Lcg(11);
    let mut lines: Vec<String> = (0..60).map(|i| random_line(&mut rng, i * 50)).collect();
    // The hash of the last characters is the same everywhere in a text that repeats one.
    lines.extend([' ', 'a', '0', 'é', '中', 'あ'].map(|c| c.to_string().repeat(5000)));
    for line in &lines {
        let pieces: Vec<_> = pieces(line).collect();
        assert_eq!(pieces.first().map_or(0, |piece| piece.start), 0);
        assert_eq!(pieces.last().map_or(0, |piece| piece.end), line.len());
        for (ix, piece) in pieces.iter().enumerate() {
            let text = &line[piece.clone()];
            assert!(text.len() <= MAX_PIECE_BYTES + 3, "{}", text.len());
            if let Some(next) = pieces.get(ix + 1) {
                // The text behind a tab is compared on its own.
                let shared = usize::from(!line[..next.start].ends_with('\t'));
                assert_eq!(line[next.start..piece.end].chars().count(), shared);
                assert!(text.len() >= MIN_PIECE_BYTES);
            }
        }
        if line.len() <= MAX_PIECE_BYTES {
            assert!(pieces.len() <= 1, "a line of normal length is one piece");
        }
    }
}

#[test]
fn a_long_line_passes_although_the_shaper_drifts_over_its_length() {
    let monospace = drifting_monospace();
    let line = json_line(100_000);
    let tab_stop = px(DRIFTING_TAB_STOP as f32);
    let mut chars = CharWidths::default();
    let mut starts = |text: &str| starts_from(drifting, text);
    let widths = chars
        .line_widths(&line, &monospace, tab_stop, &mut drifting, &mut starts)
        .expect("a long line should not be shaped prefix by prefix");
    let exact: f64 = line.chars().map(|c| f64::from(advance_in_f32(c))).sum();
    assert_eq!(widths.width(0..line.len()), px(exact as f32));
    let drift = f32::from(drifting(&line) - px(exact as f32)).abs();
    assert!(
        drift > 2.0 * exact as f32 * LINE_TOLERANCE_RATIO,
        "the line drifts by only {drift}px, so it would pass as a whole"
    );
}

#[test]
fn a_line_of_any_length_passes_although_the_shaper_drifts() {
    let monospace = drifting_monospace();
    let tab_stop = px(DRIFTING_TAB_STOP as f32);
    let ascii = "0123456789".repeat(MAX_WHOLE_LINE_BYTES);
    let lines = [
        json_line(2 * MAX_WHOLE_LINE_BYTES),
        "中文字符".repeat(MAX_WHOLE_LINE_BYTES),
        format!("é{ascii}"),
        "中文\tab\t".repeat(MAX_WHOLE_LINE_BYTES),
    ];
    for line in &lines {
        let mut chars = CharWidths::default();
        for end in (1..2 * MAX_WHOLE_LINE_BYTES).filter(|&end| line.is_char_boundary(end)) {
            let line = &line[..end];
            let mut starts = |text: &str| starts_from(drifting, text);
            let widths = chars.line_widths(line, &monospace, tab_stop, &mut drifting, &mut starts);
            assert!(widths.is_some() || is_printable_ascii(line), "{end} bytes");
        }
    }
}

/// Below `MAX_WHOLE_LINE_BYTES` too, the shaper's rounding can be more than the tolerance.
#[test]
fn a_line_that_differs_as_a_whole_by_rounding_passes_by_its_pieces() {
    let monospace = monospace();
    let rounding = |text: &str| (text.chars().count() as f32).powi(2) * 1.5e-7;
    let mut rounded = |text: &str| shaper(text) + px(rounding(text));
    let line = format!("é{}", "0123456789".repeat(100));
    assert!(line.len() <= MAX_WHOLE_LINE_BYTES);
    let tolerance = f32::from(shaper(&line)) * LINE_TOLERANCE_RATIO;
    assert!(
        rounding(&line) > 1.5 * tolerance,
        "the line would pass as a whole"
    );
    let mut chars = CharWidths::default();
    let widths = chars.line_widths(&line, &monospace, px(TAB_STOP), &mut rounded, &mut starts);
    assert!(widths.is_some());
    // With a tab, the rounding could also move the tab, so the line is shaped.
    let line = line.replacen('é', "é\t", 1);
    assert!(line.len() <= MAX_WHOLE_LINE_BYTES);
    let widths = chars.line_widths(&line, &monospace, px(TAB_STOP), &mut rounded, &mut starts);
    assert!(widths.is_none());
}

#[test]
fn a_long_line_at_another_width_is_looked_up_as_a_whole() {
    let monospace = monospace();
    for line in [json_line(20_000), "中文\tab\t".repeat(2000)] {
        let mut chars = CharWidths::default();
        let widths = |chars: &mut CharWidths, mut shaped: &dyn Fn(&str) -> Pixels| {
            chars
                .line_widths(&line, &monospace, px(TAB_STOP), &mut shaped, &mut starts)
                .is_some()
        };
        assert!(widths(&mut chars, &shaper));
        // Only the line's own result is left, so the pieces would have to be shaped again.
        let key = TextChecks::key(&line, true);
        chars.checks.results.retain(|&other, _| other == key);
        assert_eq!(chars.checks.results.len(), 1);
        assert!(widths(&mut chars, &|_| panic!(
            "the line was compared already"
        )));
    }
}

#[test]
fn a_long_line_with_tabs_is_shaped_about_once() {
    let monospace = monospace();
    // No two pieces are the same, so none is known from before.
    let line: String = (0..2000)
        .map(|id| format!("中文字符{id}\tab\t符混中文{id}\t"))
        .collect();
    let shaped_bytes = Cell::new(0);
    let calls = Cell::new(0);
    let count = |text: &str| {
        shaped_bytes.set(shaped_bytes.get() + text.len());
        calls.set(calls.get() + 1);
    };
    let mut counted = |text: &str| {
        count(text);
        shaper(text)
    };
    let mut counted_starts = |text: &str| {
        count(text);
        starts(text)
    };
    let mut chars = CharWidths::default();
    let widths = chars.line_widths(
        &line,
        &monospace,
        px(TAB_STOP),
        &mut counted,
        &mut counted_starts,
    );
    assert!(widths.is_some());
    let bytes = shaped_bytes.get();
    assert!(bytes <= line.len() + 2 * MAX_PIECE_BYTES, "{bytes} bytes");
    // Not one for the text between each two tabs. The other calls are for the new characters and
    // the tab stops.
    let calls = calls.get();
    assert!(calls <= pieces(&line).count() + 2, "{calls} calls");
}

#[test]
fn a_word_repeated_between_tabs_is_shaped_once() {
    let monospace = monospace();
    let line: String = (0..2000)
        .map(|id| ["東京", "大阪府", "é", "合計"][id * id % 7 % 4].to_string() + "\t")
        .collect();
    let shaped_bytes = Cell::new(0);
    let count = |text: &str| shaped_bytes.set(shaped_bytes.get() + text.len());
    let mut counted = |text: &str| {
        count(text);
        shaper(text)
    };
    let mut counted_starts = |text: &str| {
        count(text);
        starts(text)
    };
    let mut chars = CharWidths::default();
    let stop = px(TAB_STOP);
    let widths = chars.line_widths(&line, &monospace, stop, &mut counted, &mut counted_starts);
    assert!(widths.is_some());
    let bytes = shaped_bytes.get();
    assert!(bytes < 3 * MAX_PIECE_BYTES, "{bytes} bytes");
}

/// The text between tabs says nothing about where a tab ends.
#[test]
fn a_long_line_is_rejected_when_the_shaper_ends_tabs_elsewhere() {
    let monospace = monospace();
    let mut shaped = |text: &str| px(reference(text, f64::from(TAB_STOP) + 1.0) as f32);
    let line = "中文字\tab\t符混\t".repeat(2000);
    let mut chars = CharWidths::default();
    for line in [line.as_str(), &line[3..]] {
        let widths = chars.line_widths(line, &monospace, px(TAB_STOP), &mut shaped, &mut starts);
        assert!(widths.is_none());
    }
}

#[test]
fn a_long_first_line_of_ascii_and_tabs_keeps_later_ones_off_the_shaped_path() {
    let monospace = drifting_monospace();
    let tab_stop = px(DRIFTING_TAB_STOP as f32);
    let mut chars = CharWidths::default();
    let mut starts = |text: &str| starts_from(drifting, text);
    let long = format!("\t{}", "0123456789".repeat(6000));
    for line in [long.as_str(), "\tshort"] {
        assert!(
            chars
                .line_widths(line, &monospace, tab_stop, &mut drifting, &mut starts)
                .is_some()
        );
    }
}

#[test]
fn an_edit_in_a_long_line_shapes_only_the_text_around_it() {
    let monospace = monospace();
    let mut lines = vec![json_line(200_000), "中文字符".repeat(15_000)];
    lines.push(random_line(&mut Lcg(3), 60_000));
    for mut line in lines {
        let mut chars = CharWidths::default();
        let shaped_bytes = Cell::new(0);
        let mut counted = |text: &str| {
            shaped_bytes.set(shaped_bytes.get() + text.len());
            shaper(text)
        };
        let mut counted_starts = |text: &str| {
            shaped_bytes.set(shaped_bytes.get() + text.len());
            starts(text)
        };
        let mut widths = |line: &str| {
            shaped_bytes.set(0);
            let widths = chars.line_widths(
                line,
                &monospace,
                px(TAB_STOP),
                &mut counted,
                &mut counted_starts,
            );
            assert!(widths.is_some());
            shaped_bytes.get()
        };
        widths(&line);
        assert_eq!(widths(&line), 0, "an unchanged line is not shaped again");
        for part in [0, 1, 2, 3, 4] {
            let mut at = line.len() * part / 4;
            while !line.is_char_boundary(at) {
                at -= 1;
            }
            line.insert(at, 'x');
            let inserted = widths(&line);
            assert!(inserted > 0, "the changed text is compared");
            assert!(inserted <= 2000, "{inserted} bytes");
            line.remove(at);
            assert_eq!(widths(&line), 0, "the text before the edit is known");
        }
    }
}

#[test]
fn a_pair_that_changes_width_is_found_anywhere_in_a_long_line() {
    let monospace = monospace();
    let mut kerned = |text: &str| shaper(text) - px(text.matches("中文").count() as f32 * 0.5);
    let filler = json_line(MAX_WHOLE_LINE_BYTES + 500).replace("中文", "名");
    for at in (0..filler.len()).filter(|&at| filler.is_char_boundary(at)) {
        let line = [&filler[..at], "中文", &filler[at..]].concat();
        let mut chars = CharWidths::default();
        let widths = chars.line_widths(&line, &monospace, px(TAB_STOP), &mut kerned, &mut starts);
        assert!(widths.is_none(), "the pair at byte {at} was not noticed");
    }
}

/// A tab ends at the next stop, so it can take up a difference in the text before it. A piece
/// starts its tab stops anew, and then hides a difference that shows in the line as a whole.
#[test]
fn a_tab_does_not_hide_a_pair_that_changes_width_in_a_long_line() {
    let monospace = monospace();
    // The pair is narrower, and the tabs after it are expanded from where the text then ends.
    let kerned = |text: &str| {
        let mut x = 0.0;
        for (ix, run) in text.split('\t').enumerate() {
            if ix > 0 {
                x = next_tab_stop(x, f64::from(TAB_STOP));
            }
            x += reference(run, f64::from(TAB_STOP)) - run.matches("éü").count() as f64 * 0.5;
        }
        px(x as f32)
    };
    let starts = |text: &str| starts_from(kerned, text);
    let rejected = |line: &str| {
        let mut chars = CharWidths::default();
        chars
            .line_widths(line, &monospace, px(TAB_STOP), &mut { kerned }, &mut {
                starts
            })
            .is_none()
    };
    // The pair is at the end of a piece, after pieces that only hold `a`.
    let start = "a".repeat(4 * MAX_PIECE_BYTES - 2);
    assert!(rejected(&format!("{start}éaéüaa\t")));
    // Also when each piece was a line of its own before, which is only compared as a whole.
    let line = format!("{start}éaéüaa\t");
    let mut chars = CharWidths::default();
    let mut passes = |line: &str| {
        chars
            .line_widths(line, &monospace, px(TAB_STOP), &mut { kerned }, &mut {
                starts
            })
            .is_some()
    };
    let mut texts = pieces(&line).map(|piece| &line[piece]);
    // Printable ASCII alone does not come here.
    assert!(texts.all(|text| is_printable_ascii(text) || passes(text)));
    assert!(!passes(&line));
    for before in 0..8 {
        for after in 0..8 {
            let (before, after) = ("a".repeat(before), "a".repeat(after));
            for tabs in ["\t", "\t\t", "\tb\té\t"] {
                let pair = format!("{start}é{before}éü{after}{tabs}{start}");
                assert!(rejected(&pair), "{pair:?}");
                // The same text without the pair, as before the edit that joins it.
                assert!(!rejected(&pair.replace("éü", "éaü")), "{pair:?}");
            }
        }
    }
}

/// Between tabs, a wider text does not make up for a narrower one: the first tab ends elsewhere.
#[test]
fn a_pair_does_not_make_up_for_another_one_behind_a_tab() {
    const STOP: f64 = 28.0;
    let shaped = |text: &str| {
        let mut x = 0.0;
        for (ix, run) in text.split('\t').enumerate() {
            if ix > 0 {
                x = next_tab_stop(x, STOP);
            }
            x += run.chars().count() as f64 * 7.0;
            x += run.matches("üé").count() as f64 - run.matches("éü").count() as f64;
        }
        px(x as f32)
    };
    let mut starts = |text: &str| starts_from(shaped, text);
    let monospace = MonospaceWidths::detect(&mut starts, shaped).unwrap();
    let mut chars = CharWidths::default();
    let mut passes = |line: &str| {
        let stop = px(STOP as f32);
        chars
            .line_widths(line, &monospace, stop, &mut { shaped }, &mut starts)
            .is_some()
    };
    let (before, after) = ("a".repeat(40), "a".repeat(1500));
    // Shows that the tab stops match, so that later lines are not compared for that.
    assert!(passes(&format!("é\t{after}")));
    // The pairs cancel out over the line, and the sums still give 336 px for its first tab.
    let line = format!("{before}éüaa\tüéaa\t{after}");
    assert_eq!(shaped(&line[..line.find('\t').unwrap() + 1]), px(308.0));
    assert!(!passes(&line));
    assert!(passes(&line.replace("éü", "éaü").replace("üé", "üaé")));
}

/// Width of `text` where `é` is a little narrower, and narrower still before `ü`. Both differences
/// are within `LINE_TOLERANCE`.
fn slightly_kerned(text: &str) -> Pixels {
    let mut x = 0.0;
    for (ix, run) in text.split('\t').enumerate() {
        if ix > 0 {
            x = next_tab_stop(x, f64::from(TAB_STOP));
        }
        let narrower = run.matches('é').count() + run.matches("éü").count();
        x += reference(run, f64::from(TAB_STOP)) - narrower as f64 / 128.0;
    }
    px(x as f32)
}

/// Compares the start of each row that a tab of `line` can end, as `width_in_row` measures it,
/// with its shaped width. Returns how many of them it leaves to the shaper.
fn starts_of_rows_left_to_the_shaper(
    line: &str,
    monospace: &MonospaceWidths,
    tab_stop: f32,
    shaped: impl Fn(&str) -> Pixels + Copy,
) -> usize {
    let mut chars = CharWidths::default();
    let mut starts = |text: &str| starts_from(shaped, text);
    let mut line_widths = |line: &str| {
        chars
            .line_widths(line, monospace, px(tab_stop), &mut { shaped }, &mut starts)
            .map(|widths| {
                let tab_ends = || line.match_indices('\t').map(|(tab, _)| tab + 1);
                let mut left = 0;
                for start in std::iter::once(0).chain(tab_ends()).take(4) {
                    for end in tab_ends().filter(|&end| end > start).take(8) {
                        let actual = shaped(&line[start..end]);
                        // Fits, and does not fit by less than a tab stop.
                        for available in [actual, actual - px(tab_stop / 2.0)] {
                            let Some(width) = widths.width_in_row(start..end, available) else {
                                left += 1;
                                continue;
                            };
                            let fits = width <= available + px(0.25);
                            assert_eq!(fits, actual <= available, "{start}..{end}");
                        }
                    }
                }
                left
            })
            .expect("the line should be measured by its sums")
    };
    // Shows that the tab stops match, so that later lines are not compared for that.
    line_widths(&format!("中\t{}", "a".repeat(1500)));
    line_widths(line)
}

/// Its result is kept for other lines too, in which the text may not be known.
#[test]
fn a_piece_counts_the_difference_of_a_text_known_from_another_piece() {
    let line = "aéü\t中\té";
    let monospace = monospace();
    let mut starts = |text: &str| starts_from(slightly_kerned, text);
    let mut shaped = slightly_kerned;
    let mut chars = CharWidths::default();
    let widths = chars.line_widths(line, &monospace, px(TAB_STOP), &mut shaped, &mut starts);
    assert!(widths.is_some());
    let mut known = FxHashMap::default();
    let differences = [(); 2].map(|_| {
        let (piece, stop) = (0..line.len(), px(TAB_STOP));
        chars.piece_difference(line, piece, &mut known, stop, &mut shaped, &mut starts)
    });
    assert_eq!(differences, [Some(1.0 / 128.0); 2]);
}

/// A difference within the tolerance decides here whether the text before the tab counts as on a
/// stop, and so moves the end of the tab by a whole stop.
#[test]
fn a_small_difference_that_moves_a_tab_by_a_stop_is_shaped() {
    let left = |line: &str| {
        starts_of_rows_left_to_the_shaper(line, &monospace(), TAB_STOP, slightly_kerned)
    };
    let after = "a".repeat(1600);
    assert!(left(&format!("aéüa\t{after}")) > 0);
    assert!(left(&format!("中\taéüa\t{after}")) > 0);
    assert_eq!(left(&format!("中a\taaa\t中中\t{after}")), 0);
    // The text before the tab can also be in several pieces.
    let stop = f64::from(TAB_STOP);
    for columns in (100..800).step_by(4) {
        // As many `é` as still count as on the stop, so that the pair is one step too many.
        let on_stop = |narrower: usize| {
            let x = columns as f64 * ASCII - narrower as f64 / 128.0;
            next_tab_stop(x, stop) > columns as f64 * ASCII + 1.0
        };
        let narrower = (0..).take_while(|&count| on_stop(count)).count() - 1;
        let start = "é".repeat(narrower - 1) + &"a".repeat(columns - narrower - 1);
        assert!(left(&format!("{start}éü\t{after}")) > 0, "{columns}");
    }
}

/// The shaper's rounding decides here which stop a tab ends on: over a long text before the tab,
/// or by the position of a short one in the row.
#[test]
fn rounding_that_moves_a_tab_by_a_stop_is_shaped() {
    let after = "a".repeat(1050);
    for (ascii, wide, line) in [
        (8.43_f32, 14.0_f32, "中".repeat(6) + &"a".repeat(346)),
        (8.4, 14.0, "中".repeat(3) + &"a".repeat(4907)),
        (8.4, 14.0, "中".to_string() + &"a".repeat(8511)),
        (7.0, 13.89921, "a".repeat(137) + "\t中aa"),
    ] {
        let tab_stop = 4.0 * ascii;
        // As the shaped path does: positions in `f32`, then each tab widened to the next stop.
        let shaped = |text: &str| {
            let (mut x, mut shift) = (0_f32, 0_f64);
            for word in text.split_inclusive('\t') {
                let chars = word.trim_end_matches('\t').chars();
                x += chars
                    .map(|c| if c == '中' { wide } else { ascii })
                    .sum::<f32>();
                if word.ends_with('\t') {
                    shift = next_tab_stop(f64::from(x) + shift, f64::from(tab_stop)) - f64::from(x);
                }
            }
            px(x + shift as f32)
        };
        // The table holds exact multiples, so the sums do not share the rounding.
        let exact = |text: &str| px((text.len() as f64 * f64::from(ascii)) as f32);
        let monospace = MonospaceWidths::detect(|text| starts_from(exact, text), exact).unwrap();
        let line = format!("{line}\t{after}");
        let left = starts_of_rows_left_to_the_shaper(&line, &monospace, tab_stop, shaped);
        assert!(left > 0, "{ascii} px and {wide} px");
    }
}

#[test]
fn lines_for_the_shaped_path_return_none() {
    let monospace = monospace();
    let mut chars = CharWidths::default();
    assert!(widths_of(&mut chars, "").is_none());
    assert!(widths_of(&mut chars, "plain ascii").is_none());
    assert!(widths_of(&mut chars, "中😀").is_none());
    assert!(widths_of(&mut chars, "中\r").is_none());
    assert!(
        chars
            .line_widths("中\tx", &monospace, px(0.), &mut shaper, &mut starts)
            .is_none()
    );
    assert!(
        chars
            .line_widths("中x", &monospace, px(0.), &mut shaper, &mut starts)
            .is_some()
    );
}

#[test]
fn lines_with_arrows_and_key_symbols_are_summed() {
    let mut chars = CharWidths::default();
    let line = "Press ⌘⇧P → pick ▶ Run; − and ● work too";
    let widths = widths_of(&mut chars, line);
    assert!(widths.is_some(), "the line should not be shaped");
    assert_eq!(widths.and_then(|w| w.last().copied()), Some(shaper(line)));
}

#[test]
fn clear_forgets_characters_and_checked_lines() {
    let monospace = monospace();
    let mut chars = CharWidths::default();
    let line = "中a";
    assert!(
        chars
            .line_widths(line, &monospace, px(TAB_STOP), &mut shaper, &mut starts)
            .is_some()
    );
    chars.clear();
    assert!(chars.others.is_empty() && chars.checks.results.is_empty() && chars.ascii.is_none());
    let calls = Cell::new(0);
    let mut counted = |text: &str| {
        calls.set(calls.get() + 1);
        shaper(text)
    };
    assert!(
        chars
            .line_widths(line, &monospace, px(TAB_STOP), &mut counted, &mut starts)
            .is_some()
    );
    assert_eq!(calls.get(), 1);
}

#[test]
fn release_excess_drops_only_oversized_buffers() {
    let mut chars = CharWidths::default();
    chars.prefix = Vec::with_capacity(MAX_RETAINED_ENTRIES + 1);
    chars.tabs = Vec::with_capacity(8);
    chars.release_excess();
    assert_eq!(chars.prefix.capacity(), 0);
    assert!(chars.tabs.capacity() >= 8);
}
