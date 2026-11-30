//! A video player: one file, or several played in step on one clock, as a grid of tiles.
//!
//! ```text
//! cargo run -p example-video-player -- <file> [<file> ...] [--size xsmall|small|medium|large] [--light]
//! ```
//!
//! Space plays and pauses, left and right skip 5 s.

use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, Theme, ThemeMode};
use gpui_kit::*;
use gpui_player::{HwKind, Track, VideoPlayer, VideoState};

struct Example {
    video: Entity<VideoState>,
    size: Size,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(cx.theme().background)
            .child(VideoPlayer::new(&self.video).with_size(self.size))
    }
}

fn main() {
    let mut files = Vec::new();
    let mut player_size = Size::Medium;
    let mut mode = ThemeMode::Dark;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--light" => mode = ThemeMode::Light,
            "--size" => {
                player_size = match args.next().as_deref() {
                    Some("xsmall") => Size::XSmall,
                    Some("small") => Size::Small,
                    Some("large") => Size::Large,
                    _ => Size::Medium,
                }
            }
            _ => files.push(arg),
        }
    }
    if files.is_empty() {
        eprintln!("usage: example-video-player <file> [<file> ...] [--size SIZE] [--light]");
        std::process::exit(2);
    }

    // The player's icons are in the default assets.
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            gpui_player::init(cx);
            Theme::change(mode, None, cx);

            // A single-window example: closing the window ends it.
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("Video Player");
                let video = cx.new(VideoState::new);
                let tracks = files.iter().map(Track::file).collect();
                if let Err(err) = video.update(cx, |v, cx| {
                    v.open_tracks(tracks, HwKind::platform_defaults(), cx)
                }) {
                    eprintln!("example-video-player: {err:#}");
                    std::process::exit(1);
                }
                let focus = video.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                cx.new(|_| Example {
                    video,
                    size: player_size,
                })
            })
            .expect("Failed to open window");
            cx.activate(true);
        });
}
