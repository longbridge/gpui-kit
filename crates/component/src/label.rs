use std::{ops::Range, panic::Location};

use gpui::{
    App, ElementId, HighlightStyle, InteractiveElement as _, IntoElement, ParentElement,
    RenderOnce, SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled, StyledText,
    Window, div, prelude::FluentBuilder, rems,
};

use gpui_base::{LayoutDirection, LogicalStyledExt as _, SelectableText};
use gpui_base::{TestSupportExt as _, TestTextExt as _};

use crate::{ActiveTheme, StyledExt};

const MASKED: &'static str = "•";

/// Represents the type of match for highlighting text in a label.
#[derive(Clone)]
pub enum HighlightsMatch {
    Prefix(SharedString),
    Full(SharedString),
}

impl HighlightsMatch {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Prefix(s) => s.as_str(),
            Self::Full(s) => s.as_str(),
        }
    }

    #[inline]
    pub fn is_prefix(&self) -> bool {
        matches!(self, Self::Prefix(_))
    }
}

impl From<&str> for HighlightsMatch {
    fn from(value: &str) -> Self {
        Self::Full(value.to_string().into())
    }
}

impl From<String> for HighlightsMatch {
    fn from(value: String) -> Self {
        Self::Full(value.into())
    }
}

impl From<SharedString> for HighlightsMatch {
    fn from(value: SharedString) -> Self {
        Self::Full(value)
    }
}

/// A text label element with optional secondary text, masking, and highlighting capabilities.
///
/// A label is exposed to assistive technology as a `Label` node whose value is
/// its text, so a screen reader can read it. A masked or empty label has no
/// node.
#[derive(IntoElement)]
pub struct Label {
    id: ElementId,
    style: StyleRefinement,
    label: SharedString,
    secondary: Option<SharedString>,
    masked: bool,
    selectable: bool,
    highlights_text: Option<HighlightsMatch>,
}

impl Label {
    /// Create a new label with the main label.
    ///
    /// The label's id defaults to this call site, which is unique wherever one
    /// line builds one label. See [`Label::id`] for labels built in a loop.
    #[track_caller]
    pub fn new(label: impl Into<SharedString>) -> Self {
        let label: SharedString = label.into();
        Self {
            id: ElementId::CodeLocation(*Location::caller()),
            style: Default::default(),
            label,
            secondary: None,
            masked: false,
            selectable: false,
            highlights_text: None,
        }
    }

    /// Set the label's element id, replacing the default taken from where
    /// [`Label::new`] was called.
    ///
    /// Pass one where a single `Label::new` renders several labels as
    /// siblings, such as in a loop: they share the default id, so assistive
    /// technology gets only the first of them, and GPUI's debug builds panic
    /// on the duplicate while it is connected. The id must be unique among
    /// those siblings. Labels under parents that have their own ids, like the
    /// rows of a `List`, are already distinct.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    /// Set the secondary text for the label,
    /// the secondary text will be displayed after the label text with `muted` color.
    pub fn secondary(mut self, secondary: impl Into<SharedString>) -> Self {
        self.secondary = Some(secondary.into());
        self
    }

    /// Set whether to mask the label text.
    pub fn masked(mut self, masked: bool) -> Self {
        self.masked = masked;
        self
    }

    /// Allow this label to join window text selection, including across selectable `TextView`s.
    ///
    /// Defaults to `false`. Masked and empty labels never participate.
    pub fn selectable(mut self, selectable: bool) -> Self {
        self.selectable = selectable;
        self
    }

    /// Set for matching text to highlight in the label.
    pub fn highlights(mut self, text: impl Into<HighlightsMatch>) -> Self {
        self.highlights_text = Some(text.into());
        self
    }

    fn full_text(&self) -> SharedString {
        match &self.secondary {
            Some(secondary) => format!("{} {}", self.label, secondary).into(),
            None => self.label.clone(),
        }
    }

    fn highlight_ranges(&self, full_text: &str) -> Vec<Range<usize>> {
        let mut ranges = Vec::new();

        if self.secondary.is_some() {
            ranges.push(0..self.label.len());
            ranges.push(self.label.len()..full_text.len());
        }

        if let Some(matched) = &self.highlights_text {
            let matched_str = matched.as_str();
            if !matched_str.is_empty() {
                let search_lower = matched_str.to_lowercase();
                let (full_text_lower, offsets) = lowercase_with_offsets(full_text);

                if matched.is_prefix() {
                    // For prefix matching, only check if the text starts with the search term
                    if full_text_lower.starts_with(&search_lower) {
                        ranges.push(0..offsets[search_lower.len() - 1].end);
                    }
                } else {
                    // For full matching, find all occurrences
                    let mut search_start = 0;
                    while let Some(pos) = full_text_lower[search_start..].find(&search_lower) {
                        let match_start = search_start + pos;
                        let match_end = match_start + search_lower.len();

                        ranges.push(offsets[match_start].start..offsets[match_end - 1].end);

                        search_start = match_start + 1;
                        while search_start < full_text_lower.len()
                            && !full_text_lower.is_char_boundary(search_start)
                        {
                            search_start += 1;
                        }

                        if search_start >= full_text_lower.len() {
                            break;
                        }
                    }
                }
            }
        }

        ranges
    }

    fn measure_highlights(
        &self,
        text: &str,
        cx: &mut App,
    ) -> Option<Vec<(Range<usize>, HighlightStyle)>> {
        if self.masked {
            return None;
        }

        let ranges = self.highlight_ranges(text);
        if ranges.is_empty() {
            return None;
        }

        let mut highlights = Vec::new();
        let mut highlight_ranges_added = 0;

        if self.secondary.is_some() {
            highlights.push((ranges[0].clone(), HighlightStyle::default()));
            highlights.push((
                ranges[1].clone(),
                HighlightStyle {
                    color: Some(cx.theme().muted_foreground),
                    ..Default::default()
                },
            ));
            highlight_ranges_added = 2;
        }

        for range in ranges.iter().skip(highlight_ranges_added) {
            highlights.push((
                range.clone(),
                HighlightStyle {
                    color: Some(cx.theme().blue),
                    ..Default::default()
                },
            ));
        }

        Some(gpui::combine_highlights(vec![], highlights).collect())
    }
}

impl Styled for Label {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Label {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut text = self.full_text();

        if self.masked {
            text = SharedString::from(MASKED.repeat(text.chars().count()))
        };

        let highlights = self.measure_highlights(&text, cx);
        // Plain text is not in the accessibility tree, so the label carries
        // it. A masked label keeps its text out of the tree.
        let accessible_text = (!self.masked && !text.is_empty()).then(|| text.clone());
        let selectable =
            self.selectable || crate::selection_area::SelectionArea::is_inside(window, cx);
        let text_element = if selectable && accessible_text.is_some() {
            // The label's parent id namespaces the retained selection for this text run.
            SelectableText::new("selection", &text)
                .in_paint_order()
                .highlights(highlights.into_iter().flatten())
                .into_any_element()
        } else {
            StyledText::new(&text)
                .when_some(highlights, |this, hl| this.with_highlights(hl))
                .into_any_element()
        };

        div()
            .id(self.id)
            .test_support()
            .when_some(accessible_text, |this, text| {
                // A `Label` node is named by its value, not its label.
                this.role(gpui::Role::Label).aria_value(text)
            })
            .line_height(rems(1.25))
            .text_color(cx.theme().foreground)
            // Start-aligned in RTL; LTR keeps the inherited alignment.
            .when(LayoutDirection::global(cx).is_rtl(), |this| {
                this.text_start(cx)
            })
            .refine_style(&self.style)
            .child(text_element)
            .test_text(text)
    }
}

/// `text` with every occurrence of the search `query` drawn in the theme's
/// `list_highlight_foreground` color, matched the way searchable lists filter:
/// by case-insensitive substring.
pub(crate) fn highlight_matches(text: SharedString, query: &str, cx: &App) -> StyledText {
    let style = HighlightStyle {
        color: Some(cx.theme().list_highlight_foreground),
        ..Default::default()
    };
    let highlights = match_ranges(&text, query)
        .into_iter()
        .map(|range| (range, style))
        .collect::<Vec<_>>();

    StyledText::new(text).with_highlights(highlights)
}

/// `text` lowercased, with the byte range in `text` of the character behind
/// every byte of the lowercase form.
///
/// Lowercasing is not byte-for-byte: `İ` becomes two characters and `ẞ` a
/// shorter one. Mapping the lowercased offsets back keeps a match range on
/// character boundaries.
fn lowercase_with_offsets(text: &str) -> (String, Vec<Range<usize>>) {
    let lower = text.to_lowercase();
    let mut offsets = Vec::with_capacity(lower.len());
    for (start, ch) in text.char_indices() {
        let range = start..start + ch.len_utf8();
        for lower_ch in ch.to_lowercase() {
            for _ in 0..lower_ch.len_utf8() {
                offsets.push(range.clone());
            }
        }
    }
    debug_assert_eq!(offsets.len(), lower.len());
    (lower, offsets)
}

/// The byte ranges of `text` covering each case-insensitive occurrence of
/// `query`, at whole characters and without overlaps.
fn match_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let query = query.to_lowercase();
    let mut ranges = Vec::new();
    if query.is_empty() {
        return ranges;
    }

    let (lower, offsets) = lowercase_with_offsets(text);
    let mut search_start = 0;
    while let Some(pos) = lower[search_start..].find(&query) {
        let start = search_start + pos;
        let end = start + query.len();
        ranges.push(offsets[start].start..offsets[end - 1].end);

        // A match can end inside a character whose lowercase expands, so skip
        // the rest of that character and keep the ranges apart.
        search_start = end.max(start + 1);
        while search_start < lower.len() && offsets[search_start] == offsets[search_start - 1] {
            search_start += 1;
        }
    }

    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_ranges_find_every_case_insensitive_occurrence() {
        assert_eq!(match_ranges("Rust", "ru"), vec![0..2]);
        assert_eq!(match_ranges("Banana", "AN"), vec![1..3, 3..5]);
        assert_eq!(match_ranges("aaaa", "aa"), vec![0..2, 2..4]);
        assert_eq!(match_ranges("Rust", "go"), Vec::<Range<usize>>::new());
        assert_eq!(match_ranges("Rust", ""), Vec::<Range<usize>>::new());
        assert_eq!(match_ranges("Café Crème", "CRÈ"), vec![6..10]);
        assert_eq!(match_ranges("İstanbul", "i̇s"), vec![0..3]);
        // Lowercasing expands `İ`, so `i` matches the whole character, as the
        // searchable lists' `to_lowercase().contains` filter already does.
        assert_eq!(match_ranges("İstanbul", "i"), vec![0..2]);
        // `Σ` at the end of a word lowercases to `ς`, so only `ς` matches there.
        assert_eq!(match_ranges("ΟΣ", "ς"), vec![2..4]);
        assert_eq!(match_ranges("ΟΣ", "σ"), Vec::<Range<usize>>::new());
    }

    /// Lowercasing can change a character's byte length (`İ` becomes two
    /// characters and `ẞ` a shorter one), so a range found in the lowercased
    /// copy cannot be reused as an offset into the original text.
    #[test]
    fn highlights_stay_on_character_boundaries_when_lowercasing_changes_length() {
        let text = "İstanbul";
        let label = Label::new(text).highlights("i");
        assert_eq!(label.highlight_ranges(text), vec![0..2]);

        let label = Label::new(text).highlights(HighlightsMatch::Prefix("i".into()));
        assert_eq!(label.highlight_ranges(text), vec![0..2]);

        // `ẞ` lowercases to the shorter `ß`, which used to shift the range
        // inside the `ẞ`.
        let text = "ẞx";
        let label = Label::new(text).highlights("x");
        assert_eq!(label.highlight_ranges(text), vec![3..4]);

        // An expanding match is found at every occurrence, not only the first.
        let text = "İİ";
        let label = Label::new(text).highlights("İ");
        assert_eq!(label.highlight_ranges(text), vec![0..2, 2..4]);
    }

    struct MaskedLabels;

    impl gpui::Render for MaskedLabels {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div()
                .child(Label::new("Hello").secondary("World").masked(true))
                .child(Label::new("Hello").highlights("ell").masked(true))
                .child(
                    Label::new("é🙂")
                        .secondary("世界")
                        .highlights("🙂 世")
                        .masked(true),
                )
        }
    }

    #[gpui::test]
    fn masked_secondary_text_and_highlights_render(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| {
            let label = Label::new("é🙂")
                .secondary("世界")
                .highlights("🙂 世")
                .masked(true);
            assert!(label.measure_highlights(&label.full_text(), cx).is_none());
        });
        let (_, cx) = cx.add_window_view(|_, _| MaskedLabels);
        cx.update(|window, cx| crate::test_redraw(window, cx));
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn records_displayed_text_under_its_identified_parent(cx: &mut gpui::TestAppContext) {
        use gpui::InteractiveElement as _;

        struct Labels;
        impl gpui::Render for Labels {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .id("box")
                    .child(Label::new("Hello"))
                    .child(Label::new("secret").masked(true))
                    .child(Label::new("é🙂").secondary("世界").highlights("🙂 世"))
                    .child(
                        Label::new("é🙂")
                            .secondary("世界")
                            .highlights("🙂 世")
                            .masked(true),
                    )
                    .child(Label::new("").masked(true))
            }
        }
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| Labels);
        // Root starts each frame; this window has none.
        cx.update(|window, cx| {
            gpui_base::test_support::begin_frame(window);
            crate::test_redraw(window, cx)
        });
        cx.update(|window, _| {
            let texts: Vec<_> = gpui_base::test_support::texts(window)
                .iter()
                .map(|text| {
                    assert!(text.path().contains(&"box".into()), "{:?}", text.path());
                    text.text().to_owned()
                })
                .collect();
            assert_eq!(texts, ["Hello", "••••••", "é🙂 世界", "•••••", ""]);
        });
    }

    #[test]
    fn highlights_use_byte_ranges_in_composed_unicode_text() {
        let label = Label::new("é🙂").secondary("世界").highlights("🙂 世");
        let text = label.full_text();
        assert_eq!(text, "é🙂 世界");
        assert_eq!(label.highlight_ranges(&text), vec![0..6, 6..13, 2..10]);

        let label = label.highlights(HighlightsMatch::Prefix("É".into()));
        assert_eq!(label.highlight_ranges(&text), vec![0..6, 6..13, 0..2]);
    }

    #[test]
    fn test_highlight_ranges() {
        // Basic functionality

        // No highlights
        let label = Label::new("Hello World");
        let result = label.highlight_ranges("Hello World");
        assert_eq!(result, Vec::<Range<usize>>::new());

        // Secondary text ranges only
        let label = Label::new("Hello").secondary("World");
        let result = label.highlight_ranges("Hello World");
        assert_eq!(result.len(), 2);
        assert_eq!(result[0], 0..5); // "Hello"
        assert_eq!(result[1], 5..11); // " World"

        // Text highlighting

        // Single match with case insensitive
        let label = Label::new("Hello World").highlights("WORLD");
        let result = label.highlight_ranges("Hello World");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], 6..11); // "World"

        // Multiple matches
        let label = Label::new("Hello Hello Hello").highlights("Hello");
        let result = label.highlight_ranges("Hello Hello Hello");
        assert_eq!(result.len(), 3);
        assert_eq!(result[0], 0..5); // First "Hello"
        assert_eq!(result[1], 6..11); // Second "Hello"
        assert_eq!(result[2], 12..17); // Third "Hello"

        // No match and empty search
        let label = Label::new("Hello World").highlights("xyz");
        let result = label.highlight_ranges("Hello World");
        assert_eq!(result, Vec::<Range<usize>>::new());

        let label = Label::new("Hello World").highlights("");
        let result = label.highlight_ranges("Hello World");
        assert_eq!(result, Vec::<Range<usize>>::new());

        // Combined functionality

        // Secondary + highlights in main text
        let label = Label::new("Hello").secondary("World").highlights("llo");
        let result = label.highlight_ranges("Hello World");
        assert_eq!(result.len(), 3);
        assert_eq!(result[0], 0..5); // Main text range
        assert_eq!(result[1], 5..11); // Secondary text range
        assert_eq!(result[2], 2..5); // "llo" in main text

        // Highlight in secondary text
        let label = Label::new("Hello").secondary("World").highlights("World");
        let result = label.highlight_ranges("Hello World");
        assert_eq!(result.len(), 3);
        assert_eq!(result[0], 0..5); // Main text range
        assert_eq!(result[1], 5..11); // Secondary text range
        assert_eq!(result[2], 6..11); // "World" in secondary text

        // Cross-boundary highlight
        let label = Label::new("Hello").secondary("World").highlights("o W");
        let result = label.highlight_ranges("Hello World");
        assert_eq!(result.len(), 3);
        assert_eq!(result[0], 0..5); // Main text range
        assert_eq!(result[1], 5..11); // Secondary text range
        assert_eq!(result[2], 4..7); // "o W" across boundary

        // Edge cases

        // Overlapping matches
        let label = Label::new("aaaa").highlights("aa");
        let result = label.highlight_ranges("aaaa");
        assert!(result.len() >= 2);
        assert_eq!(result[0], 0..2); // First "aa"
        assert_eq!(result[1], 1..3); // Overlapping "aa"

        // Unicode text
        let label = Label::new("你好世界，Hello World").highlights("世界");
        let result = label.highlight_ranges("你好世界，Hello World");
        assert_eq!(result.len(), 1);
        let text = "你好世界，Hello World";
        let start = text.find("世界").unwrap();
        let end = start + "世界".len();
        assert_eq!(result[0], start..end);
    }

    #[test]
    fn test_highlight_ranges_prefix() {
        // Test prefix match - should only match the first occurrence
        let label = Label::new("aaaa").highlights(HighlightsMatch::Prefix("aa".into()));
        let result = label.highlight_ranges("aaaa");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], 0..2); // Only first "aa"

        // Test prefix vs full match behavior
        let label_full =
            Label::new("Hello Hello").highlights(HighlightsMatch::Full("Hello".into()));
        let result_full = label_full.highlight_ranges("Hello Hello");
        assert_eq!(result_full.len(), 2); // Both "Hello" matches

        let label_prefix =
            Label::new("Hello Hello").highlights(HighlightsMatch::Prefix("Hello".into()));
        let result_prefix = label_prefix.highlight_ranges("Hello Hello");
        assert_eq!(result_prefix.len(), 1); // Only first "Hello"
        assert_eq!(result_prefix[0], 0..5);

        // Test prefix with case insensitive matching
        let label =
            Label::new("Hello hello HELLO").highlights(HighlightsMatch::Prefix("hello".into()));
        let result = label.highlight_ranges("Hello hello HELLO");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], 0..5); // First "Hello" (case insensitive)

        // Test prefix with no match
        let label = Label::new("Hello World").highlights(HighlightsMatch::Prefix("xyz".into()));
        let result = label.highlight_ranges("Hello World");
        assert_eq!(result.len(), 0);

        // Test prefix with empty string
        let label = Label::new("Hello World").highlights(HighlightsMatch::Prefix("".into()));
        let result = label.highlight_ranges("Hello World");
        assert_eq!(result.len(), 0);

        // Test prefix with secondary text - match in main text
        let label = Label::new("Hello")
            .secondary("Hello World")
            .highlights(HighlightsMatch::Prefix("Hello".into()));
        let result = label.highlight_ranges("Hello Hello World");
        assert_eq!(result.len(), 3); // 2 for secondary + 1 for prefix match
        assert_eq!(result[0], 0..5); // Main text range
        assert_eq!(result[1], 5..17); // Secondary text range
        assert_eq!(result[2], 0..5); // First "Hello" prefix match in main text

        // Test prefix with secondary text - match spans boundary (now no match since "abc" is not at start of full text)
        let label = Label::new("abc")
            .secondary("def abc def")
            .highlights(HighlightsMatch::Prefix("abc".into()));
        let result = label.highlight_ranges("abc def abc def");
        assert_eq!(result.len(), 3); // 2 for secondary + 1 for prefix match
        assert_eq!(result[0], 0..3); // Main text range
        assert_eq!(result[1], 3..15); // Secondary text range
        assert_eq!(result[2], 0..3); // "abc" matches at start of full text

        // Test prefix with Unicode characters
        let label = Label::new("你好世界你好").highlights(HighlightsMatch::Prefix("你好".into()));
        let result = label.highlight_ranges("你好世界你好");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], 0..6); // First "你好" (6 bytes in UTF-8)

        // Test prefix with overlapping pattern
        let label = Label::new("abababab").highlights(HighlightsMatch::Prefix("abab".into()));
        let result = label.highlight_ranges("abababab");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], 0..4); // First "abab" only

        // Test prefix match at different positions (now no match since "Hello" is not at start)
        let label =
            Label::new("xyz Hello abc Hello").highlights(HighlightsMatch::Prefix("Hello".into()));
        let result = label.highlight_ranges("xyz Hello abc Hello");
        assert_eq!(result.len(), 0); // No match since "Hello" is not at the beginning

        // Test is_prefix method
        let prefix_match = HighlightsMatch::Prefix("test".into());
        let full_match = HighlightsMatch::Full("test".into());
        assert!(prefix_match.is_prefix());
        assert!(!full_match.is_prefix());

        // Test as_str method for prefix
        let prefix_match = HighlightsMatch::Prefix("test".into());
        assert_eq!(prefix_match.as_str(), "test");
    }
}
