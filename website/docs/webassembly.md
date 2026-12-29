---
title: WebAssembly
description: Run GPUI Kit applications in the browser as WebAssembly, from the same Rust code as the desktop build.
order: -3.5
---

# WebAssembly

GPUI Kit applications run in the browser as WebAssembly, with the same Rust views and components as the desktop build. Use a browser with **WebGPU or WebGL2** support: GPUI tries WebGPU first and falls back to WebGL2.

The build target is `wasm32-unknown-unknown`. Rust produces a WebAssembly module, `wasm-bindgen` produces its JavaScript bindings, and a web page loads and starts the application. `gpui-kit` already includes GPUI's web platform and exports it as `gpui_kit::web`, so an application needs no extra GPUI dependency for the browser.

The [component gallery](https://gpui-kit.com/gallery/) is the quickest working example. Its [Rust entry point](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/src/lib.rs), [build script](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/scripts/build-wasm.sh) and [JavaScript loader](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/www/src/main.js) show the complete path from a GPUI Kit view to a browser page.

## Run the gallery locally

Install Rust, Bun and `make`. Run these commands from the repository root (the directory containing the workspace `Cargo.toml`):

```sh
cd crates/story-web
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.127
make dev
```

Keep `make dev` running and open **http://localhost:3000/gallery/**. You should see the gallery's component list and a rendered view; the loading indicator alone does not confirm that graphics started. The first Rust build can take longer than later builds. `make dev` builds the WASM module in debug mode, generates bindings in `www/src/wasm/`, installs the web dependencies and starts Vite.

Check the result in this order:

1. The terminal reaches Vite's local URL without a Rust or `wasm-bindgen` error.
2. The browser Network panel shows the generated JavaScript and `.wasm` requests succeeding. Open the `/gallery/` URL above, not the root of the Vite server.
3. The loading indicator gives way to the gallery. Select a story and try a control, such as a button, to check that input reaches the Rust view. A removed loading indicator by itself only proves that the JavaScript loader called `run(...)`.

If you edit a Rust view, keep Vite running in one terminal and run `make build-wasm-dev` from `crates/story-web` in another, then reload the page. Editing the loader or other `www/` files is handled by Vite. This distinction matters because Vite does not compile the Rust crate for you.

The local [toolchain file](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/rust-toolchain.toml) selects nightly; the `wasm-bindgen-cli` version above matches this checkout's [`Cargo.lock`](https://github.com/longbridge/gpui-kit/blob/main/Cargo.lock). If the lockfile changes, match the CLI to the locked `wasm-bindgen` crate version. If another CLI version is already installed, check `wasm-bindgen --version` and reinstall the pinned version with `cargo install -f wasm-bindgen-cli --version 0.2.127`. The [build script](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/scripts/build-wasm.sh) sets an 8 MiB linker stack for the gallery's large render tree, including in debug builds.

For a production gallery build, run `make build-prod` from the same directory. The site bundle lands in `www/dist/` and uses the `/gallery/` base path. Deploy it at that path, or change both the [Vite base](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/www/vite.config.js) and the [Rust asset endpoint](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/src/lib.rs) for your own host.

## Build your own application for the web

A desktop `main` does not run in a page, so the web build starts from an exported function in a `cdylib`. This configuration builds on stable Rust:

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
gpui-kit = { version = "{{gpui_kit_version}}", default-features = false, features = ["gpui-pre", "component", "assets"] }
wasm-bindgen = "0.2"
```

In `src/lib.rs`, register the initial font, initialize Kit and open the window. Save [IBM Plex Sans](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/fonts/IBMPlexSans-Regular.source.ttf) next to the source file as `IBMPlexSans-Regular.ttf`: it is the family GPUI uses for `.SystemUIFont` in the browser. It covers Latin text; see [Fonts and CJK text](#fonts-and-cjk-text) for other scripts.

```rust
use std::{borrow::Cow, cell::RefCell};

use gpui_kit::component::button::*;
use gpui_kit::{prelude::*, *};
use wasm_bindgen::prelude::*;

thread_local! {
    static APPLICATION: RefCell<Option<ApplicationHandle>> = const { RefCell::new(None) };
}

struct Hello {
    count: usize,
}

impl Render for Hello {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .items_center()
            .justify_center()
            .child(format!("Clicked {} times", self.count))
            .child(Button::new("ok").primary().label("Let's Go!").on_click(
                cx.listener(|this, _, _, cx| {
                    this.count += 1;
                    cx.notify();
                }),
            ))
    }
}

#[wasm_bindgen]
pub fn run() {
    gpui_kit::platform::web_init();

    let app = gpui_kit::platform::single_threaded_web()
        .with_assets(gpui_kit::assets::Assets::new("https://example.com/my-app"));
    let handle = app.run_embedded(|cx| {
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(include_bytes!("IBMPlexSans-Regular.ttf"))])
            .expect("failed to load fonts");
        gpui_kit::init(cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
            cx.new(|_| Hello { count: 0 })
        })
        .detach_and_log_err(cx);
    });
    APPLICATION.with(|application| *application.borrow_mut() = Some(handle));
}
```

Build the module, generate its bindings with the `wasm-bindgen-cli` version that matches your `Cargo.lock`, and start it from the page:

```sh
rustup target add wasm32-unknown-unknown
cargo build --target wasm32-unknown-unknown --release
wasm-bindgen target/wasm32-unknown-unknown/release/my_app.wasm --out-dir web --target web
```

```html
<script type="module">
  import init, { run } from "./my_app.js";
  await init();
  run();
</script>
```

Set the `Assets::new` endpoint to the address that serves your [icons](./assets.md#packaging-and-webassembly), without a trailing slash.

## Single-threaded and multithreaded builds

**Single-threaded** builds use stable Rust and run on any static host. Disable `gpui-kit`'s default features, list the ones you need without `web-threads`, and start with `gpui_kit::platform::single_threaded_web()`, as above. Background tasks then share the browser's main thread, so split long computations into short steps. The published gallery also runs on a single thread.

**Multithreaded** builds run background tasks on Web Workers. The `web-threads` feature, on by default, enables them and requires nightly Rust. The standard library must also be rebuilt with shared memory: copy the flags in GPUI's [`.cargo/config.toml`](https://github.com/zed-industries/gpui/blob/main/crates/gpui_platform_web/examples/hello_web/.cargo/config.toml) and add the `rust-src` component, as its [`rust-toolchain.toml`](https://github.com/zed-industries/gpui/blob/main/crates/gpui_platform_web/examples/hello_web/rust-toolchain.toml) does. Start the application with `gpui_kit::application()`.

### Serve a multithreaded build

The workers share WebAssembly memory through `SharedArrayBuffer`, which browsers allow only in a secure context with cross-origin isolation. Serve the page over HTTPS (`localhost` also counts as secure) and send these headers:

```http
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Embedder-Policy: require-corp
```

If the workers do not start, check `window.crossOriginIsolated` in the browser console. It should be `true`; if not, inspect the page's response headers first. Without shared memory or `Atomics.waitAsync`, GPUI logs a warning and continues on a single thread.

## How the web entry point works

The gallery's `run(story, dark, theme_name, theme_json)` is exported with `#[wasm_bindgen]`. Its [loader](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/www/src/main.js) imports the generated JS module, awaits its default WASM initialization, reads the optional `?story=` URL parameter and host theme, then calls `run(...)`. On the Rust side, it calls `gpui_kit::platform::web_init()`, creates a web `Application`, registers assets, and passes a launch closure to `run_embedded`. Once graphics initialization succeeds, that closure calls `gpui_component_story::init(cx)` (which calls `gpui_kit::init(cx)`), loads fonts, applies the theme, and calls `gpui_kit::open_window`. The `ApplicationHandle` returned by `run_embedded` is retained in thread-local storage. Graphics initialization is asynchronous, so that return does not mean the launch closure ran or the first frame painted. For your application, initialize Kit before constructing components, as in [Getting Started](./getting-started.md), and keep the handle alive while the page uses the view.

The gallery uses `WebPlatform::new_with_backend_and_font_fallback` and attaches its fetch HTTP client. `Auto` tries WebGPU and then WebGL2 if WebGPU fails. The current web platform uses one document canvas and one top-level window; another top-level window, or reopening a closed one, is unsupported. Render dialogs inside that window through Kit's `Root`. Reuse the [gallery entry point](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/src/lib.rs) when adapting your own app; keep shared views in Rust, with the page responsible for loading the WASM module and hosting it.

### Trace one launch

| Stage | File or API | What it establishes |
| --- | --- | --- |
| Compile | `scripts/build-wasm.sh` | `cargo rustc` builds the gallery's `cdylib` for `wasm32-unknown-unknown`, then `wasm-bindgen --target web` writes JavaScript bindings and the browser-loadable module into `www/src/wasm/`. |
| Load | `www/index.html` and `www/src/main.js` | The page shows a loading state; the loader imports the generated bindings and awaits their default initializer. This is the JavaScript-to-Rust boundary. |
| Start | `run(...)` in `src/lib.rs` | Rust creates the web platform, supplies assets and keeps the `ApplicationHandle` alive. `run_embedded` starts graphics initialization asynchronously. |
| Open | The launch closure in `src/lib.rs` | Once graphics are ready, it initializes Kit, registers fonts, applies a theme and opens the single GPUI window. Only then can the first view be painted. |

Use this sequence when bringing a desktop app to the browser: keep its GPUI view and state code, then add a web entry point, a page loader and browser resources such as fonts and icons.

## Fonts and CJK text

The GPUI Web platform starts with **no installed font database**. In the gallery, `include_bytes!` embeds four subset TTF files in the WASM module: Inter for UI text, JetBrains Mono for code, Noto Sans SC for the Chinese characters used by the stories, and IBM Plex Sans for GPUI's `.SystemUIFont` alias. The last family must be loaded before the first window, because even initial text measurement can use the default window style and fail when the family is absent. After loading them with `cx.text_system().add_fonts(...)`, the gallery applies its theme and forces its UI and mono family back to bundled fonts; a selected theme can otherwise name a desktop-only family. See the [font setup and theme code](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/src/lib.rs) and [Fonts](./fonts.md).

The [subset script](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/scripts/subset-fonts.py) scans the story sources, plus the files they pull in with `include_str!` such as the README, and retains their characters. In this checkout, the Noto Sans SC subset is **42,092 bytes** versus **1,213,236 bytes** for its checked-in source TTF. Those are font file sizes, not the change in compressed WASM transfer size. New text entered by a visitor is not guaranteed to be in that subset.

For eligible missing emoji and horizontal Han, kana and modern Hangul graphemes, `CanvasFontFallback::EmojiAndCjk` can let the browser measure and draw from its local fonts. GPUI's loaded fonts remain preferred. This fallback works on individual graphemes, so browser font coverage, spacing and typography can differ; it is not a full CJK font replacement. The default policy covers emoji only, while `Disabled` uses loaded fonts alone. The policy is chosen when constructing `WebPlatform` and cannot be changed later.

GPUI also supports **loading a font after startup**. `TextSystem::add_fonts` accepts downloaded font bytes through `Cow::Owned`; it clears font resolution and line-layout caches. After an asynchronous fetch has produced a valid raw font file, install it on the application context and redraw:

```rust
use std::borrow::Cow;

// cx: &mut App; font_bytes: Vec<u8> fetched and checked by your app.
cx.text_system().add_fonts(vec![Cow::Owned(font_bytes)])?;
cx.refresh_windows();
```

Use a raw supported font file such as the TTF in GPUI's [`dynamic_fonts.rs`](https://github.com/zed-industries/gpui/blob/main/crates/gpui_platform_web/examples/hello_web/dynamic_fonts.rs) example, not a font-service CSS response that may refer to WOFF2 subsets. That example uses `cx.on_missing_glyphs(...) -> Subscription` to request a font when needed, retains the subscription and download task, checks for a successful HTTP status and nonempty body, then calls `add_fonts` and `refresh_windows`. Font parsing is checked by `add_fonts`; an HTTP 200 alone does not establish that the response is a usable font. Missing-glyph reports are deduplicated and bounded; a dropped report does not schedule its own retry. The gallery currently **does not** download fonts this way; it embeds subsets and uses Canvas fallback. GPUI Web applies Canvas fallback before reporting missing glyphs, so CJK it draws successfully through Canvas will **not** trigger `on_missing_glyphs`. For high-quality CJK typography, decide which font to fetch from your content or language selection, show a loading or failure state, and test layout after installation. A font downloaded from another origin must also satisfy that host's browser CORS policy.

## Syntax highlighting

Both highlighters of the [Editor](../component/editor.md) build for the browser. `syntect` needs nothing beyond the Rust target. The `tree-sitter` features use the same grammars and highlight queries as a native build, so code is marked the same way on both. The grammars are C, and building them for `wasm32-unknown-unknown` needs:

- a clang with the WebAssembly target: the Xcode Command Line Tools on macOS, the `clang` package on Linux;
- `llvm-ar`, from `rustup component add llvm-tools`. The system `ar` on macOS writes archives that the WebAssembly linker cannot read;
- the libc headers that the `tree-sitter-language` crate ships for WebAssembly. Most grammar crates do not add them themselves.

[`script/wasm-cc-env`](https://github.com/longbridge/gpui-kit/blob/main/script/wasm-cc-env) sets the three variables the `cc` crate reads for that target — `CC_wasm32_unknown_unknown`, `AR_wasm32_unknown_unknown` and `CFLAGS_wasm32_unknown_unknown` — leaving any you have already set. Source it from inside the workspace you build, so the headers match its `Cargo.lock`:

```sh
source script/wasm-cc-env
cargo build --target wasm32-unknown-unknown --release
```

To try it in the gallery, build it with its `tree-sitter` feature from `crates/story-web`: `FEATURES=tree-sitter make dev`. The published gallery highlights with `syntect`.

Eight languages are not available on WebAssembly yet, because their grammar crates do not build for that target. Their features are accepted there and add no language, so `tree-sitter-languages` still builds; text in those languages is shown without highlighting.

| Feature | Why the grammar does not build for WebAssembly |
| --- | --- |
| `tree-sitter-c`, `tree-sitter-csharp`, `tree-sitter-cmake`, `tree-sitter-lua`, `tree-sitter-sql` | The crate's build script compiles libc stubs that `tree-sitter-language` turned into an `#error` for tree-sitter 0.26. |
| `tree-sitter-bash`, `tree-sitter-swift` | The scanner calls `isdigit` or `exit`, which tree-sitter does not provide to scanners on WebAssembly. |
| `tree-sitter-cpp` | The scanner needs `wchar_t` and `static_assert`, which the WebAssembly headers do not declare where it includes them. |

On WebAssembly a tree-sitter language belongs to the thread that created it, so `LanguageRegistry::singleton()` returns the registry of the current thread. Register a custom language on the thread that highlights; in a single-threaded build such as the gallery there is only one. Code folding is off in the browser with either highlighter.

Every grammar adds its parse tables to the module. In a release build of the gallery, the 27 languages that build for WebAssembly make the `.wasm` file 21.7 MB larger than with `syntect`, and 1.9 MB larger after gzip: 51.5 MB (10.9 MB gzipped) against 29.8 MB (9.0 MB gzipped). Enable the languages an application needs rather than `tree-sitter-languages`.

## A smaller GPUI Base example

The [GPUI Base WASM showcase](https://github.com/longbridge/gpui-kit/tree/main/crates/base/examples/wasm) compiles the same [showcase views](https://github.com/longbridge/gpui-kit/tree/main/crates/base/examples/showcase) used by its native example. To run it independently from the repository root, install the matching `wasm-bindgen-cli` if you have not already done so:

```sh
cd crates/base/examples/wasm
rustup target add wasm32-unknown-unknown --toolchain nightly
cargo install wasm-bindgen-cli --version 0.2.127
make dev
```

Keep the server running and open **http://localhost:3001/examples/base/**. It uses `gpui_platform::single_threaded_web()`, generates bindings with `wasm-bindgen`, and serves the examples through Vite. Its `run(component)` export selects a showcase view; the JavaScript loader reads `?component=...` from the URL. The CLI version again follows the workspace `Cargo.lock`. See its [build script](https://github.com/longbridge/gpui-kit/blob/main/crates/base/examples/wasm/scripts/build.sh) and [loader](https://github.com/longbridge/gpui-kit/blob/main/crates/base/examples/wasm/www/src/main.js). The gallery is the better starting point for styled GPUI Kit components; this example isolates the Base primitives.

## Troubleshoot a failed load or blank canvas

Open the browser's **Console and Network** panels first. The gallery loader catches failures while importing the bindings, initializing WASM or calling `run`, and replaces its loading indicator with “Failed to load the application”. Graphics initialization happens later on the web platform's async task; a failure there is logged and a “Failed to initialize browser graphics” message is appended to the page. The loader can therefore disappear before the first frame appears.

| Symptom | Check |
| --- | --- |
| Rust build cannot find the WASM target, or `wasm-bindgen` is not found | Run `rustup target add wasm32-unknown-unknown` in `crates/story-web` so its selected nightly toolchain receives the target. Install the CLI version in `Cargo.lock`, then rerun `make build-wasm-dev`. The Rust compiler build must finish before a Vite page can load the module. |
| JS or `.wasm` request is 404 | Open `/gallery/`, not the site root. Keep Vite's `base: '/gallery/'`, the deployment path and generated files together. Rebuild with `make build-wasm-dev` after Rust changes; ensure the generated `www/src/wasm/` files were included in the web build. |
| `wasm-bindgen` import or instantiation fails | Match `wasm-bindgen-cli` to the locked crate version and regenerate bindings. Serve `.wasm` as `application/wasm`; the generated loader can fall back from streaming compilation when MIME is wrong, but that is slower. Check the Network response instead of assuming the requested URL returned a module. |
| Loading indicator vanishes but canvas stays empty | Read Console errors after `run` returns. `Auto` tries WebGPU and then WebGL2; if both fail, check browser GPU support, policy and hardware acceleration. The web runtime cannot create a second top-level window. |
| Panic or missing text at startup | Register IBM Plex Sans and every initial theme family before opening the window. The gallery's `add_fonts(...).expect(...)` and `open_window(...).expect(...)` turn errors into a panic; its panic hook reports them in Console. |
| Squares or wrong CJK appearance | Confirm the text is in the bundled subset, then check the Canvas fallback policy and actual browser font coverage. Download a suitable raw font when exact shaping matters. |
| Blank icons | Inspect the exact icon URL, HTTP status and CORS. `Assets::load` concatenates the endpoint and `/assets/icons/...` literally: an endpoint ending in `/`, as in the gallery, produces `//assets/` in the URL. Set an endpoint without a trailing slash in your app. The gallery's fixed endpoint points to the published site even during local development. Its asset loader caches a successful fetch but does not itself request a window refresh, so if the icon remains blank, trigger another render and check the Console for asset errors. |

## Package size and delivery

`include_bytes!` puts the gallery's subset fonts **inside the WASM payload**, so visitors download them with the module before they can see a first frame. The gallery also bundles the component stories and rendering stack; icon SVGs are separate on-demand requests. Vite packages the JavaScript loader and WASM for `/gallery/`, but changing only the Vite base will not change the Rust icon endpoint. After `make build-prod`, `ls -lh www/dist/assets/*.wasm` shows the uncompressed module size. Compare the **compressed transfer sizes** of that module and JS in the browser Network panel, and record the first-load time on a throttled connection. Local file size, CDN compression, browser cache state, compilation time and GPU initialization are different costs.

Before publishing a copy of this gallery, serve `www/dist/` from the intended `/gallery/` path and repeat the three browser checks above against that served copy. Confirm that the generated `.wasm` and JS URLs resolve on the deployed host, and that icon, theme and font requests reach the hosts you intended. The example's asset endpoint is hard-coded to the published GPUI Kit site, so a successful local gallery does **not** prove that a separately hosted copy serves its own icons. Record a cold load and a warm load separately; browser caching changes the result. The repository's [release workflow](https://github.com/longbridge/gpui-kit/blob/main/.github/workflows/release-website.yml) builds both WASM examples and copies their `dist/` files under the corresponding website paths, but it does not replace browser testing on the final host.

To reduce the first download, enable only the component and grammar features the application uses, subset the bundled fonts, and load further fonts on demand.

## Platform differences

Views, layout, styling, themes and components are shared with the desktop build. The browser differs in these areas:

| Area | In the browser |
| --- | --- |
| Windows | One top-level window fills one canvas. Dialogs and sheets render inside it through Kit's `Root`; menus and popovers stay inside it too. A second or reopened top-level window returns an error. |
| Assets | `Assets::new(endpoint)` fetches icon SVGs on demand from `endpoint` + `/assets/icons/...`. See [Icons & Assets](./assets.md). |
| Fonts | No fonts are preinstalled. Bundle the initial families, load more at runtime, and let the browser draw missing emoji and CJK text. See [Fonts](./fonts.md). |
| Keyboard and IME | A hidden `<textarea>` receives keyboard and composition events. Browser and system shortcuts can take precedence over application key bindings. |
| Networking | `WebPlatform::fetch_http_client()` provides an `HttpClient` based on the browser's `fetch`. Install it with `Application::with_http_client`, as in [Fonts](./fonts.md#browser-canvas-fallback); URL images need it. Cross-origin requests follow CORS. |
| Clipboard | Copying text, paste events and the asynchronous `read_from_clipboard_async` work through the browser, with its permission rules. The synchronous `read_from_clipboard` returns `None`. |
| Files and system services | GPUI's file dialogs, native menus, credential storage and quitting the application are not available. Put them behind target-specific code; see [Coding Guides](./coding-guides.md#platform-and-capability-boundaries). |
| [Accessibility](./accessibility.md) | The interface is painted on a canvas, and the roles and labels declared in GPUI are not exposed to the browser's accessibility tree. Provide an HTML alternative for content that must reach screen readers. |
