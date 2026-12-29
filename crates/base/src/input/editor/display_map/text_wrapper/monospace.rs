//! Printable ASCII in a monospace font is measured by table lookup instead of shaping.
//!
//! Wrapping a line measures many of its prefixes. Shaping each one dominates the cost of loading
//! a large document, while in a monospace font a shaped width depends only on how many
//! characters there are. The width of every count is read once from the glyph positions of one
//! shaped run, or is a multiple of one character's advance when the shaper's rounding moves those
//! positions (cosmic-text on Linux). A lookup must reproduce the shaped widths up to `f32` rounding, or a break
//! could move, so a font is only used here after its shaped widths have been checked against the
//! table.

use std::{collections::HashMap, rc::Rc};

use gpui::{App, Font, Global, Pixels, px};

#[cfg(test)]
mod tests;

/// Characters covered by the table. A row measures little more than twice its own width, so
/// this covers rows of up to about 2000 columns; longer prefixes are shaped instead.
pub(super) const TABLE_CHARS: usize = 4096;

/// Sequences that ligatures or contextual alternates commonly reshape in programming fonts.
const LIGATURE_SAMPLES: &[&str] = &[
    "-> => <- <= >= != == === !== <> :: ::: ... .. // /* */ /// <!-- --> && || ++ -- ** |> <|",
    "fi fl ffi ffl www 0x 0o 0b 1x #{ ${ #[ ]# ;; ?? ?. .= := =: =~ !~ ~> <~ ~~ ## ### __ <<= >>=",
    "{\"key\": [1, -2.5e-3, true, null], 'x': \"https://example.com/a?b=c&d=e#f\"}",
];

/// Shaped widths of printable ASCII by character count, for a font where only the count matters.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct MonospaceWidths {
    /// `widths[n]` is the shaped width of any `n` printable ASCII characters.
    widths: Vec<Pixels>,
}

impl MonospaceWidths {
    /// Build the table from `glyph_starts` and check it against `measure`, the shaped width the
    /// wrapper would otherwise use.
    ///
    /// `glyph_starts` returns the x position of every glyph of a shaped line followed by the
    /// line's width. Returns `None` for a proportional font, or a font that kerns or ligatures
    /// printable ASCII into other widths.
    pub(super) fn detect(
        mut glyph_starts: impl FnMut(&str) -> Vec<Pixels>,
        mut measure: impl FnMut(&str) -> Pixels,
    ) -> Option<Self> {
        let widths = glyph_starts(&"0".repeat(TABLE_CHARS));
        let increasing = widths.windows(2).all(|pair| pair[0] < pair[1]);
        if widths.len() != TABLE_CHARS + 1 || widths[0] != px(0.) || !increasing {
            return None;
        }

        // Every character starts where the run says, so no character has its own advance.
        let printable: String = (b' '..=b'~').map(char::from).collect();
        let starts = glyph_starts(&printable);
        let same_starts = starts.len() == printable.len() + 1
            && (0..)
                .zip(starts.iter().zip(&widths))
                .all(|(chars, (start, width))| within(*width, *start, accumulated_steps(chars)));
        if !same_starts {
            return None;
        }

        // A line measured on its own must be as wide as the same count inside the long run.
        let lengths = (1..=16).chain([31, 64, 100, 255, 256, 1000, 1023, TABLE_CHARS]);
        let counted = lengths.flat_map(|len| {
            [
                "0".repeat(len),
                printable.chars().cycle().take(len).collect::<String>(),
            ]
        });
        let singles = printable.chars().map(String::from);
        // Every printable character next to every other one, so a kerned pair changes a sum.
        let pairs = printable.chars().map(|first| {
            printable
                .chars()
                .flat_map(|second| [first, second])
                .collect::<String>()
        });
        let ligatures = LIGATURE_SAMPLES.iter().map(|sample| sample.to_string());
        let advance = f64::from(f32::from(measure("0")));
        let samples: Vec<(usize, Pixels)> = counted
            .chain(singles)
            .chain(pairs)
            .chain(ligatures)
            .map(|sample| (sample.len(), measure(&sample)))
            .collect();
        let matches = |widths: &[Pixels], steps: fn(usize) -> f32| {
            samples
                .iter()
                .all(|(chars, shaped)| within(widths[*chars], *shaped, steps(*chars)))
        };

        if matches(&widths, |_| F32_STEPS) {
            return Some(Self { widths });
        }
        // A shaper that adds the advances of a run in `f32` drifts from the true width as the run
        // grows, and by another amount for other text of the same length. Multiples of the
        // advance do not drift, so they stay the closest to all of them.
        let multiples: Vec<Pixels> = (0..=TABLE_CHARS)
            .map(|chars| px((chars as f64 * advance) as f32))
            .collect();
        matches(&multiples, accumulated_steps).then_some(Self { widths: multiples })
    }

    /// [`Self::detect`] for `font` at `font_size`, run once per application.
    ///
    /// Every soft wrapped editor measures with this, and a monospace font takes a few hundred
    /// shaping calls to check, so editors in the same font share one result.
    pub(super) fn cached(
        font: &Font,
        font_size: Pixels,
        glyph_starts: impl FnMut(&str) -> Vec<Pixels>,
        measure: impl FnMut(&str) -> Pixels,
        cx: &mut App,
    ) -> Option<Rc<Self>> {
        let key = (font.clone(), f32::from(font_size).to_bits());
        let cache = cx.default_global::<MonospaceCache>();
        cache
            .0
            .entry(key)
            .or_insert_with(|| Self::detect(glyph_starts, measure).map(Rc::new))
            .clone()
    }

    /// The width of `chars` printable ASCII characters, or `None` past the table, where the
    /// caller must shape instead.
    pub(super) fn width(&self, chars: usize) -> Option<Pixels> {
        self.widths.get(chars).copied()
    }
}

/// Rounding allowed between a width read from the long run and the same width shaped on its own,
/// in `f32` steps.
///
/// The table reads glyph positions inside one long run, while a line shaped on its own reports
/// its width summed separately. For an advance that is not a short binary fraction (JetBrains
/// Mono at some sizes) the two differ in the last bits: 85.68001 against 85.68, and at worst
/// 783.36005 against 783.3596 (4.6 times `f32::EPSILON` of the width). Exact equality rejected
/// the font and sent every long soft-wrapped line through the shaper at every new wrap width.
/// The allowance is a share of the width (about 0.0015px at 800px), far below anything a break
/// could depend on; a font whose widths really differ (kerning, ligatures, a snapped grid)
/// still differs by much more.
const F32_STEPS: f32 = 16.0;

/// Rounding allowed for a width that a shaper summed in `f32` over `chars` advances.
///
/// Each addition rounds by up to half a step. cosmic-text on Linux sums the letters of a word and
/// then the words, so two lines of the same length can differ: 0.07px at 1000 characters of
/// JetBrains Mono and 2px at 4096 of Liberation Mono, both at 14px. Up to 32 characters this is
/// the strict allowance. The kerning and ligature samples are at most 190 characters long, where
/// it is about 0.02px, still much less than one kerned pair.
fn accumulated_steps(chars: usize) -> f32 {
    F32_STEPS.max(chars as f32 / 2.)
}

/// Whether two widths are the same up to `steps` steps of `f32` rounding.
fn within(table: Pixels, shaped: Pixels, steps: f32) -> bool {
    let (table, shaped) = (f32::from(table), f32::from(shaped));
    (table - shaped).abs() <= table.abs().max(1.0) * steps * f32::EPSILON
}

/// Results of [`MonospaceWidths::detect`] by font and font size bits.
#[derive(Default)]
struct MonospaceCache(HashMap<(Font, u32), Option<Rc<MonospaceWidths>>>);

impl Global for MonospaceCache {}

/// Printable ASCII is one grapheme per byte and is the only text measured by lookup.
pub(super) fn is_printable_ascii(text: &str) -> bool {
    text.bytes().all(|byte| matches!(byte, b' '..=b'~'))
}
