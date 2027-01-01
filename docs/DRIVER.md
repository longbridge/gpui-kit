# Driver

`gpui_kit::driver` drives an application's real windows from inside its own
process. The user-facing protocol is documented in
[Driving an app](../website/docs/driver.md); this note records how it is built
and why.

## Placement

The driver is a module of `gpui-kit` behind the `driver` feature, not a crate.
It reuses `gpui_kit::test` for event dispatch and element lookup, and
`gpui_kit::open_window` calls into it, so a separate crate would depend on Kit
while Kit depends on it. `gpui-base`, `gpui-component` and GPUI are unchanged.

`driver` enables `test-support`: element observation (`.test_support()`) and
`Window::render_to_image` only exist there. Measured on a 100 000-row list
with a Checkbox, two Buttons and a Label per row, observation adds about
5–15% to mean frame time in debug builds and nothing measurable to p95.

With the feature off, Kit compiles no driver code and takes no direct
dependencies for it. CI checks this with `cargo tree`.

## Modules

| Module | Role |
| --- | --- |
| `launch` | Pure start decision from the `driver` and `driver-in-release` features, `debug_assertions` and `GPUI_KIT_DRIVER`; size parsing. |
| `command` | Line parser: tokenizer, selectors, targets and options. No GPUI state. |
| `pointer` | Click counting (500 ms, 4 px, per button) and drag paths. |
| `reply` | One-line JSON replies and element serialization. |
| `session` | Executes a parsed command against a window on the main thread. Owns the window list, target, click counter and held button. |
| `runtime` | Transport threads, the main-thread serve loop, frame settling, recording and quit. |
| `record` | Fixed-rate timeline over captured frames and the `ffmpeg` encoder. |
| `activation` | macOS application policy and Windows activation requests. |
| `pipe` | The Windows transport: a named pipe named after the path, restricted to the current user. |

`Session::execute` runs one line synchronously and completes frames itself.
Integration tests use it against `TestAppContext` windows, so they exercise
the same executor as the running driver. It and the recording types are
`#[doc(hidden)]` public only for those tests.

## Start

`open_window` calls `prepare_window` before creating the window. The first
call decides whether to start; a refused start in a release build logs one
line. `driver-in-release` lifts the debug-build condition and is kept apart
from `driver` so that feature unification alone never starts the driver in a
release build. When the driver runs, every window opened through `open_window` is
added to the session, and `GPUI_KIT_DRIVER_SIZE`, when given, sets the size
of its window options. Windows opened with `cx.open_window` directly are not
seen by the driver.

## Transports and the main thread

A transport thread reads lines (standard input, or each socket connection in
turn), sends each to the main thread over a channel, and blocks for the reply
before reading the next. Commands therefore never overlap, and replies come
back in order. The main thread runs a GPUI task that waits up to 10 s for the
first window, then serves requests.

`stdin` quits when input ends and exits with status 1 if any reply was an
error. On Unix the socket transport replaces an existing socket at the path,
refuses any other file and removes it on quit; the socket is bound inside a new
`0700` directory beside the path, made `0600`, then renamed into place, so it
is never reachable with looser permissions. On Windows the same
`socket:<path>` serves the named pipe `\\.\pipe\<path with every `\`
replaced by `/`>`: it is created with a DACL that grants the current user and
nobody else, refuses a name another process already serves, rejects remote
clients and leaves no file behind. One connection is served at a time on both;
the pipe has a single instance, so a second Windows client is refused until
the first connection ends, where a Unix socket would queue it.

## Activation

GPUI sets `NSApplicationActivationPolicyRegular` in
`applicationDidFinishLaunching` before running the application's callback,
and changes it later only on explicit request. The driver sets
`NSApplicationActivationPolicyProhibited` when it starts, which is inside that
callback. From then on `cx.activate(true)` and `window.activate_window()` do
not activate the application: `NSApp.isActive` stays false, no window becomes
key, and `window.is_window_active()` is false. Entering the background records
the current policy, and leaving it (`foreground on`) restores that policy
rather than `Regular`, so an `Accessory` application gets no Dock icon.

On Windows, `gpui_kit::application()` wraps the GPUI platform when the driver
is requested. Once the driver starts, the platform opens background windows
with `focus: false` and leaves `show` alone. Both `Platform::activate` and
`PlatformWindow::activate` check the current policy on the UI thread, so
`foreground on` and `foreground off` apply to existing windows too. Blocking
the request before it reaches GPUI also avoids the synthetic Alt press in
the Windows backend of GPUI 0.3.0. `PlatformWindow::resize` activates the
window there as well, so in the background Kit resizes it itself with
`SWP_NOACTIVATE`. An application that calls `zoom_window()` still activates
its window: Win32 has no way to maximize without activating.

GPUI's focus and key dispatch do not depend on the key window, so clicking an
Input focuses it and typed text and key bindings reach it. Styles that read
`is_window_active()` show the inactive appearance.

## Frames

Each input command dispatches its events through the same helpers as
`TestWindowExt`, which complete a frame synchronously after each event, so
hit testing for the next event sees the new layout. A synchronous draw marks
the frame for presentation; the next display-link tick presents it without
drawing again. The two do not interleave: both run on the main thread and
GPUI guards against re-entrant drawing. Hover state was checked to be stable
across forced display-link redraws.

Before replying, the runtime waits for two `on_next_frame` callbacks so the
frame has reached the screen. AppKit stops the display link for a window
that is hidden or fully covered, and then `on_next_frame` never fires. The
runtime therefore pumps the frame itself (`simulate_next_frame` and a
synchronous draw) when the window reports itself not visible, or when no
frame arrives within 100 ms. `wait`, `frame` and recording pump hidden windows
the same way. `render_to_image` renders the current scene offscreen and works
regardless of occlusion.

`type delay=` and `drag duration=` are paced: the session resolves targets up
front and returns the remaining work as plain commands (one `type` per
character; `down`, the `move`s and `up`), which the runtime runs one at a time
with a `wait` between them and a settle after each. `Session::execute` runs
the same steps without the pauses, so headless tests cover them.

In the default background mode, windows were never on screen in testing on
macOS: `windows` reports every window as `visible: false`, and frames always
come from the driver's own pumping. `GPUI_KIT_DRIVER_FOREGROUND=1` shows them,
at the cost of activating the application.

## Element lookup

Selectors match over `TestQueryExt::elements`, which returns raw observed
facts. A component that delegates its semantics to a native editor (Input)
reports its role and value only through an id lookup, so the driver resolves
each element as an id lookup would and drops the delegated editor itself, so
the component matches once. `ElementSnapshot::focused` panics when a focus
binding was missed; the driver reports that case as `null`.

Ambiguous selectors fall back to the only visible match; otherwise they are
errors listing the matching paths. No lookup panics.

## Recording

A GPUI task captures `render_to_image` at the requested rate and sends frames
with their timestamps to a writer thread. `Recording` places them on a fixed
timeline: frame `k` covers `[k / fps, (k + 1) / fps)`, a gap repeats the last
frame, and a later frame in an already written slot only affects later
repeats, so the output keeps real time when capture falls behind. Frames are
cropped or padded to the first frame's size. The encoder is a trait; the
default pipes raw RGBA to `ffmpeg`.

## Tests

| Layer | Where | Runs |
| --- | --- | --- |
| Parser, click counting, drag paths, replies, start decision, timeline | `#[cfg(test)]` in each module | Default test run with `--features driver` |
| Executor against headless windows | `crates/kit/tests/integration/driver.rs` | Same |
| Screenshots, resize, appearance and recording with the real renderer | `crates/kit/tests/driver_rendering.rs` | `--test driver_rendering`, macOS and Linux CI |
| A real application in a child process: pointer, frontmost application, activation, typing while inactive, covered capture, resize | `crates/kit/tests/driver_native.rs` | Manually, `--test driver_native` on macOS |
| Hidden window activation, initial focus and foreground overrides on a private desktop | `crates/kit/tests/driver_native/windows.rs` | Manually, `--test driver_native` on Windows |
| Driver stays off without debug assertions, and starts with `driver-in-release` | `crates/kit/examples/driver_smoke.rs` | macOS CI |

On macOS, `driver_native` checks that the pointer did not move only when the hardware
did not move it during the run, using the HID system's last pointer event
time, so it can run on a machine in use.

## Not covered

Events enter GPUI after the platform's event translation, so AppKit key
equivalents, input method composition, native menus and WebView content are
outside the driver. Real pointer movement over a driven window still produces
hover events. Screenshots and recordings use `render_to_image`, which GPUI
implements with Metal on macOS, WGPU on Linux and Direct3D 11 on Windows.
On Windows, a custom platform or direct calls to Win32 can bypass the driver.
