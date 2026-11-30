# GPUI Player Core

The decoding and playback behind `gpui-player`, on FFmpeg, with no GPUI dependency.

- `FileDecoder`: demux and decode a file, hardware-accelerated where possible, with
  frame-accurate `seek`. Frames come as NV12, as BGRA converted on the decoding thread, or on
  macOS as VideoToolbox's own `CVPixelBuffer` (`Output::Surface`, for `Window::paint_surface`).
- `Playback`: one or more `Track`s on one clock, each on its own decoder thread, with play,
  pause and seek. Each thread releases a frame when the clock reaches its time; a burst of seeks
  collapses to the last. A `Track` is a file, or several files (`Chunk`s) back to back, and the
  next file is opened ahead so playing through a boundary does not stall.
- `LatestFrame`: a single-frame mailbox from a decoder thread to the UI. Only the newest frame is
  kept, and a waker tells the UI to redraw.

FFmpeg's libraries are linked from the system (`pkg-config` or `FFMPEG_DIR`), any release from
3.4 on; see `gpui-player`'s README.

`examples/controls.rs` checks play, pause, seeks, a scrub burst and the end of a file headlessly:

```
cargo run -p gpui-player-core --example controls -- <file of 20 s or more>
```

## License

Apache-2.0
