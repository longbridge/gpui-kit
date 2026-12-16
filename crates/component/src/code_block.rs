//! A standalone code, log or terminal-output block.
//!
//! This is the non-Markdown counterpart of a fenced code block in
//! [`TextView`](crate::text::TextView). It renders monospace text with
//! optional syntax highlighting, line numbers, highlighted line ranges, a
//! header with a title and trailing actions, and a built-in copy action.

use std::ops::Range;

use gpui::{
    AnyElement, App, ClipboardItem, ElementId, FontWeight, HighlightStyle, InteractiveElement as _,
    IntoElement, ParentElement, Pixels, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, Styled, StyledText, Window, div, prelude::FluentBuilder as _,
    px, relative,
};
use rust_i18n::t;

use crate::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};

/// A standalone code, log or terminal-output block.
///
/// It is the non-Markdown counterpart of a fenced code block in
/// [`TextView`](crate::text::TextView): the code is highlighted with the
/// active theme's code highlighter, and a header can carry a title, custom
/// actions and the built-in copy button.
///
/// ```no_run
/// # use gpui_component::code_block::CodeBlock;
/// CodeBlock::new("build-log", "cargo test\n")
///     .title("Build")
///     .language("sh")
///     .line_numbers(true);
/// ```
#[derive(IntoElement)]
pub struct CodeBlock {
    id: SharedString,
    code: SharedString,
    language: Option<SharedString>,
    title: Option<SharedString>,
    icon: Option<Icon>,
    line_numbers: bool,
    highlighted_lines: Vec<Range<usize>>,
    compact: bool,
    copyable: bool,
    max_height: Option<Pixels>,
    actions: Vec<AnyElement>,
}

impl CodeBlock {
    /// Create a code block with a stable identity and the code to show.
    ///
    /// The identity names the block's child elements, so it must be unique
    /// among the code blocks in one window.
    pub fn new(id: impl Into<SharedString>, code: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            code: code.into(),
            language: None,
            title: None,
            icon: None,
            line_numbers: false,
            highlighted_lines: Vec::new(),
            compact: false,
            copyable: true,
            max_height: None,
            actions: Vec::new(),
        }
    }

    /// Name the language used for syntax highlighting.
    pub fn language(mut self, language: impl Into<SharedString>) -> Self {
        self.language = Some(language.into());
        self
    }

    /// Set the title shown at the start of the header.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Set the icon shown before the title.
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Show or hide the line-number gutter.
    pub fn line_numbers(mut self, show: bool) -> Self {
        self.line_numbers = show;
        self
    }

    /// Mark zero-based line index ranges that get a highlighted background.
    ///
    /// `highlighted_lines([1..2])` highlights the second line.
    pub fn highlighted_lines(mut self, lines: impl IntoIterator<Item = Range<usize>>) -> Self {
        self.highlighted_lines = lines.into_iter().collect();
        self
    }

    /// Use the denser layout for nesting inside rows and cards.
    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    /// Show or hide the built-in copy action. It is shown by default.
    pub fn copyable(mut self, copyable: bool) -> Self {
        self.copyable = copyable;
        self
    }

    /// Cap the height of the code area, scrolling inside it when it overflows.
    pub fn max_height(mut self, height: impl Into<Pixels>) -> Self {
        self.max_height = Some(height.into());
        self
    }

    /// Add an element after the language label and before the copy action.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }
}

/// The byte range of every line in `code`, without its line ending.
///
/// A trailing newline ends the last line instead of starting an empty one, so
/// `"a\nb\n"` has two lines. `"\r\n"` line endings are trimmed too.
fn line_ranges(code: &str) -> Vec<Range<usize>> {
    let bytes = code.as_bytes();
    let mut ranges = Vec::new();
    let mut start = 0;
    for (ix, byte) in bytes.iter().enumerate() {
        if *byte != b'\n' {
            continue;
        }
        let end = if ix > start && bytes[ix - 1] == b'\r' {
            ix - 1
        } else {
            ix
        };
        ranges.push(start..end);
        start = ix + 1;
    }
    if start < code.len() || ranges.is_empty() {
        ranges.push(start..code.len());
    }
    ranges
}

/// Keep the parts of `styles` that fall inside `line`, rebased to its start.
///
/// Highlight ranges may span lines; each line only receives its own slice so
/// it can be drawn as a separate run of text.
fn line_styles(
    styles: &[(Range<usize>, HighlightStyle)],
    line: Range<usize>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    styles
        .iter()
        .filter_map(|(range, style)| {
            let start = range.start.max(line.start);
            let end = range.end.min(line.end);
            (start < end).then(|| (start - line.start..end - line.start, style.clone()))
        })
        .collect()
}

#[cfg(any(feature = "tree-sitter", feature = "syntect"))]
fn highlight_styles(
    code: &str,
    language: Option<&SharedString>,
    cx: &App,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(language) = language else {
        return Vec::new();
    };
    let highlighter = crate::text::shared_code_block_highlighter(&cx.theme().highlight_theme);
    let block = gpui_base::text::CodeBlock::from_code(code.to_string(), Some(language.clone()));
    highlighter(&block)
}

#[cfg(not(any(feature = "tree-sitter", feature = "syntect")))]
fn highlight_styles(
    _code: &str,
    _language: Option<&SharedString>,
    _cx: &App,
) -> Vec<(Range<usize>, HighlightStyle)> {
    Vec::new()
}

impl RenderOnce for CodeBlock {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let theme = cx.theme();
        let radius = theme.radius;
        let border = theme.border;
        let muted_foreground = theme.muted_foreground;
        let foreground = theme.foreground;
        let background = theme.muted;
        let header_background = theme.secondary;
        let highlight_background = theme.accent;
        let hover_background = theme.secondary_hover;
        let active_background = theme.secondary_active;
        let mono_font = theme.mono_font_family.clone();
        let mono_size = theme.mono_font_size;

        let lines = line_ranges(&self.code);
        let styles = highlight_styles(&self.code, self.language.as_ref(), cx);
        let digits = lines.len().max(1).to_string().len() as f32;
        let text_size = if self.compact { px(12.) } else { mono_size };
        let line_height = px(text_size.as_f32() * 1.6);
        let gutter_width = px(text_size.as_f32() * 0.62 * digits + 10.);

        let mut body = v_flex()
            .id(ElementId::Name(format!("{id}-body").into()))
            .w_full()
            .min_w_0()
            .font_family(mono_font.clone())
            .text_size(text_size)
            .line_height(relative(1.6))
            .text_color(foreground)
            .p(if self.compact { px(8.) } else { px(12.) });
        if let Some(max_height) = self.max_height {
            body = body.max_h(max_height).overflow_y_scroll();
        }

        for (ix, line) in lines.into_iter().enumerate() {
            let styles = line_styles(&styles, line.clone());
            let highlighted = self
                .highlighted_lines
                .iter()
                .any(|range| range.contains(&ix));
            let number_id = format!("{id}-line-number-{ix}");
            let text = if line.is_empty() {
                " ".to_string()
            } else {
                self.code[line].to_string()
            };

            body = body.child(
                h_flex()
                    .min_h(line_height)
                    .items_start()
                    .when(highlighted, |this| {
                        let id = id.clone();
                        this.bg(highlight_background)
                            .debug_selector(move || format!("{id}-highlighted-{ix}").into())
                    })
                    .when(self.line_numbers, |this| {
                        this.child(
                            div()
                                .debug_selector(move || number_id.clone().into())
                                .w(gutter_width)
                                .flex_shrink_0()
                                .pr(px(8.))
                                .text_right()
                                .text_color(muted_foreground)
                                .child(format!("{}", ix + 1)),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(StyledText::new(text).with_highlights(styles)),
                    ),
            );
        }

        let copy_code = self.code.clone();
        let copy_button = self.copyable.then(|| {
            let copy_id = format!("{id}-copy");
            div()
                .id(ElementId::Name(copy_id.clone().into()))
                .debug_selector(move || copy_id.clone().into())
                .role(Role::Button)
                .aria_label(t!("Copy").to_string())
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .size(px(22.))
                .rounded(radius)
                .text_color(muted_foreground)
                .cursor_pointer()
                .hover(move |this| this.bg(hover_background).text_color(foreground))
                .active(move |this| this.bg(active_background))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_code.to_string()));
                })
                .child(Icon::new(IconName::Copy))
        });

        let has_header = self.title.is_some()
            || self.icon.is_some()
            || self.language.is_some()
            || !self.actions.is_empty()
            || copy_button.is_some();
        let header = has_header.then(|| {
            h_flex()
                .h(if self.compact { px(28.) } else { px(34.) })
                .flex_shrink_0()
                .gap_2()
                .px(if self.compact { px(8.) } else { px(10.) })
                .border_b_1()
                .border_color(border)
                .bg(header_background)
                .text_color(muted_foreground)
                .when_some(self.icon, |this, icon| this.child(icon))
                .when_some(self.title, |this, title| {
                    this.child(
                        div()
                            .min_w_0()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(foreground)
                            .child(title),
                    )
                })
                .child(div().flex_1())
                .when_some(self.language, |this, language| {
                    this.child(
                        div()
                            .text_xs()
                            .font_family(mono_font.clone())
                            .child(language),
                    )
                })
                .children(self.actions)
                .children(copy_button)
        });

        v_flex()
            .id(ElementId::Name(id))
            .w_full()
            .min_w_0()
            .rounded(radius)
            .border_1()
            .border_color(border)
            .bg(background)
            .overflow_hidden()
            .children(header)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Modifiers, Render, TestAppContext};

    const CODE: &str = "fn main() {\n    println!(\"hi\");\n}\n";

    struct Harness {
        line_numbers: bool,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            CodeBlock::new("code-block", CODE)
                .title("main.rs")
                .language("rust")
                .line_numbers(self.line_numbers)
                .highlighted_lines([1..2])
        }
    }

    fn open(
        cx: &mut TestAppContext,
        line_numbers: bool,
    ) -> (gpui::Entity<Harness>, &mut gpui::VisualTestContext) {
        cx.update(crate::theme::init);
        cx.add_window_view(|_, _| Harness { line_numbers })
    }

    #[test]
    fn line_ranges_cover_each_line_without_the_newline() {
        assert_eq!(line_ranges("a\nbc\n"), vec![0..1, 2..4]);
        assert_eq!(line_ranges("a\n\nb"), vec![0..1, 2..2, 3..4]);
        assert_eq!(line_ranges("a\r\nb"), vec![0..1, 3..4]);
        assert_eq!(line_ranges(""), vec![0..0]);
    }

    #[test]
    fn line_styles_are_split_at_line_boundaries_and_rebased() {
        let styles = vec![
            (0..2, HighlightStyle::default()),
            (3..9, HighlightStyle::default()),
        ];
        let first = line_styles(&styles, 0..5);
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].0, 0..2);
        assert_eq!(first[1].0, 3..5);
        assert!(line_styles(&styles, 10..12).is_empty());
    }

    #[gpui::test]
    fn copy_action_puts_the_code_on_the_clipboard(cx: &mut TestAppContext) {
        let (_, cx) = open(cx, false);
        cx.update(|window, cx| crate::test_redraw(window, cx));

        let copy = cx.debug_bounds("code-block-copy").expect("copy button");
        cx.simulate_click(copy.center(), Modifiers::default());

        let copied = cx
            .update(|_, cx| cx.read_from_clipboard())
            .and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some(CODE));
    }

    #[gpui::test]
    fn line_numbers_can_be_turned_off(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, true);
        cx.update(|window, cx| crate::test_redraw(window, cx));
        assert!(cx.debug_bounds("code-block-line-number-0").is_some());

        view.update(cx, |view, cx| {
            view.line_numbers = false;
            cx.notify();
        });
        cx.update(|window, cx| crate::test_redraw(window, cx));
        assert!(cx.debug_bounds("code-block-line-number-0").is_none());
    }

    #[gpui::test]
    fn only_the_requested_lines_are_highlighted(cx: &mut TestAppContext) {
        let (_, cx) = open(cx, false);
        cx.update(|window, cx| crate::test_redraw(window, cx));
        assert!(cx.debug_bounds("code-block-highlighted-0").is_none());
        assert!(cx.debug_bounds("code-block-highlighted-1").is_some());
        assert!(cx.debug_bounds("code-block-highlighted-2").is_none());
    }
}
