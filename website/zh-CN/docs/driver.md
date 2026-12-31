---
title: Driving an app
description: 从脚本或本地 socket 驱动运行中的 GPUI Kit 应用的真实窗口：点击、输入、截图和录像，不移动指针，也不抢占前台。
order: -3.385
example: false
---

# 驱动应用

`gpui_kit::driver` 在应用自己的进程内控制运行中的应用：向真实窗口发送指针和键盘输入，按 label、role 或 [`ElementId`](./element_id) 查找元素，并保存截图和录像。开发者或编程 Agent 可以用它在真实应用里检查界面改动，看到的尺寸和主题与用户一致。

driver 不会移动系统指针。在 macOS 和 Windows 上，它还会拦截激活请求，脚本运行时你可以继续在其他应用里工作。

元素查找沿用 [UI 集成测试](./test)的观测机制，driver 的 `click` 与 `TestWindowExt::click` 发送相同的事件。需要长期保证的行为请写 UI 集成测试；driver 用来查看运行中的应用。

## 启用

在应用中添加一个转发到 Kit `driver` feature 的 feature：

```toml
[features]
driver = ["gpui-kit/driver"]
```

无需修改代码。[`gpui_kit::open_window`](./window) 打开第一个窗口时启动 driver，之后经它打开的每个窗口都受 driver 控制。只有同时满足以下三个条件才会启动：

1. 启用了 `driver` feature；
2. 构建带有 debug assertions（`cargo run` 和 `cargo build` 默认如此），或启用了 [`driver-in-release`](#驱动-release-构建)——其他 release 构建会忽略请求，只输出一行日志；
3. `GPUI_KIT_DRIVER` 为 `stdin` 或 `socket:<path>`。

不启用该 feature 时，driver 不引入任何代码和依赖。

### 驱动 release 构建

要驱动经过优化的构建，启用 `driver-in-release`，它已包含 `driver`：

```toml
[features]
driver-in-release = ["gpui-kit/driver-in-release"]
```

driver 仍然只在设置了 `GPUI_KIT_DRIVER` 时启动，但同一用户运行的任何进程都能设置这个变量或连接 socket，从而完全控制应用。只在内部分发、运行于可信机器的构建中启用，不要用于对外发布的构建；参见[安全](#安全)。

这个 feature 有意与 `driver` 分开：依赖图里的其他 crate 可能通过 feature 合并打开 `driver`，而没有人决定让它进入 release 构建；只有明确写出 `driver-in-release` 的构建，才会在没有 debug assertions 时启动 driver。应用的 `--all-features` 会打开它声明的所有 feature，包括这一个，所以对外发布的构建要明确列出 feature。

driver 会带上 Kit 的 `test-support`：无论 driver 是否运行，每个被观测的元素每帧都会记录自身状态。不要把这种构建的性能数据当作正式发布应用的数据。

## 运行脚本

设置 `GPUI_KIT_DRIVER=stdin` 后，应用从标准输入逐行读取命令，并向标准输出逐行写入 JSON 回复。输入结束后应用退出；只要有一条命令失败，退出码就是 1，后续命令仍会执行。

```sh
cat > check.txt <<'EOF'
# 以 # 开头的行是注释。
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

命令失败时回复 `{"ok":false,"error":"..."}`。错误信息会说明问题和下一步怎么做，例如找不到元素时列出当前可见的 label。

## 连接 socket

设置 `GPUI_KIT_DRIVER=socket:/tmp/app.sock` 后，应用在 Unix domain socket 上监听，连接断开后继续运行。每个连接用同样的行格式发送命令、读取回复；`quit` 结束应用。

```sh
GPUI_KIT_DRIVER=socket:/tmp/app.sock cargo run --features driver &
printf 'windows\nscreenshot /tmp/now.png\n' | nc -U /tmp/app.sock
```

socket 文件权限为 `0600`。路径上已有 socket 时会被替换；若是其他文件，driver 不会启动。应用退出时删除 socket。

在 Windows 上，同一个变量改为监听 named pipe：`socket:C:\tmp\app.sock` 监听 `\\.\pipe\C:/tmp/app.sock`，
即把路径中每个 `\` 换成 `/`。该管道只授权当前用户，拒绝其他进程已占用的名字，拒绝远程客户端，也不在该路径上创建或删除文件。
与 Unix 一样，同一时间只服务一个连接。不同于 Unix socket，管道只有一个实例：第一个连接结束前，第二个客户端会被拒绝（busy），需要等待后重试。用任意 named pipe 客户端连接即可，例如：

```powershell
$pipe = [System.IO.Pipes.NamedPipeClientStream]::new(".", "C:/tmp/app.sock", "InOut")
$pipe.Connect()
$out = [System.IO.StreamWriter]::new($pipe); $out.AutoFlush = $true
$out.WriteLine("windows")
[System.IO.StreamReader]::new($pipe).ReadLine()
```

## 命令

命令集尚不稳定：driver 成熟之前，命令和回复格式可能在任何版本中变化。

坐标是相对窗口左上角的逻辑像素。目标可以是 `x y`，也可以是选择器。

| 命令 | 作用 |
| --- | --- |
| `windows` | 列出窗口：`id`、`title`、`width`、`height`、`visible`、`denied`、`target`。 |
| `target <id 或标题>` | 之后的命令发给该窗口。默认是第一个窗口。 |
| `find <选择器>` | 列出匹配元素的 `role`、`label`、`value`、`bounds`、`visible`、`focused`、`disabled` 和 `path`，适用时还有 `checked`、`selected`、`expanded`。 |
| `move <目标>` | 移动指针，用于悬停。 |
| `click <目标> [left\|right\|middle] [count=N] [mods=cmd,shift]` | 点击目标中心。 |
| `down <目标> [按键] [mods=…]`、`up <目标> [按键] [mods=…]` | 按下或松开鼠标按键。 |
| `drag <起点> [to] <终点> [steps=N] [duration=毫秒] [mods=…]` | 按住左键经过 `N` 次移动拖动，默认 8 次。`duration=` 把拖动分摊到这么多毫秒内，未指定 `steps=` 时大约每帧移动一次，录像里能看到拖动过程。 |
| `scroll <目标> <dx> <dy> [pixel\|line]` | 发送滚轮事件，默认单位为像素。 |
| `key <按键>…` | 按下 `secondary-shift-p`、`enter`、`escape` 等按键。`secondary-` 在 macOS 上是 `cmd`，在其他平台上是 `ctrl`。 |
| `type [delay=毫秒] <文本>` | 输入该行余下的文本。要保留首尾空格就加引号；双引号内的 `\n` 表示回车。`delay=` 在字符之间停顿，便于观看输入过程。 |
| `wait <毫秒>` | 等待一段时间，期间继续绘制帧。 |
| `frame [n]` | 等待 `n` 帧，默认 1 帧。 |
| `screenshot <file.png>` | 保存窗口当前帧。 |
| `record start <file.mp4\|file.gif> [fps=N]`、`record stop` | 录制窗口，默认每秒 30 帧。 |
| `resize <宽> <高>` | 调整窗口尺寸。 |
| `appearance light\|dark` | 切换主题模式。 |
| `foreground on\|off` | 允许或禁止应用重新成为活动应用。 |
| `quit` | 退出应用。 |

与上一次点击相隔 500 ms 以内、4 像素以内的点击计为双击或三击，跨命令和使用 `count=` 时都一样。`mods=` 中的修饰键在指针移动前按下、结束后松开，并发送与真实键盘相同的修饰键变化事件。

每条输入命令都等窗口画完它引起的那一帧再回复，因此点击打开菜单后，可以紧接着点击其中的菜单项。

### 选择器

| 条件 | 匹配 |
| --- | --- |
| `id:save` | [`ElementId`](./element_id) 为 `save` 的已观测元素。 |
| `label:Save` | 完全一致的无障碍 label。 |
| `role:button` | 无障碍 role，忽略大小写、`-`、`_` 和空格：`role:checkbox`、`role:text-input`。 |
| `within=dialog` | 只在该 id 的元素内部查找。 |
| `nth=N` | 第 `N` 个匹配，从 0 开始，先上下后左右。 |

组合多个条件可以缩小范围：`click role:button label:Save within=dialog`。包含空格或引号的值要加引号：`label:"Save as…"`。多个元素匹配但只有一个可见时使用可见的那个；否则命令失败并列出匹配路径。激活元素的命令在元素隐藏或禁用时失败。

只有向 `gpui_kit::test` 报告自身的元素才能用选择器找到，标准组件都会报告。自己的元素按 [UI 集成测试](./test)中的做法加上 `.test_support()`；其他内容可以用坐标定位。

## 窗口与前台

在 macOS 和 Windows 上，driver 默认忽略 `cx.activate(true)` 和 `window.activate_window()`，驱动命令发出的输入仍会送达窗口。设置 `GPUI_KIT_DRIVER_FOREGROUND=1` 或发送 `foreground on` 可恢复正常激活，发送 `foreground off` 可再次拦截后续的激活请求。

在 Windows 上，请用 `gpui_kit::application()` 启动应用。新窗口打开时不会抢占焦点，是否显示仍由应用的 `show` 设置决定。应用请求激活隐藏窗口时，窗口仍保持隐藏。你仍可点击可见窗口使其获得焦点。

`GPUI_KIT_DRIVER_SIZE=1200x800` 指定新窗口的初始尺寸。在 Windows 上使用 GPUI 0.3.0 时，如果通过 `show: false` 打开窗口，截图可能只有 1×1 像素。先发送 `resize 1200 800` 即可调整窗口尺寸，窗口仍保持隐藏。

窗口隐藏或被遮挡时，系统不会再给它发帧，driver 会自行完成帧，因此输入、`wait`、截图和录像都照常工作。在 macOS 上，后台窗口可能不显示在屏幕上，或被视为遮挡。想亲眼看到窗口，请设置 `GPUI_KIT_DRIVER_FOREGROUND=1`，允许应用激活窗口。

## 拒绝 driver 输入

对保存凭据或确认不可撤销操作的窗口调用 `gpui_kit::driver::deny_input`。之后发给该窗口的指针、键盘和文本命令都会失败；`find` 和 `screenshot` 仍可使用。

```rust
gpui_kit::open_window(options, cx, |window, cx| {
    #[cfg(feature = "driver")]
    gpui_kit::driver::deny_input(window);
    cx.new(|cx| SignIn::new(window, cx))
})
```

## 截图与录像

截图按窗口的缩放比例离屏渲染当前帧，即使窗口被其他窗口遮挡，也只包含窗口自身的内容。录像用同样的方式取帧，再通过管道交给 `ffmpeg`（需在 `PATH` 中）：MP4 使用 H.264 和 `yuv420p`，GIF 使用生成的调色板。取帧跟不上时重复上一帧，保证录像时长与实际一致。

## 安全

能向 driver 写入命令的人可以完全控制应用。只在自己运行的构建中启用该 feature，并且只在可信的机器上使用 socket：文件权限能挡住其他用户，挡不住同一用户的其他进程。

不启用 `driver-in-release` 时，release 构建即使启用了 `driver` feature 并设置了环境变量，也不会启动 driver。启用后这道保护就不存在了：同一用户运行的任何进程都能带着 `GPUI_KIT_DRIVER` 启动应用，或连接它的 socket，然后向窗口输入文字、点击任意元素，并通过截图读取窗口内容。只在内部分发、运行于可信机器的构建中启用。[`deny_input`](#拒绝-driver-输入) 会继续拒绝向调用了它的窗口输入，但这些窗口依然可以被截图和查询。

## 平台支持

| | macOS | Linux | Windows |
| --- | --- | --- | --- |
| 输入、`find`、窗口 | 支持 | 支持 | 支持 |
| 截图和录像 | 支持（Metal） | 支持（WGPU） | 支持（Direct3D 11） |
| `socket:` 传输 | 支持 | 支持 | 支持（named pipe） |
| 拦截激活请求 | 支持 | 不支持 | 支持 |

## 已知局限

- 事件在系统自身的事件处理之后直接送入 GPUI。driver 不覆盖平台对键盘和鼠标事件的转换、输入法组字、原生菜单和 WebView 内容。
- 真实指针划过被驱动的窗口时仍会产生悬停事件。
- 未激活的窗口会呈现非活动外观，例如依赖 `window.is_window_active()` 的焦点环。
- 在 Linux 上，driver 不拦截激活请求。在 Windows 上，通过 `Application::with_platform` 传入自定义平台或直接调用 Win32 都会绕过 driver 的激活策略。
- 只有经 `gpui_kit::open_window` 打开的窗口受 driver 控制。直接用 `cx.open_window` 打开的窗口不会出现在 `windows` 的结果里。
- `appearance` 需要 Kit 的 `component` feature，主题由它提供。
