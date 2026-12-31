//! Hit testing what a [`TextViewState`] last painted against its Markdown
//! source: the source position under a window point, and where a source
//! position showed.
//!
//! Both read what the view recorded as it painted, the same painted text a
//! selection is projected onto, so they lay nothing out of their own. A view
//! records it only once it is [hit-testable](TextViewState::hit_testable).
//!
//! Painted text is known by the inline state it was painted from, and the
//! source each rendered character came from by the same index
//! [`RenderedText::range_for_source`](super::RenderedText::range_for_source)
//! reads.
//!
//! [`TextViewState`]: super::TextViewState

use std::ops::Range;

use gpui::{Bounds, Pixels, Point, point, size};

use super::{
    RenderedText,
    editor_host::CaretAffinity,
    inline::InlineSelectionProjection,
    range_highlight::{RenderedIndex, RunSpan},
    selection_adapter::{CopyProjection, PaintedHitTest, PaintedText},
};

/// Where a window point falls in the Markdown source of a
/// [`TextViewState`](super::TextViewState), as
/// [`source_offset_for_point`](super::TextViewState::source_offset_for_point)
/// finds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceHit {
    offset: usize,
    affinity: CaretAffinity,
    atom: Option<Range<usize>>,
}

impl SourceHit {
    /// The caret position nearest the point, as a UTF-8 byte offset of the
    /// source.
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// The side of the caret position the point is on: at a soft wrap, the
    /// end of the upper row ([`CaretAffinity::Upstream`]) or the start of the
    /// lower one; at the end of a block, that block rather than the next.
    /// [`bounds_for_source_offset`] places the caret back on that side.
    ///
    /// [`bounds_for_source_offset`]: super::TextViewState::bounds_for_source_offset
    pub fn affinity(&self) -> CaretAffinity {
        self.affinity
    }

    /// The source of the object under the point, when it is one drawn
    /// whole: an image, a custom inline node such as math, or a custom block
    /// such as a diagram. It has no caret positions inside, so the
    /// [`offset`](Self::offset) is at its start or end, whichever is nearer
    /// the point, and a selection takes it as one unit.
    pub fn atom(&self) -> Option<Range<usize>> {
        self.atom.clone()
    }
}

/// Lives as long as the element that painted a hit-testable view stays in
/// the window, as GPUI keeps an element's state.
pub(super) struct PaintedMarker;

/// A painted piece a point can hit.
enum Piece<'a> {
    Text(&'a InlineSelectionProjection),
    /// An object drawn whole, where it painted and the source it was drawn
    /// from.
    Atom(Bounds<Pixels>, Range<usize>),
}

impl Piece<'_> {
    fn bounds(&self) -> Bounds<Pixels> {
        match self {
            Self::Text(text) => text.hit_bounds(),
            Self::Atom(bounds, _) => *bounds,
        }
    }
}

/// Every piece the frame painted that maps to the source, in paint order.
fn pieces<'a>(
    frame: &'a PaintedText,
    hit_test: &'a PaintedHitTest,
    index: &'a RenderedIndex,
) -> impl DoubleEndedIterator<Item = Piece<'a>> {
    let atom = move |bounds: Bounds<Pixels>, key: Option<usize>| {
        let atom = index.atoms().iter().find(|atom| Some(atom.state) == key)?;
        Some(Piece::Atom(bounds, atom.source.clone()))
    };
    frame
        .copy_projections
        .iter()
        .filter_map(move |(projection, _)| match projection {
            CopyProjection::Text(text) => Some(Piece::Text(text)),
            CopyProjection::OffscreenText { .. } => None,
            CopyProjection::InlineObject(object) => atom(object.bounds(), object.key()),
            CopyProjection::CustomBlock(block) => atom(block.bounds(), Some(block.key())),
        })
        .chain(
            hit_test
                .images
                .iter()
                .map(|(bounds, source)| Piece::Atom(*bounds, source.clone())),
        )
}

/// How far `point` is from `bounds`, vertically and then horizontally, so
/// that the nearest row wins before the nearest piece on it.
fn distance(bounds: Bounds<Pixels>, point: Point<Pixels>) -> (Pixels, Pixels) {
    let outside = |at: Pixels, start: Pixels, end: Pixels| {
        if at < start {
            start - at
        } else if at > end {
            at - end
        } else {
            Pixels::ZERO
        }
    };
    (
        outside(point.y, bounds.top(), bounds.bottom()),
        outside(point.x, bounds.left(), bounds.right()),
    )
}

/// The caret at whichever edge of an object drawn whole is nearer `point`.
fn atom_edge(bounds: Bounds<Pixels>, source: &Range<usize>, point: Point<Pixels>) -> SourceHit {
    let (offset, affinity) = if point.x < bounds.center().x {
        (source.start, CaretAffinity::Downstream)
    } else {
        (source.end, CaretAffinity::Upstream)
    };
    SourceHit {
        offset,
        affinity,
        atom: None,
    }
}

/// The source position under `point`; see
/// [`TextViewState::source_offset_for_point`](super::TextViewState::source_offset_for_point).
pub(super) fn source_hit(
    frame: &PaintedText,
    hit_test: &PaintedHitTest,
    index: &RenderedIndex,
    point: Point<Pixels>,
) -> Option<SourceHit> {
    if !hit_test.bounds.contains(&point) {
        return None;
    }
    // A frame may have painted text without recording any source positions.
    if index.source_map().is_empty() && index.atoms().is_empty() && hit_test.images.is_empty() {
        return None;
    }

    // Walk back to front so the first object under the point is on top.
    // For equal distances keep the earlier piece in paint order.
    let mut nearest = None;
    for piece in pieces(frame, hit_test, index).rev() {
        if let Piece::Atom(bounds, source) = &piece
            && bounds.contains(&point)
        {
            return Some(SourceHit {
                atom: Some(source.clone()),
                ..atom_edge(*bounds, source, point)
            });
        }
        let gap = distance(piece.bounds(), point);
        if nearest.as_ref().is_none_or(|(best, _)| gap <= *best) {
            nearest = Some((gap, piece));
        }
    }

    let hit = |piece: &Piece<'_>| match piece {
        Piece::Atom(bounds, source) => Some(atom_edge(*bounds, source, point)),
        Piece::Text(text) => {
            let key = text.source_key()?;
            let run = index.runs().iter().find(|run| run.state == key)?;
            let (offset, affinity) = text.caret_at(point);
            let (offset, affinity) = source_offset(index, run, offset, affinity)?;
            Some(SourceHit {
                offset,
                affinity,
                atom: None,
            })
        }
    };
    let (_, nearest) = nearest?;
    if let Some(hit) = hit(&nearest) {
        return Some(hit);
    }

    // Only when the nearest text has no source position do we need
    // the other pieces in distance order.
    let mut pieces = pieces(frame, hit_test, index).collect::<Vec<_>>();
    pieces.sort_by(|a, b| {
        distance(a.bounds(), point)
            .partial_cmp(&distance(b.bounds(), point))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    pieces.iter().find_map(hit)
}

/// The source offset of a caret at `offset` of the text `run` holds: the
/// start of the source of the character after it for a downstream caret,
/// the end of the source of the character before it for an upstream one. A
/// caret at the start of the run is downstream and one at its end upstream,
/// so it stays in the run. Text the parser recorded no source for is
/// stepped over.
fn source_offset(
    index: &RenderedIndex,
    run: &RunSpan,
    offset: usize,
    affinity: CaretAffinity,
) -> Option<(usize, CaretAffinity)> {
    let rendered = run.rendered.start + offset.min(run.rendered.len());
    let affinity = if rendered == run.rendered.start {
        CaretAffinity::Downstream
    } else if rendered == run.rendered.end {
        CaretAffinity::Upstream
    } else {
        affinity
    };
    let segments = index.source_map();
    let after = || {
        segments
            .iter()
            .filter(|segment| {
                segment.rendered.end > rendered && segment.rendered.start < run.rendered.end
            })
            .min_by_key(|segment| segment.rendered.start)
            .map(|segment| {
                let offset = if segment.linear && segment.rendered.start <= rendered {
                    segment.source.start + (rendered - segment.rendered.start)
                } else {
                    segment.source.start
                };
                (offset, CaretAffinity::Downstream)
            })
    };
    let before = || {
        segments
            .iter()
            .filter(|segment| {
                segment.rendered.start < rendered && segment.rendered.end > run.rendered.start
            })
            .max_by_key(|segment| segment.rendered.start)
            .map(|segment| {
                let offset = if segment.linear && segment.rendered.end >= rendered {
                    segment.source.start + (rendered - segment.rendered.start)
                } else {
                    segment.source.end
                };
                (offset, CaretAffinity::Upstream)
            })
    };
    match affinity {
        CaretAffinity::Downstream => after().or_else(before),
        CaretAffinity::Upstream => before().or_else(after),
    }
}

/// What a caret at a source offset sits next to.
enum CaretTarget {
    /// Before the rendered character at this offset of the rendered text,
    /// or after the one ending there.
    Rendered(usize),
    /// At the start or the end of an image painted at these bounds.
    Image(Bounds<Pixels>),
}

/// What a caret at `offset` of the source sits next to: the first character
/// rendered from source at or after it for a downstream caret, the last
/// rendered from source at or before it for an upstream one. Without one
/// on that side, the other side's, with its affinity.
fn caret_target(
    index: &RenderedIndex,
    images: &[(Bounds<Pixels>, Range<usize>)],
    offset: usize,
    affinity: CaretAffinity,
) -> Option<(CaretTarget, CaretAffinity)> {
    let segments = index.source_map();
    let after = || {
        let text = segments.iter().filter_map(|segment| {
            let start = if segment.linear {
                (segment.source.end > offset).then(|| offset.max(segment.source.start))?
            } else {
                (segment.source.start >= offset).then_some(segment.source.start)?
            };
            let rendered = segment.rendered.start + (start - segment.source.start);
            Some((start, CaretTarget::Rendered(rendered)))
        });
        let images = images
            .iter()
            .filter(|(_, source)| source.start >= offset)
            .map(|(bounds, source)| (source.start, CaretTarget::Image(*bounds)));
        text.chain(images)
            .min_by_key(|(start, _)| *start)
            .map(|(_, target)| (target, CaretAffinity::Downstream))
    };
    let before = || {
        let text = segments.iter().filter_map(|segment| {
            let (end, rendered) = if segment.linear {
                let end =
                    (segment.source.start < offset).then(|| offset.min(segment.source.end))?;
                (end, segment.rendered.start + (end - segment.source.start))
            } else {
                let end = (segment.source.end <= offset).then_some(segment.source.end)?;
                (end, segment.rendered.end)
            };
            Some((end, CaretTarget::Rendered(rendered)))
        });
        let images = images
            .iter()
            .filter(|(_, source)| source.end <= offset)
            .map(|(bounds, source)| (source.end, CaretTarget::Image(*bounds)));
        text.chain(images)
            .max_by_key(|(end, _)| *end)
            .map(|(_, target)| (target, CaretAffinity::Upstream))
    };
    match affinity {
        CaretAffinity::Downstream => after().or_else(before),
        CaretAffinity::Upstream => before().or_else(after),
    }
}

/// A caret at the start (downstream) or end (upstream) of an object drawn
/// whole at `bounds`, as tall as the object.
fn atom_caret(bounds: Bounds<Pixels>, affinity: CaretAffinity) -> Bounds<Pixels> {
    let x = match affinity {
        CaretAffinity::Downstream => bounds.left(),
        CaretAffinity::Upstream => bounds.right(),
    };
    Bounds::new(
        point(x, bounds.top()),
        size(Pixels::ZERO, bounds.size.height),
    )
}

/// Where a caret at `offset` of the source showed; see
/// [`TextViewState::bounds_for_source_offset`](super::TextViewState::bounds_for_source_offset).
pub(super) fn caret_bounds(
    frame: &PaintedText,
    hit_test: &PaintedHitTest,
    text: &RenderedText,
    offset: usize,
    affinity: CaretAffinity,
) -> Option<Bounds<Pixels>> {
    let source = text.source();
    if offset > source.len() || !source.is_char_boundary(offset) {
        return None;
    }
    let index = text.index();
    let (target, affinity) = caret_target(index, &hit_test.images, offset, affinity)?;
    let rendered = match target {
        CaretTarget::Image(bounds) => return Some(atom_caret(bounds, affinity)),
        CaretTarget::Rendered(rendered) => rendered,
    };
    // The character the caret is next to: the one at `rendered` for a
    // downstream caret, the one ending there for an upstream one.
    let holds = |range: &Range<usize>| match affinity {
        CaretAffinity::Downstream => range.contains(&rendered),
        CaretAffinity::Upstream => range.start < rendered && rendered <= range.end,
    };

    if let Some(atom) = index.atoms().iter().find(|atom| holds(&atom.rendered)) {
        return frame
            .copy_projections
            .iter()
            .find_map(|(projection, _)| match projection {
                CopyProjection::InlineObject(object) if object.key() == Some(atom.state) => {
                    Some(object.bounds())
                }
                CopyProjection::CustomBlock(block) if block.key() == atom.state => {
                    Some(block.bounds())
                }
                _ => None,
            })
            .map(|bounds| atom_caret(bounds, affinity));
    }

    let run = index.runs().iter().find(|run| holds(&run.rendered))?;
    let offset = rendered - run.rendered.start;
    frame
        .copy_projections
        .iter()
        .find_map(|(projection, _)| match projection {
            CopyProjection::Text(text)
                if text.source_key() == Some(run.state) && text.paints_caret(offset, affinity) =>
            {
                text.caret_bounds(offset, affinity)
            }
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use gpui::{
        AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _, Pixels, Point,
        Render, Styled as _, TestAppContext, VisualTestContext, Window, div,
        prelude::FluentBuilder as _, px,
    };

    use crate::text::{
        CaretAffinity::{self, Downstream, Upstream},
        MarkdownNode, TextView, TextViewState,
        markdown_ext::TestInlinePlugin,
    };

    struct Root {
        state: Entity<TextViewState>,
        width: Pixels,
        selectable: bool,
        align: gpui::TextAlign,
        shown: bool,
    }

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let view = TextView::new(&self.state)
                .selectable(self.selectable)
                // `[@name](mention:name)` is an inline object.
                .plugin(TestInlinePlugin::new("mention").parse_with(|node, _| {
                    let markdown::mdast::Node::Link(link) = node else {
                        return None;
                    };
                    let name = link.url.strip_prefix("mention:")?;
                    Some(MarkdownNode::new("mention", ()).text(format!("@{name}")))
                }))
                // A paragraph of `$SYMBOL` is a custom block.
                .markdown_block_parser(|node, cx| {
                    let markdown::mdast::Node::Paragraph(paragraph) = node else {
                        return None;
                    };
                    let [markdown::mdast::Node::Text(text)] = paragraph.children.as_slice() else {
                        return None;
                    };
                    text.value.starts_with('$').then(|| {
                        MarkdownNode::new("ticker", ())
                            .text(text.value.clone())
                            .markdown(cx.node_source(node).unwrap_or_default())
                    })
                })
                .markdown_block_renderer("ticker", |_, _, _| div().w(px(120.)).h(px(40.)));
            div()
                .w(self.width)
                .text_size(px(16.))
                .text_align(self.align)
                .when(self.shown, |this| this.child(view))
        }
    }

    fn setup<'a>(
        markdown: &str,
        width: Pixels,
        cx: &'a mut TestAppContext,
    ) -> (
        Entity<Root>,
        Entity<TextViewState>,
        &'a mut VisualTestContext,
    ) {
        cx.update(crate::init);
        let (root, cx) = cx.add_window_view(|_, cx| Root {
            state: cx.new(|cx| TextViewState::markdown(markdown, cx).hit_testable(true)),
            width,
            selectable: true,
            align: gpui::TextAlign::Left,
            shown: true,
        });
        draw(cx);
        let state = root.read_with(cx, |root, _| root.state.clone());
        (root, state, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn hit(
        state: &Entity<TextViewState>,
        point: Point<Pixels>,
        cx: &mut VisualTestContext,
    ) -> Option<(usize, CaretAffinity, Option<Range<usize>>)> {
        state
            .read_with(cx, |state, _| state.source_offset_for_point(point))
            .map(|hit| (hit.offset(), hit.affinity(), hit.atom()))
    }

    fn caret(
        state: &Entity<TextViewState>,
        offset: usize,
        affinity: CaretAffinity,
        cx: &mut VisualTestContext,
    ) -> Option<Bounds<Pixels>> {
        state.read_with(cx, |state, _| {
            state.bounds_for_source_offset(offset, affinity)
        })
    }

    fn find(markdown: &str, needle: &str) -> Range<usize> {
        let start = markdown.find(needle).unwrap();
        start..start + needle.len()
    }

    /// Hitting a caret where it showed puts the caret back there, for every
    /// position of the source, on both sides, in every kind of block.
    #[gpui::test]
    fn a_hit_where_a_caret_showed_lands_on_it(cx: &mut TestAppContext) {
        let markdown = concat!(
            "# A **bold** title\n\n",
            "hello **world**, a [link](https://example.com) and `code` with \\*escapes\\* ",
            "&amp; entities, then enough words to wrap onto another row or two.\n\n",
            "- one\n- two [@ann](mention:ann) too\n\n",
            "| a | b |\n|---|---|\n| c | d |\n\n",
            "```rust\nlet x = 1;\nlet y = 2;\n```\n\n",
            "$TSLA\n\n",
            "a ![alt](image.png) b\n",
        );
        let (_, state, cx) = setup(markdown, px(240.), cx);
        let mut carets = 0;
        for offset in (0..=markdown.len()).filter(|ix| markdown.is_char_boundary(*ix)) {
            for affinity in [Downstream, Upstream] {
                let Some(shown) = caret(&state, offset, affinity, cx) else {
                    continue;
                };
                carets += 1;
                let at = gpui::point(shown.left(), shown.center().y);
                let (hit_offset, hit_affinity, _) = hit(&state, at, cx)
                    .unwrap_or_else(|| panic!("no hit at the caret of {offset} {affinity:?}"));
                let again = caret(&state, hit_offset, hit_affinity, cx).unwrap();
                assert!(
                    again.left() == shown.left()
                        && again.top() < shown.bottom()
                        && shown.top() < again.bottom(),
                    "{offset} {affinity:?} showed at {shown:?}, \
                     hit {hit_offset} {hit_affinity:?} shows at {again:?}",
                );
            }
        }
        assert!(carets > markdown.len(), "only {carets} carets showed");
    }

    #[gpui::test]
    fn a_hit_is_on_the_side_of_the_caret_it_is_nearest(cx: &mut TestAppContext) {
        let markdown = "hello **world**\n\nnext";
        let (_, state, cx) = setup(markdown, px(400.), cx);
        let world = find(markdown, "world");

        // Just inside the `w`, measured by the selection's own geometry.
        let w = state.read_with(cx, |state, _| {
            state.selection_adapter.text_position("hello world", 6)
        });
        assert_eq!(hit(&state, w, cx), Some((world.start, Downstream, None)));
        let shown = caret(&state, world.start, Downstream, cx).unwrap();
        assert!(
            (shown.left() - (w.x - px(1.))).abs() < px(0.01),
            "{shown:?}"
        );

        // Past the end of the line is the end of the paragraph, before the
        // closing delimiter, and stays in it.
        let end = hit(&state, gpui::point(px(390.), w.y), cx);
        assert_eq!(end, Some((world.end, Upstream, None)));

        // Source that renders nothing names the text either side of it.
        let after_world = caret(&state, world.end, Upstream, cx).unwrap();
        let next = caret(&state, markdown.find("next").unwrap(), Downstream, cx).unwrap();
        let closing = world.end + 1;
        assert_eq!(caret(&state, closing, Upstream, cx), Some(after_world));
        assert_eq!(caret(&state, closing, Downstream, cx), Some(next));

        // Outside the view there is none.
        assert_eq!(hit(&state, gpui::point(px(410.), w.y), cx), None);
    }

    #[gpui::test]
    fn a_soft_wrap_has_a_caret_on_each_row(cx: &mut TestAppContext) {
        let markdown = "alpha beta gamma delta epsilon zeta eta theta";
        let (_, state, cx) = setup(markdown, px(120.), cx);
        let wrap = (1..markdown.len())
            .find(|offset| {
                let before = caret(&state, offset - 1, Downstream, cx).unwrap();
                let after = caret(&state, *offset, Downstream, cx).unwrap();
                after.top() > before.top()
            })
            .expect("the text wraps");
        let upper = caret(&state, wrap, Upstream, cx).unwrap();
        let lower = caret(&state, wrap, Downstream, cx).unwrap();
        assert!(upper.top() < lower.top() && upper.left() > lower.left());

        let at = |caret: Bounds<Pixels>| gpui::point(caret.left(), caret.center().y);
        assert_eq!(hit(&state, at(upper), cx), Some((wrap, Upstream, None)));
        assert_eq!(hit(&state, at(lower), cx), Some((wrap, Downstream, None)));
    }

    #[gpui::test]
    fn aligned_wraps_hit_where_the_highlight_is_painted(cx: &mut TestAppContext) {
        let text = "one two three four five six seven eight END";
        let start = text.find("END").unwrap();
        let width = px(137.);
        let (root, state, cx) = setup(text, width, cx);
        let color = gpui::hsla(0.23, 0.9, 0.43, 1.);
        state.update(cx, |s, cx| {
            s.set_range_highlights(
                [crate::text::RangeHighlight::new(start..text.len(), color)],
                cx,
            )
            .unwrap();
        });
        for align in [
            gpui::TextAlign::Left,
            gpui::TextAlign::Center,
            gpui::TextAlign::Right,
        ] {
            root.update(cx, |r, cx| {
                r.align = align;
                cx.notify();
            });
            draw(cx);
            let (x, y) = cx.update(|w, _| {
                let background: gpui::Background = color.into();
                let rect = w
                    .painted_quads()
                    .into_iter()
                    .find(|q| q.background == background)
                    .unwrap()
                    .bounds;
                (
                    px(rect.left().0 / w.scale_factor()),
                    px(rect.center().y.0 / w.scale_factor()),
                )
            });
            let lower = caret(&state, start, Downstream, cx).unwrap();
            let upper = caret(&state, start, Upstream, cx).unwrap();
            assert!(upper.top() < lower.top());
            assert!((lower.left() - x).abs() < px(1.1));
            let at = |x, y, cx: &mut VisualTestContext| hit(&state, gpui::point(x, y), cx);
            assert_eq!(at(x + px(0.25), y, cx), Some((start, Downstream, None)));
            if align == gpui::TextAlign::Center {
                assert_eq!(at(px(0.25), y, cx), Some((start, Downstream, None)));
                assert_eq!(
                    at(width - px(0.25), y, cx),
                    Some((text.len(), Upstream, None))
                );
                assert_eq!(
                    at(width - px(0.25), upper.center().y, cx),
                    Some((start, Upstream, None))
                );
            }
        }
    }

    #[gpui::test]
    fn objects_drawn_whole_are_hit_whole(cx: &mut TestAppContext) {
        let markdown = "hi [@ann](mention:ann) and ![alt](a.png) there\n\n![alt](b.png)\n\n$TSLA\n";
        let (_, state, cx) = setup(markdown, px(400.), cx);
        for atom in [
            find(markdown, "[@ann](mention:ann)"),
            find(markdown, "![alt](a.png)"),
            find(markdown, "![alt](b.png)"),
            find(markdown, "$TSLA"),
        ] {
            let start = caret(&state, atom.start, Downstream, cx)
                .unwrap_or_else(|| panic!("{atom:?} showed"));
            let end = caret(&state, atom.end, Upstream, cx).unwrap();
            assert!(start.left() < end.left(), "{atom:?}: {start:?} {end:?}");
            let left = gpui::point(start.left() + px(1.), start.center().y);
            let right = gpui::point(end.left() - px(1.), end.center().y);
            assert_eq!(
                hit(&state, left, cx),
                Some((atom.start, Downstream, Some(atom.clone())))
            );
            assert_eq!(
                hit(&state, right, cx),
                Some((atom.end, Upstream, Some(atom)))
            );
        }
    }

    #[gpui::test]
    fn the_top_image_wins_inside_and_the_first_wins_a_tie_outside(cx: &mut TestAppContext) {
        let marker = cx.new(|_| super::PaintedMarker);
        let bounds = |x, w| Bounds::new(gpui::point(px(x), px(0.)), gpui::size(px(w), px(20.)));
        let mut view = super::PaintedHitTest::new(marker.downgrade(), bounds(0., 80.), 0);
        let frame = super::PaintedText::default();
        let index = super::RenderedIndex::default();
        let at = |x| gpui::point(px(x), px(10.));

        view.images = vec![(bounds(10., 20.), 1..3), (bounds(10., 20.), 5..7)];
        let top = super::source_hit(&frame, &view, &index, at(15.)).unwrap();
        assert_eq!(top.atom(), Some(5..7));
        assert_eq!((top.offset(), top.affinity()), (5, Downstream));

        view.images[1].0 = bounds(50., 20.);
        let between = super::source_hit(&frame, &view, &index, at(40.)).unwrap();
        assert_eq!(between.atom(), None);
        assert_eq!((between.offset(), between.affinity()), (3, Upstream));
    }

    #[gpui::test]
    fn text_without_a_source_position_leaves_the_hit_to_the_next_piece(cx: &mut TestAppContext) {
        let (_root, state, cx) = setup("plain text", px(240.), cx);
        let marker = cx.new(|_| super::PaintedMarker);
        let at = caret(&state, 2, Downstream, cx).unwrap().center();
        state.read_with(cx, |s, _| {
            s.selection_adapter
                .with_hit_test_frame(s.committed_revision(), |frame, painted| {
                    let index = super::RenderedIndex::default();
                    let mut view =
                        super::PaintedHitTest::new(marker.downgrade(), painted.bounds, 0);
                    assert!(super::source_hit(frame, &view, &index, at).is_none());
                    let mut image = painted.bounds;
                    image.origin.x = at.x + px(10.);
                    image.size.width = px(10.);
                    view.images.push((image, 6..9));
                    let hit = super::source_hit(frame, &view, &index, at).unwrap();
                    assert_eq!(
                        (hit.offset(), hit.affinity(), hit.atom()),
                        (6, Downstream, None)
                    );
                    Some(())
                })
                .unwrap()
        });
    }

    #[gpui::test]
    fn only_a_painted_hit_testable_view_answers(cx: &mut TestAppContext) {
        let markdown = "hello world ![alt](a.png)";
        let (root, state, cx) = setup(markdown, px(400.), cx);
        let at = caret(&state, 3, Downstream, cx).unwrap().center();
        assert_eq!(hit(&state, at, cx), Some((3, Downstream, None)));
        let image = find(markdown, "![alt](a.png)");
        let image_at = caret(&state, image.start, Downstream, cx).unwrap().origin
            + gpui::point(px(1.), px(1.));
        assert_eq!(
            hit(&state, image_at, cx).and_then(|(_, _, atom)| atom),
            Some(image)
        );

        // A view that is not selectable keeps its text for hit testing only.
        root.update(cx, |root, cx| {
            root.selectable = false;
            cx.notify();
        });
        draw(cx);
        assert_eq!(hit(&state, at, cx), Some((3, Downstream, None)));

        // New text answers once it is painted, not from the old text's paint.
        state.update(cx, |state, cx| {
            state.set_text("other words", cx);
            assert_eq!(state.source_offset_for_point(at), None);
            assert_eq!(state.source_offset_for_point(image_at), None);
        });
        draw(cx);
        assert_eq!(hit(&state, at, cx), Some((3, Downstream, None)));

        // A view that left the window answers nothing.
        root.update(cx, |root, cx| {
            root.shown = false;
            cx.notify();
        });
        draw(cx);
        assert_eq!(hit(&state, at, cx), None);
    }
}
