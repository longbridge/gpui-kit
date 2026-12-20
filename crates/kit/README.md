# GPUI Kit

One dependency for building desktop applications with GPUI:

```toml
[dependencies]
gpui-kit = "1"
```

Enable the optional GPUI Fast backend without changing application imports:

```toml
[dependencies]
gpui-kit = { version = "1", features = ["gpui-fast"] }
```

This selects GPUI Fast 0.1.x for the core, platforms, and every enabled Kit layer.
`gpui_kit::*`, selective macro imports, and `#[gpui_kit::test]` keep working;
no `[patch]` or `extern crate` alias is needed. The default `gpui-pre` feature
selects the official standalone GPUI release and keeps its existing name for compatibility. To build with Fast alone, turn default features off and
explicitly enable the backend and layers you use:

```toml
[dependencies]
gpui-kit = { version = "1", default-features = false, features = ["gpui-fast", "component", "assets", "x11"] }
```

Cargo features are additive: upstream packages still compile if any dependency
in the graph enables `gpui-pre`. Kit exposes Fast types when `gpui-fast` is enabled.

`gpui-kit` depends on the matching set of GPUI crates, so an application
never lists GPUI itself. `use gpui_kit::*;` is GPUI, and each layer is
reachable by name:

| Path                  | Crate             | Feature          |
| --------------------- | ----------------- | ---------------- |
| `gpui_kit::*`         | `gpui`            | always           |
| `gpui_kit::platform`  | `gpui_platform`   | always           |
| `gpui_kit::base`      | `gpui-base`       | always           |
| `gpui_kit::component` | `gpui-component`  | `component` (on) |
| `gpui_kit::assets`    | `gpui-kit-assets` | `assets` (on)    |

`gpui_kit::application()` opens the platform and `gpui_kit::init()`
initializes the enabled layers:

```rust
use gpui_kit::component::button::*;
use gpui_kit::*;

struct Hello;

impl Render for Hello {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().child(Button::new("ok").primary().label("Let's Go!"))
    }
}

fn main() {
    gpui_kit::application().run(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Hello))
            .detach_and_log_err(cx);
    });
}
```

The `gpui-component` features (`inspector`, `decimal`, `tree-sitter`,
`tree-sitter-languages`, and each `tree-sitter-<language>`) are available on
`gpui-kit` under the same names. `test-support` turns on GPUI's test harness
for `#[gpui_kit::test]`, `TestAppContext`, `VisualTestContext`, and native-platform
rendering support; enable it under `[dev-dependencies]`. It also exposes
`gpui_kit::test::{TestWindowExt, TestAppContextExt, TestSupportExt, ElementSnapshot}` for
UI integration testing: render real components in headless windows, simulate input,
and verify state, focus, layout and application callbacks. `gpui_kit::TestSupportExt` is also
available without the feature: `.test_support()` keeps production render chains
intact and returns the original element in normal builds. Snapshots read native
accessibility properties without hand-supplied state. See [UI integration testing](TESTING.md) for usage.
The independent `profiler` feature enables GPUI frame-event instrumentation and is off by default.

The optional `hot-reload` feature lets you edit a view's `render` method
without losing window state in a debug build of GPUI or GPUI Fast.
Forward it in your application's `Cargo.toml`.

```toml
[features]
hot-reload = ["gpui-kit/hot-reload"]
```

Install the [Dioxus CLI](https://github.com/DioxusLabs/dioxus/releases/tag/v0.7.10) and run
`dx serve --desktop --hot-patch --addr 127.0.0.1 --features hot-reload`.
The app runs code from the development server, so only use one you trust.
Restart the app after changing a type's layout or startup code.

See <https://gpui-kit.com> for the guides.
