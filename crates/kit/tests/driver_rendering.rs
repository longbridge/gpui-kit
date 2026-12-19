//! The driver's screenshot, window and recording commands against GPUI's real
//! offscreen renderer: Metal on macOS or WGPU on Linux.
fn main() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    rendering::run();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    println!(
        "driver_rendering: skipped; GPUI does not supply a headless renderer on this platform"
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod rendering {
    use gpui_kit::{
        AnyWindowHandle, AppContext as _, Bounds, Context, HeadlessAppContext, Render, Rgba,
        Window, WindowBounds, WindowOptions,
        assets::Assets,
        component::{ActiveTheme, Theme, ThemeMode},
        div,
        driver::{Encoder, Recording, Session},
        prelude::*,
        px, rgb, size,
    };
    use image::RgbaImage;
    use serde_json::Value;
    use std::{
        path::PathBuf,
        sync::{Arc, Mutex},
        time::Duration,
    };

    const MARKER: u32 = 0xd02020;

    /// A theme-colored window with a fixed marker square, which the
    /// `toggle` element hides and shows.
    struct Canvas {
        marked: bool,
    }

    impl Render for Canvas {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .child(
                    div()
                        .id("toggle")
                        .test_support()
                        .absolute()
                        .left(px(100.))
                        .top(px(10.))
                        .size(px(40.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.marked = !this.marked;
                            cx.notify();
                        })),
                )
                .when(self.marked, |this| {
                    this.child(
                        div()
                            .absolute()
                            .left(px(10.))
                            .top(px(10.))
                            .size(px(50.))
                            .bg(rgb(MARKER)),
                    )
                })
        }
    }

    use gpui_kit::test::TestSupportExt as _;

    fn context() -> HeadlessAppContext {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(gpui_kit::init);
        cx.update(|cx| Theme::change(ThemeMode::Light, None, cx));
        cx
    }

    fn open(cx: &mut HeadlessAppContext) -> (AnyWindowHandle, Session) {
        let opening = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Default::default(),
                        size: size(px(320.), px(240.)),
                    })),
                    focus: false,
                    show: false,
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Canvas { marked: true }),
            )
        });
        cx.run_until_parked();
        let handle = cx
            .update(|cx| cx.windows().last().copied())
            .expect("the window is open");
        drop(opening);
        let mut session = Session::new();
        session.add_window(handle);
        (handle, session)
    }

    fn run_line(session: &mut Session, cx: &mut HeadlessAppContext, line: &str) -> Value {
        let reply = cx
            .update(|cx| session.execute(line, cx))
            .expect("a command line");
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["ok"], true, "{line}: {reply}");
        reply
    }

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("gpui-kit-driver-{}", std::process::id()))
            .join(name)
    }

    fn screenshot(
        session: &mut Session,
        cx: &mut HeadlessAppContext,
        name: &str,
    ) -> (RgbaImage, f32) {
        let path = scratch(name);
        let reply = run_line(session, cx, &format!("screenshot '{}'", path.display()));
        let image = image::open(&path).unwrap().to_rgba8();
        assert_eq!(
            (
                reply["width"].as_u64().unwrap(),
                reply["height"].as_u64().unwrap()
            ),
            (image.width() as u64, image.height() as u64)
        );
        (image, reply["scale"].as_f64().unwrap() as f32)
    }

    fn pixel(image: &RgbaImage, scale: f32, x: f32, y: f32) -> [u8; 3] {
        let pixel = image.get_pixel((x * scale) as u32, (y * scale) as u32).0;
        [pixel[0], pixel[1], pixel[2]]
    }

    fn color(rgba: Rgba) -> [u8; 3] {
        [rgba.r, rgba.g, rgba.b].map(|channel| (channel * 255.).round() as u8)
    }

    fn close(actual: [u8; 3], expected: [u8; 3]) -> bool {
        actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 3)
    }

    fn screenshots_show_what_input_changed() {
        let mut cx = context();
        let (_, mut session) = open(&mut cx);
        let background = cx.update(|cx| color(cx.theme().background.into()));
        let marker = color(rgb(MARKER));

        let (shown, scale) = screenshot(&mut session, &mut cx, "shown.png");
        assert!(close(pixel(&shown, scale, 35., 35.), marker));
        assert!(close(pixel(&shown, scale, 200., 200.), background));

        run_line(&mut session, &mut cx, "click id:toggle");
        let (hidden, _) = screenshot(&mut session, &mut cx, "hidden.png");
        assert!(close(pixel(&hidden, scale, 35., 35.), background));
    }

    fn resize_changes_the_captured_area() {
        let mut cx = context();
        let (_, mut session) = open(&mut cx);
        let reply = run_line(&mut session, &mut cx, "resize 200 150");
        assert_eq!(
            (reply["width"].as_f64(), reply["height"].as_f64()),
            (Some(200.), Some(150.))
        );
        run_line(&mut session, &mut cx, "frame");
        // The headless platform applies the size without a resize event, so
        // `windows` keeps the old viewport; the native test checks that.
        let (image, scale) = screenshot(&mut session, &mut cx, "resized.png");
        assert_eq!(
            (image.width(), image.height()),
            ((200. * scale) as u32, (150. * scale) as u32)
        );
    }

    fn appearance_switches_the_theme() {
        let mut cx = context();
        let (_, mut session) = open(&mut cx);
        let mut seen = Vec::new();
        for mode in ["dark", "light"] {
            run_line(&mut session, &mut cx, &format!("appearance {mode}"));
            let background = cx.update(|cx| color(cx.theme().background.into()));
            let (image, scale) = screenshot(&mut session, &mut cx, &format!("{mode}.png"));
            let painted = pixel(&image, scale, 200., 200.);
            assert!(
                close(painted, background),
                "{mode}: {painted:?} vs {background:?}"
            );
            seen.push(painted);
        }
        assert!(
            !close(seen[0], seen[1]),
            "dark and light backgrounds differ"
        );
    }

    #[derive(Default)]
    struct Written {
        size: Option<(u32, u32, u32)>,
        frames: Vec<[u8; 3]>,
        finished: bool,
    }

    struct FakeEncoder(Arc<Mutex<Written>>, u32);

    impl Encoder for FakeEncoder {
        fn begin(&mut self, width: u32, height: u32, fps: u32) -> gpui_kit::Result<()> {
            self.0.lock().unwrap().size = Some((width, height, fps));
            Ok(())
        }
        fn write_frame(&mut self, rgba: &[u8]) -> gpui_kit::Result<()> {
            let mut written = self.0.lock().unwrap();
            let width = written.size.unwrap().0 as usize;
            // The marker's center, in device pixels.
            let at = 35 * self.1 as usize;
            let offset = (at * width + at) * 4;
            written
                .frames
                .push([rgba[offset], rgba[offset + 1], rgba[offset + 2]]);
            Ok(())
        }
        fn finish(&mut self) -> gpui_kit::Result<()> {
            self.0.lock().unwrap().finished = true;
            Ok(())
        }
    }

    /// Frames captured from the window at uneven times become a constant-rate
    /// stream: a stall repeats the last frame, and later frames show new input.
    fn recording_fills_stalls_with_the_last_frame() {
        let mut cx = context();
        let (handle, mut session) = open(&mut cx);
        let capture = |cx: &mut HeadlessAppContext| cx.capture_screenshot(handle).unwrap();
        let first = capture(&mut cx);
        let scale = first.width() as f32 / 320.;
        let written = Arc::new(Mutex::new(Written::default()));
        let mut recording =
            Recording::new(Box::new(FakeEncoder(written.clone(), scale as u32)), 10);
        let ms = Duration::from_millis;
        recording.push(&first, ms(0)).unwrap();
        recording.push(&capture(&mut cx), ms(100)).unwrap();
        run_line(&mut session, &mut cx, "click id:toggle");
        // Capture stalled for 300ms after the click.
        recording.push(&capture(&mut cx), ms(420)).unwrap();
        let summary = recording.finish(ms(600)).unwrap();

        let written = written.lock().unwrap();
        assert_eq!(written.size, Some((first.width(), first.height(), 10)));
        assert!(written.finished);
        assert_eq!(summary.frames(), 6);
        assert_eq!(summary.duplicated(), 3);
        assert_eq!(summary.duration(), ms(600));
        let marker = color(rgb(MARKER));
        let marked: Vec<bool> = written.frames.iter().map(|&f| close(f, marker)).collect();
        assert_eq!(marked, vec![true, true, true, true, false, false]);
    }

    pub fn run() {
        let tests: [(&str, fn()); 4] = [
            (
                "screenshots_show_what_input_changed",
                screenshots_show_what_input_changed,
            ),
            (
                "resize_changes_the_captured_area",
                resize_changes_the_captured_area,
            ),
            (
                "appearance_switches_the_theme",
                appearance_switches_the_theme,
            ),
            (
                "recording_fills_stalls_with_the_last_frame",
                recording_fills_stalls_with_the_last_frame,
            ),
        ];
        for (name, test) in tests {
            println!("running {name}");
            test();
            println!("passed {name}");
        }
        std::fs::remove_dir_all(scratch("")).ok();
    }
}
