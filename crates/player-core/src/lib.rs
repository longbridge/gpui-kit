//! Decode core for a GPUI video element.
//!
//! demux (avformat) -> decode (avcodec, optional hw device) -> a frame in the form the UI wants
//! ([`Output`]: NV12, BGRA converted on the decoding thread, or on macOS VideoToolbox's own
//! CVPixelBuffer without a copy) -> `LatestFrame` slot that the UI thread reads on render.
//!
//! Live sources keep only the newest frame (old frames are dropped, never queued);
//! file playback paces by PTS against a wall clock.

use anyhow::{Context, Result, anyhow, bail};
use ff::ffi;
use ffmpeg_next as ff;
use parking_lot::Mutex;
use std::ptr;
use std::sync::Arc;
use std::time::Instant;

mod playback;
#[cfg(target_os = "macos")]
mod surface;

pub use playback::{Chunk, Playback, PlaybackStatus, StreamInfo, Track};
#[cfg(target_os = "macos")]
pub use surface::{FULL_RANGE_NV12, PixelBuffer};

/// What a decoder hands out per frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Output {
    /// NV12 planes in system memory (copied back from the GPU when hw-decoded).
    #[default]
    Nv12,
    /// BGRA in system memory, converted on the decoding thread (BT.601 limited range), ready
    /// for a texture upload.
    Bgra,
    /// macOS + VideoToolbox: the decoder's CVPixelBuffer itself, no copy, as full-range NV12
    /// ('420f', the one format GPUI's surface renderer takes). Frames that are not (software
    /// decode, other platforms, 10-bit) come as `Bgra`.
    Surface,
}

/// One decoded picture.
#[derive(Clone)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub data: FrameData,
    /// presentation time in seconds
    pub pts: f64,
    /// sequence number, increments per decoded frame
    pub seq: u64,
    /// when the frame became available to the UI: decode (+ transfer / convert) completion.
    /// A paced file player resets it when it releases the frame at its presentation time.
    pub ready_at: Instant,
}

#[derive(Clone)]
pub enum FrameData {
    /// Y plane + interleaved UV plane, tightly packed.
    Nv12 { y: Arc<[u8]>, uv: Arc<[u8]> },
    /// 4 bytes per pixel, tightly packed.
    Bgra(Vec<u8>),
    /// VideoToolbox's buffer, '420f'.
    #[cfg(target_os = "macos")]
    Surface(PixelBuffer),
}

/// Single-slot mailbox: writer overwrites, reader takes the newest.
/// An optional waker runs after every `put` (and on `wake`), so a UI can redraw on new
/// frames instead of polling.
#[derive(Default, Clone)]
pub struct LatestFrame(Arc<Slot>);

type Waker = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Slot {
    frame: Mutex<Option<VideoFrame>>,
    waker: Mutex<Option<Waker>>,
}

impl LatestFrame {
    pub fn put(&self, f: VideoFrame) {
        *self.0.frame.lock() = Some(f);
        self.wake();
    }
    pub fn take(&self) -> Option<VideoFrame> {
        self.0.frame.lock().take()
    }
    /// Sets the function run after every `put` and `wake`, replacing any previous one.
    pub fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        *self.0.waker.lock() = Some(Arc::new(waker));
    }
    /// Runs the waker without a new frame (the source's state changed).
    pub fn wake(&self) {
        // cloned out so the waker runs without the lock held
        let waker = self.0.waker.lock().clone();
        if let Some(w) = waker {
            w();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HwKind {
    None,
    Cuda,
    Vaapi,
    VideoToolbox,
    D3d11va,
}

impl HwKind {
    fn av_type(self) -> Option<ffi::AVHWDeviceType> {
        use ffi::AVHWDeviceType::*;
        Some(match self {
            HwKind::None => return None,
            HwKind::Cuda => AV_HWDEVICE_TYPE_CUDA,
            HwKind::Vaapi => AV_HWDEVICE_TYPE_VAAPI,
            HwKind::VideoToolbox => AV_HWDEVICE_TYPE_VIDEOTOOLBOX,
            HwKind::D3d11va => AV_HWDEVICE_TYPE_D3D11VA,
        })
    }
    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "none" | "sw" => HwKind::None,
            "cuda" | "nvdec" => HwKind::Cuda,
            "vaapi" => HwKind::Vaapi,
            "videotoolbox" | "vt" => HwKind::VideoToolbox,
            "d3d11va" => HwKind::D3d11va,
            _ => bail!("unknown hw kind {s}"),
        })
    }
    /// Platform default order to try.
    pub fn platform_defaults() -> &'static [HwKind] {
        if cfg!(target_os = "macos") {
            &[HwKind::VideoToolbox]
        } else if cfg!(target_os = "windows") {
            &[HwKind::D3d11va]
        } else {
            &[HwKind::Cuda, HwKind::Vaapi]
        }
    }
}

/// `get_format` for `Output::Surface`: picks VideoToolbox and marks the stream full range.
/// FFmpeg's VideoToolbox init reads `color_range` right after this returns and then asks
/// VideoToolbox for '420f' buffers, which it fills with the range expanded on the GPU.
#[cfg(target_os = "macos")]
unsafe extern "C" fn get_format_vt_full_range(
    ctx: *mut ffi::AVCodecContext,
    fmts: *const ffi::AVPixelFormat,
) -> ffi::AVPixelFormat {
    let vt = ffi::AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX as i32;
    let none = ffi::AVPixelFormat::AV_PIX_FMT_NONE as i32;
    // compared as i32 so no value FFmpeg passes is read as an enum it might not be
    let mut p = fmts.cast::<i32>();
    // SAFETY: FFmpeg passes a list terminated by AV_PIX_FMT_NONE and a valid context.
    unsafe {
        while *p != none {
            if *p == vt {
                (*ctx).color_range = ffi::AVColorRange::AVCOL_RANGE_JPEG;
                return ffi::AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX;
            }
            p = p.add(1);
        }
        ffi::avcodec_default_get_format(ctx, fmts)
    }
}

/// swscale's context, the one part of a `FileDecoder` ffmpeg-next does not mark `Send`.
struct Sws(ff::software::scaling::Context);

// SAFETY: an SwsContext is heap state with no thread affinity; this one is owned by a single
// FileDecoder and only used through `&mut FileDecoder`, so it is never touched from two threads
// at once. (The demuxer, decoder and frames are Send in ffmpeg-next already.)
unsafe impl Send for Sws {}

/// Opens a file/URL and decodes its best video stream. `Send`: it can be opened (and its first
/// frame decoded) on one thread and handed to another.
pub struct FileDecoder {
    ictx: ff::format::context::Input,
    dec: ff::decoder::Video,
    stream_index: usize,
    time_base: f64,
    /// the stream's first pts (seconds); 0 if unknown
    start_time: f64,
    frame_rate: Option<f64>,
    hw_used: HwKind,
    output: Output,
    seq: u64,
    sws: Option<Sws>,
    decoded: ff::frame::Video,
    sw: ff::frame::Video,
    /// EOF has been sent to the decoder; it is draining
    eof_sent: bool,
    /// after a seek: drop frames before this time (seconds)
    skip_before: Option<f64>,
}

impl FileDecoder {
    /// `hw`: kinds to try in order; falls back to software if all fail. Frames come as NV12.
    pub fn open(path: &str, hw: &[HwKind]) -> Result<Self> {
        Self::open_with(path, hw, Output::Nv12)
    }

    /// As `open`, with frames handed out as `output`.
    pub fn open_with(path: &str, hw: &[HwKind], output: Output) -> Result<Self> {
        ff::init().context("ffmpeg init")?;
        let ictx = ff::format::input(&path).with_context(|| format!("open {path}"))?;
        let stream = ictx
            .streams()
            .best(ff::media::Type::Video)
            .ok_or_else(|| anyhow!("no video stream"))?;
        let stream_index = stream.index();
        let tb = stream.time_base();
        let time_base = tb.numerator() as f64 / tb.denominator() as f64;
        let start_time = match stream.start_time() {
            ffi::AV_NOPTS_VALUE => 0.0,
            t => t as f64 * time_base,
        };
        let frame_rate = [stream.avg_frame_rate(), stream.rate()]
            .into_iter()
            .find(|r| r.numerator() > 0 && r.denominator() > 0)
            .map(|r| r.numerator() as f64 / r.denominator() as f64);
        let params = stream.parameters();

        let mut hw_used = HwKind::None;
        let mut ctx = ff::codec::context::Context::from_parameters(params)?;
        for &k in hw {
            if let Some(t) = k.av_type() {
                unsafe {
                    let mut dev: *mut ffi::AVBufferRef = ptr::null_mut();
                    let r =
                        ffi::av_hwdevice_ctx_create(&mut dev, t, ptr::null(), ptr::null_mut(), 0);
                    if r >= 0 {
                        (*ctx.as_mut_ptr()).hw_device_ctx = ffi::av_buffer_ref(dev);
                        ffi::av_buffer_unref(&mut dev);
                        hw_used = k;
                        break;
                    }
                }
            }
        }
        #[cfg(target_os = "macos")]
        if output == Output::Surface && hw_used == HwKind::VideoToolbox {
            unsafe {
                (*ctx.as_mut_ptr()).get_format = Some(get_format_vt_full_range);
            }
        }
        // software decode: as many threads as ffmpeg likes. A hw decoder works on the GPU, and
        // frame threads would each hold their own reference and output frames (with 4K-class
        // VideoToolbox frames, ~200 MB of them per decoder against ~50 MB with one thread)
        unsafe {
            (*ctx.as_mut_ptr()).thread_count = if hw_used == HwKind::None { 0 } else { 1 };
        }
        let dec = ctx.decoder().video().context("open decoder")?;
        Ok(Self {
            ictx,
            dec,
            stream_index,
            time_base,
            start_time,
            frame_rate,
            hw_used,
            output,
            seq: 0,
            sws: None,
            decoded: ff::frame::Video::empty(),
            sw: ff::frame::Video::empty(),
            eof_sent: false,
            skip_before: None,
        })
    }

    /// Container duration in seconds, if known.
    pub fn duration(&self) -> Option<f64> {
        let d = self.ictx.duration();
        (d > 0).then(|| d as f64 / ffi::AV_TIME_BASE as f64)
    }

    /// PTS (seconds) of the stream's first frame; frames and `seek` use the same clock.
    pub fn start_time(&self) -> f64 {
        self.start_time
    }

    /// Frames per second the stream declares, if it does.
    pub fn frame_rate(&self) -> Option<f64> {
        self.frame_rate
    }

    /// Seeks to the keyframe at or before `secs`. The next `next_frame` decodes forward from
    /// there and returns the first frame at or after `secs` (earlier frames are dropped before
    /// any transfer or conversion).
    pub fn seek(&mut self, secs: f64) -> Result<()> {
        let secs = secs.max(0.0);
        let ts = (secs * ffi::AV_TIME_BASE as f64) as i64;
        self.ictx
            .seek(ts, ..ts)
            .with_context(|| format!("seek to {secs:.3}s"))?;
        self.dec.flush();
        self.eof_sent = false;
        self.skip_before = Some(secs);
        Ok(())
    }

    /// Decodes the next frame. `None` at the end of the stream.
    pub fn next_frame(&mut self) -> Result<Option<VideoFrame>> {
        loop {
            match self.dec.receive_frame(&mut self.decoded) {
                Ok(()) => {
                    if let Some(t) = self.skip_before {
                        let pts = self.decoded.pts().unwrap_or(0) as f64 * self.time_base;
                        // half a millisecond of slack for timestamp rounding
                        if pts + 0.0005 < t {
                            continue;
                        }
                        self.skip_before = None;
                    }
                    return self.convert_decoded().map(Some);
                }
                Err(ff::Error::Other { errno }) if errno == ff::util::error::EAGAIN => {}
                Err(ff::Error::Eof) => return Ok(None),
                Err(e) => return Err(e.into()),
            }
            // the decoder wants input
            if self.eof_sent {
                return Ok(None);
            }
            match self.ictx.packets().next() {
                Some((s, pkt)) => {
                    if s.index() == self.stream_index {
                        self.dec.send_packet(&pkt)?;
                    }
                }
                None => {
                    self.dec.send_eof()?;
                    self.eof_sent = true;
                }
            }
        }
    }

    pub fn hw_used(&self) -> HwKind {
        self.hw_used
    }
    pub fn output(&self) -> Output {
        self.output
    }
    pub fn size(&self) -> (u32, u32) {
        (self.dec.width(), self.dec.height())
    }
    pub fn codec_name(&self) -> String {
        self.dec
            .codec()
            .map(|c| c.name().to_string())
            .unwrap_or_default()
    }

    /// The last decoded frame -> the configured output.
    fn convert_decoded(&mut self) -> Result<VideoFrame> {
        let pts = self.decoded.pts().unwrap_or(0) as f64 * self.time_base;
        #[cfg(target_os = "macos")]
        if self.output == Output::Surface
            && self.decoded.format() == ff::format::Pixel::VIDEOTOOLBOX
        {
            // SAFETY: FFmpeg's VideoToolbox frames carry their CVPixelBufferRef in data[3].
            let pb = unsafe { PixelBuffer::retain((*self.decoded.as_ptr()).data[3].cast()) };
            // anything but '420f' (10-bit, an unexpected range) takes the copy path below
            if let Some(pb) = pb.filter(|pb| pb.pixel_format() == FULL_RANGE_NV12) {
                let (width, height) = pb.size();
                self.seq += 1;
                return Ok(VideoFrame {
                    width,
                    height,
                    data: FrameData::Surface(pb),
                    pts,
                    seq: self.seq,
                    ready_at: Instant::now(),
                });
            }
        }
        let mut frame_ref: &ff::frame::Video = &self.decoded;
        unsafe {
            if !(*self.decoded.as_ptr()).hw_frames_ctx.is_null() {
                let r =
                    ffi::av_hwframe_transfer_data(self.sw.as_mut_ptr(), self.decoded.as_ptr(), 0);
                if r < 0 {
                    bail!("av_hwframe_transfer_data failed: {r}");
                }
                frame_ref = &self.sw;
            }
        }
        let (w, h) = (frame_ref.width(), frame_ref.height());
        let fmt = frame_ref.format();
        let converted;
        let f = if fmt == ff::format::Pixel::NV12 {
            frame_ref
        } else {
            let sws = match &mut self.sws {
                Some(s) => s,
                None => self.sws.insert(Sws(ff::software::scaling::Context::get(
                    fmt,
                    w,
                    h,
                    ff::format::Pixel::NV12,
                    w,
                    h,
                    ff::software::scaling::Flags::FAST_BILINEAR,
                )?)),
            };
            let mut out = ff::frame::Video::empty();
            sws.0.run(frame_ref, &mut out)?;
            converted = out;
            &converted
        };
        let (wu, hu) = (w as usize, h as usize);
        let data = match self.output {
            Output::Nv12 => FrameData::Nv12 {
                y: pack_plane(f.data(0), f.stride(0), wu, hu).into(),
                uv: pack_plane(f.data(1), f.stride(1), wu, hu.div_ceil(2)).into(),
            },
            Output::Bgra | Output::Surface => FrameData::Bgra(nv12_to_bgra(
                wu,
                hu,
                f.data(0),
                f.stride(0),
                f.data(1),
                f.stride(1),
            )),
        };
        self.seq += 1;
        Ok(VideoFrame {
            width: w,
            height: h,
            data,
            pts,
            seq: self.seq,
            ready_at: Instant::now(),
        })
    }
}

fn pack_plane(data: &[u8], stride: usize, row_bytes: usize, rows: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(row_bytes * rows);
    for r in 0..rows {
        let s = r * stride;
        out.extend_from_slice(&data[s..s + row_bytes]);
    }
    out
}

/// NV12 -> BGRA (BT.601 limited range) on the CPU, from strided planes.
pub fn nv12_to_bgra(
    w: usize,
    h: usize,
    y: &[u8],
    y_stride: usize,
    uv: &[u8],
    uv_stride: usize,
) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    for j in 0..h {
        let yrow = &y[j * y_stride..j * y_stride + w];
        let uvrow = &uv[(j / 2) * uv_stride..(j / 2) * uv_stride + w];
        let o = &mut out[j * w * 4..(j + 1) * w * 4];
        for i in 0..w {
            let yv = (yrow[i] as i32 - 16).max(0) * 298;
            let u = uvrow[i & !1] as i32 - 128;
            let v = uvrow[(i & !1) + 1] as i32 - 128;
            let r = (yv + 409 * v + 128) >> 8;
            let g = (yv - 100 * u - 208 * v + 128) >> 8;
            let b = (yv + 516 * u + 128) >> 8;
            o[i * 4] = b.clamp(0, 255) as u8;
            o[i * 4 + 1] = g.clamp(0, 255) as u8;
            o[i * 4 + 2] = r.clamp(0, 255) as u8;
            o[i * 4 + 3] = 255;
        }
    }
    out
}
