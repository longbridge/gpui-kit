//! Font eligibility for table measurement, with synthetic shapers standing in for fonts.

use super::*;

/// CoreText's Menlo advance at 13px, which is not a short binary fraction.
const ADVANCE: f64 = 7.826_660_633_087_158;

/// Positions accumulate in `f64` and are rounded per glyph, as CoreText reports them.
fn starts_with(advance: impl Fn(char) -> f64) -> impl Fn(&str) -> Vec<Pixels> {
    move |text| {
        let mut x = 0.;
        let mut starts = vec![px(0.)];
        for c in text.chars() {
            x += advance(c);
            starts.push(px(x as f32));
        }
        starts
    }
}

fn monospace_starts(text: &str) -> Vec<Pixels> {
    starts_with(|_| ADVANCE)(text)
}

fn monospace(text: &str) -> Pixels {
    *monospace_starts(text).last().unwrap()
}

#[test]
fn a_monospace_font_is_detected_with_its_shaped_widths() {
    let detected = MonospaceWidths::detect(monospace_starts, monospace).unwrap();
    assert_eq!(detected.width(0), Some(px(0.)));
    for len in [1, 2, 7, 100, 3000, TABLE_CHARS] {
        assert_eq!(detected.width(len), Some(monospace(&"x".repeat(len))));
    }
}

#[test]
fn widths_past_the_table_are_left_to_the_shaper() {
    let detected = MonospaceWidths::detect(monospace_starts, monospace).unwrap();
    assert_eq!(detected.width(TABLE_CHARS + 1), None);
}

#[test]
fn proportional_fonts_are_rejected() {
    let advance = |c| if c == 'i' || c == 'l' { 3. } else { ADVANCE };
    let starts = starts_with(advance);
    let measure = |text: &str| *starts_with(advance)(text).last().unwrap();
    assert_eq!(MonospaceWidths::detect(starts, measure), None);
}

#[test]
fn kerned_pairs_are_rejected() {
    let kerned = |text: &str| monospace(text) - px(text.matches("AV").count() as f32 * 0.5);
    assert_eq!(MonospaceWidths::detect(monospace_starts, kerned), None);
}

#[test]
fn width_changing_ligatures_are_rejected() {
    let ligated = |text: &str| monospace(text) - px(text.matches("===").count() as f32);
    assert_eq!(MonospaceWidths::detect(monospace_starts, ligated), None);
}

#[test]
fn line_widths_that_differ_from_glyph_positions_are_rejected() {
    // A shaper that snaps a line's width to its own grid disagrees with the positions in a run.
    let snapped = |text: &str| px((f32::from(monospace(text)) * 64.).round() / 64.);
    assert_eq!(MonospaceWidths::detect(monospace_starts, snapped), None);
}

#[test]
fn line_widths_that_differ_only_by_f32_rounding_are_accepted() {
    // Seen with JetBrains Mono: a line shaped on its own is a few `f32` steps off the run's
    // position for the same count (85.68 against 85.68001, 783.3596 against 783.36005).
    let rounded = |text: &str| {
        let width = f32::from(monospace(text));
        match text.len() % 3 {
            0 => px(width),
            1 => px(f32::from_bits(width.to_bits() + 1)),
            _ => px(width * (1. - 5. * f32::EPSILON)),
        }
    };
    assert!(MonospaceWidths::detect(monospace_starts, rounded).is_some());
}

#[test]
fn line_widths_that_differ_by_more_than_f32_rounding_are_rejected() {
    // A hundredth of a pixel on one short sample is a real difference, not rounding.
    let off = |text: &str| monospace(text) + px(if text.len() == 7 { 0.01 } else { 0. });
    assert_eq!(MonospaceWidths::detect(monospace_starts, off), None);
}

/// Glyph positions and a line width summed in `f32`, as cosmic-text does: the positions add up
/// letter by letter, the width adds up each word and then the words.
fn f32_summed_starts(text: &str, advance: f32) -> Vec<Pixels> {
    let sum = |chars: usize| (0..chars).fold(0., |x, _| x + advance);
    let mut x = 0.;
    let mut starts = Vec::with_capacity(text.len() + 1);
    for _ in text.chars() {
        starts.push(px(x));
        x += advance;
    }
    let words = text.split_inclusive(' ');
    starts.push(px(words.map(|word| sum(word.len())).sum()));
    starts
}

#[test]
fn a_shaper_whose_rounding_grows_with_the_line_is_accepted() {
    // JetBrains Mono at 14px and Liberation Mono at 13px, on Linux.
    for advance in [8.4_f32, 7.801_269_5] {
        let starts = |text: &str| f32_summed_starts(text, advance);
        let measure = |text: &str| *starts(text).last().unwrap();
        let exact = |chars: usize| px((chars as f64 * f64::from(advance)) as f32);
        let drift = f32::from(measure(&"0".repeat(TABLE_CHARS)) - exact(TABLE_CHARS)).abs();
        assert!(drift > 0.5, "the run drifts by {drift}px");

        // The table takes the true widths, not those of the drifting run.
        let detected = MonospaceWidths::detect(starts, measure).unwrap();
        for chars in [0, 1, 80, 200, 1000, TABLE_CHARS] {
            assert_eq!(detected.width(chars), Some(exact(chars)));
        }
        // Rows of prose stay within a hundredth of a pixel of their shaped width.
        let prose = "the quiet river carried lanterns ".repeat(16);
        for chars in 0..prose.len() {
            let off = detected.width(chars).unwrap() - measure(&prose[..chars]);
            assert!(f32::from(off).abs() < 0.01, "{chars} characters: {off:?}");
        }
    }
}

#[test]
fn growing_rounding_does_not_hide_kerning_or_ligatures() {
    // A twentieth of a pixel, about four units of a 1000 unit em at 14px.
    for pattern in ["AV", "===", "fi"] {
        let starts = |text: &str| f32_summed_starts(text, 8.4);
        let measure = |text: &str| {
            *starts(text).last().unwrap() - px(text.matches(pattern).count() as f32 * 0.05)
        };
        assert_eq!(MonospaceWidths::detect(starts, measure), None, "{pattern}");
    }
}

#[test]
fn unusable_runs_are_rejected() {
    assert_eq!(MonospaceWidths::detect(|_| vec![px(0.)], monospace), None);
    let flat = |text: &str| vec![px(0.); text.len() + 1];
    assert_eq!(MonospaceWidths::detect(flat, |_| px(0.)), None);
}

#[test]
fn only_printable_ascii_is_measured_by_lookup() {
    assert!(is_printable_ascii(""));
    assert!(is_printable_ascii("  \"key\": [1, 2] ~"));
    for text in ["a\tb", "a\rb", "café", "中文", "\u{7f}", "a\u{301}"] {
        assert!(!is_printable_ascii(text), "{text:?}");
    }
}
