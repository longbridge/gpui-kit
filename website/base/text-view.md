---
title: TextView
description: Render selectable Markdown and HTML directly with gpui-base.
order: 4
example: text-view
exampleKind: base
---

# TextView

`gpui-base` owns the complete `TextView` implementation for rendering Markdown and common HTML. It includes document parsing, links, images, lists, tables, code blocks, scrolling, line clamping, plugins, selection, and copying without depending on `gpui-component`.

The live example above uses only `gpui-base`. Its fenced Rust block is intentionally unhighlighted: syntax highlighting is opt-in.

## Set up the window

Call `gpui_kit::base::init` once during application startup and render one `TextSelectionLayer` per window. The layer coordinates selection across `TextView`, [`SelectableText`](./text-selection.md), and custom text renderers.

```rust
use gpui_kit::prelude::*;
use gpui_kit::{Context, Render, Window};
use gpui_kit::base::{TextSelectionLayer, TextView};

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(TextSelectionLayer)
            .child(TextView::markdown(
                "readme",
                "# Hello\n\nSelect and copy this **Markdown**.",
            ))
    }
}
```

If the application already calls `gpui_kit::component::init`, Base initialization is included. A window using `gpui_base::Root`—including one opened by `gpui_kit::open_window`—installs the selection layer automatically; do not render a second layer in its content.

TextView is selectable by default. While dragging a selection near a viewport edge, the shared selection layer scrolls the related `overflow_*_scroll` region automatically; no TextView scroll or selection parameter is required. Use `.selectable(false)` only to disable selection explicitly.

Double-click selects a word and triple-click a paragraph. A drag that continues the click, or a Shift-click after it, extends the selection by whole words or paragraphs and keeps the first one selected.

A drag that starts in a table cell selects only in that cell; when the pointer leaves the cell, the selection stops at its edge. A drag that starts outside the table selects through it. Use `table_actions` to offer a copy of the whole table.

## Markdown and HTML

Use the helpers for call-site-derived IDs, or constructors when an explicit stable ID is useful:

```rust
use gpui_kit::base::{html, markdown, TextView};

let short_markdown = markdown("A **short** message.");
let short_html = html("<p>A <strong>short</strong> message.</p>");

let preview = TextView::markdown("document-preview", markdown_source).scrollable(true);

let article = TextView::html("article", html_source);
```

`scrollable(true)` makes the view fill its container and scroll vertically. Without it, the view grows to fit its content. `max_lines(n)` clamps a non-scrollable preview to at most `n` body-text lines.

## Complete default styling

Every constructor starts with `TextViewStyle::default()`. The default contains readable neutral foreground, muted, link, selection, code-background, border, heading, paragraph, inline-code, and table styles. A Base-only application does not need to construct a style before rendering text.

Override only the values owned by your design system:

```rust
use gpui_kit::base::TextViewStyle;

let style = TextViewStyle::default()
    .with_foreground(app_colors.foreground)
    .with_muted_foreground(app_colors.muted_foreground)
    .with_link(app_colors.link)
    .with_selection(app_colors.selection);

TextView::markdown("themed", source).style(style)
```

Heading refinements receive the Markdown heading level (1-6) and are applied
on top of the built-in size, weight, and spacing for that level:

```rust
use gpui_kit::{StyleRefinement, Styled as _, rems};

let style = TextViewStyle::default().with_heading(|level| match level {
    1 => StyleRefinement::default().pt(rems(1.)).pb(rems(0.75)),
    _ => StyleRefinement::default(),
});
```

`TextViewStyle::from_theme(&theme)` maps the semantic colors from a `gpui_kit::base::Theme`. Applications using the higher-level component theme can use `gpui_kit::component::text::text_view_style(cx.theme())`.

Table body rows have no hover highlight by default. `with_table_row_hover(color)`
fills the body row under the pointer with `color`; the header row keeps its own
background. GPUI Component sets it to the theme's `table_hover`, the color the
`Table` component highlights its rows with.

A text view without an explicit `.style()` can follow the text color its
container sets, so rich text stays readable on a filled surface such as a chat
bubble. Turn it on in the application defaults:

```rust
use gpui_kit::base::{TextViewDefaults, TextViewStyle};

TextViewDefaults::new()
    .with_style(TextViewStyle::default())
    .with_inherit_text_color(true)
    .install(cx);
```

The body text takes the inherited color. When that color is far from the
style's foreground in lightness, the surface is inverted from the page, so
links, muted text, code and table backgrounds, borders and selection are derived
from it too, and the installed syntax highlighter is left out. Enable this only
when every window sets a text color at its root; GPUI Component's Root does,
and Component turns it on.

## Syntax highlighting is opt-in

`gpui-base` does not enable syntax highlighting and has no tree-sitter language dependency. Fenced code blocks use the neutral code surface and plain foreground until the application supplies `code_block_highlighter`.

The callback receives a `CodeBlock` and returns byte ranges paired with GPUI `HighlightStyle` values:

```rust
use gpui_kit::HighlightStyle;
use gpui_kit::base::TextView;

TextView::markdown("highlighted", source).code_block_highlighter(|block| {
    my_highlighter(block.lang(), block.code())
        .into_iter()
        .map(|(range, color)| {
            (
                range,
                HighlightStyle {
                    color: Some(color),
                    ..Default::default()
                },
            )
        })
        .collect()
})
```

Ranges are UTF-8 byte ranges relative to `CodeBlock::code()`. Invalid ranges are discarded. The highlighter implementation and its language registrations remain entirely application-owned.

## Markdown extensions

`MarkdownExtensions` starts with CommonMark/GFM-compatible parsing. YAML
frontmatter is disabled by default because it is not part of either standard.
Enable the construct explicitly when a block parser or plugin handles
`markdown_ast::Node::Yaml`:

```rust
use gpui_base::{MarkdownExtensions, TextView};

let extensions = MarkdownExtensions::default().frontmatter();

TextView::markdown("metadata", source)
    .markdown_extensions(extensions)
```

Without a matching plugin, enabled YAML frontmatter uses the existing YAML
code-block fallback. A custom plugin can be attached with `.plugin(...)`;
`gpui-component` provides a themed
`FrontmatterPlugin`; Base remains independent of that presentation.

## Inline plugin

Implement `MarkdownPlugin` and register it with `.plugin(...)`, just like a Block plugin. A `MarkdownPlugin` with the default `is_block() == false` uses `render_inline`; block plugins keep `render`.

```rust
use gpui::{App, Styled, Window, div};
use gpui_base::{
    InlineElement, InlineRenderContext, MarkdownNode,
    MarkdownParseContext, MarkdownPlugin, TextView, markdown_ast,
};

struct FormulaPlugin;

impl MarkdownPlugin for FormulaPlugin {
    fn name(&self) -> &str {
        "formula"
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        _: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::InlineMath(math) = node else {
            return None;
        };
        Some(
            MarkdownNode::new("formula", math.value.clone())
                .text(math.value.clone())
                .accessibility_label(format!("Formula: {}", math.value)),
        )
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        _: &InlineRenderContext,
        _: &mut Window,
        _: &mut App,
    ) -> Option<InlineElement> {
        Some(InlineElement::new(div().italic().child(node.as_text().to_string())))
    }
}

TextView::markdown("inline-formulas", "Formulas $x^2$ and $y^2$")
    .plugin(FormulaPlugin)
```

`render_inline` returns `Some(InlineElement::new(element))` for any GPUI `IntoElement`, including styled text, images, and composed elements. Use native GPUI styling, hover handlers, and child events. The renderer receives `InlineRenderContext` with the effective text style, font size, line height, and rem size. These rendering types are independent of Markdown; parsing and registration in this example remain Markdown-specific.

TextView measures the element's intrinsic size and lays it out as one atom. Set `.with_baseline(px(...))` on `InlineElement` when the content needs an explicit baseline, measured from its top edge in logical pixels. Objects wrap only before or after the whole element. Fixed-size elements retain their dimensions even when wider than a line; constrain their size with GPUI styles where needed. TextView does not scale the entire element subtree.

Use `MarkdownExtensions::parser_revision(config_version)` when parser captures or plugin configuration change without changing the registered names. Keep the revision stable for equivalent registrations rebuilt during rendering; changing it reparses the existing source.

Compose a native `HoverCard` around the trigger to show a profile card. The Markdown example uses a `StyledText` label with a muted `@`, an underlined username, and a `HoverCard` anchored at `Anchor::TopCenter`. Plain copy of `[@huacnlee](mention:huacnlee)` emits the handle; Markdown copy retains the original link syntax.

Selection treats the rendered element as a whole. Double-click selects an object; triple-click selects its mixed text line. Drag selection can cross text and consecutive objects in either direction. Child events remain native GPUI events, so plugin authors should coordinate interactive controls with TextView's selection gestures.

`source_range()` exposes full-document UTF-8 byte offsets including delimiters. `.text(...)` supplies plain copy and fallback text; `.markdown(...)` supplies Markdown copy, defaulting to the original node source. Missing plain text falls back to source. `.accessibility_label(...)` supplies the accessible name, defaulting to the plain text. Returning `None` from `render_inline` uses atomic text fallback. For images, the plugin supplies loading and failure content through `img(...).with_loading(...).with_fallback(...)`.

For asynchronous resources, retain a `TextViewState`, update the application-owned cache, then call `state.invalidate_inline_layout(cx)` through the view's weak entity. This remeasures inline content and virtual-list heights without reparsing or dropping the current logical selection. Associate results with source/font/theme keys and discard obsolete completions. Render callbacks should read prepared resources; do not run an equation engine synchronously during layout. `examples/markdown` contains the formula implementation and a preview zoom control.

Inline math syntax is parsed by default. Register a plugin to customize its rendering; no separate syntax switch is needed. Inline code continues to protect dollar signs from math parsing. When no plugin claims a math node, TextView renders its original `$...$` source as literal text, so prose that merely contains dollar signs — `spent $5 and $10` — reads and copies back unchanged. Block math is parsed too: a `$$` fence becomes a block node, which a block plugin (`is_block() == true`) renders, and which falls back to a code block when no plugin claims it.

## Block surfaces

A block surface draws a blockquote's blocks inside a container of your own,
such as a callout or a tinted summary panel, while they stay part of one
document. Register it by name and open a top-level blockquote with the marker
`[!name]` on a line of its own, as a [GitHub alert](https://docs.github.com/en/get-started/writing-on-github/getting-started-with-writing-and-formatting-on-github/basic-writing-and-formatting-syntax#alerts)
does:

```rust
use gpui::{ParentElement as _, Styled as _, div, px};
use gpui_base::{MarkdownExtensions, TextView};

let extensions = MarkdownExtensions::default().block_surface("summary", |_, cx| {
    div()
        // Read your theme here, so a theme change needs no new parse.
        .bg(summary_background(cx))
        .rounded(px(12.))
        .p(px(16.))
        .child("Summary")
});

TextView::markdown(
    "note",
    "Intro\n\n> [!summary]\n> - First point\n> - Second point\n\nOutro",
)
.markdown_extensions(extensions)
```

Names match ASCII-case-insensitively, so `> [!NOTE]` opens a surface registered
as `note`. Renderers that don't know the name show an ordinary blockquote. The
blocks are appended to the container the callback returns, after anything it
shows itself; neither that nor the marker line is document text. Selection,
find, range highlights and reveals work across and inside the surface. A
select-all copies the source verbatim, and a partial source copy is quoted
under the marker line, as a blockquote copy is quoted.

Only a top-level blockquote with a registered name becomes a surface. A nested
one stays a blockquote, and so does one with text after the marker on its line,
such as Obsidian's `> [!note] Title`: the container shows its own title.
Surfaces do not nest. A surface is one row of a scrollable view, so keep it to a
few screens. While a streaming view appends to a surface, each append parses
and measures the whole surface again, so streaming a long one costs time
quadratic in its length; until its marker line is complete, it shows as a
blockquote.

## Retained state and streaming updates

Use `TextViewState` when content changes without replacing the view:

```rust
use gpui_kit::base::{TextView, TextViewState};

let document = cx.new(|cx| TextViewState::markdown(initial_source, cx));

// Render
TextView::new(&document)

// Later
document.update(cx, |state, cx| state.set_text(updated_source, cx));
```

`TextViewMotion` is the view's motion policy. Base plays it but ships no
timing: every duration defaults to zero, so an unstyled view adopts streamed
text at once. Give `stream_fade` a duration to fade the text an update
appends in where it lands, and optionally `stream_fade_stagger` to start
each further word of one update a little after the one before it:

```rust
use std::time::Duration;

use gpui_kit::base::{Easing, TextView, TextViewMotion};

TextView::new(&document).motion(
    TextViewMotion::default()
        .with_stream_fade(Duration::from_millis(350))
        .with_stream_fade_stagger(Duration::from_millis(30))
        .with_stream_fade_easing(Easing::EaseOut),
)
```

Without a stagger each update fades as one chunk. With one, appended text is
split into words with their trailing whitespace, and CJK text into
characters; a long update compresses its stagger so the last word starts
within one fade. The tracker compares rendered text rather than source
bytes, so a `set_text` whose text extends the current one counts as an
append, and Markdown that completes as it streams (`**bo` becoming bold
`bold`) fades the changed glyphs rather than the whole paragraph. Only the
blocks the update reaches are compared, and frames are requested only while
something is still fading. Reduced motion skips the fade.

`TextViewState::set_range_highlights` paints backgrounds behind ranges of
`rendered_text()`, the text plain copy produces, so an application can show
its search results or citations without reparsing or restyling the document.
The ranges are painted, not shaped, so they never change layout.
Ranges of the Markdown source, such as those `selected_source_range()`
returns, convert to it with `rendered_text().range_for_source(range)`.
`reveal_range` scrolls the line a range starts on into view, through the
view's own list, an enclosing `gpui::list`, or `TextView::on_reveal` for any
other container; see [Highlight ranges](../component/text-view.md#highlight-ranges)
and [Scroll to a range](../component/text-view.md#scroll-to-a-range).
A `hit_testable` view keeps where it painted its text, so
`source_offset_for_point` maps a window point to a source offset and
`bounds_for_source_offset` maps a source offset back to the caret that showed;
see [Points and source positions](../component/text-view.md#points-and-source-positions).

Selection can copy rendered text or Markdown source through `SelectionFormat`; `SelectionFormat::SourceAcrossStyles` copies the source only when the selection takes in more than one style, such as text on both sides of a `**bold**` boundary or two blocks. Link routing, code-block actions, table actions, images, and custom Markdown plugins use the same builders as the compatibility API documented on the [gpui-component TextView page](../component/text-view.md).

## Runnable source

The live preview and native command use the same Base-only source:

<<< ../../crates/base/examples/showcase/components/text_view.rs{rust}

```bash
cargo run -p gpui-base-examples -- text-view
```

## Selection across presentation changes

Completed selections retain their logical text range and Copy payload when styles, syntax highlighting, inherited fonts, or width change. Current presentation and wrapping still apply. Moving the mounted view does not reinterpret the old pointer rectangle. A new selection gesture or explicit clear updates the selection normally. Replacing the source or Markdown parser configuration clears the selection. The owning view must keep the state and selection participant mounted; this behavior does not pin rows in an outer virtual list.

## Settled selection

`TextView::on_selection_change` calls its handler once a selection settles,
instead of the application polling `selected_text()`: when the pointer is
released after a drag, when a double or triple click has selected a word or
paragraph, and after `select_all`. A double or triple click only becomes a
range while its text paints, so the handler runs after the frame that painted
it. It receives a `TextViewSelection` with the copied text (trimmed), the
Markdown `source_range` when the selection maps back to the source, and the
window `position` where the selection ended (`None` for select-all). When a
reported selection is cleared, by a click elsewhere, `clear_selection`, or new
text, the handler receives `None`. A drag in progress and a click that selects
nothing are not reported. A selection made before the handler is attached is
reported on its first frame; appending streamed text does not report again.

```rust
TextView::new(&state).on_selection_change(|selection, _, cx| match selection {
    Some(selection) => show_quote_button(&selection.text, selection.position, cx),
    None => hide_quote_button(cx),
})
```


## Build an external rich-text component

`gpui_kit::base::text::editor_host` exposes the TextView renderer without
requiring an external component to adopt its editing model. Project your own
document into `BlockNode` values; keep commands, history, selection, focus and
native input in your component.

- Build leaves with `Paragraph::with_leaf_key` or `CodeBlock::with_leaf_key`.
  Keys must be unique within a collection scope. Clones initially share runtime
  state; rekeying a clone detaches its leaf state from the original.
- Use `RenderContext::new(style)` for local presentation or `from_app(cx)`
  for TextView defaults. Local overrides include
  `with_code_block_highlighter`, `with_image_source`, `on_link_click` and
  `with_link_reference`.
- Render blocks with `render_with_id` using stable domain IDs. Leaf geometry
  keys and GPUI element IDs serve separate purposes.
- In a custom element's prepaint, call
  `collect_leaf_geometry(decorations, || child.prepaint(window, cx))`.
  It returns only leaves prepainted in that scope. Nested scopes are isolated.
- Replace geometry after content, typography, width or scrolling changes.
  `LeafGeometry` is an immutable snapshot in window logical pixels; offsets
  are UTF-8 bytes with three bytes per inline atom (U+FFFC).
- Decorations are ordered half-open ranges. Text backgrounds paint behind
  glyphs; atom decorations cover the whole atom and paint over its content.
  Use translucent colors for atom selection.

This API shares TextView's horizontal block-flow renderer. The host still owns
UTF-16 conversion for native input, accessibility integration and virtualization.
The current byte-index geometry does not represent bidirectional caret affinity
or both sides of a soft-wrap boundary; do not treat it as a complete visual
navigation API.

## Inline code style

`TextView::inline_code_style(StyleRefinement)` refines inline code after the
resolved theme/style and surface-color adaptation. Unspecified properties
keep their defaults, and explicit colors remain unchanged on inverted surfaces.
The Base style also exposes `TextViewStyle::with_inline_code_style` and the
`inline_code_style()` reader. Existing `with_inline_code(HighlightStyle)`
continues to work; the new refinement takes precedence.

```rust
use gpui_kit::{StyleRefinement, Styled as _, rems};

let border = gpui_kit::base::Theme::global(cx).tokens.colors.border;

TextView::markdown("notes", "Run `cargo build` first.")
    .inline_code_style(
        StyleRefinement::default()
            .text_size(rems(1.))
            .px(rems(0.25))
            .border_1()
            .border_color(border),
    )
```

Supported properties are font family, size, features, fallbacks, weight,
italic, color, underline, strikethrough, background, border widths/color/style,
corner radii, and padding. Font sizes use pixels or window-relative rems;
non-finite or non-positive sizes retain the default. Without a font-size override,
code remains 0.875 times its surrounding text. Without a border override, code
has no border. Padding and border widths participate in wrapping and table
measurement. Margin, positioning, flex, explicit box size, overflow, and
interaction properties are not used; line height remains owned by the paragraph.

## List and blockquote style

`TextView::list_style(StyleRefinement)` and
`blockquote_style(StyleRefinement)` refine list markers and blockquotes after
the resolved theme/style and surface-color adaptation. Unspecified properties
keep their defaults, and explicit colors remain unchanged on inverted surfaces.
The Base style also exposes `TextViewStyle::with_list_style` and
`with_blockquote_style`, with `list_style()` and `blockquote_style()`
readers.

```rust
use gpui_kit::{StyleRefinement, Styled as _};

let primary = gpui_kit::base::Theme::global(cx).tokens.colors.primary;

TextView::markdown("notes", "1. First\n2. Second\n\n> Quoted")
    .list_style(StyleRefinement::default().text_color(primary))
    .blockquote_style(StyleRefinement::default().border_color(primary))
```

The list marker refinement applies to the bullet or number column of each
item, over its defaults: muted text color, a minimum width of the list indent,
right-aligned text, and a right padding of 0.3 times that indent. Text
properties such as color, font family, size, and weight style the marker; box
properties such as width and padding change the marker column. Its text color
also outlines an unchecked task-list checkbox; a checked one keeps the link
color.

The blockquote refinement applies to the quote container, over its defaults:
muted text color, a 2px left border in the border color, and a left padding of
0.9 times the body font size. Border widths and color style the quote bar;
text properties, background, padding, and corner radii style the quote and the
blocks inside it. Child blocks keep their own explicit styles, including
heading and table font sizes. Other element properties apply to the container
as they do to any `div`. Code blocks, tables, rules, and done tasks keep the
shared muted and border colors.
