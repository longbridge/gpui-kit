use crate::common;
use gpui_kit::base::text::{TextView, TextViewState};
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, Focusable as _, Modifiers, MouseButton, Pixels,
    Render, TestAppContext, VisualTestContext, Window,
    base::{SelectableText, TextSelection},
    component, div, point,
    prelude::*,
    px,
};

const COMPATIBLE_SELECTION_CODE: &str =
    "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu";
const COMPATIBLE_SELECTION_COLOR: u32 = 0x20f0b0;
const COPY_SENTINEL: &str = "NO_TEXT_VIEW_COPY";

struct CompatibleSelectionView {
    text_view: Entity<TextViewState>,
    width: Pixels,
    top_padding: Pixels,
    style: gpui_kit::base::TextViewStyle,
    heading_font_size: Pixels,
    extensions: component::text::MarkdownExtensions,
    show_plain_text: bool,
    highlighter_color: Option<u32>,
    font_size: Option<Pixels>,
}

impl CompatibleSelectionView {
    fn new(cx: &mut Context<Self>) -> Self {
        let source = format!("# `{COMPATIBLE_SELECTION_CODE}`");
        let style =
            gpui_kit::base::TextViewStyle::default().with_inline_code(gpui_kit::HighlightStyle {
                background_color: Some(gpui_kit::rgb(COMPATIBLE_SELECTION_COLOR).into()),
                ..Default::default()
            });
        Self {
            text_view: cx.new(|cx| TextViewState::markdown(&source, cx)),
            width: px(640.),
            top_padding: px(0.),
            style,
            heading_font_size: px(16.),
            extensions: Default::default(),
            show_plain_text: false,
            highlighter_color: None,
            font_size: None,
        }
    }
}

impl Render for CompatibleSelectionView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .pt(self.top_padding)
            .when_some(self.font_size, |this, font_size| this.text_size(font_size))
            .when(self.show_plain_text, |this| {
                this.child(
                    div()
                        .h(px(40.))
                        .child(SelectableText::new("plain-adapter", "Plain adapter")),
                )
            })
            .child(
                div().w(self.width).child(
                    TextView::new(&self.text_view)
                        .selectable(true)
                        .style(self.style.clone().with_heading({
                            let font_size = self.heading_font_size;
                            move |_| gpui_kit::StyleRefinement::default().text_size(font_size)
                        }))
                        .markdown_extensions(self.extensions.clone())
                        .when_some(self.highlighter_color, |this, color| {
                            this.code_block_highlighter(move |block| {
                                vec![(
                                    0..block.code().len(),
                                    gpui_kit::HighlightStyle {
                                        background_color: Some(gpui_kit::rgb(color).into()),
                                        ..Default::default()
                                    },
                                )]
                            })
                        }),
                ),
            )
    }
}

fn setup_compatible_selection(
    cx: &mut TestAppContext,
) -> (Entity<CompatibleSelectionView>, VisualTestContext) {
    cx.update(gpui_kit::init);
    let (window, view) =
        common::open_window(cx, None, |_, cx| cx.new(CompatibleSelectionView::new));
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    (view, cx)
}

fn painted_background_bounds(color: u32, cx: &mut VisualTestContext) -> Vec<Bounds<Pixels>> {
    cx.update(|window, _| {
        let background: gpui_kit::Background = gpui_kit::rgb(color).into();
        let scale_factor = window.scale_factor();
        // GPUI paints a rounded or bordered quad as an interior plus edge
        // strips, all with the quad's bounds, so count each fill once.
        let mut bounds = Vec::new();
        for quad in window.painted_quads() {
            if quad.background != background {
                continue;
            }
            let quad_bounds = quad.bounds.map(|value| px(value.0 / scale_factor));
            if !bounds.contains(&quad_bounds) {
                bounds.push(quad_bounds);
            }
        }
        bounds
    })
}

fn copy_selection(cx: &mut VisualTestContext) -> String {
    // TestAppContext's platform owns this clipboard. Poison it for every
    // dispatch so an unhandled Copy cannot pass using a previous payload.
    cx.update(|window, cx| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(COPY_SENTINEL.into()));
        window.dispatch_action(Box::new(component::input::Copy), cx);
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
    })
}

fn select_compatible_partial(
    view: &Entity<CompatibleSelectionView>,
    cx: &mut VisualTestContext,
) -> (
    gpui_kit::Point<Pixels>,
    gpui_kit::Point<Pixels>,
    String,
    std::ops::Range<usize>,
) {
    let backgrounds = painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx);
    assert_eq!(backgrounds.len(), 1, "initial inline code must fit one row");
    let bounds = backgrounds[0];
    let start = point(bounds.left() + px(20.), bounds.center().y);
    let end = point(bounds.left() + px(130.), bounds.center().y);
    drag(cx, start, end);
    let selected = window_selected_text(cx);
    assert!(!selected.trim().is_empty(), "real drag must select text");
    assert_ne!(selected.trim(), COMPATIBLE_SELECTION_CODE);
    assert!(COMPATIBLE_SELECTION_CODE.contains(selected.trim()));
    assert_eq!(copy_selection(cx), selected.trim());
    let range = view.read_with(cx, |view, cx| {
        let state = view.text_view.read(cx);
        assert!(!state.is_selecting(), "selection must be ended");
        state.selected_source_range().expect("partial source range")
    });
    assert!(range.start > 3, "selection must start inside the code span");
    assert!(range.end < COMPATIBLE_SELECTION_CODE.len() + 3);
    (start, end, selected, range)
}

#[gpui_kit::test]
fn color_style_change_keeps_finished_partial_selection_and_copy(cx: &mut TestAppContext) {
    const NEW_COLOR: u32 = 0xf020b0;
    const REPLACEMENT: &str = "omega zulu sigma tango upsilon kilo rho bravo echo victor yankee pi";
    let (view, mut test_cx) = setup_compatible_selection(cx);
    let cx = &mut test_cx;
    let (start, end, selected, range) = select_compatible_partial(&view, cx);
    let old_backgrounds = painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx);
    let state = view.read_with(cx, |view, _| view.text_view.clone());

    view.update(cx, |view, cx| {
        view.style = view
            .style
            .clone()
            .with_inline_code(gpui_kit::HighlightStyle {
                background_color: Some(gpui_kit::rgb(NEW_COLOR).into()),
                ..view.style.inline_code()
            });
        cx.notify();
    });
    for _ in 0..3 {
        view.update(cx, |_, cx| cx.notify());
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(window_selected_text(cx), selected);
        assert_eq!(
            state.read_with(cx, |state, _| state.selected_source_range()),
            Some(range.clone())
        );
        assert_eq!(copy_selection(cx), selected.trim());
        assert_eq!(painted_background_bounds(NEW_COLOR, cx), old_backgrounds);
        assert!(painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx).is_empty());
    }

    // The policy is presentation-only: a new committed document must not
    // keep copying the old range, even when the same Entity stays mounted.
    state.update(cx, |state, cx| {
        state.set_text(&format!("# `{REPLACEMENT}`"), cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(window_selected_text(cx), "");
    assert!(
        state
            .read_with(cx, |state, _| state.selected_source_range())
            .is_none()
    );
    assert!(!cx.update(|window, cx| TextSelection::has_selection(window, cx)));
    assert_eq!(copy_selection(cx), COPY_SENTINEL);

    drag(cx, start, end);
    let replacement_selection = window_selected_text(cx);
    assert!(!replacement_selection.trim().is_empty());
    assert!(REPLACEMENT.contains(replacement_selection.trim()));
    assert_ne!(replacement_selection, selected);
    assert_eq!(copy_selection(cx), replacement_selection.trim());
}

#[gpui_kit::test]
fn width_only_narrowing_keeps_finished_partial_selection_and_copy(cx: &mut TestAppContext) {
    let (view, mut test_cx) = setup_compatible_selection(cx);
    let cx = &mut test_cx;
    let (_, _, selected, range) = select_compatible_partial(&view, cx);
    let state = view.read_with(cx, |view, _| view.text_view.clone());
    let before = state.read_with(cx, |state, _| state.bounds());
    let old_backgrounds = painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx);

    // No style/font/parser/source update accompanies this narrower layout.
    view.update(cx, |view, cx| {
        view.width = px(100.);
        cx.notify();
    });
    for _ in 0..3 {
        view.update(cx, |_, cx| cx.notify());
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(window_selected_text(cx), selected);
        assert_eq!(
            state.read_with(cx, |state, _| state.selected_source_range()),
            Some(range.clone())
        );
        assert_eq!(copy_selection(cx), selected.trim());
    }
    let after = state.read_with(cx, |state, _| state.bounds());
    assert!(after.size.width < before.size.width);
    assert!(after.size.height > before.size.height);
    let backgrounds = painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx);
    assert!(
        backgrounds.len() > 1,
        "width alone must actually wrap the code"
    );
    assert_eq!(
        backgrounds[0].size.height, old_backgrounds[0].size.height,
        "the painted font size must remain unchanged"
    );

    // A fresh drag in the wrapped layout replaces the held logical range.
    let first_row = backgrounds[0];
    drag(
        cx,
        point(first_row.left() + px(1.), first_row.center().y),
        point(first_row.left() + px(40.), first_row.center().y),
    );
    let new_selection = window_selected_text(cx);
    assert!(!new_selection.trim().is_empty());
    assert!(COMPATIBLE_SELECTION_CODE.contains(new_selection.trim()));
    assert_ne!(new_selection, selected);
    assert_ne!(
        state.read_with(cx, |state, _| state.selected_source_range()),
        Some(range)
    );
    assert_eq!(copy_selection(cx), new_selection.trim());
}

#[gpui_kit::test]
fn font_and_width_reflow_then_outer_origin_shift_keeps_logical_partial_selection(
    cx: &mut TestAppContext,
) {
    let (view, mut test_cx) = setup_compatible_selection(cx);
    let cx = &mut test_cx;
    let (start, end, selected, range) = select_compatible_partial(&view, cx);
    let state = view.read_with(cx, |view, _| view.text_view.clone());
    let before = state.read_with(cx, |state, _| state.bounds());
    let old_backgrounds = painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx);

    view.update(cx, |view, cx| {
        view.width = px(220.);
        view.heading_font_size = px(32.);
        cx.notify();
    });
    for _ in 0..3 {
        view.update(cx, |_, cx| cx.notify());
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(window_selected_text(cx), selected);
        assert_eq!(
            state.read_with(cx, |state, _| state.selected_source_range()),
            Some(range.clone())
        );
        assert_eq!(copy_selection(cx), selected.trim());
    }
    let after = state.read_with(cx, |state, _| state.bounds());
    assert!(after.size.width < before.size.width);
    assert!(after.size.height > before.size.height);
    let backgrounds = painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx);
    assert!(backgrounds.len() > 1, "the code must actually wrap");
    assert!(
        backgrounds[0].size.height > old_backgrounds[0].size.height * 1.5,
        "the new font must reach the painted fragments"
    );

    // Move the mounted consumer from outside TextView only after the font
    // reflow has settled. Geometry-only snapshot publication must not turn
    // its held logical range back into the pre-reflow pointer rectangle.
    let origin_shift = px(48.);
    view.update(cx, |view, cx| {
        view.top_padding = origin_shift;
        cx.notify();
    });
    for _ in 0..3 {
        view.update(cx, |_, cx| cx.notify());
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(window_selected_text(cx), selected);
        assert_eq!(
            state.read_with(cx, |state, _| state.selected_source_range()),
            Some(range.clone())
        );
        assert_eq!(copy_selection(cx), selected.trim());
    }
    let moved = state.read_with(cx, |state, _| state.bounds());
    assert_eq!(moved.origin, after.origin + point(px(0.), origin_shift));
    assert_eq!(moved.size, after.size, "only the outer origin must move");
    let moved_backgrounds = painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx);
    assert_eq!(moved_backgrounds.len(), backgrounds.len());
    for (before, moved) in backgrounds.iter().zip(&moved_backgrounds) {
        assert_eq!(
            moved.origin,
            before.origin + point(px(0.), origin_shift),
            "the painted fragments must follow the outer layout"
        );
        assert_eq!(moved.size, before.size);
    }

    // Translate the original pointer rectangle into the moved consumer.
    // As a *new* real gesture in the larger font it selects different bytes.
    let translation = point(px(0.), origin_shift);
    drag(cx, start + translation, end + translation);
    let reprojected = window_selected_text(cx);
    assert!(!reprojected.trim().is_empty());
    assert_ne!(
        reprojected, selected,
        "the fixture must distinguish old geometry"
    );
    assert_ne!(
        state.read_with(cx, |state, _| state.selected_source_range()),
        Some(range)
    );
    assert_eq!(copy_selection(cx), reprojected.trim());
}

#[gpui_kit::test]
fn inherited_font_and_zoom_changes_keep_completed_selection(cx: &mut TestAppContext) {
    let (view, mut test_cx) = setup_compatible_selection(cx);
    let cx = &mut test_cx;
    let state = view.read_with(cx, |view, _| view.text_view.clone());
    state.update(cx, |state, cx| {
        state.set_text(&format!("`{COMPATIBLE_SELECTION_CODE}`"), cx)
    });
    view.update(cx, |view, cx| {
        view.font_size = Some(px(16.));
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let before = painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx);
    assert_eq!(before.len(), 1);
    drag(
        cx,
        point(before[0].left() + px(20.), before[0].center().y),
        point(before[0].left() + px(130.), before[0].center().y),
    );
    let selected = window_selected_text(cx);
    assert!(!selected.trim().is_empty());
    let range = state
        .read_with(cx, |state, _| state.selected_source_range())
        .unwrap();
    view.update(cx, |view, cx| {
        view.font_size = Some(px(32.));
        view.width = px(220.);
        cx.notify();
    });
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(window_selected_text(cx), selected);
        assert_eq!(copy_selection(cx), selected.trim());
        assert_eq!(
            state.read_with(cx, |state, _| state.selected_source_range()),
            Some(range.clone())
        );
    }
    let after = painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx);
    assert!(after.len() > 1);
    assert!(after[0].size.height > before[0].size.height);
    cx.update(|window, cx| {
        component::Theme::update(cx, |theme| theme.font_size = px(24.));
        window.set_rem_size(px(24.));
        cx.notify(view.entity_id());
    });
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(window_selected_text(cx), selected);
        assert_eq!(copy_selection(cx), selected.trim());
    }
}

#[gpui_kit::test]
fn completed_cross_block_selection_survives_reflow_and_clear(cx: &mut TestAppContext) {
    let (view, mut test_cx) = setup_compatible_selection(cx);
    let cx = &mut test_cx;
    let state = view.read_with(cx, |view, _| view.text_view.clone());
    state.update(cx, |state, cx| {
        state.set_text(
            &format!("# `{COMPATIBLE_SELECTION_CODE}`\n\n# `{COMPATIBLE_SELECTION_CODE}`"),
            cx,
        )
    });
    cx.run_until_parked();
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    let rows = painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx);
    assert_eq!(rows.len(), 2);
    drag(
        cx,
        point(rows[0].left() + px(20.), rows[0].center().y),
        point(rows[1].left() + px(130.), rows[1].center().y),
    );
    let selected = window_selected_text(cx);
    assert!(selected.contains('\n'));
    let copied = copy_selection(cx);
    view.update(cx, |view, cx| {
        view.width = px(180.);
        view.heading_font_size = px(24.);
        cx.notify();
    });
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(window_selected_text(cx), selected);
        assert_eq!(copy_selection(cx), copied);
    }
    assert!(painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx).len() > 2);
    cx.update(|window, cx| TextSelection::clear(window, cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(window_selected_text(cx), "");
    assert_eq!(copy_selection(cx), COPY_SENTINEL);
}

#[gpui_kit::test]
fn completed_cross_renderer_selection_survives_rich_text_reflow(cx: &mut TestAppContext) {
    let (view, mut test_cx) = setup_compatible_selection(cx);
    let cx = &mut test_cx;
    view.update(cx, |view, cx| {
        view.show_plain_text = true;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let row = painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx)[0];
    drag(
        cx,
        point(px(1.), px(15.)),
        point(row.left() + px(130.), row.center().y),
    );
    let selected = window_selected_text(cx);
    assert!(selected.contains("Plain adapter"));
    assert!(selected.contains("alpha"));
    let copied = copy_selection(cx);
    view.update(cx, |view, cx| {
        view.width = px(100.);
        view.top_padding = px(48.);
        view.heading_font_size = px(24.);
        cx.notify();
    });
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(window_selected_text(cx), selected);
        assert_eq!(copy_selection(cx), copied);
    }
    assert!(painted_background_bounds(COMPATIBLE_SELECTION_COLOR, cx).len() > 1);
}

#[gpui_kit::test]
fn highlighter_change_preserves_selection_but_parser_change_clears_it(cx: &mut TestAppContext) {
    const HIGHLIGHT: u32 = 0x12abcd;
    let (view, mut test_cx) = setup_compatible_selection(cx);
    let cx = &mut test_cx;
    let state = view.read_with(cx, |view, _| view.text_view.clone());
    state.update(cx, |state, cx| {
        state.set_text(
            &format!("# `{COMPATIBLE_SELECTION_CODE}`\n\n```rust\nfn main() {{}}\n```"),
            cx,
        )
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let (_, _, selected, range) = select_compatible_partial(&view, cx);
    view.update(cx, |view, cx| {
        view.highlighter_color = Some(HIGHLIGHT);
        cx.notify();
    });
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(window_selected_text(cx), selected);
        assert_eq!(copy_selection(cx), selected.trim());
        assert_eq!(
            state.read_with(cx, |state, _| state.selected_source_range()),
            Some(range.clone())
        );
    }
    assert!(!painted_background_bounds(HIGHLIGHT, cx).is_empty());
    view.update(cx, |view, cx| {
        view.extensions = component::text::MarkdownExtensions::default().parser_revision(1);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(window_selected_text(cx), "");
    assert_eq!(copy_selection(cx), COPY_SENTINEL);
    assert!(
        state
            .read_with(cx, |state, _| state.selected_source_range())
            .is_none()
    );
}

/// Text selected outside a focused input, as in a chat where the composer
/// keeps the focus while the user selects a message.
struct TextBesideInput {
    input: Entity<component::input::InputState>,
}

impl Render for TextBesideInput {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .h(px(40.))
                    .child(SelectableText::new("message", "Selected beside the box")),
            )
            .child(
                component::input::Input::new(&self.input)
                    .id("composer")
                    .w(px(240.)),
            )
    }
}

#[gpui_kit::test]
fn copy_in_an_input_with_nothing_selected_copies_the_window_selection(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (window, view) = common::open_window(cx, None, |window, cx| {
        cx.new(|cx| TextBesideInput {
            input: cx.new(|cx| component::input::InputState::new(window, cx)),
        })
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let input = view.read_with(&cx, |view, _| view.input.clone());
    cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
    cx.update(|window, cx| window.draw(cx).clear(cx));

    drag(&mut cx, point(px(1.), px(10.)), point(px(400.), px(10.)));
    assert_eq!(
        window_selected_text(&mut cx).trim(),
        "Selected beside the box"
    );
    assert!(
        cx.update(|window, cx| input.read(cx).focus_handle(cx).is_focused(window)),
        "selecting text must leave the focus in the input"
    );
    assert_eq!(copy_selection(&mut cx), "Selected beside the box");
}

fn window_selected_text(cx: &mut VisualTestContext) -> String {
    cx.update(|window, cx| TextSelection::selected_text(window, cx))
}

fn drag(cx: &mut VisualTestContext, from: gpui_kit::Point<Pixels>, to: gpui_kit::Point<Pixels>) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Rows of selectable texts side by side, each in a box of its own, from
/// `LEFT` across.
struct TextRows {
    rows: Vec<Vec<Entity<TextViewState>>>,
    /// Space between two boxes on a row, and between two rows.
    gap: Pixels,
    reversed: bool,
}

impl TextRows {
    const LEFT: f32 = 40.;
    const BOX_WIDTH: f32 = 100.;
    const ROW_HEIGHT: f32 = 30.;

    fn new(rows: &[&[&str]], cx: &mut Context<Self>) -> Self {
        Self {
            rows: rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|text| cx.new(|cx| TextViewState::markdown(text, cx)))
                        .collect()
                })
                .collect(),
            gap: px(0.),
            reversed: false,
        }
    }
}

impl Render for TextRows {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .pl(px(Self::LEFT))
            .flex()
            .flex_col()
            .gap(self.gap)
            .children(self.rows.iter().map(|row| {
                div()
                    .flex()
                    .when(self.reversed, |this| this.flex_row_reverse())
                    .w(px(Self::BOX_WIDTH) * row.len() - self.gap)
                    .min_h(px(Self::ROW_HEIGHT))
                    .gap(self.gap)
                    .children(row.iter().map(|text| {
                        div()
                            .w(px(Self::BOX_WIDTH) - self.gap)
                            .child(TextView::new(text).selectable(true))
                    }))
            }))
    }
}

fn setup_text_rows(
    rows: &[&[&str]],
    configure: impl FnOnce(&mut TextRows),
    cx: &mut TestAppContext,
) -> VisualTestContext {
    cx.update(gpui_kit::init);
    let (window, _) = common::open_window(cx, None, |_, cx| {
        cx.new(|cx| {
            let mut view = TextRows::new(rows, cx);
            configure(&mut view);
            view
        })
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx
}

/// The text selected, its words joined by single spaces.
fn selected_words(cx: &mut VisualTestContext) -> String {
    window_selected_text(cx)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The words selected while a drag from `from` passes each of `to`.
fn selected_words_on_the_way(
    cx: &mut VisualTestContext,
    from: gpui_kit::Point<Pixels>,
    to: &[gpui_kit::Point<Pixels>],
) -> Vec<String> {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let selected = to
        .iter()
        .map(|&position| {
            cx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            selected_words(cx)
        })
        .collect();
    let last = to.last().copied().unwrap_or(from);
    cx.simulate_mouse_up(last, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    selected
}

/// A point `x` from the left of the boxes, `rows` rows down.
fn at(x: f32, rows: f32) -> gpui_kit::Point<Pixels> {
    point(px(TextRows::LEFT + x), px(TextRows::ROW_HEIGHT * rows))
}

#[gpui_kit::test]
fn a_drag_ending_beside_a_row_keeps_the_row_up_to_the_pointer(cx: &mut TestAppContext) {
    let mut cx = setup_text_rows(
        &[&["one", "two", "three"], &["four", "five", "six"]],
        |_| {},
        cx,
    );

    assert_eq!(
        selected_words_on_the_way(
            &mut cx,
            at(1., 0.5),
            &[at(245., 0.5), at(299., 0.5), at(320., 0.5), at(400., 0.5)]
        ),
        ["one two three"; 4],
        "dragging right past the last text of the row"
    );
    assert_eq!(
        selected_words_on_the_way(&mut cx, at(1., 0.5), &[at(320., 1.5)]),
        ["one two three four five six"],
        "dragging into the blank beside the second row"
    );
    assert_eq!(
        selected_words_on_the_way(&mut cx, at(1., 0.5), &[at(150., 4.), at(320., 4.)]),
        ["one two three four five", "one two three four five six"],
        "dragging below the rows ends at the text above the pointer"
    );
    assert_eq!(
        selected_words_on_the_way(&mut cx, at(1., 0.5), &[at(320., -1.)]),
        [""],
        "dragging above the rows ends at the first text"
    );
    assert_eq!(
        selected_words_on_the_way(&mut cx, at(201., 0.5), &[at(-20., 0.5)]),
        ["one two"],
        "dragging left from the last text past the first"
    );
}

#[gpui_kit::test]
fn a_drag_ending_between_texts_keeps_the_text_before_the_gap(cx: &mut TestAppContext) {
    let mut cx = setup_text_rows(
        &[&["one", "two", "three"], &["four", "five", "six"]],
        |view| view.gap = px(20.),
        cx,
    );

    assert_eq!(
        selected_words_on_the_way(&mut cx, at(1., 0.5), &[at(90., 0.5), at(98., 0.5)]),
        ["one", "one"],
        "dragging right into the gap after the first text"
    );
    assert_eq!(
        selected_words_on_the_way(&mut cx, at(201., 0.5), &[at(98., 0.5)]),
        ["two"],
        "dragging left into the gap before the second text"
    );
    assert_eq!(
        selected_words_on_the_way(&mut cx, at(1., 0.5), &[at(190., 1.15), at(400., 1.15)]),
        ["one two", "one two three"],
        "dragging into the blank between the rows"
    );
}

#[gpui_kit::test]
fn a_drag_ending_beside_a_reversed_row_ends_at_the_nearest_text(cx: &mut TestAppContext) {
    // From the left: three, two, one.
    let mut cx = setup_text_rows(
        &[&["one", "two", "three"]],
        |view| {
            view.gap = px(20.);
            view.reversed = true;
        },
        cx,
    );
    let one = at(201., 0.5);

    assert_eq!(
        selected_words_on_the_way(&mut cx, one, &[at(400., 0.5)]),
        ["one"],
        "dragging right past the end of the row"
    );
    assert_eq!(
        selected_words_on_the_way(&mut cx, one, &[at(183., 0.5), at(95., 0.5), at(85., 0.5)]),
        ["", "two", "two"],
        "dragging left through the gaps"
    );
    assert_eq!(
        selected_words_on_the_way(&mut cx, one, &[at(-20., 0.5)]),
        ["two three"],
        "dragging left past the start of the row"
    );
}

#[gpui_kit::test]
fn a_drag_beside_blocks_of_lines_ends_on_the_line_beside_it(cx: &mut TestAppContext) {
    let mut cx = setup_text_rows(
        &[&["a1\n\na2\n\na3\n\na4\n\na5", "b1\n\nb2\n\nb3\n\nb4\n\nb5"]],
        |view| view.gap = px(20.),
        cx,
    );
    let a1 = at(1., 0.05);

    assert_eq!(
        selected_words_on_the_way(&mut cx, a1, &[at(82., 2.3), at(98., 2.3)]),
        ["a1 a2", "a1 a2"],
        "in the gap, nearer either block, the left block's lines up to the pointer"
    );
    assert_eq!(
        selected_words_on_the_way(&mut cx, a1, &[at(300., 2.3)]),
        ["a1 a2 b1 b2"],
        "right of the right block, as on the end of its line there"
    );
    assert_eq!(
        selected_words_on_the_way(&mut cx, a1, &[at(300., 9.)]),
        ["a1 a2 a3 a4 a5 b1 b2 b3 b4 b5"],
        "below both blocks, to the right"
    );
}

#[gpui_kit::test]
fn a_press_beside_a_row_anchors_at_the_text_before_it(cx: &mut TestAppContext) {
    let mut cx = setup_text_rows(&[&["one", "two", "three"]], |_| {}, cx);
    assert_eq!(
        selected_words_on_the_way(&mut cx, at(360., 0.5), &[at(1., 0.5)]),
        ["one two three"],
        "pressing in the blank right of the row and dragging back"
    );

    cx.simulate_mouse_down(at(1., 0.5), MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(at(1., 0.5), MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_mouse_down(at(360., 0.5), MouseButton::Left, Modifiers::shift());
    cx.simulate_mouse_up(at(360., 0.5), MouseButton::Left, Modifiers::shift());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        selected_words(&mut cx),
        "one two three",
        "a shift-click right of the row"
    );
}

#[gpui_kit::test]
fn a_word_drag_beside_a_row_extends_to_the_text_before_it(cx: &mut TestAppContext) {
    let mut cx = setup_text_rows(&[&["one", "two", "three"]], |_| {}, cx);
    cx.simulate_mouse_down(at(5., 0.5), MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(at(5., 0.5), MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_event(gpui_kit::MouseDownEvent {
        position: at(5., 0.5),
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(selected_words(&mut cx), "one");
    cx.simulate_mouse_move(at(360., 0.5), Some(MouseButton::Left), Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(selected_words(&mut cx), "one two three");
    cx.simulate_mouse_up(at(360., 0.5), MouseButton::Left, Modifiers::default());
}

#[gpui_kit::test]
fn a_drag_beside_a_single_text_selects_it(cx: &mut TestAppContext) {
    let mut cx = setup_text_rows(&[&["only"]], |_| {}, cx);
    assert_eq!(
        selected_words_on_the_way(&mut cx, at(1., 0.5), &[at(300., 0.5), at(300., 3.)]),
        ["only", "only"]
    );
}

/// Texts some of which an element clips.
enum Clipped {
    /// Lines 300 wide in a scroll area `height` high, then, `gap` below it,
    /// a row of texts.
    ScrollArea { height: f32, gap: f32 },
    /// The same scroll area with nothing below it.
    ScrollAreaAlone,
    /// A row of texts in a box 150 wide that clips them.
    Row,
    /// A pane 150 wide clipping a line 300 wide, beside a pane whose text
    /// starts 2 px lower.
    Panes,
}

struct ClippedTexts {
    clipped: Clipped,
    lines: Vec<Entity<TextViewState>>,
    row: Vec<Entity<TextViewState>>,
}

impl Render for ClippedTexts {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = |text: &Entity<TextViewState>, width: f32| {
            div()
                .flex_shrink_0()
                .w(px(width))
                .h(px(TextRows::ROW_HEIGHT))
                .child(TextView::new(text).selectable(true))
        };
        let scroll_area = |height: f32| {
            div()
                .id("scroll-area")
                .w(px(300.))
                .h(px(height))
                .overflow_y_scroll()
                .children(self.lines.iter().map(|line| text(line, 300.)))
        };
        let view = div()
            .size_full()
            .pl(px(TextRows::LEFT))
            .flex()
            .items_start();
        match self.clipped {
            Clipped::ScrollArea { height, gap } => {
                view.flex_col().child(scroll_area(height)).child(
                    div()
                        .pt(px(gap))
                        .flex()
                        .children(self.row.iter().map(|word| text(word, 100.))),
                )
            }
            Clipped::ScrollAreaAlone => view.flex_col().child(scroll_area(60.)),
            Clipped::Row => view.child(
                div()
                    .w(px(150.))
                    .h(px(TextRows::ROW_HEIGHT))
                    .overflow_hidden()
                    .flex()
                    .children(self.lines.iter().map(|line| text(line, 100.))),
            ),
            Clipped::Panes => view
                .child(
                    div()
                        .w(px(150.))
                        .h(px(TextRows::ROW_HEIGHT))
                        .overflow_hidden()
                        .child(text(&self.lines[0], 300.)),
                )
                .child(div().pt(px(2.)).child(text(&self.row[0], 60.))),
        }
    }
}

fn setup_clipped(clipped: Clipped, cx: &mut TestAppContext) -> VisualTestContext {
    cx.update(gpui_kit::init);
    let (window, _) = common::open_window(cx, None, |_, cx| {
        cx.new(|cx| {
            let mut texts = |texts: &[&str]| {
                texts
                    .iter()
                    .map(|text| cx.new(|cx| TextViewState::markdown(text, cx)))
                    .collect()
            };
            ClippedTexts {
                clipped,
                lines: texts(&["l0", "l1", "l2", "l3", "l4", "l5"]),
                row: texts(&["foo", "bar"]),
            }
        })
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx
}

/// A point `x` from the left of the texts and `y` down.
fn at_y(x: f32, y: f32) -> gpui_kit::Point<Pixels> {
    point(px(TextRows::LEFT + x), px(y))
}

#[gpui_kit::test]
fn a_drag_beside_a_row_under_a_scroll_area_leaves_its_hidden_lines_out(cx: &mut TestAppContext) {
    // The row's tops level with a hidden line, a pixel lower, and the row
    // right under a line cut in half.
    for (height, gap, y) in [(60., 0., 76.), (60., 1., 76.), (40., 0., 55.)] {
        let mut cx = setup_clipped(Clipped::ScrollArea { height, gap }, cx);
        assert_eq!(
            selected_words_on_the_way(
                &mut cx,
                at_y(1., y),
                &[at_y(220., y), at_y(320., y), at_y(500., y)]
            ),
            ["foo bar"; 3],
            "a scroll area {height} high, the row {gap} below it"
        );
    }
}

#[gpui_kit::test]
fn a_drag_beside_a_clipped_row_ends_at_the_text_that_shows(cx: &mut TestAppContext) {
    let mut row = setup_clipped(Clipped::Row, cx);
    assert_eq!(
        selected_words_on_the_way(&mut row, at_y(1., 15.), &[at_y(170., 15.), at_y(400., 15.)]),
        ["l0 l1"; 2],
        "past the clip, the text cut by it, not the one it hides"
    );

    let mut panes = setup_clipped(Clipped::Panes, cx);
    assert_eq!(
        selected_words_on_the_way(
            &mut panes,
            at_y(1., 15.),
            &[at_y(230., 15.), at_y(400., 15.)]
        ),
        ["l0 foo"; 2],
        "right of a pane beside a clipped line"
    );
}

#[gpui_kit::test]
fn a_drag_out_below_a_scroll_area_keeps_scrolling_its_lines_in(cx: &mut TestAppContext) {
    let mut cx = setup_clipped(Clipped::ScrollAreaAlone, cx);
    let mut selected = Vec::new();
    cx.simulate_mouse_down(at_y(1., 15.), MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    for position in [at_y(400., 45.), at_y(400., 70.), at_y(150., 120.)] {
        cx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        selected.push(selected_words(&mut cx));
        for _ in 0..3 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(50));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            selected.push(selected_words(&mut cx));
        }
    }
    cx.simulate_mouse_up(at_y(150., 120.), MouseButton::Left, Modifiers::default());
    let all = "l0 l1 l2 l3 l4 l5";
    assert_eq!(
        selected,
        [
            "l0 l1",
            "l0 l1 l2",
            "l0 l1 l2 l3",
            "l0 l1 l2 l3 l4",
            all,
            all,
            all,
            all,
            all,
            all,
            all,
            all,
        ],
        "the lines it scrolls in join the selection, as before"
    );
}
