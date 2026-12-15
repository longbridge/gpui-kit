//! The running driver: a transport thread feeds lines to a main-thread loop.
use super::{
    activation,
    command::{VideoFormat, is_blank, parse_line},
    launch::{Build, FOREGROUND_VARIABLE, Launch, MODE_VARIABLE, Transport, is_set, launch},
    record::{FfmpegEncoder, Recording, RecordingSummary},
    reply::{Reply, error_line, is_error_line},
    session::{After, Session, pump_window},
};
use crate::{AnyWindowHandle, App, AsyncApp, Task};
use image::RgbaImage;
use smol::channel::{Receiver, Sender};
use std::{
    cell::{Cell, RefCell},
    io::{BufRead, Write},
    path::PathBuf,
    rc::Rc,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// Longest wait for a visible window to present before frames are completed
/// directly; inactive windows are throttled to about 30 frames per second.
const FRAME_TIMEOUT: Duration = Duration::from_millis(100);
const PUMP_INTERVAL: Duration = Duration::from_millis(16);
const QUIT_DELAY: Duration = Duration::from_millis(100);
const FIRST_WINDOW_TIMEOUT: Duration = Duration::from_secs(10);

thread_local! {
    static RUNTIME: RefCell<Option<Rc<Runtime>>> = const { RefCell::new(None) };
    static CHECKED: Cell<bool> = const { Cell::new(false) };
}

enum Request {
    Line(String, Sender<String>),
    /// Standard input ended.
    Finished,
}

enum Frame {
    Image(RgbaImage, Duration),
    Finish(Duration),
}

struct ActiveRecording {
    path: PathBuf,
    started: Instant,
    frames: mpsc::Sender<Frame>,
    writer: thread::JoinHandle<anyhow::Result<RecordingSummary>>,
    _capture: Task<()>,
}

struct Runtime {
    transport: Transport,
    session: RefCell<Session>,
    recording: RefCell<Option<ActiveRecording>>,
    failed: Cell<bool>,
}

/// Starts the driver the first time a window opens, if the build and the
/// environment ask for it.
pub(crate) fn start_once(cx: &mut App) {
    if CHECKED.with(|checked| checked.replace(true)) {
        return;
    }
    let mode = std::env::var(MODE_VARIABLE).ok();
    match launch(Build::CURRENT, mode.as_deref()) {
        Launch::Disabled => {}
        Launch::Refused => eprintln!(
            "gpui-kit driver: {MODE_VARIABLE} is ignored outside debug builds; \
             the `driver-in-release` feature lets a release build start it"
        ),
        Launch::Invalid(message) => eprintln!("gpui-kit driver: {message}"),
        Launch::Start(transport) => {
            if let Err(error) = start(transport, cx) {
                eprintln!("gpui-kit driver: {error}");
            }
        }
    }
}

pub(crate) fn is_running() -> bool {
    RUNTIME.with(|runtime| runtime.borrow().is_some())
}

pub(crate) fn add_window(window: AnyWindowHandle) {
    RUNTIME.with(|runtime| {
        if let Some(runtime) = runtime.borrow().as_ref() {
            runtime.session.borrow_mut().add_window(window);
        }
    });
}

fn start(transport: Transport, cx: &mut App) -> Result<(), String> {
    let (requests, incoming) = smol::channel::unbounded();
    match &transport {
        Transport::Stdin => spawn_stdin(requests),
        Transport::Socket(path) => {
            spawn_socket(path, requests)?;
            // A named pipe leaves no path behind: it ends with its handle.
            #[cfg(unix)]
            {
                let path = path.clone();
                cx.on_app_quit(move |_| {
                    let path = path.clone();
                    async move {
                        std::fs::remove_file(path).ok();
                    }
                })
                .detach();
            }
        }
    }
    if !is_set(std::env::var(FOREGROUND_VARIABLE).ok().as_deref()) {
        activation::set_background(true);
    }
    let runtime = Rc::new(Runtime {
        transport,
        session: RefCell::new(Session::new()),
        recording: RefCell::new(None),
        failed: Cell::new(false),
    });
    RUNTIME.with(|slot| *slot.borrow_mut() = Some(runtime.clone()));
    cx.spawn(async move |cx| runtime.serve(incoming, cx).await)
        .detach();
    Ok(())
}

fn request(requests: &Sender<Request>, line: String) -> Option<String> {
    let (reply, replied) = smol::channel::bounded(1);
    requests.send_blocking(Request::Line(line, reply)).ok()?;
    replied.recv_blocking().ok()
}

fn spawn_stdin(requests: Sender<Request>) {
    thread::Builder::new()
        .name("gpui-kit-driver".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if is_blank(&line) {
                    continue;
                }
                let Some(reply) = request(&requests, line) else {
                    return;
                };
                let mut stdout = std::io::stdout().lock();
                writeln!(stdout, "{reply}").ok();
                stdout.flush().ok();
            }
            requests.send_blocking(Request::Finished).ok();
        })
        .expect("spawn the driver thread");
}

#[cfg(unix)]
fn spawn_socket(path: &std::path::Path, requests: Sender<Request>) -> Result<(), String> {
    use std::os::unix::fs::FileTypeExt;
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => {
            if std::os::unix::net::UnixStream::connect(path).is_ok() {
                return Err(format!("{} is in use by another driver", path.display()));
            }
            std::fs::remove_file(path)
                .map_err(|error| format!("cannot replace {}: {error}", path.display()))?
        }
        Ok(_) => return Err(format!("{} exists and is not a socket", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot inspect {}: {error}", path.display())),
    }
    let listener = bind_private(path)
        .map_err(|error| format!("cannot listen on {}: {error}", path.display()))?;
    thread::Builder::new()
        .name("gpui-kit-driver".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let Ok(reader) = stream.try_clone() else {
                    continue;
                };
                let mut writer = stream;
                for line in std::io::BufReader::new(reader).lines() {
                    let Ok(line) = line else { break };
                    if is_blank(&line) {
                        continue;
                    }
                    let Some(reply) = request(&requests, line) else {
                        return;
                    };
                    if writeln!(writer, "{reply}").is_err() {
                        break;
                    }
                }
            }
        })
        .expect("spawn the driver thread");
    Ok(())
}

/// Binds in a fresh `0700` directory beside `path`, restricts the socket to
/// `0600`, then moves it into place, so it is never reachable with looser
/// permissions.
#[cfg(unix)]
fn bind_private(path: &std::path::Path) -> std::io::Result<std::os::unix::net::UnixListener> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let private = parent.join(format!(".gpui-kit-driver-{}", std::process::id()));
    std::fs::DirBuilder::new().mode(0o700).create(&private)?;
    let staged = private.join("socket");
    let result = std::os::unix::net::UnixListener::bind(&staged).and_then(|listener| {
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600))?;
        std::fs::rename(&staged, path)?;
        Ok(listener)
    });
    std::fs::remove_file(&staged).ok();
    std::fs::remove_dir(&private).ok();
    result
}

#[cfg(windows)]
fn spawn_socket(path: &std::path::Path, requests: Sender<Request>) -> Result<(), String> {
    let mut pipe = super::pipe::Pipe::listen(path)?;
    thread::Builder::new()
        .name("gpui-kit-driver".into())
        .spawn(move || {
            loop {
                if !pipe.accept() {
                    continue;
                }
                let Ok(reader) = pipe.reader() else {
                    pipe.disconnect();
                    continue;
                };
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    if is_blank(&line) {
                        continue;
                    }
                    let Some(reply) = request(&requests, line) else {
                        return;
                    };
                    if pipe.reply(&reply).is_err() {
                        break;
                    }
                }
                pipe.disconnect();
            }
        })
        .expect("spawn the driver thread");
    Ok(())
}

impl Runtime {
    async fn serve(self: Rc<Self>, incoming: Receiver<Request>, cx: &mut AsyncApp) {
        // The first window opens asynchronously after the driver starts.
        let started = Instant::now();
        while started.elapsed() < FIRST_WINDOW_TIMEOUT
            && cx.update(|cx| self.session.borrow_mut().target_window(cx).is_err())
        {
            cx.background_executor().timer(PUMP_INTERVAL).await;
        }
        while let Ok(request) = incoming.recv().await {
            match request {
                Request::Line(line, reply) => {
                    let (out, quit) = self.handle(&line, cx).await;
                    if is_error_line(&out) {
                        self.failed.set(true);
                    }
                    reply.try_send(out).ok();
                    if quit {
                        self.quit(cx).await;
                    }
                }
                Request::Finished => self.quit(cx).await,
            }
        }
    }

    /// Returns the reply and whether the application should quit after it is sent.
    async fn handle(&self, line: &str, cx: &mut AsyncApp) -> (String, bool) {
        let command = match parse_line(line) {
            None => return (Reply::ok().to_line(), false),
            Some(Err(error)) => return (error_line(&error), false),
            Some(Ok(command)) => command,
        };
        let (reply, after) = match cx.update(|cx| self.session.borrow_mut().run(command, cx)) {
            Ok(result) => result,
            Err(error) => return (error_line(&error), false),
        };
        match after {
            After::None => {}
            After::Settle(window) => self.settle(window, cx).await,
            After::Frames(window, frames) => {
                for _ in 0..frames {
                    self.settle(window, cx).await;
                }
            }
            After::Wait(window, duration) => self.wait(window, duration, cx).await,
            After::Record {
                window,
                path,
                format,
                fps,
            } => {
                return (
                    self.start_recording(window, path, format, fps, cx).await,
                    false,
                );
            }
            After::RecordStop => return (self.stop_recording(cx).await, false),
            After::Foreground(on) => activation::set_background(!on),
            After::Paced {
                window,
                interval,
                steps,
            } => {
                // Steps keep to a fixed schedule; each one already drew its
                // frame, and the pauses between them let it reach the screen.
                let started = Instant::now();
                let count = steps.len();
                for (ix, step) in steps.into_iter().enumerate() {
                    let due = interval * ix as u32;
                    if let Some(remaining) = due.checked_sub(started.elapsed()) {
                        self.wait(window, remaining, cx).await;
                    }
                    match cx.update(|cx| self.session.borrow_mut().run(step, cx)) {
                        Ok((_, After::Settle(window))) if ix + 1 == count => {
                            self.settle(window, cx).await
                        }
                        Ok(_) => {}
                        Err(error) => return (error_line(&error), false),
                    }
                }
            }
            After::Quit => return (reply.to_line(), true),
        }
        (reply.to_line(), false)
    }

    /// Waits for a visible window to present twice, so the frame the command
    /// drew has reached the screen. A hidden or occluded window receives no
    /// platform frames, so its next frame is completed directly.
    async fn settle(&self, window: AnyWindowHandle, cx: &mut AsyncApp) {
        let (presented, frames) = smol::channel::bounded::<()>(1);
        let visible = window
            .update(cx, |_, window, _| {
                let visible = window.is_visible();
                if visible {
                    window.on_next_frame(move |window, _| {
                        window.on_next_frame(move |_, _| {
                            presented.try_send(()).ok();
                        })
                    });
                }
                visible
            })
            .unwrap_or(false);
        let timeout = cx.background_executor().timer(FRAME_TIMEOUT);
        let presented = visible
            && smol::future::or(async { frames.recv().await.is_ok() }, async {
                timeout.await;
                false
            })
            .await;
        if !presented {
            window
                .update(cx, |_, window, cx| pump_window(window, cx))
                .ok();
        }
    }

    async fn wait(&self, window: AnyWindowHandle, duration: Duration, cx: &mut AsyncApp) {
        let started = Instant::now();
        loop {
            let elapsed = started.elapsed();
            if elapsed >= duration {
                break;
            }
            cx.background_executor()
                .timer((duration - elapsed).min(PUMP_INTERVAL))
                .await;
            window
                .update(cx, |_, window, cx| {
                    if !window.is_visible() {
                        pump_window(window, cx);
                    }
                })
                .ok();
        }
    }

    async fn start_recording(
        &self,
        window: AnyWindowHandle,
        path: PathBuf,
        format: VideoFormat,
        fps: u32,
        cx: &mut AsyncApp,
    ) -> String {
        if self.recording.borrow().is_some() {
            return error_line("a recording is already running; stop it with `record stop`");
        }
        let available = cx
            .background_executor()
            .spawn(async { FfmpegEncoder::is_available() })
            .await;
        if !available {
            return error_line("record needs ffmpeg on PATH");
        }
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            if let Err(error) = std::fs::create_dir_all(parent) {
                return error_line(&format!("cannot create {}: {error}", parent.display()));
            }
        }
        let (frames, captured) = mpsc::channel();
        let encoder = FfmpegEncoder::new(path.clone(), format);
        let writer = thread::spawn(move || {
            let mut recording = Recording::new(Box::new(encoder), fps);
            let mut end = Duration::ZERO;
            for frame in captured {
                match frame {
                    Frame::Image(image, at) => recording.push(&image, at)?,
                    Frame::Finish(at) => {
                        end = at;
                        break;
                    }
                }
            }
            recording.finish(end)
        });
        let started = Instant::now();
        let capture = cx.spawn({
            let frames = frames.clone();
            async move |cx| {
                let interval = Duration::from_secs(1) / fps;
                let mut next = started;
                loop {
                    let image = window.update(cx, |_, window, cx| {
                        if !window.is_visible() {
                            pump_window(window, cx);
                        }
                        window.render_to_image()
                    });
                    let Ok(Ok(image)) = image else { break };
                    if frames.send(Frame::Image(image, started.elapsed())).is_err() {
                        break;
                    }
                    next += interval;
                    let now = Instant::now();
                    if next < now {
                        next = now;
                    }
                    let delay = (next - now).max(Duration::from_millis(1));
                    cx.background_executor().timer(delay).await;
                }
            }
        });
        *self.recording.borrow_mut() = Some(ActiveRecording {
            path: path.clone(),
            started,
            frames,
            writer,
            _capture: capture,
        });
        Reply::ok()
            .with("path", path.display().to_string())
            .with("fps", fps)
            .to_line()
    }

    async fn stop_recording(&self, cx: &mut AsyncApp) -> String {
        let Some(active) = self.recording.borrow_mut().take() else {
            return error_line("no recording is running");
        };
        let ActiveRecording {
            path,
            started,
            frames,
            writer,
            _capture,
        } = active;
        drop(_capture);
        frames.send(Frame::Finish(started.elapsed())).ok();
        let result = cx
            .background_executor()
            .spawn(async move { writer.join() })
            .await;
        match result {
            Ok(Ok(summary)) => Reply::ok()
                .with("path", path.display().to_string())
                .with("frames", summary.frames())
                .with("duplicated", summary.duplicated())
                .with("duration_ms", summary.duration().as_millis() as u64)
                .to_line(),
            Ok(Err(error)) => error_line(&format!("recording failed: {error:#}")),
            Err(_) => error_line("the recording writer panicked"),
        }
    }

    async fn quit(&self, cx: &mut AsyncApp) {
        if self.recording.borrow().is_some() {
            let reply = self.stop_recording(cx).await;
            if is_error_line(&reply) {
                eprintln!("gpui-kit driver: {reply}");
                self.failed.set(true);
            }
        }
        // Let the transport write the last reply first.
        cx.background_executor().timer(QUIT_DELAY).await;
        let failed = self.transport == Transport::Stdin && self.failed.get();
        cx.update(|cx| {
            if failed {
                cx.on_app_quit(|_| async { std::process::exit(1) }).detach();
            }
            cx.quit();
        });
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::{UnixListener, UnixStream};

    #[test]
    fn replaces_only_a_stale_socket() {
        // The macOS temporary directory is too long for a socket path.
        let dir = PathBuf::from(format!("/tmp/gpui-kit-driver-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app.sock");
        std::fs::remove_file(&path).ok();

        let live = UnixListener::bind(&path).unwrap();
        let (requests, _incoming) = smol::channel::unbounded();
        let error = spawn_socket(&path, requests.clone()).unwrap_err();
        assert!(error.contains("in use"), "{error}");
        UnixStream::connect(&path).expect("the live socket is kept");

        drop(live);
        spawn_socket(&path, requests).expect("a stale socket is replaced");
        UnixStream::connect(&path).expect("the driver listens");

        std::fs::remove_file(&path).ok();
        std::fs::remove_dir(&dir).ok();
    }
}
