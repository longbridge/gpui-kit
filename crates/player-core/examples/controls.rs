//! cargo run --release --example controls -- <file> [hw: auto|none|...] [output: nv12|bgra|surface]
//! Headless check of `Playback`: play / pause / seek (paused and playing) / scrub burst /
//! end of stream / restart. Reads frames from the LatestFrame like the UI would and prints
//! PASS/FAIL per step; exits non-zero on any failure. Needs a file of 20 s or more.

use gpui_player_core::*;
use std::time::{Duration, Instant};

struct Run {
    pb: Playback,
    slot: LatestFrame,
    failed: u32,
}

impl Run {
    /// Frames taken from the slot during `d`, as (pts, seconds since the call).
    fn collect(&self, d: Duration) -> Vec<(f64, f64)> {
        let t0 = Instant::now();
        let mut out = Vec::new();
        while t0.elapsed() < d {
            if let Some(f) = self.slot.take() {
                out.push((f.pts, t0.elapsed().as_secs_f64()));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        out
    }

    fn check(&mut self, name: &str, ok: bool, detail: String) {
        println!("{} {name}: {detail}", if ok { "PASS" } else { "FAIL" });
        if !ok {
            self.failed += 1;
        }
    }
}

/// media seconds advanced per wall second, from first to last frame
fn rate(fr: &[(f64, f64)]) -> f64 {
    match (fr.first(), fr.last()) {
        (Some(a), Some(b)) if b.1 > a.1 => (b.0 - a.0) / (b.1 - a.1),
        _ => 0.0,
    }
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).expect("usage: controls <file> [hw]");
    let hw_arg = args.get(2).map(String::as_str).unwrap_or("auto");
    let output = match args.get(3).map(String::as_str) {
        None | Some("nv12") => Output::Nv12,
        Some("bgra") => Output::Bgra,
        Some("surface") => Output::Surface,
        Some(o) => anyhow::bail!("unknown output {o}"),
    };
    let hw: Vec<HwKind> = if hw_arg == "auto" {
        HwKind::platform_defaults().to_vec()
    } else {
        vec![HwKind::parse(hw_arg)?]
    };

    let slot = LatestFrame::default();
    let pb = Playback::open(path, &hw, output, slot.clone())?;
    let info = pb.info().clone();
    let dur = info.duration.expect("file has no duration");
    println!(
        "file={path} {} {:?} hw={:?} output={output:?} duration={dur:.2}s",
        info.codec, info.size, info.hw_used
    );
    let mut r = Run {
        pb,
        slot,
        failed: 0,
    };
    let frame = 1.0 / 30.0;

    let fr = r.collect(Duration::from_secs(2));
    let first = fr.first().map_or(-1.0, |f| f.0);
    r.check(
        "play",
        fr.len() >= 55 && first < frame && (rate(&fr) - 1.0).abs() < 0.05,
        format!(
            "{} frames in 2 s, first pts {first:.3}, rate {:.3}",
            fr.len(),
            rate(&fr)
        ),
    );

    r.pb.pause();
    std::thread::sleep(Duration::from_millis(100));
    r.slot.take();
    let fr = r.collect(Duration::from_secs(1));
    let st = r.pb.status();
    r.check(
        "pause",
        fr.is_empty() && !st.playing,
        format!("{} frames in 1 s while paused, status {st:?}", fr.len()),
    );

    let t = Instant::now();
    r.pb.seek(15.0);
    let fr = r.collect(Duration::from_millis(600));
    let lat = fr.first().map_or(f64::NAN, |f| f.1) * 1000.0;
    let pts = fr.first().map_or(-1.0, |f| f.0);
    r.check(
        "seek while paused",
        fr.len() == 1 && (pts - 15.0).abs() < frame,
        format!(
            "{} frame(s), pts {pts:.3}, first frame after {lat:.0} ms ({:.0} ms wall)",
            fr.len(),
            t.elapsed().as_secs_f64() * 1000.0
        ),
    );

    r.pb.play();
    let fr = r.collect(Duration::from_secs(1));
    let first = fr.first().map_or(-1.0, |f| f.0);
    r.check(
        "resume",
        fr.len() >= 27 && (first - 15.0).abs() < 2.0 * frame && (rate(&fr) - 1.0).abs() < 0.05,
        format!(
            "{} frames, first pts {first:.3}, rate {:.3}",
            fr.len(),
            rate(&fr)
        ),
    );

    r.pb.seek(5.0);
    let fr = r.collect(Duration::from_millis(700));
    let lat = fr.first().map_or(f64::NAN, |f| f.1) * 1000.0;
    let first = fr.first().map_or(-1.0, |f| f.0);
    r.check(
        "seek while playing",
        (first - 5.0).abs() < frame && fr.len() >= 15 && fr.windows(2).all(|w| w[1].0 > w[0].0),
        format!(
            "first pts {first:.3} after {lat:.0} ms, then {} frames, increasing",
            fr.len()
        ),
    );

    r.pb.pause();
    std::thread::sleep(Duration::from_millis(100));
    r.slot.take();
    let target = (dur - 2.0).min(19.0);
    for i in 0..=20 {
        r.pb.seek(1.0 + (target - 1.0) * i as f64 / 20.0);
        std::thread::sleep(Duration::from_millis(5));
    }
    let fr = r.collect(Duration::from_millis(800));
    let last = fr.last().map_or(-1.0, |f| f.0);
    r.check(
        "scrub burst (21 seeks in ~100 ms, paused)",
        (last - target).abs() < frame,
        format!(
            "{} preview frame(s), last pts {last:.3} (target {target:.3})",
            fr.len()
        ),
    );

    r.pb.seek(dur - 0.5);
    r.pb.play();
    let fr = r.collect(Duration::from_millis(1500));
    let st = r.pb.status();
    let last = fr.last().map_or(-1.0, |f| f.0);
    r.check(
        "end of stream",
        st.ended && !st.playing && last > dur - 0.1,
        format!(
            "{} frames, last pts {last:.3} of {dur:.3}, status {st:?}",
            fr.len()
        ),
    );

    r.pb.play();
    let fr = r.collect(Duration::from_millis(500));
    let first = fr.first().map_or(-1.0, |f| f.0);
    let st = r.pb.status();
    r.check(
        "play at end restarts",
        first < frame && st.playing && !st.ended,
        format!("first pts {first:.3}, {} frames, status {st:?}", fr.len()),
    );

    let t = Instant::now();
    r.pb.stop();
    println!(
        "stop: thread joined in {:.1} ms",
        t.elapsed().as_secs_f64() * 1000.0
    );
    if r.failed > 0 {
        anyhow::bail!("{} check(s) failed", r.failed);
    }
    println!("all checks passed");
    Ok(())
}
