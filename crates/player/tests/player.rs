//! Headless UI test of `VideoPlayer`: GPUI's real offscreen renderer (Metal on macOS, WGPU on
//! Linux), gpui-kit's test helpers for clicks / drags / keys through real hit testing, and two
//! fixtures: a clip (6 s, 640x480 HEVC, limited-range BT.601) and two tracks of two files each
//! (fixtures/make_tracks.py: each frame shows its timeline index in binary stripes, so the test
//! reads off the screen which frame each tile shows).
//!
//! cargo test -p gpui-player --features test-support --test player
//!
//! The decoder runs on its own thread in real time, so each wait polls real time and drains
//! GPUI's test dispatcher. Screenshots go to target/gpui-player-test/ for a person to look at.

fn main() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    ui::run();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    println!("player: skipped; GPUI has no headless renderer on this platform");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod ui {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, Theme, ThemeMode};
    use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{
        AnyWindowHandle, AppContext as _, Bounds, Context, Entity, Focusable as _,
        HeadlessAppContext, IntoElement, MouseButton, ParentElement as _, Pixels, Point, Render,
        Rgba, Styled as _, Window, WindowBounds, WindowOptions, div, point, px, size,
    };
    use gpui_player::{Chunk, HwKind, Track, VideoPlayer, VideoState};
    use gpui_player_core::{FileDecoder, FrameData, Output};

    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/testsrc2_640x480_6s.mp4"
    );
    const TRACKS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tracks");
    const DURATION: f64 = 6.0;
    const FRAME: f64 = 1.0 / 30.0;

    /// The two-track fixture: `cam_b` starts 0.1 s after `cam_a`, each in two files.
    fn two_tracks() -> Vec<Track> {
        let track = |name: &str, starts: [f64; 2]| Track {
            name: name.into(),
            chunks: vec![
                Chunk {
                    path: format!("{TRACKS}/{name}-0.mp4").into(),
                    start: starts[0],
                    end: Some(starts[1]),
                },
                Chunk {
                    path: format!("{TRACKS}/{name}-1.mp4").into(),
                    start: starts[1],
                    end: Some(4.0),
                },
            ],
        };
        vec![track("cam_a", [0.0, 2.0]), track("cam_b", [0.1, 2.1])]
    }

    struct Host {
        video: Entity<VideoState>,
        size: Size,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(VideoPlayer::new(&self.video).with_size(self.size))
        }
    }

    #[derive(Clone, Copy)]
    enum Pointer {
        Move(Point<Pixels>, Option<MouseButton>),
        Down(Point<Pixels>),
        Up(Point<Pixels>),
    }

    struct Ui {
        cx: HeadlessAppContext,
        window: AnyWindowHandle,
        video: Entity<VideoState>,
        width: f32,
    }

    impl Ui {
        fn open(mode: ThemeMode, w: f32, h: f32, player: Size, zero_copy: bool) -> Self {
            Self::open_tracks(vec![Track::file(FIXTURE)], mode, w, h, player, zero_copy)
        }

        fn open_tracks(
            tracks: Vec<Track>,
            mode: ThemeMode,
            w: f32,
            h: f32,
            player: Size,
            zero_copy: bool,
        ) -> Self {
            let mut cx = HeadlessAppContext::with_platform(
                gpui_kit::platform::current_platform(true).text_system(),
                Arc::new(gpui_kit::assets::Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                gpui_player::init(cx);
                Theme::change(mode, None, cx);
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Default::default(),
                    size: size(px(w), px(h)),
                })),
                focus: true,
                show: false,
                ..Default::default()
            };
            let (window, host) = cx
                .update(|cx| {
                    gpui_kit::open_window(options, cx, |window, cx| {
                        let video = cx.new(VideoState::new);
                        video.update(cx, |v, cx| {
                            v.set_zero_copy(zero_copy);
                            v.open_tracks(tracks, HwKind::platform_defaults(), cx)
                                .expect("open the fixture");
                        });
                        let focus = video.read(cx).focus_handle(cx);
                        window.focus(&focus, cx);
                        cx.new(|_| Host {
                            video,
                            size: player,
                        })
                    })
                })
                .expect("open a headless window");
            let video = cx.update(|cx| host.read(cx).video.clone());
            let mut ui = Self {
                cx,
                window,
                video,
                width: w,
            };
            ui.wait("the first frames", |v| {
                (0..v.track_count()).all(|i| v.frame_pts(i).is_some())
            });
            ui
        }

        /// Polls (real time: the decoder thread) until `cond` holds, drawing frames meanwhile.
        fn wait(&mut self, what: &str, cond: impl Fn(&VideoState) -> bool) {
            let t0 = Instant::now();
            loop {
                self.cx.run_until_parked();
                self.cx
                    .update_window(self.window, |_, window, cx| window.render_frame(cx))
                    .unwrap();
                let video = self.video.clone();
                if self.cx.update(|cx| cond(video.read(cx))) {
                    return;
                }
                assert!(
                    t0.elapsed() < Duration::from_secs(5),
                    "timed out waiting for {what}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn state<R>(&mut self, f: impl FnOnce(&VideoState) -> R) -> R {
            let video = self.video.clone();
            self.cx.update(|cx| f(video.read(cx)))
        }

        fn bounds_of(&mut self, label: &str) -> Bounds<Pixels> {
            self.cx
                .update_window(self.window, |_, window, cx| {
                    window.render_frame(cx);
                    window.find_by_label(label).bounds()
                })
                .unwrap()
        }

        fn has(&mut self, label: &str) -> bool {
            self.cx
                .update_window(self.window, |_, window, cx| {
                    window.render_frame(cx);
                    window.try_find_by_label(label).is_some()
                })
                .unwrap()
        }

        /// One pointer event per window update, as the OS delivers them: entity events (the
        /// slider's Change / Release) reach their subscribers when an update ends, so batching
        /// steps in one update would let a render run before the player hears of the drag.
        fn pointer(&mut self, step: Pointer) {
            self.cx
                .update_window(self.window, |_, window, cx| match step {
                    Pointer::Move(p, held) => window.pointer_move(p, held, cx),
                    Pointer::Down(p) => window.pointer_down(p, MouseButton::Left, cx),
                    Pointer::Up(p) => window.pointer_up(p, MouseButton::Left, cx),
                })
                .unwrap();
            self.cx.run_until_parked();
        }

        fn click_at(&mut self, p: Point<Pixels>) {
            self.pointer(Pointer::Move(p, None));
            self.pointer(Pointer::Down(p));
            self.pointer(Pointer::Up(p));
        }

        fn click(&mut self, label: &str) {
            let c = self.bounds_of(label).center();
            self.click_at(c);
        }

        /// A point on the timeline track at `frac` of its width.
        fn on_slider(&mut self, frac: f32) -> Point<Pixels> {
            let b = self
                .cx
                .update_window(self.window, |_, window, cx| {
                    window.render_frame(cx);
                    window.find("timeline").bounds()
                })
                .unwrap();
            point(b.left() + b.size.width * frac, b.center().y)
        }

        fn press(&mut self, key: &str) {
            self.cx
                .update_window(self.window, |_, window, cx| window.press(key, cx))
                .unwrap();
        }

        fn screenshot(&mut self, name: &str) -> image::RgbaImage {
            self.cx
                .update_window(self.window, |_, window, cx| window.render_frame(cx))
                .unwrap();
            let img = self
                .cx
                .capture_screenshot(self.window)
                .expect("offscreen rendering");
            let dir =
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/gpui-player-test");
            std::fs::create_dir_all(&dir).unwrap();
            img.save(dir.join(format!("{name}.png"))).unwrap();
            img
        }

        fn seek(&mut self, t: f64) {
            let video = self.video.clone();
            self.cx.update(|cx| video.update(cx, |v, cx| v.seek(t, cx)));
        }

        /// The timeline index a two-track fixture tile shows, read from its stripes on screen.
        fn shown_index(&mut self, img: &image::RgbaImage, track: usize) -> u32 {
            let r = self.state(|v| v.picture_bounds(track).expect("painted"));
            let scale = img.width() as f32 / self.width;
            let y = (f32::from(r.center().y) * scale) as u32;
            (0..8)
                .map(|bit| {
                    let x = f32::from(r.left())
                        + f32::from(r.size.width) * (bit as f32 * 40.0 + 20.0) / 320.0;
                    let lum = img.get_pixel((x * scale) as u32, y).0[1];
                    u32::from(lum > 128) << bit
                })
                .sum()
        }

        fn close(mut self) {
            let video = self.video.clone();
            self.cx.update(|cx| video.update(cx, |v, _| v.close()));
        }
    }

    fn near(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    fn check(name: &str, ok: bool, detail: String) {
        println!("{} {name}: {detail}", if ok { "PASS" } else { "FAIL" });
        assert!(ok, "{name}: {detail}");
    }

    /// Buttons, keys and the slider (click and drag) drive playback; the end shows Replay.
    fn controls() {
        let mut ui = Ui::open(ThemeMode::Dark, 800., 700., Size::Medium, true);
        ui.screenshot("controls-0-playing");

        ui.click("Pause");
        ui.wait("pause", |v| !v.status().playing);
        let p0 = ui.state(|v| v.position());
        check(
            "pause button",
            ui.has("Play"),
            format!("paused at {p0:.3} s, the button now says Play"),
        );

        ui.click("Forward 5 s");
        ui.wait("+5 s", move |v| {
            near(v.position(), p0 + 5.0, FRAME) && v.stats().shown > 0
        });
        let p1 = ui.state(|v| v.position());
        check(
            "forward button",
            near(p1, p0 + 5.0, FRAME),
            format!("{p0:.3} -> {p1:.3} s"),
        );

        ui.press("left");
        ui.wait("-5 s", move |v| near(v.position(), p0, FRAME));
        let p2 = ui.state(|v| v.position());
        check(
            "left key",
            near(p2, p0, FRAME),
            format!("{p1:.3} -> {p2:.3} s"),
        );

        let at = ui.on_slider(0.5);
        ui.click_at(at);
        // the clock jumps to the target at once; the frame there follows from the decoder
        ui.wait("slider click", |v| {
            near(v.position(), DURATION * 0.5, 0.25)
                && v.frame_pts(0).is_some_and(|t| near(t, v.position(), FRAME))
        });
        let (p3, shown) = ui.state(|v| (v.position(), v.frame_pts(0).unwrap_or(f64::NAN)));
        check(
            "slider click at 50%",
            near(p3, 3.0, 0.25),
            format!("position {p3:.3} s, frame at {shown:.3} s on screen"),
        );
        ui.screenshot("controls-1-seek-50");

        let (a, b) = (ui.on_slider(0.2), ui.on_slider(0.8));
        // a real drag is many moves; the first one starts GPUI's drag, the rest move the value
        ui.pointer(Pointer::Move(a, None));
        ui.pointer(Pointer::Down(a));
        let mut scrubbing_mid = f64::NAN;
        for i in 1..=10 {
            let p = point(a.x + (b.x - a.x) * (i as f32 / 10.0), a.y);
            ui.pointer(Pointer::Move(p, Some(MouseButton::Left)));
            if i == 5 {
                // halfway (50%): the preview seek has landed there
                ui.wait("the mid-drag preview", |v| {
                    near(v.position(), DURATION * 0.5, 0.35)
                });
                scrubbing_mid = ui.state(|v| v.position());
            }
        }
        ui.pointer(Pointer::Up(b));
        ui.wait("slider drag", |v| near(v.position(), DURATION * 0.8, 0.25));
        let p4 = ui.state(|v| v.position());
        check(
            "slider drag 20% -> 80%",
            near(scrubbing_mid, 3.0, 0.35) && near(p4, 4.8, 0.25),
            format!("mid-drag {scrubbing_mid:.3} s, released at {p4:.3} s"),
        );

        let end = ui.on_slider(0.97);
        ui.click_at(end);
        ui.click("Play");
        ui.wait("the end", |v| v.status().ended);
        check(
            "end of stream",
            ui.has("Replay"),
            format!(
                "ended at {:.3} s, the button says Replay",
                ui.state(|v| v.position())
            ),
        );
        ui.screenshot("controls-2-ended");

        ui.click("Replay");
        ui.wait("replay", |v| v.status().playing && v.position() < 1.0);
        check(
            "replay restarts",
            true,
            format!("playing from {:.3} s", ui.state(|v| v.position())),
        );

        ui.press("space");
        ui.wait("space pauses", |v| !v.status().playing);
        check("space key", true, "paused".into());
        ui.close();
    }

    /// The painted picture matches the decoder's own CPU (BT.601) frame, letterboxed, through the
    /// zero-copy surface and through the BGRA image path.
    fn picture(zero_copy: bool) {
        let name = if zero_copy {
            "picture-surface"
        } else {
            "picture-image"
        };
        let mut ui = Ui::open(ThemeMode::Dark, 800., 700., Size::Medium, zero_copy);
        ui.click("Pause");
        ui.wait("pause", |v| !v.status().playing);
        let video = ui.video.clone();
        ui.cx.update(|cx| video.update(cx, |v, cx| v.seek(2.0, cx)));
        // frame_pts, not position: position shows a seek's target before its frame arrives
        ui.wait("the frame at 2 s", |v| {
            v.frame_pts(0).is_some_and(|t| near(t, 2.0, 0.001)) && v.picture_bounds(0).is_some()
        });
        let surfaces = ui.state(|v| v.stats().surfaces);
        let r = ui.state(|v| v.picture_bounds(0).unwrap());
        let img = ui.screenshot(name);

        // reference: the same frame decoded on the CPU
        let mut d = FileDecoder::open_with(FIXTURE, &[HwKind::None], Output::Bgra).unwrap();
        d.seek(2.0).unwrap();
        let f = d.next_frame().unwrap().unwrap();
        let FrameData::Bgra(bgra) = &f.data else {
            panic!("bgra expected")
        };
        let (fw, fh) = (f.width as usize, f.height as usize);

        let scale = img.width() as f32 / 800.0;
        let dev = |v: Pixels| (f32::from(v) * scale) as u32;
        let (x0, y0, x1, y1) = (dev(r.left()), dev(r.top()), dev(r.right()), dev(r.bottom()));
        let (mut diff, mut n) = (0u64, 0u64);
        for y in (y0 + 2..y1.saturating_sub(2)).step_by(3) {
            for x in (x0 + 2..x1.saturating_sub(2)).step_by(3) {
                let px = img.get_pixel(x, y).0;
                let sx = ((x - x0) as f32 / (x1 - x0) as f32 * fw as f32) as usize;
                let sy = ((y - y0) as f32 / (y1 - y0) as f32 * fh as f32) as usize;
                let o = (sy.min(fh - 1) * fw + sx.min(fw - 1)) * 4;
                let refp = [bgra[o + 2], bgra[o + 1], bgra[o]];
                for c in 0..3 {
                    diff += (px[c] as i32 - refp[c] as i32).unsigned_abs() as u64;
                }
                n += 3;
            }
        }
        let mad = diff as f64 / n as f64;
        // the bars beside / above the picture are the video area's black
        let bar = if x0 > 4 {
            img.get_pixel(x0 / 2, (y0 + y1) / 2).0
        } else {
            img.get_pixel((x0 + x1) / 2, y0 / 2).0
        };
        let aspect = f32::from(r.size.width) / f32::from(r.size.height);
        check(
            name,
            mad < 8.0
                && bar[0] < 8
                && bar[1] < 8
                && bar[2] < 8
                && (aspect - 4.0 / 3.0).abs() < 0.01
                && (surfaces > 0) == (zero_copy && cfg!(target_os = "macos")),
            format!(
                "mean abs diff vs CPU decode {mad:.2}/255 over {} px, picture {r:?} aspect {aspect:.3}, bar {bar:?}, surfaces {surfaces}",
                n / 3
            ),
        );
        ui.close();
    }

    /// Small (tiles) is one compact row without skip buttons; themes colour the controls.
    fn sizes_and_themes() {
        let mut ui = Ui::open(ThemeMode::Dark, 480., 360., Size::Small, true);
        let seek = ui.on_slider(1.0);
        let compact = !ui.has("Back 5 s") && !ui.has("Forward 5 s") && ui.has("Pause");
        ui.screenshot("size-small-dark");
        check(
            "small size",
            compact,
            format!("no skip buttons, timeline ends at {seek:?}"),
        );
        ui.close();

        for (mode, name) in [
            (ThemeMode::Light, "theme-light"),
            (ThemeMode::Dark, "theme-dark"),
        ] {
            let mut ui = Ui::open(mode, 800., 700., Size::Medium, true);
            ui.click("Pause");
            ui.wait("pause", |v| !v.status().playing);
            let img = ui.screenshot(name);
            let bg = ui.cx.update(|cx| Rgba::from(cx.theme().background));
            let expect = [bg.r, bg.g, bg.b].map(|c| (c * 255.0).round() as i32);
            // just inside the controls bar, at the bottom-right corner
            let p = img.get_pixel(img.width() - 4, img.height() - 4).0;
            let ok = (0..3).all(|c| (p[c] as i32 - expect[c]).abs() <= 3);
            check(
                name,
                ok,
                format!(
                    "controls background {:?}, theme background {expect:?}",
                    &p[..3]
                ),
            );
            ui.close();
        }
    }

    /// Two tracks in a grid, on one clock: seeks across file boundaries and before a track
    /// starts show the right frame in each tile (read off the screen), playing through
    /// the boundaries keeps them in step, and the end shows Replay.
    fn two_tracks_in_step() {
        let mut ui = Ui::open_tracks(
            two_tracks(),
            ThemeMode::Dark,
            800.,
            400.,
            Size::Medium,
            true,
        );
        let names = ui.state(|v| {
            (0..v.track_count())
                .filter_map(|i| v.track_name(i))
                .collect::<Vec<_>>()
        });
        let dur = ui.state(|v| v.duration().unwrap_or(0.0));
        check(
            "tracks open",
            names == ["cam_a", "cam_b"] && near(dur, 4.0, 0.001),
            format!("tracks {names:?}, duration {dur:.3} s"),
        );
        ui.click("Pause");
        ui.wait("pause", |v| !v.status().playing);

        // the frame showing at t: the last at or before it; cam_b's first before it starts (g 3)
        let expect = |t: f64| {
            (
                (t * 30.0 + 1e-6).floor().min(119.0) as u32,
                ((t * 30.0 + 1e-6).floor().clamp(3.0, 119.0)) as u32,
            )
        };
        for (t, name) in [
            (0.05, "before cam_b starts"),
            (1.98, "end of cam_a's first file"),
            (2.02, "cam_a's second file, cam_b's first"),
            (2.12, "both in their second file"),
            (dur, "the end"),
        ] {
            ui.seek(t);
            let (a, b) = expect(t);
            ui.wait(name, move |v| {
                v.frame_pts(0)
                    .is_some_and(|p| near(p * 30.0, a as f64, 0.1))
                    && v.frame_pts(1)
                        .is_some_and(|p| near(p * 30.0, b as f64, 0.1))
            });
            let img = ui.screenshot(&format!("tracks-seek-{t:.2}"));
            let shown = (ui.shown_index(&img, 0), ui.shown_index(&img, 1));
            check(
                &format!("seek to {t:.2} s ({name})"),
                shown == (a, b),
                format!("tiles show frames {shown:?}, expected ({a}, {b})"),
            );
        }

        // play through both tracks' file boundaries (2.0 s and 2.1 s): the tiles stay in step
        ui.seek(1.7);
        ui.wait("the frames at 1.7 s", |v| {
            (0..2).all(|i| v.frame_pts(i).is_some_and(|p| near(p, 1.7, 0.001)))
        });
        ui.click("Play");
        let (mut samples, mut apart, mut worst, mut behind) = (0, 0, 0, 0.0_f64);
        let (mut lo, mut hi) = (u32::MAX, 0);
        while ui.state(|v| v.position()) < 2.6 {
            // the clock when the frame is drawn: a capture can take longer than a frame
            let clock = ui.state(|v| v.position());
            let img = ui.screenshot("tracks-playing");
            let (a, b) = (ui.shown_index(&img, 0), ui.shown_index(&img, 1));
            samples += 1;
            apart += usize::from(a != b);
            worst = worst.max(a.abs_diff(b));
            behind = behind.max(clock * 30.0 - a as f64);
            (lo, hi) = (lo.min(a), hi.max(a));
        }
        // Each track's thread releases its frame on its own, so a draw that lands between two
        // releases shows the tiles one frame apart; never more, and not most of the time.
        check(
            "play across the file boundaries",
            samples >= 5
                && worst <= 1
                && apart * 2 <= samples
                && behind < 3.0
                && lo < 60
                && hi > 64,
            format!(
                "{samples} screenshots, frames {lo}..{hi}: tiles apart in {apart} (by at most {worst}), at most {behind:.1} frames behind the clock"
            ),
        );

        ui.seek(dur - 0.3);
        ui.wait("the end", |v| v.status().ended);
        let img = ui.screenshot("tracks-ended");
        let shown = (ui.shown_index(&img, 0), ui.shown_index(&img, 1));
        check(
            "tracks end",
            ui.has("Replay") && shown == (119, 119),
            format!("tiles show frames {shown:?}, the button says Replay"),
        );
        ui.click("Replay");
        ui.wait("replay", |v| v.status().playing && v.position() < 1.0);
        check(
            "tracks replay",
            true,
            format!("playing from {:.3} s", ui.state(|v| v.position())),
        );
        ui.close();
    }

    pub fn run() {
        two_tracks_in_step();
        controls();
        picture(true);
        picture(false);
        sizes_and_themes();
        println!("player: all checks passed; screenshots in target/gpui-player-test/");
    }
}
