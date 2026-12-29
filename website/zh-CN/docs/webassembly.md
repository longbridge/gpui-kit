---
title: WebAssembly
description: 用与桌面端相同的 Rust 代码，以 WebAssembly 在浏览器中运行 GPUI Kit 应用。
order: -3.5
---

# WebAssembly

GPUI Kit 应用以 WebAssembly 的形式在浏览器中运行，与桌面端共用同一套 Rust 视图和组件。请使用支持 **WebGPU 或 WebGL2** 的浏览器：GPUI 优先使用 WebGPU，不可用时改用 WebGL2。

构建目标是 `wasm32-unknown-unknown`：Rust 生成 WebAssembly 模块，`wasm-bindgen` 生成 JavaScript 绑定，网页负责加载并启动应用。`gpui-kit` 已包含 GPUI 的 Web 平台，并以 `gpui_kit::web` 导出，应用无需为浏览器另加 GPUI 依赖。

[组件画廊](https://gpui-kit.com/gallery/)是最快可运行的示例。它的 [Rust 入口](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/src/lib.rs)、[构建脚本](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/scripts/build-wasm.sh)和 [JavaScript 加载器](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/www/src/main.js)展示了从 GPUI Kit 视图到浏览器页面的完整路径。

## 在本地运行画廊

准备好 Rust、Bun 和 `make`，然后从仓库根目录（包含工作区 `Cargo.toml` 的目录）执行：

```sh
cd crates/story-web
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.127
make dev
```

保持 `make dev` 运行，打开 <http://localhost:3000/gallery/>。成功后应看到画廊的组件列表和渲染视图；仅看到加载提示并不能说明图形初始化已经完成。首次 Rust 构建可能比后续构建慢。`make dev` 以 debug 模式构建 WASM，在 `www/src/wasm/` 生成绑定，安装 Web 依赖并启动 Vite。

按下面的顺序验收：

1. 终端显示 Vite 的本地地址，且 Rust 编译和 `wasm-bindgen` 均未报错。
2. 浏览器 Network 面板中，生成的 JavaScript 与 `.wasm` 请求均成功。使用上面的 `/gallery/` 地址，而不是 Vite 服务器根路径。
3. 加载提示消失后出现画廊。打开一个组件故事并操作按钮等控件，确认输入确实传到了 Rust 视图。加载提示消失本身只说明 JavaScript 加载器调用了 `run(...)`。

修改 Rust 视图时，可在一个终端保持 Vite 运行，另一个终端进入 `crates/story-web` 执行 `make build-wasm-dev`，再刷新页面。修改加载器或其他 `www/` 文件由 Vite 处理。Vite 不会自行重新编译 Rust crate，这两种修改不能混为一谈。

[本地工具链文件](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/rust-toolchain.toml)选用 nightly；上述 `wasm-bindgen-cli` 版本与当前检出的 [`Cargo.lock`](https://github.com/longbridge/gpui-kit/blob/main/Cargo.lock) 一致。如果锁文件更新，请让 CLI 版本与锁定的 `wasm-bindgen` crate 版本保持一致。如果已安装其他版本，可运行 `wasm-bindgen --version` 检查，再用 `cargo install -f wasm-bindgen-cli --version 0.2.127` 安装锁定的版本。[构建脚本](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/scripts/build-wasm.sh)为画廊较大的渲染树设置 8 MiB 链接栈，debug 构建也会使用该设置。

要构建生产版画廊，在同一目录运行 `make build-prod`。网页产物位于 `www/dist/`，基础路径为 `/gallery/`。请部署到这个路径；如果部署在其他路径，需要同时调整 [Vite 基础路径](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/www/vite.config.js)和 [Rust 资源端点](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/src/lib.rs)。

## 将自己的应用构建到 Web

网页不会执行桌面端的 `main`，因此 Web 构建从 `cdylib` 导出的函数启动。下面的配置使用 stable Rust 即可构建：

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
gpui-kit = { version = "{{gpui_kit_version}}", default-features = false, features = ["gpui-pre", "component", "assets"] }
wasm-bindgen = "0.2"
```

在 `src/lib.rs` 中注册初始字体、初始化 Kit 并打开窗口。请把 [IBM Plex Sans](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/fonts/IBMPlexSans-Regular.source.ttf) 以 `IBMPlexSans-Regular.ttf` 为文件名保存在源文件旁边：GPUI 在浏览器中用这个字体对应 `.SystemUIFont`。它覆盖拉丁文字；其他文字见[字体与中日韩文本](#字体与中日韩文本)。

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

构建模块，用与 `Cargo.lock` 版本一致的 `wasm-bindgen-cli` 生成绑定，再从页面启动：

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

将 `Assets::new` 的 endpoint 设为提供[图标](./assets.md#打包与-webassembly)的地址，末尾不加斜杠。

## 单线程与多线程构建

**单线程**构建使用 stable Rust，可以部署到任意静态托管服务。关闭 `gpui-kit` 的默认 feature，只列出需要的 feature（不含 `web-threads`），并像上面那样用 `gpui_kit::platform::single_threaded_web()` 启动。此时后台任务与界面共用浏览器主线程，耗时计算应拆成小步执行。已发布的画廊同样以单线程运行。

**多线程**构建在 Web Worker 中运行后台任务。默认开启的 `web-threads` feature 提供这项能力，需要 nightly Rust。标准库也要以共享内存方式重新构建：请复制 GPUI [`.cargo/config.toml`](https://github.com/zed-industries/gpui/blob/main/crates/gpui_platform_web/examples/hello_web/.cargo/config.toml) 中的参数，并按它的 [`rust-toolchain.toml`](https://github.com/zed-industries/gpui/blob/main/crates/gpui_platform_web/examples/hello_web/rust-toolchain.toml) 添加 `rust-src` 组件。应用用 `gpui_kit::application()` 启动。

### 部署多线程构建

Worker 之间通过 `SharedArrayBuffer` 共享 WebAssembly 内存，浏览器只在安全上下文且启用跨源隔离时允许使用它。请通过 HTTPS 提供页面（`localhost` 也属于安全上下文），并发送以下响应头：

```http
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Embedder-Policy: require-corp
```

如果 Worker 没有启动，先在浏览器控制台查看 `window.crossOriginIsolated`，它应为 `true`；否则先检查页面的响应头。没有共享内存或 `Atomics.waitAsync` 时，GPUI 会输出警告并以单线程继续运行。

## Web 入口的工作方式

画廊使用 `#[wasm_bindgen]` 导出 `run(story, dark, theme_name, theme_json)`。[加载器](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/www/src/main.js)导入生成的 JS 模块，等待默认 WASM 初始化完成，读取可选的 `?story=` 参数及宿主主题，再调用 `run(...)`。Rust 端先调用 `gpui_kit::platform::web_init()`，创建 Web `Application`、注册资源，并将启动闭包传给 `run_embedded`。图形初始化成功后，该闭包才调用 `gpui_component_story::init(cx)`（其中会调用 `gpui_kit::init(cx)`）、加载字体、应用主题，最后调用 `gpui_kit::open_window`。`run_embedded` 返回的 `ApplicationHandle` 保存在 thread-local 状态中。图形初始化是异步的，因此该函数返回时，启动闭包可能尚未运行，首帧也可能尚未绘制。改造自己的应用时，也要像[快速开始](./getting-started.md)那样先初始化 Kit，并在页面使用视图期间保留 handle。

画廊通过 `WebPlatform::new_with_backend_and_font_fallback` 选择 Web 平台，同时接入 fetch HTTP client。`Auto` 先尝试 WebGPU，失败后再尝试 WebGL2。当前 Web 平台使用一个文档级 canvas，且只支持一个顶层窗口；不能再打开第二个顶层窗口，也不能在关闭后重新打开。对话框应通过 Kit 的 `Root` 在该窗口内渲染。可以参照[画廊入口](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/src/lib.rs)改造应用：共用视图留在 Rust 中，网页负责加载 WASM 模块并提供宿主页面。

### 跟踪一次启动

| 阶段 | 文件或 API | 完成的工作 |
| --- | --- | --- |
| 编译 | `scripts/build-wasm.sh` | `cargo rustc` 将画廊的 `cdylib` 编译为 `wasm32-unknown-unknown` 目标；随后 `wasm-bindgen --target web` 将 JavaScript 绑定和可供浏览器加载的模块写入 `www/src/wasm/`。 |
| 加载 | `www/index.html` 与 `www/src/main.js` | 页面先显示加载状态；加载器导入生成的绑定并等待默认初始化函数。这一步跨越 JavaScript 与 Rust 的边界。 |
| 启动 | `src/lib.rs` 中的 `run(...)` | Rust 创建 Web 平台，提供资源并保留 `ApplicationHandle`；`run_embedded` 异步启动图形初始化。 |
| 开窗 | `src/lib.rs` 中的启动闭包 | 图形初始化成功后才初始化 Kit、注册字体、应用主题并打开唯一的 GPUI 窗口；之后首个视图才能绘制。 |

将桌面应用带到浏览器时，可按这个顺序进行：保留 GPUI 视图与状态代码，再添加 Web 入口、页面加载器，以及字体、图标等浏览器资源。

## 字体与中日韩文本

GPUI Web 平台启动时的字体数据库是**空的**。画廊使用 `include_bytes!` 将四个 TTF 子集嵌入 WASM：Inter 用于界面文字，JetBrains Mono 用于代码，Noto Sans SC 包含故事中用到的汉字，IBM Plex Sans 对应 GPUI 的 `.SystemUIFont` 别名。最后这个字体必须先于首个窗口加载：初始文本测量也可能沿用窗口默认样式，如果对应字体不存在，文本系统就会报错。画廊先调用 `cx.text_system().add_fonts(...)`，再应用主题，并把界面字体与等宽字体强制设回已打包的字体；选中的主题可能指定仅桌面端存在的字体。详见[字体初始化与主题代码](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/src/lib.rs)和[字体](./fonts.md)。

[子集脚本](https://github.com/longbridge/gpui-kit/blob/main/crates/story-web/scripts/subset-fonts.py)扫描故事源码，以及这些源码通过 `include_str!` 引入的文件（例如 README），只保留其中出现的字符。当前检出中，Noto Sans SC 子集为 **42,092 字节**，仓库内对应的原始 TTF 为 **1,213,236 字节**。这是字体文件大小，不能当作压缩后 WASM 传输量的差值。访客输入的新文字不一定包含在该子集中。

对于符合条件、打包字体缺少的 emoji，以及横排汉字、假名和现代谚文字素，`CanvasFontFallback::EmojiAndCjk` 可让浏览器用本机字体测量并绘制。GPUI 已加载的字体仍优先。回退按单个字素工作，因此字形覆盖、字距和排版特性取决于浏览器，不能代替完整的中日韩字体。默认策略仅覆盖 emoji，`Disabled` 则只使用已加载字体。策略在构造 `WebPlatform` 时确定，之后不能更改。

GPUI 也支持**启动后加载字体**。`TextSystem::add_fonts` 可以通过 `Cow::Owned` 接收下载的字体字节，并使字体解析及行布局缓存失效。异步请求得到并检查过有效的原始字体文件后，在应用上下文注册并刷新窗口：

```rust
use std::borrow::Cow;

// cx: &mut App; font_bytes: Vec<u8>, downloaded and validated by the application.
cx.text_system().add_fonts(vec![Cow::Owned(font_bytes)])?;
cx.refresh_windows();
```

使用 GPUI [`dynamic_fonts.rs`](https://github.com/zed-industries/gpui/blob/main/crates/gpui_platform_web/examples/hello_web/dynamic_fonts.rs) 示例所示的原始 TTF 等受支持字体文件，不要把字体服务的 CSS 响应直接传给文本系统；CSS 可能引用 WOFF2 子集。该示例通过 `cx.on_missing_glyphs(...) -> Subscription` 在缺字时请求字体，保留订阅与下载 task，检查 HTTP 状态是否成功、响应体是否非空，再调用 `add_fonts` 与 `refresh_windows`。字体是否能解析由 `add_fonts` 检查；仅有 HTTP 200 不能证明响应是可用字体。缺字报告会去重，队列有长度限制；报告丢弃后不会自动安排重试。当前画廊**没有**按需下载字体，而是打包子集并使用 Canvas 回退。GPUI Web 先应用 Canvas 回退，再报告缺字；成功由 Canvas 绘制的中日韩文字**不会**触发 `on_missing_glyphs`。如果需要准确的中日韩排版，应根据内容或语言选择决定要下载哪种字体，提供加载和失败状态，并在安装后检查布局。跨域字体下载还必须符合对方服务器的 CORS 策略。

## 语法高亮

[编辑器](../component/editor.md)的两种高亮引擎都可以构建到浏览器中。`syntect` 除 Rust 目标外不需要其他工具。`tree-sitter` 系列 feature 使用与原生构建相同的 grammar 和高亮查询，因此两端对代码的标记一致。grammar 用 C 编写，为 `wasm32-unknown-unknown` 构建时需要：

- 支持 WebAssembly 目标的 clang：macOS 上来自 Xcode Command Line Tools，Linux 上来自 `clang` 软件包；
- `llvm-ar`，通过 `rustup component add llvm-tools` 安装。macOS 系统自带的 `ar` 生成的归档文件，WebAssembly 链接器无法读取；
- `tree-sitter-language` crate 为 WebAssembly 提供的 libc 头文件。大多数 grammar crate 不会自行添加这些头文件。

[`script/wasm-cc-env`](https://github.com/longbridge/gpui-kit/blob/main/script/wasm-cc-env) 会设置 `cc` crate 针对该目标读取的三个变量：`CC_wasm32_unknown_unknown`、`AR_wasm32_unknown_unknown` 和 `CFLAGS_wasm32_unknown_unknown`；已经设置的变量保持不变。请在要构建的 workspace 内 `source` 它，使头文件与该 workspace 的 `Cargo.lock` 一致：

```sh
source script/wasm-cc-env
cargo build --target wasm32-unknown-unknown --release
```

如需在画廊中试用，在 `crates/story-web` 中启用它的 `tree-sitter` feature 构建：`FEATURES=tree-sitter make dev`。已发布的画廊仍使用 `syntect` 高亮。

有八种语言目前无法在 WebAssembly 上使用，原因是它们的 grammar crate 无法为该目标构建。在 WebAssembly 上可以启用这些 feature，但不会添加对应语言，所以 `tree-sitter-languages` 仍能构建；这些语言的文本显示为无高亮的纯文本。

| Feature | grammar 无法为 WebAssembly 构建的原因 |
| --- | --- |
| `tree-sitter-c`、`tree-sitter-csharp`、`tree-sitter-cmake`、`tree-sitter-lua`、`tree-sitter-sql` | crate 的构建脚本会编译 libc 桩文件，而 `tree-sitter-language` 已把这些文件改为面向 tree-sitter 0.26 的 `#error`。 |
| `tree-sitter-bash`、`tree-sitter-swift` | 扫描器调用了 `isdigit` 或 `exit`，tree-sitter 在 WebAssembly 上不向扫描器提供这些函数。 |
| `tree-sitter-cpp` | 扫描器需要 `wchar_t` 和 `static_assert`，而 WebAssembly 头文件在它包含的位置没有声明这两者。 |

在 WebAssembly 上，tree-sitter 语言属于创建它的线程，因此 `LanguageRegistry::singleton()` 返回当前线程的注册表。请在执行高亮的线程上注册自定义语言；像画廊这样的单线程构建只有一个线程。无论使用哪种高亮引擎，浏览器中都不支持代码折叠。

每个 grammar 都会把自己的解析表加入模块。在画廊的 release 构建中，与 `syntect` 相比，可为 WebAssembly 构建的 27 种语言使 `.wasm` 文件增大 21.7 MB，gzip 后增大 1.9 MB：前者为 51.5 MB（gzip 后 10.9 MB），后者为 29.8 MB（gzip 后 9.0 MB）。应用应只启用需要的语言，而不是 `tree-sitter-languages`。

## 更小的 GPUI Base 示例

[GPUI Base WASM 示例](https://github.com/longbridge/gpui-kit/tree/main/crates/base/examples/wasm)与原生示例共用同一套[展示视图](https://github.com/longbridge/gpui-kit/tree/main/crates/base/examples/showcase)。从仓库根目录单独运行时，如果尚未安装匹配版本的 `wasm-bindgen-cli`，请一并安装：

```sh
cd crates/base/examples/wasm
rustup target add wasm32-unknown-unknown --toolchain nightly
cargo install wasm-bindgen-cli --version 0.2.127
make dev
```

保持服务器运行，打开 <http://localhost:3001/examples/base/>。它使用 `gpui_platform::single_threaded_web()`，通过 `wasm-bindgen` 生成绑定，并由 Vite 提供示例。导出的 `run(component)` 选择展示视图；JavaScript 加载器从 URL 读取 `?component=...`。CLI 版本同样以工作区 `Cargo.lock` 为准。详见[构建脚本](https://github.com/longbridge/gpui-kit/blob/main/crates/base/examples/wasm/scripts/build.sh)和[加载器](https://github.com/longbridge/gpui-kit/blob/main/crates/base/examples/wasm/www/src/main.js)。要从有主题的 GPUI Kit 组件入手，请使用画廊；此示例主要用于了解 Base 原语。

## 加载失败或画布空白时如何排查

先打开浏览器的 **Console 与 Network** 面板。画廊加载器会捕获导入绑定、初始化 WASM 或调用 `run` 时的异常，并用“Failed to load the application”替换加载提示。图形初始化发生在 Web 平台稍后的异步任务中；如果失败，平台会记录错误，并向页面追加“Failed to initialize browser graphics”。因此，加载提示消失并不代表首帧已经绘制。

| 现象 | 检查方式 |
| --- | --- |
| Rust 编译找不到 WASM 目标，或找不到 `wasm-bindgen` | 在 `crates/story-web` 下执行 `rustup target add wasm32-unknown-unknown`，让其选择的 nightly 工具链安装目标。按 `Cargo.lock` 的版本安装 CLI，再执行 `make build-wasm-dev`。必须先成功完成 Rust 构建，Vite 页面才有模块可加载。 |
| JS 或 `.wasm` 请求返回 404 | 打开 `/gallery/`，而不是站点根路径。让 Vite 的 `base: '/gallery/'`、部署目录和生成文件保持一致。Rust 修改后重新执行 `make build-wasm-dev`，确认 Web 构建包含 `www/src/wasm/` 中的生成文件。 |
| `wasm-bindgen` 导入或实例化失败 | 让 `wasm-bindgen-cli` 版本与锁定的 crate 一致，并重新生成绑定。以 `application/wasm` MIME 类型提供 `.wasm`；MIME 错误时生成的加载器可能退回较慢的非流式实例化。检查 Network 响应是否真的是模块。 |
| 加载提示消失，但 canvas 仍为空白 | 在 `run` 返回之后继续查看 Console。`Auto` 先尝试 WebGPU，再尝试 WebGL2；若都失败，检查浏览器 GPU 支持、策略和硬件加速。Web 运行时不能打开第二个顶层窗口。 |
| 启动时 panic 或文字缺失 | 先于窗口注册 IBM Plex Sans 和初始主题所用的每种字体。画廊的 `add_fonts(...).expect(...)` 与 `open_window(...).expect(...)` 会把错误变成 panic；panic hook 会将其输出到 Console。 |
| 中日韩文字显示方块或字形不对 | 确认字符是否在打包子集中，再检查 Canvas 回退策略和浏览器实际字体覆盖。若需要准确整行排版，应下载合适的原始字体。 |
| 图标空白 | 检查实际请求 URL、HTTP 状态及 CORS。`Assets::load` 会直接拼接 endpoint 和 `/assets/icons/...`：如果 endpoint 像画廊一样以 `/` 结尾，URL 中会出现 `//assets/`。自己的应用应使用不带末尾斜杠的 endpoint。即使本地开发，画廊固定的资源端点仍指向已发布站点。资源加载器会缓存成功下载的图标，但本身不会请求刷新窗口；如果图标仍为空白，可以触发重新渲染并查看 Console 中的资源错误。 |

## 包体大小与网络分发

`include_bytes!` 把画廊字体子集**放进 WASM 载荷**，访客需要在首帧前随模块一起下载。画廊还包含组件故事与渲染栈；图标 SVG 则另行按需请求。Vite 将 JavaScript 加载器和 WASM 打包到 `/gallery/`，但仅修改 Vite 基础路径不会改变 Rust 中的图标端点。运行 `make build-prod` 后，`ls -lh www/dist/assets/*.wasm` 可查看未压缩的模块大小。应在浏览器 Network 面板比较该模块与 JS 的**压缩传输量**，并用限速网络记录首次加载时间。本地文件大小、CDN 压缩、浏览器缓存、编译时间和 GPU 初始化分别是不同的成本。

发布画廊副本前，应从目标 `/gallery/` 路径提供 `www/dist/`，对部署后的页面重新执行上面的三步浏览器验收。确认生成的 `.wasm` 和 JS 地址指向部署主机，而图标、主题、字体请求指向预期主机。示例将资源端点固定为已发布的 GPUI Kit 网站，因此本地画廊运行成功**不能**证明另外托管的副本会提供自己的图标。分别记录首次加载与缓存后的加载结果，浏览器缓存会改变测量值。仓库的[发布流程](https://github.com/longbridge/gpui-kit/blob/main/.github/workflows/release-website.yml)构建两套 WASM 示例并将其 `dist/` 文件复制到网站对应路径，但仍需在最终主机上做浏览器验证。

要减少首次下载量，可以只启用应用用到的组件与 grammar feature、为打包的字体做子集，并按需加载其他字体。

## 平台差异

视图、布局、样式、主题和组件与桌面端共用。浏览器在以下方面有所不同：

| 方面 | 在浏览器中 |
| --- | --- |
| 窗口 | 一个顶层窗口占满一个 canvas。Dialog 和 Sheet 通过 Kit 的 `Root` 在窗口内渲染，菜单和 Popover 也显示在窗口内。打开第二个顶层窗口，或关闭后重新打开，会返回错误。 |
| 资源 | `Assets::new(endpoint)` 按需从 `endpoint` + `/assets/icons/...` 下载图标 SVG。详见[图标与资源](./assets.md)。 |
| 字体 | 没有预装字体。请打包初始字体，按需在运行时加载更多字体，并可让浏览器绘制缺少的 emoji 和中日韩文字。详见[字体](./fonts.md)。 |
| 键盘与输入法 | 由隐藏的 `<textarea>` 接收键盘与组合输入事件。浏览器和系统快捷键可能优先于应用的按键绑定。 |
| 网络 | `WebPlatform::fetch_http_client()` 提供基于浏览器 `fetch` 的 `HttpClient`。请像[字体](./fonts.md#浏览器-canvas-回退)中那样用 `Application::with_http_client` 安装，URL 图片需要它。跨域请求遵循 CORS。 |
| 剪贴板 | 复制文本、粘贴事件和异步的 `read_from_clipboard_async` 通过浏览器工作，并遵循其权限规则。同步的 `read_from_clipboard` 返回 `None`。 |
| 文件与系统服务 | GPUI 的文件对话框、原生菜单、凭据存储和退出应用不可用。请把它们放在按目标平台区分的代码后面，详见[编码指南](./coding-guides.md#平台与能力边界)。 |
| [无障碍](./accessibility.md) | 界面绘制在 canvas 上，GPUI 中声明的 role 和 label 不会进入浏览器的无障碍树。必须供屏幕阅读器读取的内容，请提供 HTML 替代界面。 |
