//! The nesting bound: a block nested past it shows as plain text on every way
//! into the view, and Markdown nested up to it is drawn.

use gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    TestAppContext, Window, div,
};

use super::{
    TextView, TextViewState,
    editor_host::{BlockNode, parse_markdown},
    format::markdown::MAX_NESTING_DEPTH,
};

/// Without the bound, enough to overflow the 2 MiB stack of a test thread for
/// every kind of nesting below.
const FAR_TOO_DEEP: usize = 2_000;

fn quotes(levels: usize) -> String {
    format!("{}leaf", "> ".repeat(levels))
}

fn lists(levels: usize) -> String {
    format!("{}leaf", "- ".repeat(levels))
}

fn emphasis(levels: usize) -> String {
    format!("{}leaf{}", "*a ".repeat(levels), " a*".repeat(levels))
}

fn is_plain(blocks: &[BlockNode], source: &str) -> bool {
    matches!(
        blocks,
        [BlockNode::Paragraph(paragraph)]
            if paragraph.text() == source
                && paragraph.children.iter().all(|child| child.marks.is_empty())
    )
}

#[test]
fn markdown_nested_past_the_bound_is_plain_text() {
    // The most levels that fit next to the paragraph and the text, which take
    // a level each.
    let fitting = MAX_NESTING_DEPTH - 2;
    let shapes: [(&str, fn(usize) -> String, usize); 6] = [
        ("quotes", quotes, fitting),
        ("lists", lists, fitting / 2),
        ("emphasis", emphasis, fitting),
        (
            "inline HTML",
            |levels| format!("a {}leaf{}", "<b>".repeat(levels), "</b>".repeat(levels)),
            fitting,
        ),
        // A tag right before a closing one that it doesn't open.
        (
            "inline HTML around line breaks",
            |levels| {
                format!(
                    "a {}leaf{}",
                    "<b>".repeat(levels),
                    "<br></b>".repeat(levels)
                )
            },
            fitting,
        ),
        (
            "quotation marks",
            |levels| format!("a {}leaf{}", "<q>".repeat(levels), "</q>".repeat(levels)),
            fitting,
        ),
    ];
    for (name, source, fitting) in shapes {
        let parse = |levels| {
            let source = source(levels);
            let blocks = parse_markdown(&source, Default::default()).expect("parse");
            is_plain(&blocks, &source)
        };
        assert!(parse(FAR_TOO_DEEP), "{name} far past the bound are plain");
        assert!(parse(fitting + 1), "{name} past the bound are plain");
        assert!(!parse(fitting), "{name} up to the bound keep their format");
    }
}

/// Unclaimed math is parsed again as prose, inside what is around it.
#[test]
fn math_nests_in_what_is_around_it() {
    let parse = |levels| {
        let math = format!("${}$", emphasis(levels));
        let source = format!("> {math}");
        let blocks = parse_markdown(&source, Default::default()).expect("parse");
        (math, source, blocks)
    };

    // Too deep by itself, it keeps its source inside the quote.
    let (math, _, blocks) = parse(FAR_TOO_DEEP);
    let [BlockNode::Blockquote { children, .. }] = blocks.as_slice() else {
        panic!("expected a quote");
    };
    assert!(is_plain(children, &math));

    // Too deep only together with the quote.
    let (_, source, blocks) = parse(MAX_NESTING_DEPTH - 2);
    assert!(is_plain(&blocks, &source));
}

#[gpui::test]
fn every_way_into_the_view_is_bounded(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let assert_plain = |state: &Entity<TextViewState>, source: &str, cx: &TestAppContext| {
        state.read_with(cx, |state, _| {
            assert_eq!(state.source().as_str(), source);
            assert!(is_plain(&state.parsed_content.document.blocks, source));
        });
    };

    // Up to 4 KiB is parsed at once, longer text in the background.
    let padding = "a".repeat(4 * 1024);
    for source in [quotes(FAR_TOO_DEEP), quotes(FAR_TOO_DEEP) + &padding] {
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown(&source, cx)));
        cx.run_until_parked();
        assert_plain(&state, &source, cx);
    }

    // Streamed, the quote gets too deep in a later update. The blocks around
    // it keep their format, as they do when the text is set at once.
    let blocks = |state: &Entity<TextViewState>, cx: &TestAppContext| {
        state.read_with(cx, |state, _| state.parsed_content.document.blocks.clone())
    };
    let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("**Before**\n\n> ", cx)));
    let push = |text: &str, cx: &mut TestAppContext| {
        state.update(cx, |state, cx| state.push_str(text, cx));
        cx.run_until_parked();
    };
    push("> ", cx);
    assert!(matches!(
        blocks(&state, cx).as_slice(),
        [BlockNode::Paragraph(_), BlockNode::Blockquote { .. }]
    ));
    push(&quotes(FAR_TOO_DEEP), cx);
    push("\n> next line", cx);
    push("\n\n**After**", cx);

    let quote = format!("{}\n> next line", quotes(FAR_TOO_DEEP + 2));
    let blocks = blocks(&state, cx);
    let [before, middle, after] = blocks.as_slice() else {
        panic!("expected three blocks");
    };
    assert!(!is_plain(std::slice::from_ref(before), "**Before**"));
    assert!(is_plain(std::slice::from_ref(middle), &quote));
    assert!(!is_plain(std::slice::from_ref(after), "**After**"));
    let source = format!("**Before**\n\n{quote}\n\n**After**");
    assert!(*blocks == parse_markdown(&source, Default::default()).expect("parse"));

    // Its text still maps to where it was written, for selecting and copying.
    let BlockNode::Paragraph(paragraph) = middle else {
        unreachable!("the block is plain text");
    };
    for child in &paragraph.children {
        assert!(!child.source_segments.is_empty());
        for segment in &child.source_segments {
            assert_eq!(
                source[segment.source.clone()],
                child.text[segment.rendered.clone()]
            );
        }
    }
}

struct Reader(Vec<Entity<TextViewState>>);

impl Render for Reader {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.0.iter().map(TextView::new))
    }
}

/// The bound is only safe if what it lets through can be drawn.
#[gpui::test]
fn markdown_at_the_bound_is_drawn(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let fitting = MAX_NESTING_DEPTH - 2;
    let sources = [
        quotes(fitting),
        lists(fitting / 2),
        format!("{}leaf", "> - ".repeat(fitting / 3)),
        emphasis(fitting),
    ];
    let (reader, cx) = cx.add_window_view(|_, cx| {
        Reader(
            sources
                .iter()
                .map(|source| cx.new(|cx| TextViewState::markdown(source, cx)))
                .collect(),
        )
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    reader.read_with(cx, |reader, cx| {
        for (state, source) in reader.0.iter().zip(&sources) {
            let state = state.read(cx);
            assert!(!is_plain(&state.parsed_content.document.blocks, source));
            assert!(state.bounds().size.height > gpui::px(0.), "{source}");
        }
    });
}
