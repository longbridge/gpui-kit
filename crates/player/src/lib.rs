//! gpui-player: a video player for GPUI Kit, laid out like GPUI Component's widgets. Decoding
//! is FFmpeg's, in `gpui-player-core`, on a thread per track.
//!
//! - [`VideoState`]: the entity. Owns the source (a file, or several files as tracks on one
//!   clock), the frames on screen, playback controls and [`VideoEvent`]s.
//! - [`Video`]: one track's picture alone, letterboxed into its bounds.
//! - [`VideoPlayer`]: the pictures (a grid of labelled tiles for several tracks) with a seekable
//!   timeline, play/pause and skip buttons, and keys (space, left, right) in the `VideoPlayer`
//!   key context.
//!
//! ```ignore
//! gpui_kit::init(cx);
//! gpui_player::init(cx);
//! let video = cx.new(VideoState::new);
//! video.update(cx, |v, cx| v.open(path, HwKind::platform_defaults(), cx))?;
//! // or several videos in step, a grid of tiles: v.open_tracks(tracks, HwKind::platform_defaults(), cx)
//! // in a render:
//! VideoPlayer::new(&video)
//! ```
//!
//! The view redraws when the decoder delivers a frame (or playback changes state), not on every
//! display refresh; a paused video costs nothing.

mod player;
mod state;
mod video;

use gpui_kit::App;

pub use gpui_player_core::{Chunk, HwKind, PlaybackStatus, StreamInfo, Track};
pub use player::{SeekBack, SeekForward, TogglePlay, VideoPlayer};
pub use state::{FrameStats, VideoEvent, VideoState};
pub use video::Video;

/// Binds the player's keys. Call once at startup, after `gpui_kit::init`.
pub fn init(cx: &mut App) {
    player::init(cx);
}
