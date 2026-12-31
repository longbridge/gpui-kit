//! These tests need GPUI's real offscreen renderer: Metal on macOS or WGPU on
//! Linux. No fake renderer is substituted for missing GPU support.
fn main() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    rendering::run();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    println!("rendering: skipped; GPUI does not supply a headless renderer on this platform");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod rendering {
    use gpui_kit::{
        App, AppContext, AssetSource, Bounds, Context, Entity, Focusable as _, HeadlessAppContext,
        MouseButton, Pixels, Render, Result, Rgba, SharedString, StrikethroughStyle, TextAlign,
        TextStyle, UnderlineStyle, Window,
        assets::Assets,
        base::input::EditorLineNumberRenderer,
        canvas,
        component::{
            ActiveTheme, IconName, IndexPath, Theme, ThemeMode,
            button::{Button, ButtonVariants as _},
            checkbox::Checkbox,
            input::{Editor as CodeEditor, EditorState, GutterStyle, Input, InputState},
            list::{List, ListDelegate, ListItem, ListState},
            menu::{PopupMenu, PopupMenuItem},
            table::{Column, DataTable, TableDelegate, TableState},
            text::{TextView, TextViewState},
        },
        div, font, hsla, open_window as open_kit_window,
        platform::current_platform,
        prelude::*,
        px, size,
        test::{TestEventExt, TestQueryExt, TestWindowExt},
    };
    use std::{borrow::Cow, cell::Cell, rc::Rc, sync::Arc};

    // A deliberate rendering defect: the production Checkbox keeps its state and
    // behavior, but its check-mark asset contains no path.
    /// The output of a task the test has already run to completion, e.g. an
    /// `open_window` request after `run_until_parked`.
    fn ready<T: 'static>(task: gpui_kit::Task<T>) -> T {
        use std::future::Future as _;
        let mut task = std::pin::pin!(task);
        match task
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            std::task::Poll::Ready(output) => output,
            std::task::Poll::Pending => panic!("the task has not finished; run the executor first"),
        }
    }

    struct MissingCheck;
    impl AssetSource for MissingCheck {
        fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
            if path == "icons/check.svg" {
                Ok(Some(Cow::Borrowed(
                    br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"/>"#,
                )))
            } else {
                Assets.load(path)
            }
        }
        fn list(&self, path: &str) -> Result<Vec<SharedString>> {
            Assets.list(path)
        }
    }

    fn context(assets: Arc<dyn AssetSource>) -> HeadlessAppContext {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(),
            assets,
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(gpui_kit::init);
        cx
    }

    struct Checked;
    impl Render for Checked {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .p_2()
                .child(Checkbox::new("agree").checked(true))
        }
    }

    fn checkbox_pixels(assets: Arc<dyn AssetSource>) -> Vec<u8> {
        let mut cx = context(assets);
        let opening = cx.update(|cx| {
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds {
                        origin: Default::default(),
                        size: size(px(80.), px(60.)),
                    })),
                    focus: false,
                    show: false,
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Checked),
            )
        });
        cx.run_until_parked();
        let (handle, _) = ready(opening).unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("agree").checked(), Some(true));
        })
        .unwrap();
        cx.capture_screenshot(handle)
            .expect("offscreen rendering must be available")
            .into_raw()
    }

    fn pixels_detect_missing_check_even_when_checked_state_is_correct() {
        let expected = checkbox_pixels(Arc::new(Assets));
        let repeated = checkbox_pixels(Arc::new(Assets));
        assert!(
            expected == repeated,
            "identical controls must render deterministically"
        );
        let missing = checkbox_pixels(Arc::new(MissingCheck));
        assert!(
            expected != missing,
            "checked() alone cannot detect a missing check mark"
        );
    }

    struct ControlledCheckbox {
        checked: Rc<Cell<bool>>,
        changes: Rc<Cell<usize>>,
    }
    impl Render for ControlledCheckbox {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().bg(cx.theme().background).p_4().child(
                Checkbox::new("updates")
                    .accessibility_label("Receive updates")
                    .checked(self.checked.get())
                    .on_change(cx.listener(|this, checked, _, cx| {
                        this.checked.set(*checked);
                        this.changes.set(this.changes.get() + 1);
                        cx.notify();
                    })),
            )
        }
    }

    fn checkbox_release_repaints_the_controlled_value(mode: ThemeMode) {
        let mut cx = context(Arc::new(Assets));
        cx.update(|cx| Theme::change(mode, None, cx));
        let checked = Rc::new(Cell::new(false));
        let changes = Rc::new(Cell::new(0));
        let handle = open_window(&mut cx, (80., 60.), {
            let checked = checked.clone();
            let changes = changes.clone();
            move |_, _| ControlledCheckbox { checked, changes }
        });
        let bounds = cx
            .update_window(handle, |_, window, _| {
                let checkbox = window.find_by_label("Receive updates");
                assert_eq!(checkbox.checked(), Some(false));
                checkbox.bounds()
            })
            .unwrap();
        let (unchecked_fill, checked_fill) = cx.update(|cx| {
            let input = Rgba::from(cx.theme().input_background());
            let background = Rgba::from(cx.theme().background);
            (
                // Dark input fills are translucent over the window background.
                Rgba {
                    r: input.r * input.a + background.r * (1. - input.a),
                    g: input.g * input.a + background.g * (1. - input.a),
                    b: input.b * input.a + background.b * (1. - input.a),
                    a: 1.,
                },
                Rgba::from(cx.theme().tokens.primary.color),
            )
        });
        // The lower-left indicator interior is clear of the border and animated glyph.
        let fill = |capture: &Capture| {
            capture.get_pixel(
                capture.device(bounds.left() + px(3.)),
                capture.device(bounds.bottom() - px(3.)),
            )
        };
        assert!(is_ring(
            fill(&Capture::take(&mut cx, handle)),
            unchecked_fill
        ));

        for expected in [true, false] {
            let previous_changes = changes.get();
            cx.update_window(handle, |_, window, cx| {
                window.pointer_move(bounds.center(), None, cx);
                window.pointer_down(bounds.center(), MouseButton::Left, cx);
                assert_eq!(
                    window.find_by_label("Receive updates").checked(),
                    Some(!expected)
                );
                assert_eq!(checked.get(), !expected);
                assert_eq!(
                    changes.get(),
                    previous_changes,
                    "a press must not commit the value"
                );
            })
            .unwrap();
            let pressed = Capture::take(&mut cx, handle);
            assert!(is_ring(
                fill(&pressed),
                if expected {
                    unchecked_fill
                } else {
                    checked_fill
                }
            ));
            cx.update_window(handle, |_, window, cx| {
                window.pointer_up(bounds.center(), MouseButton::Left, cx);
                assert_eq!(
                    window.find_by_label("Receive updates").checked(),
                    Some(expected)
                );
                assert_eq!(checked.get(), expected);
                assert_eq!(changes.get(), previous_changes + 1);
            })
            .unwrap();
            let released = Capture::take(&mut cx, handle);
            assert!(
                is_ring(
                    fill(&released),
                    if expected {
                        checked_fill
                    } else {
                        unchecked_fill
                    }
                ),
                "the rendered fill must follow the owner's checked value ({mode:?}, checked = {expected}, bounds = {bounds:?}, actual = {:?}, checked fill = {checked_fill:?}, unchecked fill = {unchecked_fill:?})",
                fill(&released)
            );
        }
    }

    struct Editor {
        input: Entity<InputState>,
    }
    impl Render for Editor {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .p_2()
                .child(Input::new(&self.input).id("name").w(px(200.)))
        }
    }

    fn pixels_detect_missing_input_text_even_when_value_is_correct() {
        let mut cx = context(Arc::new(Assets));
        let opening = cx.update(|cx| {
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds {
                        origin: Default::default(),
                        size: size(px(240.), px(70.)),
                    })),
                    focus: false,
                    show: false,
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| Editor {
                        input: cx.new(|cx| InputState::new(window, cx)),
                    })
                },
            )
        });
        cx.run_until_parked();
        let (handle, _) = ready(opening).unwrap();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
        let empty = cx.capture_screenshot(handle).unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.click("name", cx);
            window.input("Ada", cx);
            window.blur(cx);
            window.render_frame(cx);
            assert_eq!(window.find("name").value(), Some("Ada"));
        })
        .unwrap();
        let populated = cx.capture_screenshot(handle).unwrap();
        assert!(empty != populated, "typing must change the rendered input");
        cx.update_window(handle, |_, window, cx| {
            // Inject a production styling defect without changing the editor value.
            let transparent = cx.theme().transparent;
            Theme::update(cx, |theme| theme.foreground = transparent);
            window.render_frame(cx);
            assert_eq!(window.find("name").value(), Some("Ada"));
        })
        .unwrap();
        let hidden = cx.capture_screenshot(handle).unwrap();
        assert!(
            populated != hidden,
            "value() alone cannot detect invisible text"
        );
    }

    fn gutter_lane_contains_digits_wider_than_plus() {
        let mut font_bytes = include_bytes!("../../story-web/fonts/Inter-Regular.ttf").to_vec();
        let text_system = current_platform(true).text_system();
        text_system
            .add_fonts(vec![Cow::Owned(font_bytes.clone())])
            .unwrap();
        // The bundled file retains its variable-font family name.
        let descriptor = font("Inter Variable");
        let font_id = text_system.font_id(&descriptor).unwrap();
        let plus_glyph = text_system.glyph_for_char(font_id, '+').unwrap().0 as usize;

        // Keep real shaping and glyph outlines, but narrow '+' in this in-memory
        // fixture so a punctuation-based lane cannot pass on the host's fonts.
        let table_count = u16::from_be_bytes(font_bytes[4..6].try_into().unwrap()) as usize;
        let table = font_bytes[12..]
            .chunks_exact(16)
            .take(table_count)
            .find(|table| &table[..4] == b"hmtx")
            .unwrap();
        let metrics_offset = u32::from_be_bytes(table[8..12].try_into().unwrap()) as usize;
        let advance_offset = metrics_offset + plus_glyph * 4;
        let advance = u16::from_be_bytes(
            font_bytes[advance_offset..advance_offset + 2]
                .try_into()
                .unwrap(),
        );
        font_bytes[advance_offset..advance_offset + 2]
            .copy_from_slice(&(advance / 2).to_be_bytes());

        let mut cx = context(Arc::new(Assets));
        cx.update(|cx| {
            cx.text_system()
                .add_fonts(vec![Cow::Owned(font_bytes)])
                .unwrap()
        });
        let handle = open_window(&mut cx, (160., 80.), |_, _| Checked);
        cx.update_window(handle, |_, window, cx| {
            let body = TextStyle {
                font_family: descriptor.family.clone(),
                font_size: px(16.).into(),
                ..Default::default()
            };
            let text_system = window.text_system();
            let font_id = text_system.resolve_font(&body.font());
            let plus_width = text_system.layout_width(font_id, px(16.), '+');
            let widest_digit = ('0'..='9')
                .max_by(|left, right| {
                    text_system
                        .layout_width(font_id, px(16.), *left)
                        .partial_cmp(&text_system.layout_width(font_id, px(16.), *right))
                        .unwrap()
                })
                .unwrap();
            let digit_width = text_system.layout_width(font_id, px(16.), widest_digit);
            assert!(
                digit_width > plus_width,
                "the fixture must expose the regression"
            );
            let gutter = GutterStyle::default();
            for digit_count in [3, 4, 7] {
                let number = widest_digit
                    .to_string()
                    .repeat(digit_count)
                    .parse()
                    .unwrap();
                let (base_lane, _) = ().measure_line_numbers(digit_count, &body, window);
                let (component_lane, _) = gutter.measure_line_numbers(digit_count, &body, window);
                for (lane, label) in [
                    (
                        base_lane,
                        ().shape_line_number(number, false, &body, window, cx),
                    ),
                    (
                        component_lane,
                        gutter.shape_line_number(number, false, &body, window, cx),
                    ),
                ] {
                    assert!((lane - digit_width * digit_count).abs() < px(0.001));
                    assert!(
                        label.width <= lane + px(0.001),
                        "the actual number must fit"
                    );
                }
            }
        })
        .unwrap();
    }

    struct GutterLabels {
        body_style: TextStyle,
    }

    struct GutterBaselineEditor {
        state: Entity<EditorState>,
    }

    impl Render for GutterBaselineEditor {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            CodeEditor::new(&self.state)
                .size_full()
                .text_size(px(16.))
                .gutter_style(
                    GutterStyle::default()
                        .with_line_number_font_size(px(12.))
                        .with_line_number_color(hsla(0., 1., 0.5, 1.))
                        .with_active_line_number_color(hsla(0., 1., 0.5, 1.)),
                )
        }
    }

    fn gutter_baselines_stay_fixed_when_line_contents_change() {
        let mut cx = context(Arc::new(Assets));
        let opening = cx.update(|cx| {
            open_kit_window(Default::default(), cx, |window, cx| {
                cx.new(|cx| GutterBaselineEditor {
                    state: cx.new(|cx| EditorState::new(window, cx).default_value("A\n\nA")),
                })
            })
        });
        cx.run_until_parked();
        let (handle, view) = ready(opening).unwrap();
        let handle = handle.into();
        let state = cx.update(|cx| view.read(cx).state.clone());
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
        let (gutter_left, body_left, first_row_top, line_height) = cx
            .update_window(handle, |_, _, cx| {
                let state = state.read(cx);
                let first_row = state.range_to_bounds(&(0..1)).unwrap();
                (
                    state.input_bounds().left(),
                    first_row.left(),
                    first_row.top(),
                    first_row.size.height,
                )
            })
            .unwrap();
        // Only label placement matters here, not antialiasing coverage. Keep
        // colored body glyphs out of the measurement and retain exact bounds
        // so even a one-device-pixel baseline shift fails the regression.
        let gutter_bounds = |capture: &Capture| {
            let bounds: [_; 3] = std::array::from_fn(|row| {
                let top = capture.device(first_row_top + line_height * row);
                let bottom = capture.device(first_row_top + line_height * (row + 1));
                let mut bounds = None::<(i32, i32, i32, i32)>;
                for y in top..bottom {
                    for x in capture.device(gutter_left)..capture.device(body_left) {
                        let [red, green, blue] = capture.get_pixel(x, y);
                        if red > green + 32 && red > blue + 32 {
                            bounds = Some(match bounds {
                                Some((left, top, right, bottom)) => {
                                    (left.min(x), top.min(y), right.max(x), bottom.max(y))
                                }
                                None => (x, y, x, y),
                            });
                        }
                    }
                }
                bounds
            });
            bounds
        };
        let initial = Capture::take(&mut cx, handle);
        let expected = gutter_bounds(&initial);
        assert!(
            expected.iter().all(Option::is_some),
            "line-number glyphs must be visible"
        );
        for text in ["A\nA\nA", "A\n漢😀A\nA", "A\n\nA"] {
            cx.update_window(handle, |_, window, cx| {
                state.update(cx, |state, cx| {
                    state.set_value(text, window, cx);
                    state.set_selected_range(0..0, cx);
                });
                window.render_frame(cx);
            })
            .unwrap();
            let actual = Capture::take(&mut cx, handle);
            assert_eq!(
                gutter_bounds(&actual),
                expected,
                "line-number bounds changed for {text:?}"
            );
        }
    }

    impl Render for GutterLabels {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let body_style = self.body_style.clone();
            div().size_full().bg(cx.theme().background).child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let line = GutterStyle::default().shape_line_number(
                            123,
                            false,
                            &body_style,
                            window,
                            cx,
                        );
                        line.paint_background(
                            bounds.origin,
                            px(24.),
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        )
                        .unwrap();
                        line.paint(bounds.origin, px(24.), TextAlign::Left, None, window, cx)
                            .unwrap();
                    },
                )
                .size_full(),
            )
        }
    }

    fn gutter_labels_ignore_body_decorations() {
        let mut cx = context(Arc::new(Assets));
        let opening = cx.update(|cx| {
            open_kit_window(Default::default(), cx, |_, cx| {
                cx.new(|_| GutterLabels {
                    body_style: TextStyle::default(),
                })
            })
        });
        cx.run_until_parked();
        let (handle, view) = ready(opening).unwrap();
        let handle = handle.into();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
        let clean = Capture::take(&mut cx, handle);
        let background = &clean.raw[clean.raw.len() - 4..];
        assert!(
            clean.raw.chunks_exact(4).any(|pixel| pixel != background),
            "the comparison must include visible line-number glyphs"
        );
        cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.body_style.background_color = Some(cx.theme().danger);
                view.body_style.underline = Some(UnderlineStyle {
                    thickness: px(2.),
                    color: Some(cx.theme().danger),
                    wavy: false,
                });
                view.body_style.strikethrough = Some(StrikethroughStyle {
                    thickness: px(2.),
                    color: Some(cx.theme().danger),
                });
                cx.notify();
            })
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
        let decorated = Capture::take(&mut cx, handle);
        assert!(
            clean.raw == decorated.raw,
            "body annotations must not alter gutter pixels"
        );
    }

    // CJK full-width punctuation shapes wider mid-line than on its own, and the
    // inline code routes the paragraph through the inline flow's own wrapping.
    const CJK_WITH_CODE: &str = "行情显示 HUT 近 5 日下跌约 18%，成交放大到均量的 2.4 倍。\
        财报接口这次失败了，改用网页搜索里的季报摘要：前两大客户贡献约 60% 的租约收入，\
        合约期 10 年以上。可以放一张对比卡 `HUT.US` `MARA.US`，单只行情就不重复放了。";

    const WRAP_PAD: f32 = 8.;

    struct Wrapped {
        width: f32,
    }
    impl Render for Wrapped {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .p(px(WRAP_PAD))
                .child(
                    div()
                        .w(px(self.width))
                        .child(TextView::markdown("wrapped", CJK_WITH_CODE).text_sm()),
                )
        }
    }

    /// Columns right of the wrap width that hold painted pixels. Ink there
    /// is a line laid out wider than the space it was wrapped for, which a
    /// clipping parent would cut off.
    fn ink_past_wrap_width(width: f32) -> usize {
        let mut cx = context(Arc::new(Assets));
        let window_width = width + WRAP_PAD * 2. + 60.;
        let opening = cx.update(|cx| {
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds {
                        origin: Default::default(),
                        size: size(px(window_width), px(260.)),
                    })),
                    focus: false,
                    show: false,
                    ..Default::default()
                },
                cx,
                move |_, cx| cx.new(|_| Wrapped { width }),
            )
        });
        cx.run_until_parked();
        let (handle, _) = ready(opening).unwrap();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
        let image = cx.capture_screenshot(handle).unwrap();
        let (w, h) = image.dimensions();
        let scale = w as f32 / window_width;
        let background = *image.get_pixel(w - 1, 0);
        let first = ((WRAP_PAD + width) * scale).ceil() as u32 + 1;
        (first..w)
            .filter(|&x| (0..h).any(|y| *image.get_pixel(x, y) != background))
            .count()
    }

    /// A 64x64 red PNG.
    const RED_64: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAIAAAAlC+aJAAAAb0lEQVR4nO3PAQkAAAyEwO9feoshgnABdLep8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3IPanc8OLDQitxAAAAAElFTkSuQmCC";

    struct LoneImage;
    impl Render for LoneImage {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let source = format!(
                "<img src=\"{RED_64}\" height=\"40\">\n\nThe paragraph above has only a picture in it.\n\n<q>quotation</q>\n"
            );
            div()
                .size_full()
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .p(px(8.))
                .child(TextView::markdown("lone-image", source))
        }
    }

    /// A picture alone in its paragraph takes the `height` it is given, as it
    /// does among words (#4426).
    fn a_lone_image_takes_its_height() {
        let mut cx = context(Arc::new(Assets));
        let handle = open_window(&mut cx, (320., 200.), |_, _| LoneImage);
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
        let image = cx.capture_screenshot(handle).unwrap();
        if let Ok(path) = std::env::var("RENDERING_SAVE_LONE_IMAGE") {
            image.save(path).unwrap();
        }
        let (w, h) = image.dimensions();
        let scale = w as f32 / 320.;
        let red_rows = (0..h)
            .filter(|&y| {
                (0..w).any(|x| {
                    let p = image.get_pixel(x, y);
                    p[0] > 200 && p[1] < 60 && p[2] < 60
                })
            })
            .count() as f32;
        assert!(
            (red_rows / scale - 40.).abs() <= 1.,
            "the picture is {}px high, not the 40px its height asks for",
            red_rows / scale
        );
    }

    fn wrapped_cjk_with_inline_code_stays_within_the_wrap_width() {
        for width in [300., 330., 360., 390., 420., 450., 480.] {
            let columns = ink_past_wrap_width(width);
            assert_eq!(
                columns, 0,
                "lines wrapped at {width}px painted {columns} device columns past the wrap width"
            );
        }
    }

    struct Selected {
        state: Entity<TextViewState>,
    }
    impl Render for Selected {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .p_2()
                .child(TextView::new(&self.state).selectable(true))
        }
    }

    /// The selection is a background under the glyphs: with an opaque
    /// selection color the selected text must still be painted over it,
    /// not hidden behind a solid block.
    fn selected_text_stays_over_an_opaque_selection() {
        let mut cx = context(Arc::new(Assets));
        let selection = hsla(0.6, 0.9, 0.5, 1.);
        let foreground = cx.update(|cx| {
            Theme::global_mut(cx).selection = selection;
            Theme::sync_base(cx);
            Rgba::from(cx.theme().foreground)
        });
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("Ocean ocean", cx)));
        let handle = open_window(&mut cx, (240., 60.), {
            let state = state.clone();
            move |_, _| Selected { state }
        });
        cx.update_window(handle, |_, window, cx| {
            state.update(cx, |state, cx| state.select_all(cx));
            window.render_frame(cx);
        })
        .unwrap();
        let capture = Capture::take(&mut cx, handle);
        let selection = Rgba::from(selection);
        let (mut selected, mut glyphs) = (0, 0);
        for y in 0..capture.height as i32 {
            for x in 0..capture.width as i32 {
                let pixel = capture.get_pixel(x, y);
                if is_ring(pixel, selection) {
                    selected += 1;
                } else if is_ring(pixel, foreground) {
                    glyphs += 1;
                }
            }
        }
        assert!(selected > 0, "select all must paint the selection");
        assert!(
            glyphs > 0,
            "the selection must not cover the selected glyphs"
        );
    }

    /// Where each button is expected to draw its focus line.
    #[derive(Clone, Copy, PartialEq)]
    enum Line {
        Edge,
        Inside,
        Outside,
    }

    const BUTTONS: [(&str, Line); 4] = [
        ("ghost", Line::Edge),
        ("text", Line::Outside),
        ("link", Line::Outside),
        ("primary", Line::Inside),
    ];

    /// The gap `FOCUS_LINE_GAP` puts between the edge and an inset or outset
    /// line, at the default rem size.
    const LINE_GAP: f32 = 2.;

    struct Buttons;
    impl Render for Buttons {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .p_4()
                .flex()
                .items_center()
                .gap_4()
                .child(Button::new("ghost").ghost().icon(IconName::Copy))
                .child(Button::new("text").text().label("Ocean"))
                .child(Button::new("link").link().label("Ocean"))
                .child(Button::new("primary").primary().label("Ocean"))
        }
    }

    const BUTTONS_SIZE: (f32, f32) = (320., 64.);

    fn buttons_window(cx: &mut HeadlessAppContext, mode: ThemeMode) -> gpui_kit::AnyWindowHandle {
        cx.update(|cx| {
            Theme::change(mode, None, cx);
            Theme::update(cx, |theme| theme.focus_ring = false);
        });
        let opening = cx.update(|cx| {
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds {
                        origin: Default::default(),
                        size: size(px(BUTTONS_SIZE.0), px(BUTTONS_SIZE.1)),
                    })),
                    focus: false,
                    show: false,
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Buttons),
            )
        });
        cx.run_until_parked();
        let (handle, _) = ready(opening).unwrap();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
        handle
    }

    /// A window capture as raw RGBA rows.
    struct Capture {
        width: u32,
        height: u32,
        scale: f32,
        raw: Vec<u8>,
    }
    impl Capture {
        fn take(cx: &mut HeadlessAppContext, handle: gpui_kit::AnyWindowHandle) -> Self {
            let scale = cx
                .update_window(handle, |_, window, _| window.scale_factor())
                .unwrap();
            let image = cx.capture_screenshot(handle).unwrap();
            if let Ok(dir) = std::env::var("RENDERING_DUMP_DIR") {
                static SHOT: std::sync::atomic::AtomicUsize =
                    std::sync::atomic::AtomicUsize::new(0);
                let n = SHOT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                image.save(format!("{dir}/shot-{n:02}.png")).unwrap();
            }
            let (width, height) = image.dimensions();
            Self {
                width,
                height,
                scale,
                raw: image.into_raw(),
            }
        }
        fn scale(&self) -> f32 {
            self.scale
        }
        fn device(&self, value: Pixels) -> i32 {
            (f32::from(value) * self.scale()).round() as i32
        }
        fn get_pixel(&self, x: i32, y: i32) -> [i32; 3] {
            let start = ((y as u32 * self.width + x as u32) * 4) as usize;
            [0, 1, 2].map(|i| self.raw[start + i] as i32)
        }
        /// Device pixels that differ from `other` inside (or outside) `bounds`,
        /// skipping the `corner` square at each corner of `bounds`.
        fn changes(
            &self,
            other: &Capture,
            bounds: Bounds<Pixels>,
            inside: bool,
            corner: Pixels,
        ) -> usize {
            let (left, right) = (self.device(bounds.left()), self.device(bounds.right()));
            let (top, bottom) = (self.device(bounds.top()), self.device(bounds.bottom()));
            let corner = self.device(corner);
            (0..self.height as i32)
                .flat_map(|y| (0..self.width as i32).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    let within = x >= left && x < right && y >= top && y < bottom;
                    let at_corner = (x < left + corner || x >= right - corner)
                        && (y < top + corner || y >= bottom - corner);
                    within == inside
                        && !(within && at_corner)
                        && self.get_pixel(x, y) != other.get_pixel(x, y)
                })
                .count()
        }
        /// The middle half of the device row `offset` below the top of `bounds`.
        fn top_row(&self, bounds: Bounds<Pixels>, offset: Pixels) -> Vec<[i32; 3]> {
            let (left, right) = (self.device(bounds.left()), self.device(bounds.right()));
            let quarter = (right - left) / 4;
            let y = self.device(bounds.top() + offset);
            ((left + quarter)..(right - quarter))
                .map(|x| self.get_pixel(x, y))
                .collect()
        }
    }

    fn distance(a: [i32; 3], b: [i32; 3]) -> i32 {
        (0..3).map(|i| (a[i] - b[i]).abs()).max().unwrap()
    }

    fn is_ring(pixel: [i32; 3], ring: Rgba) -> bool {
        let ring = [ring.r, ring.g, ring.b].map(|channel| (channel * 255.).round() as i32);
        distance(pixel, ring) <= 8
    }

    fn focus_lines_stay_off_content_and_contrast_with_fills(mode: ThemeMode) {
        let mut cx = context(Arc::new(Assets));
        let handle = buttons_window(&mut cx, mode);
        let (ring, corner) = cx.update(|cx| {
            (
                Rgba::from(cx.theme().ring),
                cx.theme().radius + px(LINE_GAP),
            )
        });
        let idle = Capture::take(&mut cx, handle);
        let half_device_px = px(0.5 / idle.scale());

        for (id, line) in BUTTONS {
            let bounds = cx
                .update_window(handle, |_, window, cx| {
                    window.press("tab", cx);
                    window.render_frame(cx);
                    window.find(id).bounds()
                })
                .unwrap();
            let focused = Capture::take(&mut cx, handle);
            // The box the line may paint in: the button, plus the gap and
            // one pixel of antialiasing when it sits outside.
            let reach = if line == Line::Outside {
                bounds.dilate(px(LINE_GAP + 1.))
            } else {
                bounds
            };
            let outside = focused.changes(&idle, reach, false, Pixels::ZERO);
            assert_eq!(
                outside, 0,
                "focusing `{id}` changed {outside} device pixels outside its reach"
            );
            match line {
                Line::Edge => assert!(
                    focused
                        .top_row(bounds, half_device_px)
                        .into_iter()
                        .any(|pixel| is_ring(pixel, ring)),
                    "a focused `{id}` button must draw a ring on its edge"
                ),
                Line::Outside => {
                    // The line's rounded corners cut across the square
                    // corners of the bounds; the label sits between them.
                    let inside = focused.changes(&idle, bounds, true, corner);
                    assert_eq!(
                        inside, 0,
                        "the focus line of `{id}` changed {inside} device pixels over its label"
                    );
                    assert!(
                        focused
                            .top_row(bounds, -px(LINE_GAP) - half_device_px)
                            .into_iter()
                            .any(|pixel| is_ring(pixel, ring)),
                        "a focused `{id}` button must draw a ring just outside its edge"
                    );
                }
                Line::Inside => {
                    let fill = focused.top_row(bounds, px(1.))[0];
                    let line = focused
                        .top_row(bounds, px(LINE_GAP) + half_device_px)
                        .into_iter()
                        .map(|pixel| distance(pixel, fill))
                        .max()
                        .unwrap();
                    assert!(
                        line >= 96,
                        "the focus line of `{id}` differs from its fill by only {line}/255"
                    );
                }
            }
        }
    }

    fn clicking_a_button_draws_no_focus_line() {
        let mut cx = context(Arc::new(Assets));
        let handle = buttons_window(&mut cx, ThemeMode::Light);
        for (id, _) in BUTTONS {
            cx.update_window(handle, |_, window, cx| {
                window.hover(id, cx);
                window.render_frame(cx);
            })
            .unwrap();
            // Hovered, so the click below changes nothing but focus.
            let hovered = Capture::take(&mut cx, handle);
            cx.update_window(handle, |_, window, cx| {
                window.click(id, cx);
                window.render_frame(cx);
                assert!(window.focused(cx).is_none(), "clicking `{id}` took focus");
            })
            .unwrap();
            let clicked = Capture::take(&mut cx, handle);
            assert!(
                clicked.raw == hovered.raw,
                "clicking `{id}` must draw no focus line"
            );
        }
    }

    fn open_window<V: Render + 'static>(
        cx: &mut HeadlessAppContext,
        window_size: (f32, f32),
        build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
    ) -> gpui_kit::AnyWindowHandle {
        let opening = cx.update(|cx| {
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds {
                        origin: Default::default(),
                        size: size(px(window_size.0), px(window_size.1)),
                    })),
                    focus: false,
                    show: false,
                    ..Default::default()
                },
                cx,
                |window, cx| cx.new(|cx| build(window, cx)),
            )
        });
        cx.run_until_parked();
        let (handle, _) = ready(opening).unwrap();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
        handle
    }

    /// Whether the fill just inside the left edge of `row` differs from `idle`,
    /// that is, whether the row is highlighted. The sample sits in the row's
    /// padding, clear of its label.
    fn is_highlighted(capture: &Capture, idle: &Capture, row: Bounds<Pixels>) -> bool {
        let x = capture.device(row.left() + px(3.));
        let y = capture.device(row.center().y);
        capture.get_pixel(x, y) != idle.get_pixel(x, y)
    }

    fn highlighted_rows(capture: &Capture, idle: &Capture, rows: &[Bounds<Pixels>]) -> Vec<usize> {
        (0..rows.len())
            .filter(|&ix| is_highlighted(capture, idle, rows[ix]))
            .collect()
    }

    const MENU_ITEMS: [&str; 4] = ["Alpha", "Beta", "Gamma", "Delta"];

    struct Menu {
        menu: Entity<PopupMenu>,
    }
    impl Render for Menu {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .p_4()
                .child(div().w(px(200.)).child(self.menu.clone()))
        }
    }

    /// A menu separator is a 2px row with a 1px line along its bottom, at any
    /// theme radius, scale factor, and in a scrolling menu: the menu radius
    /// reaches the row, and a border as tall as its row draws whole when the
    /// row is square but only its lower half when the row is rounded.
    fn menu_separator_is_one_line_at_any_radius() {
        for radius in [0., 4., 6.] {
            for scale in [1., 2.] {
                for scrollable in [false, true] {
                    let mut cx = context(Arc::new(Assets));
                    cx.update(|cx| {
                        Theme::change(ThemeMode::Light, None, cx);
                        Theme::global_mut(cx).radius = px(radius);
                    });
                    let handle = open_window(&mut cx, (320., 240.), move |window, cx| {
                        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
                            menu.item(PopupMenuItem::new("Alpha").on_click(|_, _, _| {}))
                                .separator()
                                .item(PopupMenuItem::new("Beta").on_click(|_, _, _| {}))
                                .when(scrollable, |menu| menu.max_h(px(120.)).scrollable(true))
                        });
                        Menu { menu }
                    });
                    cx.simulate_window_scale_factor_change(handle, scale);
                    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                        .unwrap();
                    let capture = Capture::take(&mut cx, handle);
                    let row = cx
                        .update_window(handle, |_, window, _| {
                            window.within("popup-menu").find(1usize).bounds()
                        })
                        .unwrap();
                    let case = format!("radius {radius}, scale {scale}, scrollable {scrollable}");
                    assert_eq!(row.size.height, px(2.), "{case}: separator row height");

                    let x = capture.device(row.center().x);
                    let top = capture.device(row.top());
                    let bottom = capture.device(row.bottom());
                    let background = capture.get_pixel(x, top - 2);
                    let line = (top..bottom)
                        .filter(|&y| capture.get_pixel(x, y) != background)
                        .collect::<Vec<_>>();
                    let lower_half = (top + (bottom - top) / 2..bottom).collect::<Vec<_>>();
                    assert_eq!(line, lower_half, "{case}: separator line device rows");
                }
            }
        }
    }

    /// A menu has one highlight, and it is the keyboard cursor: the pointer
    /// moves it on hover, and keys move it from wherever it is. A key press
    /// under a still pointer must neither leave the hovered item lit next to
    /// the cursor nor put the highlight out.
    fn menu_highlight_is_the_keyboard_cursor() {
        let mut cx = context(Arc::new(Assets));
        cx.update(|cx| Theme::change(ThemeMode::Light, None, cx));
        let handle = open_window(&mut cx, (320., 240.), |window, cx| {
            let menu = PopupMenu::build(window, cx, |menu, _, _| {
                MENU_ITEMS.iter().fold(menu, |menu, label| {
                    menu.item(PopupMenuItem::new(*label).on_click(|_, _, _| {}))
                })
            });
            menu.read(cx).focus_handle(cx).focus(window, cx);
            Menu { menu }
        });
        let idle = Capture::take(&mut cx, handle);
        let rows = cx
            .update_window(handle, |_, window, _| {
                (0..MENU_ITEMS.len())
                    .map(|ix| window.within("popup-menu").find(ix).bounds())
                    .collect::<Vec<_>>()
            })
            .unwrap();
        let step = |cx: &mut HeadlessAppContext, act: &dyn Fn(&mut Window, &mut App)| {
            cx.update_window(handle, |_, window, cx| {
                act(window, cx);
                window.render_frame(cx);
            })
            .unwrap();
            let capture = Capture::take(cx, handle);
            highlighted_rows(&capture, &idle, &rows)
        };

        let hovered = step(&mut cx, &|window, cx| {
            window.within("popup-menu").hover(1usize, cx)
        });
        assert_eq!(hovered, [1], "hovering `Beta` must light it, and only it");
        let down = step(&mut cx, &|window, cx| window.press("down", cx));
        assert_eq!(
            down,
            [2],
            "`down` must move the highlight to `Gamma` without leaving the hovered `Beta` lit"
        );
        let hovered = step(&mut cx, &|window, cx| {
            window.within("popup-menu").hover(1usize, cx)
        });
        assert_eq!(
            hovered,
            [1],
            "moving the pointer must bring the highlight back to `Beta`"
        );
        let unbound = step(&mut cx, &|window, cx| window.press("x", cx));
        assert_eq!(
            unbound,
            [1],
            "a key press under a still pointer must keep `Beta` highlighted"
        );
        let down = step(&mut cx, &|window, cx| window.press("down", cx));
        assert_eq!(
            down,
            [2],
            "`down` must move on from `Beta`, not restart at the top"
        );
    }

    struct Rows;
    impl ListDelegate for Rows {
        type Item = ListItem;

        fn items_count(&self, _: usize, _: &App) -> usize {
            MENU_ITEMS.len()
        }

        fn render_item(
            &mut self,
            ix: IndexPath,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) -> Option<Self::Item> {
            Some(ListItem::new(("row", ix.row)).child(MENU_ITEMS[ix.row]))
        }

        fn set_selected_index(
            &mut self,
            _: Option<IndexPath>,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) {
        }
    }

    struct Listed {
        list: Entity<ListState<Rows>>,
    }
    impl Render for Listed {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .p_4()
                .child(div().w(px(200.)).h(px(160.)).child(List::new(&self.list)))
        }
    }

    /// The selected row is a list's keyboard cursor. Arrow keys must light
    /// it, and the hover highlight must yield to it, so the two never read as
    /// two cursors; hovering alone must not select.
    fn list_selection_is_the_keyboard_cursor() {
        let mut cx = context(Arc::new(Assets));
        cx.update(|cx| Theme::change(ThemeMode::Light, None, cx));
        let handle = open_window(&mut cx, (320., 240.), |window, cx| {
            let list = cx.new(|cx| ListState::new(Rows, window, cx));
            list.read(cx).focus_handle(cx).focus(window, cx);
            Listed { list }
        });
        let idle = Capture::take(&mut cx, handle);
        let rows = cx
            .update_window(handle, |_, window, _| {
                (0..MENU_ITEMS.len())
                    .map(|ix| window.find(("row", ix)).bounds())
                    .collect::<Vec<_>>()
            })
            .unwrap();
        let step = |cx: &mut HeadlessAppContext, act: &dyn Fn(&mut Window, &mut App)| {
            cx.update_window(handle, |_, window, cx| {
                act(window, cx);
                window.render_frame(cx);
            })
            .unwrap();
            Capture::take(cx, handle)
        };

        let hovered = step(&mut cx, &|window, cx| window.hover(("row", 1usize), cx));
        assert_eq!(highlighted_rows(&hovered, &idle, &rows), [1]);
        let down = step(&mut cx, &|window, cx| window.press("down", cx));
        assert_eq!(
            highlighted_rows(&down, &idle, &rows),
            [0],
            "`down` must light the first row, and the hovered row must yield to it"
        );
        let x = hovered.device(rows[1].left() + px(3.));
        let y = hovered.device(rows[1].center().y);
        let hover_fill = hovered.get_pixel(x, y);
        let x = down.device(rows[0].left() + px(3.));
        let y = down.device(rows[0].center().y);
        assert_ne!(
            down.get_pixel(x, y),
            hover_fill,
            "the keyboard cursor must not look like a hovered row"
        );
    }

    struct Records;
    impl TableDelegate for Records {
        fn columns_count(&self, _: &App) -> usize {
            2
        }
        fn rows_count(&self, _: &App) -> usize {
            20
        }
        fn column(&self, ix: usize, _: &App) -> Column {
            Column::new(
                format!("column-{ix}"),
                if ix == 0 { "Name" } else { "Status" },
            )
            .width(px(100.))
        }
        fn render_td(
            &mut self,
            row: usize,
            col: usize,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> impl IntoElement {
            div().child(format!("{row}:{col}"))
        }
    }

    struct Table {
        table: Entity<TableState<Records>>,
    }
    impl Render for Table {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .p_4()
                .flex()
                .flex_col()
                .gap_4()
                .child(Button::new("before").label("Before"))
                .child(div().h(px(140.)).child(DataTable::new(&self.table)))
        }
    }

    fn table_window(cx: &mut HeadlessAppContext, focus_ring: bool) -> gpui_kit::AnyWindowHandle {
        cx.update(|cx| {
            Theme::change(ThemeMode::Light, None, cx);
            Theme::update(cx, |theme| theme.focus_ring = focus_ring);
        });
        open_window(cx, (320., 240.), |window, cx| Table {
            table: cx.new(|cx| TableState::new(Records, window, cx)),
        })
    }

    fn table_bounds(
        cx: &mut HeadlessAppContext,
        handle: gpui_kit::AnyWindowHandle,
    ) -> Bounds<Pixels> {
        cx.update_window(handle, |_, window, _| window.find("table").bounds())
            .unwrap()
    }

    /// A table is a Tab stop, so Tab into it must show focus on its edge;
    /// clicking a row focuses it too, and must not.
    fn table_shows_keyboard_focus_only(focus_ring: bool) {
        let mut cx = context(Arc::new(Assets));
        let handle = table_window(&mut cx, focus_ring);
        let bounds = table_bounds(&mut cx, handle);
        let ring = cx.update(|cx| Rgba::from(cx.theme().ring));
        cx.update_window(handle, |_, window, cx| {
            window.focus_next(cx);
            window.render_frame(cx);
            assert_eq!(window.find("before").focused(), Some(true));
        })
        .unwrap();
        let before = Capture::take(&mut cx, handle);
        let half_device_px = px(0.5 / before.scale());
        cx.update_window(handle, |_, window, cx| {
            window.press("tab", cx);
            window.render_frame(cx);
            assert_eq!(window.find("table").focused(), Some(true));
        })
        .unwrap();
        let focused = Capture::take(&mut cx, handle);
        assert!(
            focused
                .top_row(bounds, half_device_px)
                .into_iter()
                .any(|pixel| is_ring(pixel, ring)),
            "a keyboard-focused table must tint its border (focus_ring = {focus_ring})"
        );
        if focus_ring {
            assert!(
                focused.top_row(bounds, -px(1.5)) != before.top_row(bounds, -px(1.5)),
                "a keyboard-focused table must draw the outer ring"
            );
        }

        let mut cx = context(Arc::new(Assets));
        let handle = table_window(&mut cx, focus_ring);
        let bounds = table_bounds(&mut cx, handle);
        let offset = gpui_kit::point(px(40.), bounds.size.height - px(20.));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.hover("table", cx);
        })
        .unwrap();
        let hovered = Capture::take(&mut cx, handle);
        cx.update_window(handle, |_, window, cx| {
            window.click_at("table", offset, cx);
            window.render_frame(cx);
            assert_eq!(
                window.find("table").focused(),
                Some(true),
                "the click must focus the table"
            );
        })
        .unwrap();
        let clicked = Capture::take(&mut cx, handle);
        for offset in [half_device_px, -px(1.5)] {
            assert!(
                clicked.top_row(bounds, offset) == hovered.top_row(bounds, offset),
                "clicking a row must draw no focus on the table's edge (focus_ring = {focus_ring})"
            );
        }
    }

    /// Columns for the header corner checks: `count` columns 100px wide,
    /// with the first and last pinned when `fixed`.
    struct Wide {
        count: usize,
        fixed: bool,
    }
    impl TableDelegate for Wide {
        fn columns_count(&self, _: &App) -> usize {
            self.count
        }
        fn rows_count(&self, _: &App) -> usize {
            20
        }
        fn column(&self, ix: usize, _: &App) -> Column {
            let column = Column::new(format!("column-{ix}"), format!("Col {ix}")).width(px(100.));
            match (self.fixed, ix) {
                (true, 0) => column.fixed_left(),
                (true, ix) if ix + 1 == self.count => column.fixed_right(),
                _ => column,
            }
        }
        fn render_td(
            &mut self,
            row: usize,
            col: usize,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> impl IntoElement {
            div().child(format!("{row}:{col}"))
        }
    }

    struct WideTable {
        table: Entity<TableState<Wide>>,
    }
    impl Render for WideTable {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .p_4()
                .child(div().h(px(140.)).child(DataTable::new(&self.table)))
        }
    }

    /// A bordered table has rounded corners, so the header background must
    /// stay inside them rather than paint square over the border, whichever
    /// header part sits at a corner: the scrolling columns, scrolled or not,
    /// pinned columns, or the row header cell (#4111).
    fn header_background_follows_rounded_corners() {
        let head = hsla(0., 0.8, 0.4, 1.);
        let is_head = |[r, g, b]: [i32; 3]| r > 140 && g < 80 && b < 80;
        let cases: [(&str, usize, bool, bool, Option<usize>); 5] = [
            ("columns fit", 2, false, false, None),
            ("columns overflow", 8, false, false, None),
            ("columns scrolled", 8, false, false, Some(7)),
            ("pinned columns", 8, true, false, Some(4)),
            ("row header", 8, false, true, None),
        ];
        for (name, count, fixed, row_header, scroll_to) in cases {
            let mut cx = context(Arc::new(Assets));
            cx.update(|cx| {
                Theme::change(ThemeMode::Light, None, cx);
                Theme::update(cx, |theme| {
                    theme.radius = px(8.);
                    theme.tokens.table_head = head.into();
                });
            });
            let state = Rc::new(std::cell::RefCell::new(None));
            let handle = open_window(&mut cx, (320., 180.), {
                let state = state.clone();
                move |window, cx| {
                    let table = cx.new(|cx| {
                        TableState::new(Wide { count, fixed }, window, cx)
                            .cell_selectable(row_header)
                            .row_header(row_header)
                    });
                    *state.borrow_mut() = Some(table.clone());
                    WideTable { table }
                }
            });
            if let Some(col) = scroll_to {
                let table = state.borrow().clone().unwrap();
                cx.update_window(handle, |_, window, cx| {
                    table.update(cx, |table, cx| table.scroll_to_col(col, cx));
                    window.render_frame(cx);
                    window.render_frame(cx);
                })
                .unwrap();
            }
            let bounds = table_bounds(&mut cx, handle);
            let shot = Capture::take(&mut cx, handle);
            let at = |x: Pixels, y: Pixels| shot.get_pixel(shot.device(x), shot.device(y));
            let middle = at(bounds.center().x, bounds.top() + px(6.));
            assert!(
                is_head(middle),
                "{name}: the header must paint the theme's head color, got {middle:?}"
            );
            let inset = px(1.5);
            for (corner, x) in [
                ("top-left", bounds.left() + inset),
                ("top-right", bounds.right() - inset),
            ] {
                let pixel = at(x, bounds.top() + inset);
                assert!(
                    !is_head(pixel),
                    "{name}: the header must not cover the {corner} rounded corner, got {pixel:?}"
                );
            }
        }
    }

    struct Links;
    impl Render for Links {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .p_4()
                .child(TextView::markdown(
                    "links",
                    "GPUI Kit is a set of [UI components](https://github.com/longbridge/gpui-kit) \
                    for building desktop apps with [GPUI](https://gpui.rs). Read the \
                    [documentation](https://longbridge.github.io/gpui-kit) to get started.",
                ))
        }
    }

    impl Capture {
        /// Device pixels painted close to `color`, in reading order.
        fn pixels_like(&self, color: Rgba) -> Vec<(i32, i32)> {
            let target = [color.r, color.g, color.b].map(|c| (c * 255.).round() as i32);
            (0..self.height as i32)
                .flat_map(|y| (0..self.width as i32).map(move |x| (x, y)))
                .filter(|&(x, y)| distance(self.get_pixel(x, y), target) < 12)
                .collect()
        }
    }

    /// Pointing at a link lays it out in the theme's `link_hover` color, and
    /// only that link: the others keep the link color.
    fn hovering_a_link_takes_the_link_hover_color(mode: ThemeMode) {
        let mut cx = context(Arc::new(Assets));
        // Colors far apart from each other and from the text, so antialiased
        // glyph edges cannot be mistaken for either.
        let (link, link_hover) = (hsla(0.6, 0.9, 0.45, 1.), hsla(0., 0.9, 0.5, 1.));
        cx.update(|cx| {
            Theme::change(mode, None, cx);
            Theme::update(cx, |theme| {
                theme.link = link;
                theme.link_hover = link_hover;
            });
            Theme::sync_base(cx);
        });
        let (link, link_hover) = (Rgba::from(link), Rgba::from(link_hover));
        let handle = open_window(&mut cx, (560., 120.), |_, _| Links);
        let idle = Capture::take(&mut cx, handle);
        let idle_link = idle.pixels_like(link);
        let idle_hover = idle.pixels_like(link_hover).len();
        // The first link-colored pixel lies in the first link's first glyph.
        let &(x, y) = idle_link
            .first()
            .expect("the links must paint in the link color");
        let pointer = gpui_kit::point(
            px(x as f32 / idle.scale() + 4.),
            px(y as f32 / idle.scale() + 2.),
        );
        cx.update_window(handle, |_, window, cx| {
            window.pointer_move(pointer, None, cx);
            window.render_frame(cx);
        })
        .unwrap();
        let hovered = Capture::take(&mut cx, handle);
        let hovered_link = hovered.pixels_like(link).len();
        assert!(
            hovered.pixels_like(link_hover).len() > idle_hover,
            "the link under the pointer must take the hover color ({mode:?})"
        );
        assert!(
            hovered_link < idle_link.len() && hovered_link > 0,
            "only the hovered link leaves the link color: {} of {} pixels remain ({mode:?})",
            hovered_link,
            idle_link.len()
        );
    }

    struct BracketColorHost {
        state: Entity<EditorState>,
    }

    impl Render for BracketColorHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .child(CodeEditor::new(&self.state).size_full())
        }
    }

    fn set_bracket_test_palette(
        theme: &mut Theme,
        depth0: &str,
        depth1: &str,
        depth2: &str,
        error: gpui_kit::Hsla,
    ) {
        let style = |hex: &str| -> gpui_kit::component::highlighter::ThemeStyle {
            serde_json::from_value(serde_json::json!({ "color": hex })).unwrap()
        };
        let mut highlight = (*theme.highlight_theme).clone();
        highlight.style.syntax.function = Some(style(depth0));
        highlight.style.syntax.string = Some(style(depth1));
        highlight.style.syntax.number = Some(style(depth2));
        theme.highlight_theme = Arc::new(highlight);
        theme.red = error;
        theme.danger = error;
    }

    /// Bracket pair colorization paints matched pairs by nesting depth, marks
    /// unmatched brackets with the error color, skips brackets in strings and
    /// comments, and leaves brackets uncolored while off.
    fn bracket_pair_colors_paint_nested_and_unmatched_brackets(mode: ThemeMode) {
        let mut cx = context(Arc::new(Assets));
        let depth0 = Rgba::from(gpui_kit::rgb(0xdfad06)); // gold
        let depth1 = Rgba::from(gpui_kit::rgb(0xf20df2)); // magenta
        let depth2 = Rgba::from(gpui_kit::rgb(0x07b3ee)); // cyan-blue
        let error = hsla(0.0, 0.95, 0.50, 1.); // red
        cx.update(|cx| {
            Theme::change(mode, None, cx);
            Theme::update(cx, |theme| {
                set_bracket_test_palette(theme, "#dfad06", "#f20df2", "#07b3ee", error);
            });
            Theme::sync_base(cx);
        });

        #[cfg(feature = "tree-sitter-rust")]
        let sample = "fn f() {\n    let a = [(\"{\")]; // (\n    let b = ((1));\n}\n]";
        #[cfg(not(feature = "tree-sitter-rust"))]
        let sample = "fn f() {\n    let a = [(1)];\n    let b = ((1));\n}\n]";
        let editor_slot: Rc<std::cell::RefCell<Option<Entity<EditorState>>>> = Default::default();
        let slot_for_build = editor_slot.clone();
        let handle = open_window(&mut cx, (520., 220.), move |window, cx| {
            let state = cx.new(|cx| {
                EditorState::new(window, cx)
                    .language("rust")
                    .match_brackets(false)
                    .default_value(sample)
            });
            *slot_for_build.borrow_mut() = Some(state.clone());
            BracketColorHost { state }
        });
        let state = editor_slot.borrow().clone().unwrap();

        let has_color_in_bounds =
            |capture: &Capture, bounds: Bounds<Pixels>, color: Rgba| -> bool {
                let target = [color.r, color.g, color.b].map(|c| (c * 255.).round() as i32);
                let left = capture.device(bounds.left()).saturating_sub(1);
                let right = (capture.device(bounds.right()) + 1).min(capture.width as i32 - 1);
                let top = capture.device(bounds.top()).saturating_sub(1);
                let bottom = (capture.device(bounds.bottom()) + 1).min(capture.height as i32 - 1);
                (top..=bottom)
                    .flat_map(|y| (left..=right).map(move |x| (x, y)))
                    .any(|(x, y)| distance(capture.get_pixel(x, y), target) < 40)
            };

        let offset_of =
            |needle: &str, char_ix: usize| -> usize { sample.find(needle).unwrap() + char_ix };
        let brace_open = offset_of("() {", 3); // `{` depth 0
        let bracket_open = offset_of("[", 0); // `[` depth 1
        let paren_open = offset_of("[(", 1); // `(` depth 2
        let unmatched_close = sample.len() - 1; // trailing `]`

        let bounds_of = |cx: &mut HeadlessAppContext, offset: usize| -> Bounds<Pixels> {
            cx.update_window(handle, |_, _, cx| {
                state
                    .read(cx)
                    .range_to_bounds(&(offset..offset + 1))
                    .unwrap_or_else(|| panic!("missing bounds for offset {offset}"))
            })
            .unwrap()
        };

        // Off by default: none of the custom bracket palette colors appear on the brackets.
        let off = Capture::take(&mut cx, handle);
        let b_depth1 = bounds_of(&mut cx, bracket_open);
        assert!(
            !has_color_in_bounds(&off, b_depth1, depth1),
            "{mode:?}: bracket should not use depth-1 color while off"
        );

        // Turn on at runtime and verify each bracket's painted glyph pixels.
        cx.update_window(handle, |_, window, cx| {
            state.update(cx, |state, cx| {
                state.set_bracket_pair_colors(true, window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();

        let on = Capture::take(&mut cx, handle);
        assert!(
            has_color_in_bounds(&on, bounds_of(&mut cx, brace_open), depth0),
            "{mode:?}: depth-0 `{{` should paint in syntax.function color"
        );
        assert!(
            has_color_in_bounds(&on, bounds_of(&mut cx, bracket_open), depth1),
            "{mode:?}: depth-1 `[` should paint in syntax.string color"
        );
        assert!(
            has_color_in_bounds(&on, bounds_of(&mut cx, paren_open), depth2),
            "{mode:?}: depth-2 `(` should paint in syntax.number color"
        );
        assert!(
            has_color_in_bounds(&on, bounds_of(&mut cx, unmatched_close), Rgba::from(error)),
            "{mode:?}: unmatched `]` should paint in error color"
        );
        #[cfg(feature = "tree-sitter-rust")]
        {
            let string_brace = offset_of("\"{\"", 1);
            let comment_paren = offset_of("// (", 3);
            for (label, offset) in [("string", string_brace), ("comment", comment_paren)] {
                let b = bounds_of(&mut cx, offset);
                let left = on.device(b.left());
                let right = on.device(b.right()).min(on.width as i32 - 1);
                let top = on.device(b.top());
                let bottom = on.device(b.bottom()).min(on.height as i32 - 1);
                for y in top..=bottom {
                    for x in left..=right {
                        assert_eq!(
                            on.get_pixel(x, y),
                            off.get_pixel(x, y),
                            "{mode:?}: bracket in {label} changed pixel at ({x}, {y})"
                        );
                    }
                }
            }
        }
    }

    /// Editing either end of a Rust block comment updates colors across chunks.
    #[cfg(feature = "tree-sitter-rust")]
    fn bracket_pair_colors_follow_multichunk_comment_edits() {
        use gpui_kit::EntityInputHandler as _;

        let mut cx = context(Arc::new(Assets));
        let depth1 = Rgba::from(gpui_kit::rgb(0xf20df2)); // magenta
        let error = hsla(0.0, 0.95, 0.50, 1.); // red
        cx.update(|cx| {
            Theme::change(ThemeMode::Light, None, cx);
            Theme::update(cx, |theme| {
                set_bracket_test_palette(theme, "#dfad06", "#f20df2", "#07b3ee", error);
            });
            Theme::sync_base(cx);
        });

        let header = "fn main() {\n    /*\n    call(123);\n";
        let body = "    let x = 1;\n".repeat(550);
        let sample = format!("{header}{body}");
        let call_open = header.find("(123)").unwrap();
        let eof = sample.len();

        let editor_slot: Rc<std::cell::RefCell<Option<Entity<EditorState>>>> = Default::default();
        let slot_for_build = editor_slot.clone();
        let handle = open_window(&mut cx, (520., 220.), move |window, cx| {
            let state = cx.new(|cx| {
                EditorState::new(window, cx)
                    .language("rust")
                    .match_brackets(false)
                    .bracket_pair_colors(true)
                    .default_value(sample)
            });
            *slot_for_build.borrow_mut() = Some(state.clone());
            BracketColorHost { state }
        });
        let state = editor_slot.borrow().clone().unwrap();

        let settle = |cx: &mut HeadlessAppContext| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.advance_clock(std::time::Duration::from_millis(250));
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
            })
            .unwrap();
        };
        let has_color_in_bounds =
            |capture: &Capture, bounds: Bounds<Pixels>, color: Rgba| -> bool {
                let target = [color.r, color.g, color.b].map(|c| (c * 255.).round() as i32);
                let left = capture.device(bounds.left()).saturating_sub(1);
                let right = (capture.device(bounds.right()) + 1).min(capture.width as i32 - 1);
                let top = capture.device(bounds.top()).saturating_sub(1);
                let bottom = (capture.device(bounds.bottom()) + 1).min(capture.height as i32 - 1);
                (top..=bottom)
                    .flat_map(|y| (left..=right).map(move |x| (x, y)))
                    .any(|(x, y)| distance(capture.get_pixel(x, y), target) < 40)
            };
        let bounds_of = |cx: &mut HeadlessAppContext, offset: usize| -> Bounds<Pixels> {
            cx.update_window(handle, |_, _, cx| {
                state
                    .read(cx)
                    .range_to_bounds(&(offset..offset + 1))
                    .unwrap_or_else(|| panic!("missing bounds for offset {offset}"))
            })
            .unwrap()
        };

        settle(&mut cx);
        let before_close = Capture::take(&mut cx, handle);
        let call_bounds = bounds_of(&mut cx, call_open);
        assert!(
            has_color_in_bounds(&before_close, call_bounds, depth1),
            "unclosed `/*` leaves `call(123)` in code, so `(` must paint in depth-1 magenta"
        );

        // Append `*/` in a much later chunk (> 8 KiB downstream) while keeping
        // the viewport at the top so `call(123)` stays visible.
        cx.update_window(handle, |_, window, cx| {
            state.update(cx, |state, cx| {
                state.set_selected_range(eof..eof, cx);
                state.replace_text_in_range(None, "*/\n}\n", window, cx);
                state.set_selected_range(0..0, cx);
            });
        })
        .unwrap();
        settle(&mut cx);
        let after_close = Capture::take(&mut cx, handle);
        assert!(
            !has_color_in_bounds(&after_close, bounds_of(&mut cx, call_open), depth1),
            "closing `*/` at EOF must invalidate chunk 0 so `call(123)` stops painting in depth-1 magenta"
        );

        // Deleting `*/` at EOF reopens the comment and restores depth-1 magenta.
        cx.update_window(handle, |_, window, cx| {
            state.update(cx, |state, cx| {
                state.set_selected_range(eof..eof + 2, cx);
                state.replace_text_in_range(None, "", window, cx);
                state.set_selected_range(0..0, cx);
            });
        })
        .unwrap();
        settle(&mut cx);
        let after_reopen = Capture::take(&mut cx, handle);
        assert!(
            has_color_in_bounds(&after_reopen, bounds_of(&mut cx, call_open), depth1),
            "deleting `*/` at EOF must restore depth-1 magenta on `call(123)`"
        );

        // The first chunk boundary leaves the outer comment, but the second
        // stays inside the inner one. The call after it becomes code again.
        let body = "    let x = 1;\n".repeat(300);
        let sample =
            format!("fn main() {{\n    /*\n{body}/* inner\n{body}*/\n    call(123);\n// */\n}}\n");
        let outer = sample.find("/*").unwrap();
        let call = sample.find("(123)").unwrap();
        let caret = call + "(123);".len();
        cx.update_window(handle, |_, window, cx| {
            state.update(cx, |state, cx| {
                state.set_value(sample, window, cx);
                state.set_selected_range(caret..caret, cx);
            });
        })
        .unwrap();
        settle(&mut cx);
        for (opener, colored) in [("//", true), ("/*", false)] {
            cx.update_window(handle, |_, window, cx| {
                state.update(cx, |state, cx| {
                    state.set_selected_range(outer..outer + 2, cx);
                    state.replace_text_in_range(None, opener, window, cx);
                    state.set_selected_range(caret..caret, cx);
                });
            })
            .unwrap();
            settle(&mut cx);
            let capture = Capture::take(&mut cx, handle);
            assert_eq!(
                has_color_in_bounds(&capture, bounds_of(&mut cx, call), depth1),
                colored,
                "call after the inner block comment with outer opener {opener}"
            );
        }
    }

    pub fn run() {
        println!("running gutter_lane_contains_digits_wider_than_plus");
        gutter_lane_contains_digits_wider_than_plus();
        println!("passed gutter_lane_contains_digits_wider_than_plus");
        println!("running gutter_labels_ignore_body_decorations");
        gutter_labels_ignore_body_decorations();
        println!("passed gutter_labels_ignore_body_decorations");
        println!("running gutter_baselines_stay_fixed_when_line_contents_change");
        gutter_baselines_stay_fixed_when_line_contents_change();
        println!("passed gutter_baselines_stay_fixed_when_line_contents_change");
        println!("running pixels_detect_missing_check_even_when_checked_state_is_correct");
        pixels_detect_missing_check_even_when_checked_state_is_correct();
        println!("passed pixels_detect_missing_check_even_when_checked_state_is_correct");
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            println!("running checkbox_release_repaints_the_controlled_value ({mode:?})");
            checkbox_release_repaints_the_controlled_value(mode);
            println!("passed checkbox_release_repaints_the_controlled_value ({mode:?})");
        }
        println!("running pixels_detect_missing_input_text_even_when_value_is_correct");
        pixels_detect_missing_input_text_even_when_value_is_correct();
        println!("passed pixels_detect_missing_input_text_even_when_value_is_correct");
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            println!("running hovering_a_link_takes_the_link_hover_color ({mode:?})");
            hovering_a_link_takes_the_link_hover_color(mode);
            println!("passed hovering_a_link_takes_the_link_hover_color ({mode:?})");
        }
        println!("running a_lone_image_takes_its_height");
        a_lone_image_takes_its_height();
        println!("passed a_lone_image_takes_its_height");
        println!("running wrapped_cjk_with_inline_code_stays_within_the_wrap_width");
        wrapped_cjk_with_inline_code_stays_within_the_wrap_width();
        println!("passed wrapped_cjk_with_inline_code_stays_within_the_wrap_width");
        println!("running selected_text_stays_over_an_opaque_selection");
        selected_text_stays_over_an_opaque_selection();
        println!("passed selected_text_stays_over_an_opaque_selection");
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            println!("running focus_lines_stay_off_content_and_contrast_with_fills ({mode:?})");
            focus_lines_stay_off_content_and_contrast_with_fills(mode);
            println!("passed focus_lines_stay_off_content_and_contrast_with_fills ({mode:?})");
        }
        println!("running clicking_a_button_draws_no_focus_line");
        clicking_a_button_draws_no_focus_line();
        println!("passed clicking_a_button_draws_no_focus_line");
        println!("running menu_separator_is_one_line_at_any_radius");
        menu_separator_is_one_line_at_any_radius();
        println!("passed menu_separator_is_one_line_at_any_radius");
        println!("running menu_highlight_is_the_keyboard_cursor");
        menu_highlight_is_the_keyboard_cursor();
        println!("passed menu_highlight_is_the_keyboard_cursor");
        println!("running list_selection_is_the_keyboard_cursor");
        list_selection_is_the_keyboard_cursor();
        println!("passed list_selection_is_the_keyboard_cursor");
        for focus_ring in [false, true] {
            println!("running table_shows_keyboard_focus_only (focus_ring = {focus_ring})");
            table_shows_keyboard_focus_only(focus_ring);
            println!("passed table_shows_keyboard_focus_only (focus_ring = {focus_ring})");
        }
        println!("running header_background_follows_rounded_corners");
        header_background_follows_rounded_corners();
        println!("passed header_background_follows_rounded_corners");
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            println!("running bracket_pair_colors_paint_nested_and_unmatched_brackets ({mode:?})");
            bracket_pair_colors_paint_nested_and_unmatched_brackets(mode);
            println!("passed bracket_pair_colors_paint_nested_and_unmatched_brackets ({mode:?})");
        }
        #[cfg(feature = "tree-sitter-rust")]
        {
            println!("running bracket_pair_colors_follow_multichunk_comment_edits");
            bracket_pair_colors_follow_multichunk_comment_edits();
            println!("passed bracket_pair_colors_follow_multichunk_comment_edits");
        }
        let passed = if cfg!(feature = "tree-sitter-rust") {
            19
        } else {
            18
        };
        println!("rendering: {passed} passed (real offscreen renderer)");
    }
}
