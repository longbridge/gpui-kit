use super::*;
use crate::input::{TextareaMode, TextareaState};
use gpui::{
    AppContext as _, Context, DevicePixels, Font, FontId, FontMetrics, FontRun, GlyphId,
    LineLayout as ShapedLayout, NoopTextSystem, PlatformTextSystem, Render, RenderGlyphParams,
    ShapedGlyph, ShapedRun, TestAppContext, TextRenderingMode, div,
};
use std::{borrow::Cow, sync::Arc};

const EXAMPLE: &str = "اللقاء عند مدخل Studio Eight غدا.";
/// The width of every character at the font size of these tests.
const CHAR: Pixels = px(6.);

/// The no-op text system, with its glyphs put in the order they are read on screen.
/// Like a native one, it takes the direction of a line from its first strong character. Like
/// CoreText, it hangs the last spaces of a right-to-left line over the line's left edge.
struct BidiTextSystem;

impl PlatformTextSystem for BidiTextSystem {
    fn add_fonts(&self, _: Vec<Cow<'static, [u8]>>) -> gpui::Result<()> {
        Ok(())
    }

    fn all_font_names(&self) -> Vec<String> {
        Vec::new()
    }

    fn font_id(&self, font: &Font) -> gpui::Result<FontId> {
        NoopTextSystem.font_id(font)
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        NoopTextSystem.font_metrics(font_id)
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> gpui::Result<Bounds<f32>> {
        NoopTextSystem.typographic_bounds(font_id, glyph_id)
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> gpui::Result<Size<f32>> {
        NoopTextSystem.advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: FontId, c: char) -> Option<GlyphId> {
        NoopTextSystem.glyph_for_char(font_id, c)
    }

    fn glyph_raster_bounds(
        &self,
        params: &RenderGlyphParams,
    ) -> gpui::Result<Bounds<DevicePixels>> {
        NoopTextSystem.glyph_raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        bounds: Bounds<DevicePixels>,
    ) -> gpui::Result<(Size<DevicePixels>, Vec<u8>)> {
        NoopTextSystem.rasterize_glyph(params, bounds)
    }

    fn layout_line(&self, text: &str, font_size: Pixels, _: &[FontRun]) -> ShapedLayout {
        let bidi = unicode_bidi::BidiInfo::new(text, None);
        let mut glyphs = Vec::new();
        let mut x = px(0.);
        if let Some(paragraph) = bidi.paragraphs.first() {
            if paragraph.level.is_rtl() {
                x -= font_size * 0.6 * (text.len() - text.trim_end().len()) as f32;
            }
            let left = x;
            let (levels, runs) = bidi.visual_runs(paragraph, paragraph.range.clone());
            for run in runs {
                let mut chars: Vec<_> = text[run.clone()].char_indices().collect();
                if levels[run.start].is_rtl() {
                    chars.reverse();
                }
                for (ix, c) in chars {
                    glyphs.push(ShapedGlyph {
                        id: GlyphId(1),
                        position: point(x, px(0.)),
                        index: run.start + ix,
                        is_emoji: false,
                    });
                    if !matches!(c, '\u{200E}' | '\u{200F}') {
                        x += font_size * 0.6;
                    }
                }
            }
            x -= left;
        }
        ShapedLayout {
            width: x,
            runs: vec![ShapedRun {
                font_id: FontId(1),
                glyphs: glyphs.into_iter().collect(),
            }],
            ..NoopTextSystem.layout_line(text, font_size, &[])
        }
    }

    fn recommended_rendering_mode(&self, _: FontId, _: Pixels) -> TextRenderingMode {
        TextRenderingMode::Grayscale
    }
}

struct Field(Entity<TextareaState>);

impl Render for Field {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().text_size(px(10.)).child(self.0.clone())
    }
}

/// Lays `text` out in a text area `columns` characters wide, with the caret at its end.
fn with_textarea(
    text: &'static str,
    columns: usize,
    soft_wrap: bool,
    check: impl FnOnce(&InputBaseState<TextareaMode>),
) {
    with_changed_textarea(text, columns, soft_wrap, |_, _, _| {}, check);
}

/// [`with_textarea`], drawn once more after `change`.
fn with_changed_textarea(
    text: &'static str,
    columns: usize,
    soft_wrap: bool,
    change: impl FnOnce(&mut TextareaState, &mut Window, &mut Context<TextareaState>),
    check: impl FnOnce(&InputBaseState<TextareaMode>),
) {
    let mut cx = TestAppContext::build_with_text_system(
        gpui::TestDispatcher::new(0),
        None,
        Arc::new(BidiTextSystem),
    );
    cx.update(crate::init);
    let (view, cx) = cx.add_window_view(move |window, cx| {
        Field(cx.new(|cx| {
            TextareaState::new(window, cx)
                .soft_wrap(soft_wrap)
                .default_value(text)
        }))
    });
    // Half a character more than the columns, with the margin kept beside the text.
    let width = CHAR * (columns as f32 + 0.5) + RIGHT_MARGIN;
    cx.simulate_resize(size(width, px(400.)));
    let field = view.read_with(cx, |view, _| view.0.clone());
    cx.update(|window, cx| {
        field.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_selected_range(text.len()..text.len(), cx);
        });
        window.draw(cx).clear(cx);
        field.update(cx, |state, cx| {
            change(state, window, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        check(field.read(cx));
    });
}

/// The rows of a buffer line, each as its text and as it is drawn from left to right.
fn rows(state: &InputBaseState<TextareaMode>, line: usize) -> Vec<(String, String)> {
    let layout = state.last_layout.as_ref().unwrap();
    let rows = &layout.line(line).unwrap().wrapped_lines;
    rows.iter()
        .map(|row| {
            let mut glyphs = row.glyphs();
            glyphs.sort_by_key(|(_, x)| *x);
            // The marks leave neither a glyph nor room behind.
            assert_eq!(glyphs.len(), row.text.chars().count(), "{}", row.text);
            assert_eq!(row.len, row.text.len());
            assert_eq!(row.width, CHAR * glyphs.len() as f32);
            let drawn: String = glyphs
                .iter()
                .map(|(ix, _)| row.text[*ix..].chars().next().unwrap())
                .collect();
            let hanging = drawn.len() - drawn.trim_start().len();
            for (ix, (_, x)) in glyphs.iter().enumerate() {
                assert_eq!(*x, CHAR * (ix as f32 - hanging as f32), "{}", row.text);
            }
            (row.text.to_string(), drawn)
        })
        .collect()
}

/// `text` as a line of its own is drawn from left to right.
fn drawn_alone(text: &str) -> String {
    let layout = BidiTextSystem.layout_line(text, px(10.), &[]);
    let glyphs = layout.runs.iter().flat_map(|run| run.glyphs.iter());
    glyphs
        .map(|glyph| text[glyph.index..].chars().next().unwrap())
        .collect()
}

#[test]
fn a_wrapped_row_keeps_the_direction_of_its_paragraph() {
    with_textarea(EXAMPLE, 24, true, |state| {
        let rows = rows(state, 0);
        assert_eq!(rows[1].0, "Eight غدا.");
        assert_eq!(rows[1].1, ".ادغ Eight");
        // The first row starts with Arabic, so it is drawn as it is alone.
        assert_eq!(rows[0].0, "اللقاء عند مدخل Studio ");
        assert_eq!(rows[0].1, drawn_alone(&rows[0].0));

        let layout = state.last_layout.as_ref().unwrap();
        let line = layout.line(0).unwrap();
        let bounds = state.last_bounds.unwrap();
        let row_left = bounds.left() + layout.text_origin_x + line.row_x(1, layout.content_width);
        let row_right = row_left + line.wrapped_lines[1].width;
        let row_start = rows[0].0.len();
        let caret = layout.cursor_bounds.unwrap();
        assert_eq!(caret.left(), row_left, "the caret is at the left end");
        assert!(caret.top() >= bounds.top() + layout.line_height);

        // A click on either end of a character puts the caret on that side of it.
        let click = |x: Pixels| {
            let y = bounds.top() + layout.line_height * 1.5;
            state.index_for_mouse_position(point(x, y)).0
        };
        let offset = |c: char| row_start + rows[1].0.find(c).unwrap();
        assert_eq!(click(row_left + px(1.)), EXAMPLE.len());
        assert_eq!(click(row_left + CHAR - px(1.)), offset('.'));
        assert_eq!(click(row_left + CHAR * 3.5 + px(1.)), offset('غ'));
        assert_eq!(click(row_right - CHAR + px(1.)), offset('t'));
        assert_eq!(click(row_right - px(1.)), row_start + "Eight".len());

        // The selection of a word covers the letters drawn for it.
        let select = |word: &str| {
            let start = row_start + rows[1].0.find(word).unwrap();
            let bounds = state.range_to_bounds(&(start..start + word.len())).unwrap();
            let (from, to) = (bounds.left() - row_left, bounds.right() - row_left);
            (from.min(to), from.max(to))
        };
        assert_eq!(select("غدا"), (CHAR, CHAR * 4.));
        assert_eq!(select("Eigh"), (CHAR * 5., CHAR * 9.));
    });
}

#[test]
fn a_row_between_others_keeps_its_place_and_width() {
    with_textarea(
        "اللقاء عند مدخل Studio Eight غدا صباحا.",
        11,
        true,
        |state| {
            let rows = rows(state, 0);
            assert_eq!(rows[3], ("Eight غدا ".into(), " ادغ Eight".into()));
        },
    );
}

#[test]
fn an_arabic_word_starting_a_row_leaves_an_english_paragraph_in_order() {
    let text = "Please say the word مرحبا now.";
    with_textarea(text, 21, true, |state| {
        let rows = rows(state, 0);
        assert_eq!(rows[0].0, "Please say the word ");
        assert_eq!(rows[0].1, rows[0].0);
        assert_eq!(rows[1].0, "مرحبا now.");
        assert_eq!(rows[1].1, "ابحرم now.");
        let layout = state.last_layout.as_ref().unwrap();
        let left = state.last_bounds.unwrap().left() + layout.text_origin_x;
        assert_eq!(layout.cursor_bounds.unwrap().left(), left + CHAR * 10.);
    });
}

#[test]
fn rows_in_the_direction_of_their_paragraph_are_drawn_as_before() {
    for (text, lines) in [
        ("الاجتماع غدا صباحا في مكتب المدينة الجديد.", 1),
        ("The meeting is at the entrance tomorrow.", 1),
        ("Say مرحبا to all of them today.", 1),
        // Without a letter there is no direction to keep.
        ("12345 67890, 12345 67890 (12345)!", 1),
        ("مرحبا\n\nabc", 3),
    ] {
        with_textarea(text, 14, true, |state| {
            for line in 0..lines {
                for (row, drawn) in rows(state, line) {
                    assert_eq!(drawn, drawn_alone(&row), "{text}");
                }
            }
        });
    }
}

#[test]
fn each_hard_line_and_a_row_without_letters_follow_their_own_paragraph() {
    // The second row of the first line has no letters: its full stop is still at the left end.
    with_textarea(
        "مرحبا بكم 12345.\n\nhello there مرحبا!",
        12,
        true,
        |state| {
            assert_eq!(rows(state, 0)[1], ("12345.".into(), ".12345".into()));
            assert_eq!(rows(state, 1), [(String::new(), String::new())]);
            let last = rows(state, 2);
            assert_eq!(last[1], ("مرحبا!".into(), "ابحرم!".into()));
        },
    );
}

#[test]
fn a_row_with_a_tab_is_not_turned_and_its_caret_agrees() {
    let text = "اللقاء عند مدخل Studio Eight\tabc";
    with_textarea(text, 20, true, |state| {
        let layout = state.last_layout.as_ref().unwrap();
        let line = layout.line(0).unwrap();
        let row = &line.wrapped_lines[1];
        assert_eq!(row.text, "Studio Eight\tabc");
        assert!(row.glyphs().is_sorted_by_key(|(ix, x)| (*ix, *x)));
        assert_eq!(row.x_for_index(0), px(0.));
        assert_eq!(row.x_for_index(row.len), row.width);
    });
}

#[test]
fn a_line_that_does_not_wrap_is_shaped_as_before() {
    with_textarea(EXAMPLE, 24, false, |state| {
        let rows = rows(state, 0);
        assert_eq!(rows, [(EXAMPLE.to_string(), drawn_alone(EXAMPLE))]);
        let layout = state.last_layout.as_ref().unwrap();
        assert_eq!(
            layout.line(0).unwrap().wrapped_lines[0].x_for_index(EXAMPLE.len()),
            px(0.)
        );
    });
}

#[test]
fn an_edit_that_changes_the_direction_of_a_paragraph_turns_its_rows() {
    let english = "Please ask at Studio Eight غدا.";
    let replace_first = |len: usize, text: &'static str| {
        move |state: &mut TextareaState, window: &mut Window, cx: &mut Context<TextareaState>| {
            state.set_selected_range(0..len, cx);
            state.replace(text, window, cx);
        }
    };
    with_textarea(english, 21, true, |state| {
        let expected = ("Eight غدا.".into(), "Eight ادغ.".into());
        assert_eq!(rows(state, 0)[1], expected);
    });
    // Its first letter becomes an Arabic one: the row below, not edited itself, is turned.
    with_changed_textarea(english, 21, true, replace_first(1, "و"), |state| {
        let last = rows(state, 0).pop().unwrap();
        assert_eq!(last, ("Eight غدا.".into(), ".ادغ Eight".into()));
    });
    // The Arabic paragraph starts with an English word now: the row is turned back.
    with_changed_textarea(EXAMPLE, 24, true, replace_first("ا".len(), "A"), |state| {
        let last = rows(state, 0).pop().unwrap();
        assert_eq!(last, ("Eight غدا.".into(), "Eight ادغ.".into()));
    });
    // The line is joined to an Arabic one, and takes its direction.
    let two_lines = "مرحبا\nPlease ask at Studio Eight غدا.";
    with_changed_textarea(
        two_lines,
        21,
        true,
        |state, window, cx| {
            let end = "مرحبا".len();
            state.set_selected_range(end..end + 1, cx);
            state.replace(" ", window, cx);
        },
        |state| {
            let last = rows(state, 0).pop().unwrap();
            assert_eq!(
                last,
                ("Studio Eight غدا.".into(), ".ادغ Studio Eight".into())
            );
        },
    );
}

/// Puts another text of the same length under the wrapped rows, which no edit does. A draw that
/// read the direction from the text again would follow the new text, not the wrapped line.
#[test]
fn a_draw_takes_the_direction_from_the_wrapped_line() {
    fn swap_text(
        text: String,
    ) -> impl FnOnce(&mut TextareaState, &mut Window, &mut Context<TextareaState>) {
        move |state, _, _| {
            assert_eq!(state.text.len(), text.len());
            state.text = Rope::from(text);
        }
    }
    let (first, second) = EXAMPLE.split_at(EXAMPLE.find("Eight").unwrap());
    let latin = |text: &str| -> String {
        let latin = |c: char| if c.is_ascii() { c } else { 'é' };
        text.chars().map(latin).collect()
    };

    // The paragraph is English now, but its second row is still turned.
    let swap = swap_text(latin(first) + second);
    with_changed_textarea(EXAMPLE, 24, true, swap, |state| {
        assert_eq!(rows(state, 0)[1], (second.into(), ".ادغ Eight".into()));
    });

    // The second row starts with Arabic when it is wrapped, so it is not turned.
    let arabic = "اللقاء عند مدخل Studio غدا Eight.";
    let swap = swap_text(format!("{first}éé غدا ."));
    with_changed_textarea(arabic, 24, true, swap, |state| {
        let row = &rows(state, 0)[1];
        assert_eq!(row.1, drawn_alone(&row.0));
    });
}

#[test]
fn a_turned_row_is_kept_until_it_changes() {
    let kept = std::cell::RefCell::new(Vec::new());
    let remember = |state: &TextareaState| *kept.borrow_mut() = state.turned_rows.borrow().kept();

    with_changed_textarea(
        EXAMPLE,
        24,
        true,
        |state, _, _| remember(state),
        |state| {
            assert_eq!(kept.borrow().len(), 1);
            assert_eq!(kept.borrow()[0].0, "Eight غدا.");
            assert_eq!(state.turned_rows.borrow().kept(), *kept.borrow());
        },
    );
    with_changed_textarea(
        EXAMPLE,
        24,
        true,
        |state, window, cx| state.set_value("مرحبا", window, cx),
        |state| assert!(state.turned_rows.borrow().kept().is_empty()),
    );
    with_changed_textarea(
        EXAMPLE,
        24,
        true,
        |state, window, cx| state.set_value(EXAMPLE.replace("Eight", "Seven"), window, cx),
        |state| {
            let kept = state.turned_rows.borrow().kept();
            assert_eq!(kept.len(), 1);
            assert_eq!(kept[0].0, "Seven غدا.");
            assert_eq!(rows(state, 0)[1].1, ".ادغ Seven");
        },
    );
}
