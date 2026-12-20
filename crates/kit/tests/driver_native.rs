//! Drives a real application in a child process through `GPUI_KIT_DRIVER=stdin`
//! and checks that the user's session is left alone: the system pointer does
//! not move, the frontmost application does not change, and the driven
//! application never becomes active, even when it asks to.
//!
//! Needs a macOS desktop session. Run it explicitly:
//! `cargo test -p gpui-kit --features driver --test driver_native`.

fn main() {
    #[cfg(target_os = "macos")]
    native::main();
    #[cfg(not(target_os = "macos"))]
    println!("driver_native: skipped; activation and pointer checks are macOS-specific");
}

#[cfg(target_os = "macos")]
mod native {
    use gpui_kit::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
        Window, WindowOptions,
        component::{
            ActiveTheme as _,
            button::Button,
            input::{Input, InputState},
        },
        div, px, rgb,
    };
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEvent, NSWorkspace};
    use serde_json::Value;
    use std::{
        io::{BufRead as _, BufReader, Write as _},
        path::Path,
        process::{Command, Stdio},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };

    const CHILD: &str = "--driver-native-child";
    const MARKER: u32 = 0x2080d0;

    struct Form {
        name: Entity<InputState>,
    }

    impl Render for Form {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().size(px(50.)).bg(rgb(MARKER)))
                .child(
                    Input::new(&self.name)
                        .id("name")
                        .aria_label("Name")
                        .w(px(240.)),
                )
                .child(
                    Button::new("activate")
                        .label("Activate")
                        .on_click(|_, window, cx| {
                            cx.activate(true);
                            window.activate_window();
                        }),
                )
                .child(Button::new("cover").label("Cover").on_click(|_, _, cx| {
                    // Opens at the same place, over the first window.
                    open(cx);
                }))
        }
    }

    fn open(cx: &mut gpui_kit::App) {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Form {
                name: cx.new(|cx| InputState::new(window, cx)),
            })
        })
        .detach();
    }

    fn is_active() -> bool {
        MainThreadMarker::new()
            .is_some_and(|main| NSApplication::sharedApplication(main).isActive())
    }

    fn policy() -> NSApplicationActivationPolicy {
        let main = MainThreadMarker::new().expect("the main thread");
        NSApplication::sharedApplication(main).activationPolicy()
    }

    fn run_child() {
        gpui_kit::application().run(|cx| {
            gpui_kit::init(cx);
            open(cx);
            cx.activate(true);
            cx.spawn(async move |cx| {
                let mut reported = false;
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(5))
                        .await;
                    let prohibited = policy() == NSApplicationActivationPolicy::Prohibited;
                    if !reported && (is_active() || !prohibited) {
                        eprintln!("became active={} prohibited={prohibited}", is_active());
                        reported = true;
                    }
                    if cx.update(|cx| cx.windows().is_empty()) {
                        break;
                    }
                }
            })
            .detach();
        });
    }

    fn mouse_location() -> (f64, f64) {
        let location = NSEvent::mouseLocation();
        (location.x, location.y)
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event: u32) -> f64;
    }

    /// Seconds since the hardware last moved the pointer. Warping or posting
    /// synthetic events does not count, so this tells the person using the
    /// machine apart from the driver.
    fn since_hardware_pointer_motion() -> f64 {
        const HID_SYSTEM_STATE: i32 = 1;
        // Mouse moved, left, right and other dragged.
        [5, 6, 7, 27]
            .into_iter()
            .map(|event| unsafe { CGEventSourceSecondsSinceLastEventType(HID_SYSTEM_STATE, event) })
            .fold(f64::INFINITY, f64::min)
    }

    fn frontmost() -> Option<i32> {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|app| app.processIdentifier())
    }

    /// The script, starting with `record start` and ending with `record stop`
    /// before `quit` when `ffmpeg` is available.
    fn script(dir: &Path, record: bool) -> Vec<String> {
        let shot = |name: &str| dir.join(name).display().to_string();
        let mut lines: Vec<String> = [
            "windows".to_string(),
            "click label:Name".into(),
            "type hello 中文".into(),
            "find id:name".into(),
            "click id:activate".into(),
            "wait 200".into(),
            "key cmd-a".into(),
            "type replaced".into(),
            "find id:name".into(),
            "click id:cover".into(),
            "wait 300".into(),
            "windows".into(),
            format!("screenshot '{}'", shot("covered.png")),
            "resize 400 300".into(),
            "frame 3".into(),
            "windows".into(),
            "quit".into(),
        ]
        .into();
        if record {
            lines.insert(0, format!("record start '{}' fps=20", shot("run.mp4")));
            lines.insert(lines.len() - 1, "record stop".into());
        }
        lines
    }

    fn has_ffmpeg() -> bool {
        Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    pub fn main() {
        if std::env::args().nth(1).as_deref() == Some(CHILD) {
            run_child();
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("gpui-kit-driver-native-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pointer = mouse_location();
        let front = frontmost();
        println!("before: pointer={pointer:?} frontmost={front:?}");

        let record = has_ffmpeg();
        let lines = script(&dir, record);
        // Replies to the fixed commands start after `record start`.
        let o = record as usize;
        let started = Instant::now();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg(CHILD)
            .env("GPUI_KIT_DRIVER", "stdin")
            .env("GPUI_KIT_DRIVER_SIZE", "480x360")
            .env_remove("GPUI_KIT_DRIVER_FOREGROUND")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the driven application");
        let child_pid = child.id() as i32;

        // Watch the frontmost application for the whole run.
        let done = Arc::new(AtomicBool::new(false));
        let watcher = thread::spawn({
            let done = done.clone();
            move || {
                let mut changes = Vec::new();
                while !done.load(Ordering::Relaxed) {
                    let now = frontmost();
                    if now != front && !changes.contains(&now) {
                        changes.push(now);
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                changes
            }
        });

        child
            .stdin
            .take()
            .unwrap()
            .write_all((lines.join("\n") + "\n").as_bytes())
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let replies = thread::spawn(move || {
            BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
                .collect::<Vec<_>>()
        });
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if started.elapsed() > Duration::from_secs(60) {
                child.kill().ok();
                break None;
            }
            thread::sleep(Duration::from_millis(20));
        };
        done.store(true, Ordering::Relaxed);
        let front_changes = watcher.join().unwrap();
        let replies = replies.join().unwrap();
        let mut stderr = String::new();
        std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut stderr).ok();
        let after_pointer = mouse_location();
        let after_front = frontmost();
        println!("after: pointer={after_pointer:?} frontmost={after_front:?}");
        println!("elapsed: {:.2?}", started.elapsed());
        for reply in &replies {
            println!("reply: {reply}");
        }
        if !stderr.trim().is_empty() {
            println!("child stderr:\n{stderr}");
        }

        let mut failures = Vec::new();
        let mut check = |ok: bool, what: String| {
            println!("{} {what}", if ok { "PASS" } else { "FAIL" });
            if !ok {
                failures.push(what);
            }
        };
        check(
            status.is_some_and(|status| status.success()),
            format!("the script finishes and the application exits 0 ({status:?})"),
        );
        let replies: Vec<Value> = replies
            .iter()
            .map(|line| serde_json::from_str(line).unwrap_or(Value::Null))
            .collect();
        check(
            replies.len() == lines.len(),
            format!("one reply per command ({})", replies.len()),
        );
        check(
            replies.iter().all(|reply| reply["ok"] == true),
            "every command succeeds".into(),
        );
        let user_moved = since_hardware_pointer_motion() < started.elapsed().as_secs_f64();
        if pointer != after_pointer && user_moved {
            println!("SKIP the system pointer did not move: the hardware moved it during the run");
        } else {
            check(
                pointer == after_pointer,
                "the system pointer did not move".into(),
            );
        }
        check(
            front == after_front && front != Some(child_pid),
            "the frontmost application is unchanged".into(),
        );
        check(
            !front_changes.contains(&Some(child_pid)),
            format!("the driven application was never frontmost ({front_changes:?})"),
        );
        check(
            !stderr.contains("became active"),
            "the driven application stayed inactive and background-only, even after activate"
                .into(),
        );
        if replies.len() == lines.len() {
            check(
                replies[o + 3]["elements"][0]["value"] == "hello 中文",
                "typing reaches the input of an inactive application".into(),
            );
            check(
                replies[o + 8]["elements"][0]["value"] == "replaced",
                "keystrokes still reach it after the application asked to activate".into(),
            );
            check(
                replies[o + 11]["windows"].as_array().map(Vec::len) == Some(2),
                "the covering window is registered too".into(),
            );
            let shot = image::open(dir.join("covered.png")).map(|image| image.to_rgba8());
            let scale = replies[o + 12]["scale"].as_f64().unwrap_or(1.) as f32;
            let marker = shot.as_ref().ok().map(|image| {
                let pixel = image
                    .get_pixel((40. * scale) as u32, (40. * scale) as u32)
                    .0;
                [pixel[0], pixel[1], pixel[2]]
            });
            let expected = [0x20, 0x80, 0xd0];
            check(
                marker.is_some_and(|pixel| {
                    pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 3)
                }),
                format!("a covered window still captures its own content ({marker:?})"),
            );
            let first = &replies[o + 15]["windows"][0];
            check(
                first["width"] == 400. && first["height"] == 300.,
                format!("resize changes the window ({first})"),
            );
            if record {
                let stopped = &replies[lines.len() - 2];
                let duration = stopped["duration_ms"].as_u64().unwrap_or(0);
                let frames = stopped["frames"].as_u64().unwrap_or(0);
                let written = std::fs::metadata(dir.join("run.mp4")).map_or(0, |m| m.len());
                check(
                    frames > 0 && written > 0 && duration.abs_diff(frames * 50) <= 50,
                    format!("ffmpeg writes a 20 fps recording ({stopped}, {written} bytes)"),
                );
            } else {
                println!("SKIP recording: ffmpeg is not on PATH");
            }
        }
        std::fs::remove_dir_all(&dir).ok();
        assert!(failures.is_empty(), "driver_native failures: {failures:#?}");
    }
}
