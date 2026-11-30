//! Paced playback of one or more tracks on one clock, each track on its own decoder thread.
//!
//! A [`Track`] is a video on the timeline: a file, or a camera's chunk files back to back. One
//! clock (play / pause / seek) drives every track; a track's thread releases each frame into its
//! `LatestFrame` when the clock reaches the frame's time, so the cameras of one recording stay in
//! step. Commands wake the pacing waits, so pause and seek apply within one frame. Bursts of seeks
//! (scrubbing) collapse to the last one. A seek releases at once the frame showing at the target:
//! the last one at or before it, or a track's first frame before the track starts. The clock
//! holds still until every track has shown that frame, so playing on from a seek (or the start)
//! does not begin with a burst of late frames.
//!
//! A new decoder takes ~50 ms for its first frame (VideoToolbox session setup and a keyframe), more
//! than a frame interval, so in a chunk's last second the next chunk is opened, and its first
//! frame decoded, on a helper thread.

use crate::{FileDecoder, HwKind, LatestFrame, Output, VideoFrame};
use anyhow::{Result, anyhow, ensure};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// One video file of a [`Track`].
#[derive(Debug, Clone)]
pub struct Chunk {
    pub path: PathBuf,
    /// timeline time (seconds) of the file's first frame
    pub start: f64,
    /// timeline time at which the file's last frame stops showing; `None`: the container's
    /// duration says
    pub end: Option<f64>,
}

/// A video on the timeline: one file, or a camera's chunks back to back.
#[derive(Debug, Clone)]
pub struct Track {
    pub name: String,
    pub chunks: Vec<Chunk>,
}

impl Track {
    /// A single file, starting at 0.
    pub fn file(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            name,
            chunks: vec![Chunk {
                path,
                start: 0.0,
                end: None,
            }],
        }
    }
}

/// Playing or not, for the UI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlaybackStatus {
    pub playing: bool,
    /// reached the end of the timeline (playback stopped there)
    pub ended: bool,
}

/// Fixed facts about an opened track.
#[derive(Debug, Clone)]
pub struct StreamInfo {
    pub name: String,
    pub codec: String,
    pub size: (u32, u32),
    pub hw_used: HwKind,
    /// timeline time at which the track ends, if known
    pub duration: Option<f64>,
}

enum Cmd {
    /// the clock was moved: show the frame at this time; `u64` is the clock's seek generation
    Seek(f64, u64),
    /// the clock was started or stopped
    Clock,
    Stop,
}

pub struct Playback {
    clock: Arc<Clock>,
    tracks: Vec<TrackThread>,
    infos: Vec<StreamInfo>,
}

struct TrackThread {
    tx: Sender<Cmd>,
    thread: Option<JoinHandle<()>>,
    /// the track's frame slot, emptied by a seek
    slot: LatestFrame,
}

impl Playback {
    /// Opens `path` on a new decoder thread and starts playing it into `slot`, frames as `output`
    /// (converted on that thread, so `Bgra` costs the UI thread nothing).
    pub fn open(path: &str, hw: &[HwKind], output: Output, slot: LatestFrame) -> Result<Self> {
        Self::open_tracks(vec![Track::file(path)], hw, output, vec![slot])
    }

    /// Opens each track on its own decoder thread, its frames going to the matching slot, and
    /// starts playing them all from 0 on one clock.
    pub fn open_tracks(
        tracks: Vec<Track>,
        hw: &[HwKind],
        output: Output,
        slots: Vec<LatestFrame>,
    ) -> Result<Self> {
        ensure!(
            !tracks.is_empty() && tracks.len() == slots.len(),
            "need one slot per track, and a track"
        );
        let clock = Arc::new(Clock {
            s: Mutex::new(ClockState {
                playing: false,
                ended: false,
                base: 0.0,
                at: Instant::now(),
                end: None,
                generation: 0,
                seeking: 0,
                exhausted: 0,
            }),
            tracks: tracks.len(),
        });
        let mut p = Self {
            clock,
            tracks: Vec::new(),
            infos: Vec::new(),
        };
        let mut infos = Vec::new();
        for (track, slot) in tracks.into_iter().zip(slots) {
            let (tx, rx) = mpsc::channel();
            let (info_tx, info_rx) = mpsc::sync_channel(1);
            let (hw, clock, worker_slot) = (hw.to_vec(), p.clock.clone(), slot.clone());
            // each track opens on its own thread, so they open in parallel
            let thread = std::thread::Builder::new()
                .name(format!("video {}", track.name))
                .spawn(
                    move || match Worker::open(track, hw, output, worker_slot, rx, clock) {
                        Ok((w, info)) => {
                            let _ = info_tx.send(Ok(info));
                            w.run();
                        }
                        Err(e) => {
                            let _ = info_tx.send(Err(e));
                        }
                    },
                )?;
            p.tracks.push(TrackThread {
                tx,
                thread: Some(thread),
                slot,
            });
            infos.push(info_rx);
        }
        // on an error `p` drops here, stopping the threads already started
        for rx in infos {
            p.infos
                .push(rx.recv().map_err(|_| anyhow!("decoder thread exited"))??);
        }
        let end = p
            .infos
            .iter()
            .try_fold(0.0_f64, |end, i| i.duration.map(|d| end.max(d)));
        {
            let mut s = p.clock.s.lock();
            s.end = end;
            s.playing = true;
        }
        p.seek(0.0);
        Ok(p)
    }

    /// The first track's facts.
    pub fn info(&self) -> &StreamInfo {
        &self.infos[0]
    }
    /// Every track's facts, in the order opened.
    pub fn tracks(&self) -> &[StreamInfo] {
        &self.infos
    }
    /// The timeline's length: where the last track ends, if every track's end is known.
    pub fn duration(&self) -> Option<f64> {
        self.clock.get().end
    }
    /// The clock: seconds on the timeline.
    pub fn position(&self) -> f64 {
        self.clock.get().now()
    }
    pub fn status(&self) -> PlaybackStatus {
        let s = self.clock.get();
        PlaybackStatus {
            playing: s.playing,
            ended: s.ended,
        }
    }

    /// Play; at the end of the timeline this restarts from the beginning.
    pub fn play(&self) {
        if self.status().ended {
            self.seek(0.0);
        }
        {
            let mut s = self.clock.s.lock();
            if s.playing {
                return;
            }
            s.playing = true;
            s.at = Instant::now();
        }
        self.send(|| Cmd::Clock);
    }

    pub fn pause(&self) {
        {
            let mut s = self.clock.s.lock();
            if !s.playing {
                return;
            }
            s.base = s.now();
            s.playing = false;
        }
        self.send(|| Cmd::Clock);
    }

    /// Moves the clock to `secs` (clamped to the timeline); each track shows its frame there.
    pub fn seek(&self, secs: f64) {
        let (t, generation) = {
            let mut s = self.clock.s.lock();
            s.base = secs.min(s.end.unwrap_or(f64::INFINITY)).max(0.0);
            s.at = Instant::now();
            s.ended = false;
            s.seeking = self.tracks.len();
            s.exhausted = 0;
            s.generation += 1;
            (s.base, s.generation)
        };
        // A frame released before the seek is not one to show after it. None is released from
        // here on: a track releases a frame only while the clock is at its generation.
        for track in &self.tracks {
            track.slot.take();
        }
        self.send(|| Cmd::Seek(t, generation));
    }

    /// Stops the threads and waits for them, so the decoders (and hw contexts) are freed.
    pub fn stop(&mut self) {
        self.send(|| Cmd::Stop);
        for t in &mut self.tracks {
            if let Some(h) = t.thread.take() {
                let _ = h.join();
            }
        }
    }

    fn send(&self, cmd: impl Fn() -> Cmd) {
        for t in &self.tracks {
            let _ = t.tx.send(cmd());
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The media clock all tracks pace by. `Playback` changes it, then tells every track.
struct Clock {
    s: Mutex<ClockState>,
    tracks: usize,
}

#[derive(Clone, Copy)]
struct ClockState {
    playing: bool,
    ended: bool,
    /// timeline time at `at`
    base: f64,
    at: Instant,
    /// end of the timeline, if known
    end: Option<f64>,
    /// bumped by every seek; reports from tracks about an older one are ignored
    generation: u64,
    /// tracks that have not shown their frame for the last seek yet; the clock holds till 0
    seeking: usize,
    /// tracks out of frames since the last seek
    exhausted: usize,
}

impl ClockState {
    fn running(&self) -> bool {
        self.playing && self.seeking == 0
    }

    fn now(&self) -> f64 {
        let t = if self.running() {
            self.base + self.at.elapsed().as_secs_f64()
        } else {
            self.base
        };
        self.end.map_or(t, |e| t.min(e))
    }
}

impl Clock {
    fn get(&self) -> ClockState {
        *self.s.lock()
    }

    /// A track has shown its frame for seek `generation`; the last one starts the clock.
    fn seeked(&self, generation: u64) {
        let mut s = self.s.lock();
        if s.generation == generation && s.seeking > 0 {
            s.seeking -= 1;
            if s.seeking == 0 {
                s.at = Instant::now();
            }
        }
    }

    /// A track has released its last frame, as of seek `generation`.
    fn exhausted(&self, generation: u64) {
        let mut s = self.s.lock();
        if s.generation == generation {
            s.exhausted += 1;
        }
    }

    /// Ends playback once every track is out of frames and the clock has reached the end.
    /// True if this call ended it.
    fn try_end(&self, generation: u64) -> bool {
        let mut s = self.s.lock();
        if s.generation != generation
            || !s.playing
            || s.exhausted < self.tracks
            || s.end.is_some_and(|e| s.now() < e)
        {
            return false;
        }
        s.base = s.now();
        s.playing = false;
        s.ended = true;
        true
    }
}

struct Worker {
    track: Track,
    hw: Vec<HwKind>,
    output: Output,
    /// the chunk `d` decodes
    chunk: usize,
    d: FileDecoder,
    /// seconds between frames
    period: f64,
    /// frames decoded on this track (a decoder's own count restarts with each chunk)
    seq: u64,
    /// the next chunk, opening on a helper thread: its index, then its decoder and first frame
    prefetch: Option<(usize, Receiver<Result<Prefetched>>)>,
    slot: LatestFrame,
    rx: Receiver<Cmd>,
    clock: Arc<Clock>,
    /// commands received during a wait, applied at the top of the loop
    inbox: VecDeque<Cmd>,
}

impl Worker {
    fn open(
        track: Track,
        hw: Vec<HwKind>,
        output: Output,
        slot: LatestFrame,
        rx: Receiver<Cmd>,
        clock: Arc<Clock>,
    ) -> Result<(Self, StreamInfo)> {
        ensure!(
            !track.chunks.is_empty(),
            "track {} has no files",
            track.name
        );
        let d = open_chunk(&track.chunks[0], &hw, output)?;
        let last = &track.chunks[track.chunks.len() - 1];
        let duration = match last.end {
            Some(end) => Some(end),
            None if track.chunks.len() == 1 => d.duration().map(|d| last.start + d),
            None => None,
        };
        let info = StreamInfo {
            name: track.name.clone(),
            codec: d.codec_name(),
            size: d.size(),
            hw_used: d.hw_used(),
            duration,
        };
        let period = 1.0 / d.frame_rate().filter(|r| *r > 0.0).unwrap_or(30.0);
        let w = Self {
            track,
            hw,
            output,
            chunk: 0,
            d,
            period,
            seq: 0,
            prefetch: None,
            slot,
            rx,
            clock,
            inbox: VecDeque::new(),
        };
        Ok((w, info))
    }

    fn run(mut self) {
        // decoded, not yet due
        let mut pending: Option<VideoFrame> = None;
        // the clock's seek generation this track is at, and whether it is out of frames since
        let mut generation = 0;
        let mut done = false;
        loop {
            // 1. commands; the last seek of a burst wins
            while let Ok(c) = self.rx.try_recv() {
                self.inbox.push_back(c);
            }
            let mut seek = None;
            for c in self.inbox.drain(..) {
                match c {
                    Cmd::Seek(t, g) => seek = Some((t, g)),
                    Cmd::Clock => {}
                    Cmd::Stop => return,
                }
            }
            if let Some((t, g)) = seek {
                (generation, pending, done) = (g, None, false);
                match self.seek(t) {
                    Ok(Some(f)) => self.release(f),
                    Ok(None) => {}
                    Err(e) => eprintln!("playback: {}: {e:#}", self.track.name),
                }
                self.clock.seeked(generation);
            }
            let clock = self.clock.get();
            if !clock.playing || clock.generation != generation {
                // paused, ended, or a seek on its way
                match self.rx.recv() {
                    Ok(c) => self.inbox.push_back(c),
                    Err(_) => return,
                }
                continue;
            }

            // 2. the next frame
            let f = match pending.take() {
                Some(f) => Some(f),
                None if done => None,
                None => self.next().unwrap_or_else(|e| {
                    eprintln!("playback: {}: decode: {e:#}", self.track.name);
                    None
                }),
            };
            let Some(f) = f else {
                if !done {
                    done = true;
                    self.clock.exhausted(generation);
                }
                if self.clock.try_end(generation) {
                    self.slot.wake();
                    continue;
                }
                // wait for the clock to reach the end; past it, for the other tracks (the last
                // one out ends it)
                let wait = clock.end.map(|e| e - clock.now()).filter(|w| *w > 0.0);
                let c = match wait {
                    Some(w) => match self.rx.recv_timeout(Duration::from_secs_f64(w)) {
                        Ok(c) => c,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => return,
                    },
                    None => match self.rx.recv() {
                        Ok(c) => c,
                        Err(_) => return,
                    },
                };
                self.inbox.push_back(c);
                continue;
            };

            // 3. wait until the clock reaches it; a command cuts the wait short and the frame
            // is kept for later. While other tracks finish a seek the clock holds: look again
            // shortly.
            let clock = self.clock.get();
            let wait = if clock.seeking > 0 {
                0.002
            } else {
                f.pts - clock.now()
            };
            if wait > 0.0 {
                match self.rx.recv_timeout(Duration::from_secs_f64(wait)) {
                    Ok(c) => {
                        self.inbox.push_back(c);
                        pending = Some(f);
                        continue;
                    }
                    Err(RecvTimeoutError::Timeout) if clock.seeking > 0 => {
                        pending = Some(f);
                        continue;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
            // `clock` was read before the wait: a seek may have started since, and its command
            // not arrived yet. Checked under the clock's lock, which a seek takes to start.
            let s = self.clock.s.lock();
            if s.generation == generation {
                self.release(f);
            }
        }
    }

    /// The track's next frame; at the end of a chunk, on to the next one.
    fn next(&mut self) -> Result<Option<VideoFrame>> {
        loop {
            if let Some(f) = self.d.next_frame()? {
                let f = self.place(f);
                let next = self.chunk + 1;
                if self
                    .track
                    .chunks
                    .get(self.chunk)
                    .and_then(|c| c.end)
                    .is_some_and(|end| f.pts > end - 1.0)
                    && next < self.track.chunks.len()
                {
                    self.prefetch(next);
                }
                return Ok(Some(f));
            }
            let next = self.chunk + 1;
            if next >= self.track.chunks.len() {
                return Ok(None);
            }
            if let Some((d, first)) = self.take_prefetched(next) {
                (self.d, self.chunk) = (d, next);
                if let Some(f) = first {
                    return Ok(Some(self.place(f)));
                }
            } else {
                self.load_chunk(next)?;
            }
        }
    }

    /// Starts opening chunk `i` on a helper thread, unless it already is.
    fn prefetch(&mut self, i: usize) {
        if self.prefetch.as_ref().is_some_and(|(j, _)| *j == i) {
            return;
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let (c, hw, output) = (self.track.chunks[i].clone(), self.hw.clone(), self.output);
        let spawned = std::thread::Builder::new()
            .name(format!("video {} prefetch", self.track.name))
            .spawn(move || {
                let r = open_chunk(&c, &hw, output).and_then(|mut d| {
                    let first = d.next_frame()?;
                    Ok((d, first))
                });
                let _ = tx.send(r);
            });
        if spawned.is_ok() {
            self.prefetch = Some((i, rx));
        }
    }

    /// Chunk `i`'s decoder and first frame if it was prefetched, waiting for it if still
    /// opening. Any other prefetch is dropped.
    fn take_prefetched(&mut self, i: usize) -> Option<Prefetched> {
        let (j, rx) = self.prefetch.take()?;
        if j != i {
            return None;
        }
        match rx.recv() {
            Ok(Ok(p)) => Some(p),
            Ok(Err(e)) => {
                eprintln!("playback: {}: prefetch: {e:#}", self.track.name);
                None
            }
            Err(_) => None,
        }
    }

    /// Positions the track at timeline time `t` and decodes the frame showing there: the last
    /// one at or before `t`, or the track's first if `t` is before it starts.
    fn seek(&mut self, t: f64) -> Result<Option<VideoFrame>> {
        let i = self
            .track
            .chunks
            .iter()
            .rposition(|c| c.start <= t)
            .unwrap_or(0);
        if i != self.chunk {
            match self.take_prefetched(i) {
                Some((d, _)) => (self.d, self.chunk) = (d, i),
                None => self.load_chunk(i)?,
            }
        }
        let c = &self.track.chunks[i];
        let mut local = t - c.start;
        // past the chunk's end: its last frame
        if let Some(len) = c.end.map(|e| e - c.start).or_else(|| self.d.duration()) {
            local = local.min(len - self.period);
        }
        // frames are `period` apart: the first after `local - period` is the last at or before
        // `local` (1 ms of slack for timestamp rounding)
        self.d
            .seek(self.d.start_time() + local - self.period + 0.001)?;
        self.next()
    }

    fn load_chunk(&mut self, i: usize) -> Result<()> {
        self.d = open_chunk(&self.track.chunks[i], &self.hw, self.output)?;
        self.chunk = i;
        Ok(())
    }

    /// Moves a decoded frame onto the timeline and numbers it for the track.
    fn place(&mut self, mut f: VideoFrame) -> VideoFrame {
        f.pts = self.track.chunks[self.chunk].start + f.pts - self.d.start_time();
        self.seq += 1;
        f.seq = self.seq;
        f
    }

    /// Hands the frame to the UI. Its age counts from here: it was held until due on purpose.
    fn release(&self, mut f: VideoFrame) {
        f.ready_at = Instant::now();
        self.slot.put(f);
    }
}

/// A chunk opened ahead: its decoder, and the first frame (not yet placed on the timeline).
type Prefetched = (FileDecoder, Option<VideoFrame>);

fn open_chunk(c: &Chunk, hw: &[HwKind], output: Output) -> Result<FileDecoder> {
    let path = c
        .path
        .to_str()
        .ok_or_else(|| anyhow!("path is not UTF-8: {}", c.path.display()))?;
    FileDecoder::open_with(path, hw, output)
}
