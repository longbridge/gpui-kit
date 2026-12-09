//! Turns captured frames into a constant-rate video through a replaceable encoder.
use super::command::VideoFormat;
use anyhow::{Context as _, Result, bail};
use image::RgbaImage;
use std::{
    io::Write,
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    time::Duration,
};

const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// Receives constant-size RGBA frames at a fixed rate.
#[doc(hidden)]
pub trait Encoder: Send {
    /// Called once, before the first frame.
    fn begin(&mut self, width: u32, height: u32, fps: u32) -> Result<()>;
    fn write_frame(&mut self, rgba: &[u8]) -> Result<()>;
    fn finish(&mut self) -> Result<()>;
}

/// Places frames captured at arbitrary times onto a fixed-rate timeline.
///
/// Frame `k` covers `[k / fps, (k + 1) / fps)`. When capture falls behind, the
/// previous frame is repeated to fill the gap; a frame arriving within a slot
/// already written replaces it for later repeats. Frames whose size differs
/// from the first one are cropped or padded at the top-left.
#[doc(hidden)]
pub struct Recording {
    encoder: Box<dyn Encoder>,
    fps: u32,
    size: Option<(u32, u32)>,
    last: Option<Vec<u8>>,
    written: u64,
    duplicated: u64,
}

/// What a finished recording wrote.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub struct RecordingSummary {
    frames: u64,
    duplicated: u64,
    fps: u32,
}

impl RecordingSummary {
    /// Frames written, including repeats.
    pub fn frames(&self) -> u64 {
        self.frames
    }
    /// Frames that repeat the previous one because capture fell behind.
    pub fn duplicated(&self) -> u64 {
        self.duplicated
    }
    pub fn duration(&self) -> Duration {
        Duration::from_nanos((self.frames as u128 * NANOS_PER_SECOND / self.fps as u128) as u64)
    }
}

impl Recording {
    pub fn new(encoder: Box<dyn Encoder>, fps: u32) -> Self {
        Self {
            encoder,
            fps: fps.max(1),
            size: None,
            last: None,
            written: 0,
            duplicated: 0,
        }
    }

    fn slot(&self, at: Duration) -> u64 {
        (at.as_nanos() * self.fps as u128 / NANOS_PER_SECOND) as u64
    }

    /// Adds a frame captured `at` after the recording started.
    pub fn push(&mut self, frame: &RgbaImage, at: Duration) -> Result<()> {
        let (width, height) = match self.size {
            Some(size) => size,
            None => {
                let size = frame.dimensions();
                if size.0 == 0 || size.1 == 0 {
                    bail!("cannot record an empty frame");
                }
                self.encoder.begin(size.0, size.1, self.fps)?;
                self.size = Some(size);
                size
            }
        };
        let pixels = fit(frame, width, height);
        let slot = self.slot(at);
        self.fill_until(slot)?;
        if self.written == slot {
            self.encoder.write_frame(&pixels)?;
            self.written += 1;
        }
        self.last = Some(pixels);
        Ok(())
    }

    fn fill_until(&mut self, slot: u64) -> Result<()> {
        let Some(last) = &self.last else {
            return Ok(());
        };
        while self.written < slot {
            self.encoder.write_frame(last)?;
            self.written += 1;
            self.duplicated += 1;
        }
        Ok(())
    }

    /// Repeats the last frame until `at`, then finishes the encoder.
    pub fn finish(mut self, at: Duration) -> Result<RecordingSummary> {
        if self.last.is_none() {
            bail!("no frames were captured");
        }
        let end = (at.as_nanos() * self.fps as u128).div_ceil(NANOS_PER_SECOND) as u64;
        self.fill_until(end)?;
        self.encoder.finish()?;
        Ok(RecordingSummary {
            frames: self.written,
            duplicated: self.duplicated,
            fps: self.fps,
        })
    }
}

fn fit(frame: &RgbaImage, width: u32, height: u32) -> Vec<u8> {
    if frame.dimensions() == (width, height) {
        return frame.as_raw().clone();
    }
    let mut canvas = RgbaImage::new(width, height);
    image::imageops::replace(&mut canvas, frame, 0, 0);
    canvas.into_raw()
}

/// Pipes raw frames to `ffmpeg`: H.264 in yuv420p for MP4, a generated palette for GIF.
pub(crate) struct FfmpegEncoder {
    path: PathBuf,
    format: VideoFormat,
    child: Option<(Child, ChildStdin)>,
}

impl FfmpegEncoder {
    pub(crate) fn new(path: PathBuf, format: VideoFormat) -> Self {
        Self {
            path,
            format,
            child: None,
        }
    }

    pub(crate) fn is_available() -> bool {
        Command::new("ffmpeg")
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

impl Encoder for FfmpegEncoder {
    fn begin(&mut self, width: u32, height: u32, fps: u32) -> Result<()> {
        let mut command = Command::new("ffmpeg");
        command.args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
        ]);
        command.arg("-s").arg(format!("{width}x{height}"));
        command.arg("-framerate").arg(fps.to_string());
        command.args(["-i", "-"]);
        match self.format {
            // yuv420p needs even dimensions.
            VideoFormat::Mp4 => command.args([
                "-vf",
                "pad=ceil(iw/2)*2:ceil(ih/2)*2",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
            ]),
            VideoFormat::Gif => command.args([
                "-filter_complex",
                "[0:v]split[a][b];[a]palettegen[p];[b][p]paletteuse",
            ]),
        };
        // The `file:` protocol keeps ffmpeg from reading the path as a URL or an option.
        let mut output = std::ffi::OsString::from("file:");
        output.push(&self.path);
        let mut child = command
            .arg(output)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .context("starting ffmpeg")?;
        let stdin = child.stdin.take().context("ffmpeg has no standard input")?;
        self.child = Some((child, stdin));
        Ok(())
    }

    fn write_frame(&mut self, rgba: &[u8]) -> Result<()> {
        let (_, stdin) = self.child.as_mut().context("ffmpeg has not started")?;
        stdin.write_all(rgba).context("writing a frame to ffmpeg")
    }

    fn finish(&mut self) -> Result<()> {
        let (mut child, stdin) = self.child.take().context("ffmpeg has not started")?;
        drop(stdin);
        let status = child.wait().context("waiting for ffmpeg")?;
        if !status.success() {
            bail!("ffmpeg exited with {status}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Log {
        begun: Option<(u32, u32, u32)>,
        frames: Vec<u8>,
        finished: bool,
    }

    struct FakeEncoder(Arc<Mutex<Log>>);

    impl Encoder for FakeEncoder {
        fn begin(&mut self, width: u32, height: u32, fps: u32) -> Result<()> {
            self.0.lock().unwrap().begun = Some((width, height, fps));
            Ok(())
        }
        fn write_frame(&mut self, rgba: &[u8]) -> Result<()> {
            self.0.lock().unwrap().frames.push(rgba[0]);
            Ok(())
        }
        fn finish(&mut self) -> Result<()> {
            self.0.lock().unwrap().finished = true;
            Ok(())
        }
    }

    fn frame(shade: u8, width: u32) -> RgbaImage {
        RgbaImage::from_pixel(width, 2, image::Rgba([shade, 0, 0, 255]))
    }

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn repeats_frames_to_cover_gaps_and_keeps_the_rate() {
        let log = Arc::new(Mutex::new(Log::default()));
        let mut recording = Recording::new(Box::new(FakeEncoder(log.clone())), 10);
        recording.push(&frame(1, 4), ms(0)).unwrap();
        recording.push(&frame(2, 4), ms(100)).unwrap();
        // Capture stalled for 300ms: slots 2 and 3 repeat frame 2.
        recording.push(&frame(3, 4), ms(420)).unwrap();
        // Same slot as frame 3: replaces it for later repeats only.
        recording.push(&frame(4, 4), ms(450)).unwrap();
        let summary = recording.finish(ms(700)).unwrap();
        let log = log.lock().unwrap();
        assert_eq!(log.begun, Some((4, 2, 10)));
        assert_eq!(log.frames, vec![1, 2, 2, 2, 3, 4, 4]);
        assert!(log.finished);
        assert_eq!(summary.frames(), 7);
        assert_eq!(summary.duplicated(), 4);
        assert_eq!(summary.duration(), ms(700));
    }

    #[test]
    fn keeps_the_first_frame_size() {
        let log = Arc::new(Mutex::new(Log::default()));
        let mut recording = Recording::new(Box::new(FakeEncoder(log.clone())), 30);
        recording.push(&frame(1, 4), ms(0)).unwrap();
        let wider = frame(2, 6);
        assert_eq!(fit(&wider, 4, 2).len(), 4 * 2 * 4);
        let narrower = frame(3, 2);
        let fitted = fit(&narrower, 4, 2);
        assert_eq!(&fitted[..4], &[3, 0, 0, 255]);
        assert_eq!(&fitted[8..12], &[0, 0, 0, 0]);
        recording.push(&wider, ms(40)).unwrap();
        assert!(recording.finish(ms(40)).is_ok());
        assert!(
            Recording::new(Box::new(FakeEncoder(log)), 30)
                .finish(ms(10))
                .is_err()
        );
    }
}
