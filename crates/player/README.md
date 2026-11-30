# GPUI Player

Video playback for GPUI Kit: a `VideoPlayer` with a seekable timeline, play / pause and skip
buttons, themed and sized like GPUI Component, on an FFmpeg decoder (`gpui-player-core`).

- Hardware decoding where available (VideoToolbox, CUDA, VAAPI, D3D11VA), software otherwise.
- On macOS, VideoToolbox frames are drawn straight from the decoder's buffers with
  `Window::paint_surface`: no copy, no colour conversion, no texture upload. Elsewhere, frames
  are converted to BGRA on the decoder thread and the UI thread only wraps them as an image.
- Several videos can play in step on one clock (`VideoState::open_tracks`), shown as a grid of
  labelled tiles. A track can be several files back to back.
- The view redraws when a decoder delivers a frame, not on every display refresh: a paused
  video costs nothing.

Video only: there is no audio yet. Colours are converted as BT.601, so BT.709 sources (most HD
video) are slightly off.

## FFmpeg

FFmpeg's libraries are linked from the system, through `pkg-config` or `FFMPEG_DIR`; any release
from 3.4 on.

- macOS: `brew install ffmpeg`
- Ubuntu: `sudo apt install pkg-config libavcodec-dev libavformat-dev libavutil-dev libswscale-dev`
- Windows: point `FFMPEG_DIR` at an FFmpeg build with its `include` and `lib` folders (not yet
  covered by CI).

## Usage

```toml
[dependencies]
gpui-kit = "0.11"
gpui-player = "0.11"
```

```rust
use gpui_kit::*;
use gpui_player::{HwKind, VideoPlayer, VideoState};

struct Example {
    video: Entity<VideoState>,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        VideoPlayer::new(&self.video)
    }
}

fn main() {
    // The player's icons are in the default assets.
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(|cx| {
        gpui_kit::init(cx);
        gpui_player::init(cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
            let video = cx.new(VideoState::new);
            video
                .update(cx, |v, cx| v.open("movie.mp4", HwKind::platform_defaults(), cx))
                .expect("open the video");
            cx.new(|_| Example { video })
        })
        .expect("Failed to open window");
    });
}
```

- `VideoPlayer` is the pictures and the controls; `Video` is one track's picture alone,
  letterboxed into its bounds, for layouts of your own.
- `VideoState` plays the source: `play`, `pause`, `toggle`, `seek`, `seek_by`, `position`,
  `duration` and `status`, and emits `VideoEvent`s. `frame_pts` and `picture_bounds` place
  overlays on the frame that is on screen.
- Keys in the `VideoPlayer` context: `space` plays and pauses, `left` and `right` skip 5 s.
- Sizes: medium and large lay the controls out in two rows; small and xsmall, for tiles, in one.

## Run Example

In the root of the repository, run:

```
cargo run -p example-video-player -- <file> [<file> ...]
```

Several files play in step as a grid.

## Test

The UI test drives a real `VideoPlayer` in a headless window on GPUI's offscreen renderer
(Metal on macOS, WGPU on Linux). It needs a renderer, so it is not part of `cargo test`:

```
cargo test -p gpui-player --features test-support --test player
```

## License

Apache-2.0. FFmpeg is not bundled; its own license (LGPL, or GPL for some builds) applies to the
build you link.
