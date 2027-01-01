---
title: Driving an app
description: Drive a running GPUI Kit application's real windows from a script or a local socket — clicks, typing, screenshots and recordings — without moving the pointer or taking the foreground.
order: -3.385
example: false
---

# Driving an app

`gpui_kit::driver` controls a running application from inside its own process.
It sends pointer and keyboard input to the application's real windows, finds
elements by label, role or [`ElementId`](./element_id), and saves screenshots
and recordings. A person or a coding agent can use it to check a UI change in
the real application, at the size and theme the user sees.

The driver does not move the system pointer. On macOS and Windows it also
blocks activation requests so you can keep working in another application
while a script runs.

Elements are found through the same observation as
[UI integration tests](./test), and a driver `click` sends the same events as
`TestWindowExt::click`. Prefer a UI integration test for behavior that must
stay correct; use the driver to look at the running application.

## Enable it

Add a feature to the application that forwards to Kit's `driver` feature:

```toml
[features]
driver = ["gpui-kit/driver"]
```

No code change is needed. The driver starts when
[`gpui_kit::open_window`](./window) opens the first window, and controls every
window opened through it. It starts only when all three hold:

1. the `driver` feature is enabled;
2. the build has debug assertions, as `cargo run` and `cargo build` do by
   default, or enables [`driver-in-release`](#drive-a-release-build) — any
   other release build ignores the request and logs one line;
3. `GPUI_KIT_DRIVER` is `stdin` or `socket:<path>`.

With the feature off, the driver adds no code and no dependencies.

### Drive a release build

To drive an optimized build, enable `driver-in-release`, which includes
`driver`:

```toml
[features]
driver-in-release = ["gpui-kit/driver-in-release"]
```

The driver still starts only when `GPUI_KIT_DRIVER` is set, but any process
run by the same user can set it or connect to the socket and take full
control of the application. Enable it only in builds distributed internally
to machines you trust, never in a build you publish; see
[Security](#security).

The feature is separate from `driver` on purpose: another crate in the
dependency graph can turn `driver` on through feature unification without
anyone choosing it for a release, so only a build that names
`driver-in-release` starts the driver without debug assertions. An
application's `--all-features` turns on every feature it declares, this one
included, so build what you publish with an explicit feature list.

The driver brings Kit's `test-support`: every observed element records its
state each frame, whether or not the driver is running. Do not take
performance measurements from such a build as those of the shipped
application.

## Run a script

With `GPUI_KIT_DRIVER=stdin`, the application reads one command per line from
standard input and writes one JSON reply per line to standard output. It quits
when the input ends. The exit status is 1 if any command failed; later
commands still run.

```sh
cat > check.txt <<'EOF'
# Lines starting with # are comments.
click label:Name
type Ada Lovelace
key secondary-s
find role:status
screenshot /tmp/saved.png
EOF
GPUI_KIT_DRIVER=stdin cargo run --features driver < check.txt
```

```text
{"ok":true,"x":136.0,"y":90.0,"clicks":1}
{"ok":true,"characters":12}
{"ok":true}
{"ok":true,"count":1,"elements":[{"role":"status","label":"Saved","value":null,...}]}
{"ok":true,"path":"/tmp/saved.png","width":2048,"height":1536,"scale":2.0}
```

A failed command replies `{"ok":false,"error":"..."}`. Errors name what went
wrong and how to continue, for example the visible labels when nothing
matched.

## Connect to a socket

With `GPUI_KIT_DRIVER=socket:/tmp/app.sock`, the application listens on a Unix
domain socket and keeps running between connections. Each connection sends
commands and reads replies in the same line format; `quit` ends the
application.

```sh
GPUI_KIT_DRIVER=socket:/tmp/app.sock cargo run --features driver &
printf 'windows\nscreenshot /tmp/now.png\n' | nc -U /tmp/app.sock
```

The socket is created with mode `0600`. An existing socket at the path is
replaced; any other file there stops the driver from starting. The socket is
removed when the application quits.

On Windows the same variable serves a named pipe instead: `socket:C:\tmp\app.sock`
listens on `\\.\pipe\C:/tmp/app.sock`, the path with every `\` replaced by `/`.
The pipe grants the current user and nobody else, refuses a name another
process already serves, rejects remote clients, and leaves no file at the
path. One connection is served at a time, as on Unix. Unlike a Unix socket, the pipe
has a single instance: a second client is refused with a busy error until the
first connection ends, so it has to wait and retry. Connect with any named
pipe client, for example:

```powershell
$pipe = [System.IO.Pipes.NamedPipeClientStream]::new(".", "C:/tmp/app.sock", "InOut")
$pipe.Connect()
$out = [System.IO.StreamWriter]::new($pipe); $out.AutoFlush = $true
$out.WriteLine("windows")
[System.IO.StreamReader]::new($pipe).ReadLine()
```

## Commands

The command set is unstable: commands and replies may change in any release
while the driver matures.

Coordinates are logical pixels from the window's top-left corner. A target is
either `x y` or a selector.

| Command | Effect |
| --- | --- |
| `windows` | Lists windows: `id`, `title`, `width`, `height`, `visible`, `denied`, `target`. |
| `target <id or title>` | Sends later commands to that window. The first window is the default. |
| `find <selector>` | Lists matching elements with `role`, `label`, `value`, `bounds`, `visible`, `focused`, `disabled` and `path`, plus `checked`, `selected` and `expanded` when they apply. |
| `move <target>` | Moves the pointer, for hover. |
| `click <target> [left\|right\|middle] [count=N] [mods=cmd,shift]` | Clicks the target's center. |
| `down <target> [button] [mods=…]`, `up <target> [button] [mods=…]` | Presses or releases a button. |
| `drag <from> [to] <to> [steps=N] [duration=ms] [mods=…]` | Drags with the left button through `N` moves; 8 by default. `duration=` spreads the drag over that many milliseconds, with a move about every frame unless `steps=` is given, so a recording shows it. |
| `scroll <target> <dx> <dy> [pixel\|line]` | Sends a wheel event; pixels by default. |
| `key <keystroke>…` | Presses keys such as `secondary-shift-p`, `enter` or `escape`. `secondary-` is `cmd` on macOS and `ctrl` elsewhere. |
| `type [delay=ms] <text>` | Types the rest of the line. Quote it to keep leading or trailing spaces; inside double quotes `\n` is Enter. `delay=` pauses between characters, so typing can be watched. |
| `wait <ms>` | Lets time pass while frames continue. |
| `frame [n]` | Waits for `n` frames; 1 by default. |
| `screenshot <file.png>` | Saves the window's current frame. |
| `record start <file.mp4\|file.gif> [fps=N]`, `record stop` | Records the window; 30 frames per second by default. |
| `resize <width> <height>` | Resizes the window. |
| `appearance light\|dark` | Switches the theme mode. |
| `foreground on\|off` | Lets the application become active again, or stops it. |
| `quit` | Quits the application. |

Clicks within 500 ms and 4 pixels of the previous one count as a double or
triple click, across commands as well as with `count=`. Modifiers in `mods=`
are pressed before the pointer moves and released afterwards, with the same
modifier-change events a real keyboard sends.

Each input command replies after the window has drawn the frame it caused,
so a `click` that opens a menu can be followed directly by a `click` on one of
its items.

### Selectors

| Term | Matches |
| --- | --- |
| `id:save` | An observed element whose [`ElementId`](./element_id) is `save`. |
| `label:Save` | The exact accessible label. |
| `role:button` | The accessibility role, ignoring case, `-`, `_` and spaces: `role:checkbox`, `role:text-input`. |
| `within=dialog` | Only inside the element with that id. |
| `nth=N` | The `N`th match, counting from 0, top to bottom and then left to right. |

Combine terms to narrow a match: `click role:button label:Save within=dialog`.
Quote values with spaces or quotes: `label:"Save as…"`. When several elements
match and exactly one is visible, that one is used; otherwise the command
fails and lists the matching paths. A command that activates an element fails
when the element is hidden or disabled.

Only elements that report themselves to `gpui_kit::test` can be found by
selector; standard components do. For your own elements, add
`.test_support()` as in [UI integration tests](./test). Anything else can be
reached by coordinates.

## Windows and the foreground

On macOS and Windows the driver ignores `cx.activate(true)` and
`window.activate_window()` by default. Driver input still reaches the window.
Set `GPUI_KIT_DRIVER_FOREGROUND=1` or send `foreground on` to allow activation
again. Send `foreground off` to block subsequent requests.

On Windows, start the app with `gpui_kit::application()`. New windows open
without taking focus and keep the app's `show` setting. A hidden window stays
hidden when the app asks to activate it. You can still click a visible window
to give it focus.

`GPUI_KIT_DRIVER_SIZE=1200x800` sets the requested size for new windows.
On Windows, GPUI 0.3.0 can return a 1×1 screenshot for a window opened with
`show: false`. Send `resize 1200 800` first to give the window a usable size
without showing it.

A window that is hidden or covered receives no frames from the system. The
driver then completes frames itself, so input, `wait`, screenshots and
recordings keep working. On macOS a background window may stay off screen
or count as covered. To watch it, set
`GPUI_KIT_DRIVER_FOREGROUND=1`, which lets the application become active.

## Refuse driver input to a window

Call `gpui_kit::driver::deny_input` for windows that hold credentials or
confirm irreversible actions. Pointer, keyboard and text commands for that
window then fail; `find` and `screenshot` still work.

```rust
gpui_kit::open_window(options, cx, |window, cx| {
    #[cfg(feature = "driver")]
    gpui_kit::driver::deny_input(window);
    cx.new(|cx| SignIn::new(window, cx))
})
```

## Screenshots and recordings

Screenshots render the window's current frame offscreen at its scale factor,
so they show the window's own content even when other windows cover it.
Recordings capture frames the same way and pipe them to `ffmpeg`, which must
be on `PATH`: MP4 uses H.264 in `yuv420p`, and GIF uses a generated palette.
When capture falls behind, the previous frame is repeated so the recording
keeps its real duration.

## Security

The driver gives whoever can write to its input full control of the
application. Enable the feature only in builds you run yourself, and use the
socket transport only on a machine you trust: its permissions keep other users
out, not other processes of the same user.

Without `driver-in-release`, release builds never start the driver, even with
the `driver` feature and the variable set. With it, that safeguard is gone:
any process run by the same user can launch the application with
`GPUI_KIT_DRIVER` set, or connect to its socket, and then type into its
windows, click anything in them, and read them through screenshots. Enable it
only in builds distributed internally to trusted machines.
[`deny_input`](#refuse-driver-input-to-a-window) keeps refusing input to the
windows that call it, but they can still be queried and captured.

## Platform support

| | macOS | Linux | Windows |
| --- | --- | --- | --- |
| Input, `find`, windows | Yes | Yes | Yes |
| Screenshots and recordings | Yes (Metal) | Yes (WGPU) | Yes (Direct3D 11) |
| `socket:` transport | Yes | Yes | Yes (named pipe) |
| Blocking activation requests | Yes | No | Yes |

## Limitations

- Events are delivered to GPUI, after the system's own event handling. The
  driver does not test how the platform translates keyboard and mouse events,
  input method composition, native menus or WebView content.
- Moving the real pointer over a driven window still produces hover events.
- A window that never becomes active shows its inactive appearance, for
  example in focus rings that depend on `window.is_window_active()`.
- On Linux the driver does not block activation. On Windows a custom platform
  passed to `Application::with_platform` or a direct call to Win32 bypasses
  the driver's activation policy.
- Only windows opened with `gpui_kit::open_window` are driven. A window opened
  with `cx.open_window` directly is not listed by `windows`.
- `appearance` needs Kit's `component` feature, which owns the theme.
