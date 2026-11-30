//! `VideoState`: the entity behind `Video` and `VideoPlayer`. It plays one source, a file or several
//! (say, the cameras of one recording), as tracks on one clock: a picture per track, one set of
//! controls.

use std::sync::Arc;
use std::time::Instant;

use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedSender;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, Pixels,
    RenderImage, SharedString, Subscription, Task, Window,
};
#[cfg(target_os = "macos")]
use gpui_player_core::PixelBuffer;
use gpui_player_core::{
    FrameData, HwKind, LatestFrame, Output, Playback, PlaybackStatus, StreamInfo, Track, VideoFrame,
};
use smallvec::smallvec;

/// Events a [`VideoState`] emits.
#[derive(Debug, Clone)]
pub enum VideoEvent {
    /// A source was opened and is playing: its tracks, in order.
    Opened(Vec<StreamInfo>),
    /// Playing, paused or ended changed.
    StatusChanged(PlaybackStatus),
}

/// Counters over every track since the source was opened or the last `take_stats`, for
/// overlays and benchmarks.
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameStats {
    /// frames taken from the decoders and shown
    pub shown: u64,
    /// frames a decoder released that were replaced before a draw took them
    pub skipped: u64,
    /// of `shown`, frames drawn as GPU surfaces (zero copy) rather than uploaded images
    pub surfaces: u64,
    /// pictures drawn (each track's counts once per redraw)
    pub draws: u64,
    /// UI-thread time to turn frames into something to paint, summed (us): wrapping a BGRA
    /// buffer as an image, or nothing for a surface
    pub prepare_us: u128,
    /// frame age, from the decoder releasing a frame to a draw taking it: sum and max (us)
    pub age_us: u128,
    pub age_max_us: u128,
    /// while playing, how far the clock was past a frame's time when a draw took it: sum and
    /// max (us), over `lagged` frames. Under a frame interval for every track: in step.
    pub lag_us: u128,
    pub lag_max_us: u128,
    pub lagged: u64,
}

/// The frame on screen, as `Video` paints it.
#[derive(Clone)]
pub(crate) enum Picture {
    /// BGRA in the sprite atlas
    Image(Arc<RenderImage>),
    /// VideoToolbox's buffer, drawn by GPUI's surface renderer without a copy
    #[cfg(target_os = "macos")]
    Surface(PixelBuffer),
}

/// One track's picture.
#[derive(Default)]
struct TrackView {
    name: SharedString,
    slot: LatestFrame,
    current: Option<Picture>,
    frame_size: (u32, u32),
    /// timeline time of the frame on screen
    frame_time: Option<f64>,
    last_seq: u64,
    /// where `Video` last painted it (letterboxed), in window coordinates
    bounds: Option<Bounds<Pixels>>,
}

pub struct VideoState {
    tracks: Vec<TrackView>,
    playback: Option<Playback>,
    /// every track's slot runs this on a new frame or a status change: redraw
    wake: UnboundedSender<()>,
    zero_copy: bool,
    focus: FocusHandle,
    /// last status seen, to emit changes
    status: PlaybackStatus,
    /// where the clock was last moved to (open, seek, replay): frames from before then do not
    /// count towards `FrameStats` lag
    moved_to: f64,
    /// replaced images, freed from the atlas on the next draw
    retired: Vec<Arc<RenderImage>>,
    /// the timeline: a fraction 0..1 of the duration, kept in step with playback
    slider: Entity<SliderState>,
    /// the user is dragging the timeline; playback does not move it meanwhile
    scrubbing: bool,
    /// the position last pushed into the slider (NaN: none yet)
    slider_synced: f64,
    stats: FrameStats,
    _wake: Task<()>,
    _slider_events: Subscription,
}

impl EventEmitter<VideoEvent> for VideoState {}

impl Focusable for VideoState {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl VideoState {
    /// An empty state; `open` a source to play. Usable as `cx.new(VideoState::new)`.
    pub fn new(cx: &mut Context<Self>) -> Self {
        // the decoder threads wake this task on each frame and status change
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let wake = cx.spawn(async move |this, cx| {
            while rx.next().await.is_some() {
                // a burst of wakes is one redraw
                while rx.try_recv().is_ok() {}
                if this.update(cx, |state, cx| state.on_wake(cx)).is_err() {
                    break;
                }
            }
        });
        let slider = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.0001));
        // dragging previews (seeks that move at least a frame); the release seeks exactly
        let slider_events = cx.subscribe(&slider, |this, _, ev: &SliderEvent, cx| match ev {
            SliderEvent::Change(v) => {
                this.scrubbing = true;
                this.seek_fraction(f64::from(v.start()), false, cx);
            }
            SliderEvent::Release(v) => {
                this.scrubbing = false;
                this.seek_fraction(f64::from(v.start()), true, cx);
            }
        });
        Self {
            tracks: Vec::new(),
            playback: None,
            wake: tx,
            zero_copy: true,
            focus: cx.focus_handle(),
            status: PlaybackStatus::default(),
            moved_to: 0.0,
            retired: Vec::new(),
            slider,
            scrubbing: false,
            slider_synced: f64::NAN,
            stats: FrameStats::default(),
            _wake: wake,
            _slider_events: slider_events,
        }
    }

    /// Whether the next `open` draws hw-decoded frames straight from the decoder's buffers
    /// (macOS VideoToolbox; on by default). Off, or where that is not possible, frames are
    /// converted to BGRA on the decoder thread and uploaded as images.
    pub fn set_zero_copy(&mut self, on: bool) {
        self.zero_copy = on;
    }

    /// Opens a file and starts playing it, replacing the current source.
    /// `hw`: decoders to try in order (usually `HwKind::platform_defaults()`); software if none
    /// opens.
    pub fn open(
        &mut self,
        path: &str,
        hw: &[HwKind],
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        self.open_tracks(vec![Track::file(path)], hw, cx)
    }

    /// Opens tracks to play on one clock, replacing the current source. The pictures on screen
    /// stay until each track's first frame arrives.
    pub fn open_tracks(
        &mut self,
        tracks: Vec<Track>,
        hw: &[HwKind],
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        self.close();
        let output = if self.zero_copy {
            Output::Surface
        } else {
            Output::Bgra
        };
        let slots: Vec<LatestFrame> = tracks.iter().map(|_| self.new_slot()).collect();
        let names: Vec<SharedString> = tracks.iter().map(|t| t.name.clone().into()).collect();
        let playback = Playback::open_tracks(tracks, hw, output, slots.clone())?;
        for gone in self.tracks.drain(names.len().min(self.tracks.len())..) {
            if let Some(Picture::Image(old)) = gone.current {
                self.retired.push(old);
            }
        }
        self.tracks.resize_with(names.len(), TrackView::default);
        for ((t, slot), name) in self.tracks.iter_mut().zip(slots).zip(names) {
            (t.name, t.slot, t.frame_time, t.last_seq) = (name, slot, None, 0);
        }
        let infos = playback.tracks().to_vec();
        self.status = playback.status();
        self.playback = Some(playback);
        self.moved_to = 0.0;
        self.slider_synced = f64::NAN;
        self.stats = FrameStats::default();
        cx.emit(VideoEvent::Opened(infos));
        cx.notify();
        Ok(())
    }

    /// Stops the source and joins its decoder threads (freeing the hw decoders). The last
    /// frames stay on screen.
    pub fn close(&mut self) {
        if let Some(mut p) = self.playback.take() {
            p.stop();
        }
        for t in &self.tracks {
            t.slot.take();
        }
        self.status = PlaybackStatus::default();
    }

    /// The first track's facts.
    pub fn info(&self) -> Option<&StreamInfo> {
        self.playback.as_ref().map(Playback::info)
    }

    /// Every track's facts, in order.
    pub fn tracks(&self) -> &[StreamInfo] {
        self.playback.as_ref().map_or(&[], Playback::tracks)
    }

    pub fn track_count(&self) -> usize {
        self.tracks.len()
    }

    /// A track's name: `Track::name`, which for `Track::file` is the file's stem.
    pub fn track_name(&self, track: usize) -> Option<SharedString> {
        self.tracks.get(track).map(|t| t.name.clone())
    }

    /// The timeline's length: where the last track ends.
    pub fn duration(&self) -> Option<f64> {
        self.playback.as_ref().and_then(Playback::duration)
    }

    pub fn status(&self) -> PlaybackStatus {
        self.playback
            .as_ref()
            .map(Playback::status)
            .unwrap_or_default()
    }

    /// The clock, in seconds on the timeline. A seek moves it at once; the pictures follow
    /// when their frames arrive (`frame_pts`).
    pub fn position(&self) -> f64 {
        self.playback.as_ref().map_or(0.0, Playback::position)
    }

    /// Timeline time (seconds) of the frame on screen for `track`, `None` before its first.
    /// Unlike `position`, this does not jump to a seek's target before the frame arrives:
    /// overlays drawn for a specific frame should follow this.
    pub fn frame_pts(&self, track: usize) -> Option<f64> {
        self.tracks.get(track)?.frame_time
    }

    /// Where `track`'s picture was last painted (inside the letterbox), in window coordinates:
    /// for overlays drawn over the video, or hit tests on it.
    pub fn picture_bounds(&self, track: usize) -> Option<Bounds<Pixels>> {
        self.tracks.get(track)?.bounds
    }

    pub fn stats(&self) -> FrameStats {
        self.stats
    }

    /// The counters so far, resetting them (e.g. once a second for a rate and a max per second).
    pub fn take_stats(&mut self) -> FrameStats {
        std::mem::take(&mut self.stats)
    }

    /// Play; at the end of the timeline this restarts from the beginning.
    pub fn play(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &self.playback {
            if p.status().ended {
                self.moved_to = 0.0;
            }
            p.play();
            cx.notify();
        }
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &self.playback {
            p.pause();
            cx.notify();
        }
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.status().playing {
            self.pause(cx);
        } else {
            self.play(cx);
        }
    }

    /// Seeks to `secs` (clamped to the timeline). Each track shows its frame there, also while
    /// paused.
    pub fn seek(&mut self, secs: f64, cx: &mut Context<Self>) {
        if let Some(p) = &self.playback {
            p.seek(secs);
            self.moved_to = p.position();
            cx.notify();
        }
    }

    pub fn seek_by(&mut self, delta: f64, cx: &mut Context<Self>) {
        self.seek(self.position() + delta, cx);
    }

    /// Seeks to a fraction of the duration. Not `exact`: skipped unless it moves a frame
    /// (the stream of seeks a drag produces).
    fn seek_fraction(&mut self, frac: f64, exact: bool, cx: &mut Context<Self>) {
        let Some(d) = self.duration() else { return };
        let t = frac.clamp(0.0, 1.0) * d;
        if exact || (t - self.position()).abs() >= 1.0 / 60.0 {
            self.seek(t, cx);
        }
    }

    pub(crate) fn slider(&self) -> &Entity<SliderState> {
        &self.slider
    }

    /// For `VideoPlayer`'s render: the timeline value to show, only when playback moved since
    /// the last call and the user is not dragging. A render can run between a click's mouse-down
    /// and the slider's Change reaching this state; pushing the old position then would undo
    /// the click.
    pub(crate) fn slider_sync(&mut self) -> Option<f32> {
        let pos = self.position();
        if self.scrubbing || pos == self.slider_synced {
            return None;
        }
        let d = self.duration().filter(|d| *d > 0.0)?;
        self.slider_synced = pos;
        Some((pos / d).clamp(0.0, 1.0) as f32)
    }

    /// A slot whose new frames (and status changes) redraw this state's views.
    fn new_slot(&self) -> LatestFrame {
        let slot = LatestFrame::default();
        let tx = self.wake.clone();
        slot.set_waker(move || {
            let _ = tx.unbounded_send(());
        });
        slot
    }

    fn on_wake(&mut self, cx: &mut Context<Self>) {
        let st = self.status();
        if st != self.status {
            self.status = st;
            cx.emit(VideoEvent::StatusChanged(st));
        }
        cx.notify();
    }

    pub(crate) fn set_picture_bounds(&mut self, track: usize, bounds: Bounds<Pixels>) {
        if let Some(t) = self.tracks.get_mut(track) {
            t.bounds = Some(bounds);
        }
    }

    /// For `Video`'s render: frees the images replaced last draw, takes `track`'s newest frame
    /// if there is one, and returns what to paint with its size in pixels.
    pub(crate) fn prepare_frame(
        &mut self,
        track: usize,
        window: &mut Window,
    ) -> Option<(Picture, (u32, u32))> {
        for old in self.retired.drain(..) {
            let _ = window.drop_image(old);
        }
        let clock = self.status().playing.then(|| self.position());
        let moved_to = self.moved_to;
        let t = self.tracks.get_mut(track)?;
        self.stats.draws += 1;
        if let Some(f) = t.slot.take() {
            // a frame from before the last seek (still in the slot) says nothing about lag
            let clock = clock.filter(|_| f.pts > moved_to - 0.05);
            Self::show(t, f, clock, &mut self.stats, &mut self.retired);
        }
        t.current.clone().map(|p| (p, t.frame_size))
    }

    fn show(
        t: &mut TrackView,
        f: VideoFrame,
        clock: Option<f64>,
        stats: &mut FrameStats,
        retired: &mut Vec<Arc<RenderImage>>,
    ) {
        let age = f.ready_at.elapsed().as_micros();
        stats.age_us += age;
        stats.age_max_us = stats.age_max_us.max(age);
        if let Some(clock) = clock {
            let lag = ((clock - f.pts).max(0.0) * 1e6) as u128;
            stats.lag_us += lag;
            stats.lag_max_us = stats.lag_max_us.max(lag);
            stats.lagged += 1;
        }
        if t.last_seq != 0 && f.seq > t.last_seq + 1 {
            stats.skipped += f.seq - t.last_seq - 1;
        }
        t.last_seq = f.seq;
        t.frame_size = (f.width, f.height);
        t.frame_time = Some(f.pts);
        let t0 = Instant::now();
        let (w, h) = (f.width, f.height);
        let picture = match f.data {
            FrameData::Bgra(bgra) => Self::image(w, h, bgra),
            // not asked for by `open`; converted here if a source hands it out anyway
            FrameData::Nv12 { y, uv } => {
                let wu = w as usize;
                Self::image(
                    w,
                    h,
                    gpui_player_core::nv12_to_bgra(wu, h as usize, &y, wu, &uv, wu),
                )
            }
            #[cfg(target_os = "macos")]
            FrameData::Surface(pb) => {
                stats.surfaces += 1;
                Picture::Surface(pb)
            }
        };
        stats.prepare_us += t0.elapsed().as_micros();
        stats.shown += 1;
        if let Some(Picture::Image(old)) = t.current.replace(picture) {
            retired.push(old);
        }
    }

    /// Wraps BGRA pixels (moved, not copied) as an image for the sprite atlas.
    fn image(w: u32, h: u32, bgra: Vec<u8>) -> Picture {
        let buf = image::RgbaImage::from_raw(w, h, bgra).expect("frame size");
        Picture::Image(Arc::new(RenderImage::new(smallvec![image::Frame::new(
            buf
        )])))
    }
}
