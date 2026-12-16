---
title: Getting Started
description: 用四个简短步骤创建、运行并理解你的第一个 GPUI Kit 桌面应用。
order: -2
---

# Getting Started

用大约 40 行 Rust 代码构建一个带文字和按钮的桌面窗口，并掌握每个 GPUI Kit 应用背后的三步心智模型。

开始前请先在[安装](./installation.md)中准备好 Rust 和对应平台的系统构建库。

## 1. 创建项目

```sh
cargo new gpui-hello
cd gpui-hello
```

## 2. 添加 GPUI Kit

在 `Cargo.toml` 中加入一行依赖：

```toml
[dependencies]
gpui-kit = "{{gpui_kit_version}}"
```

这一个 crate 同时包含 GPUI、`gpui-base`、`gpui-component` 与默认图标。代码通过 `use gpui_kit::*;` 导入 GPUI，通过 `gpui_kit::component` 使用带样式组件。

## 3. 编写第一个视图

将 `src/main.rs` 替换为：

```rust
use gpui_kit::component::{
    button::{Button, ButtonVariants},
    label::Label,
};
use gpui_kit::*;

struct HelloWorld;

impl Render for HelloWorld {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .child(Label::new("Hello, World!"))
            .child(
                Button::new("hello")
                    .primary()
                    .label("Click me")
                    .on_click(|_, _, _| println!("Clicked!")),
            )
    }
}

fn main() {
    application()
        .with_assets(assets::Assets)
        .run(|cx| {
            init(cx);

            open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| HelloWorld)
            })
            .detach_and_log_err(cx);
        });
}
```

## 4. 运行

```sh
cargo run
```

首次构建会编译所有依赖，需要几分钟。窗口打开后会看到 **Hello, World!** 和 **Click me** 按钮；点击按钮，终端会输出 `Clicked!`。

## 代码是如何工作的

1. **`application().with_assets(assets::Assets)`** 创建桌面应用并注册内置图标资源。
2. **`init(cx)`** 初始化 GPUI Kit 各层与组件主题。在打开窗口或构造组件前调用一次即可。
3. **`open_window(...)`** 将闭包返回的 `Entity<HelloWorld>` 放进 [`Root`](./window.md) 承载的窗口中，`Root` 会自动托管对话框、抽屉与通知。闭包直接返回你的业务视图，不要再包一层 `Root`。
4. **`impl Render for HelloWorld`** 每次重绘时返回一棵[元素树](./element.md)。使用 `Label` 而不是裸字符串，可以让读屏软件识别这段文字。

## 核心心智模型

每个 GPUI Kit 视图都遵循同一条简洁的循环：

<figure class="mental-model-figure">
  <svg viewBox="0 0 720 250" role="img" aria-label="GPUI 渲染循环：Entity<View> 通过 render() 生成由 RenderOnce 组件构成的元素树，持久状态由 Entity 持有，事件触发 cx.notify() 驱动重绘。">
    <defs>
      <marker id="mm-arrow-zh" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6.5" markerHeight="6.5" orient="auto-start-reverse">
        <path d="M0 1L9 5L0 9z" fill="var(--muted-foreground)" />
      </marker>
    </defs>
    <rect x="200" y="14" width="290" height="58" rx="8" fill="var(--secondary)" stroke="var(--data-2)" stroke-width="1.5" />
    <text x="345" y="39" text-anchor="middle" font-size="14" font-weight="650" fill="var(--foreground)">Entity&lt;View&gt;</text>
    <text x="345" y="57" text-anchor="middle" font-size="12" fill="var(--muted-foreground)">跨帧存活，持有视图状态</text>
    <path d="M345 72 v22" stroke="var(--muted-foreground)" stroke-width="1.5" fill="none" marker-end="url(#mm-arrow-zh)" />
    <text x="358" y="88" font-size="11.5" font-family="var(--font-mono)" fill="var(--muted-foreground)">render()</text>
    <rect x="200" y="96" width="290" height="58" rx="8" fill="var(--background)" stroke="var(--border)" stroke-width="1.5" />
    <text x="345" y="121" text-anchor="middle" font-size="14" font-weight="650" fill="var(--foreground)">Element 树</text>
    <text x="345" y="139" text-anchor="middle" font-size="12" fill="var(--muted-foreground)">每次重绘重新构建，用完即丢弃</text>
    <path d="M345 154 v22" stroke="var(--muted-foreground)" stroke-width="1.5" fill="none" marker-end="url(#mm-arrow-zh)" />
    <text x="358" y="170" font-size="11.5" fill="var(--muted-foreground)">由组件拼装</text>
    <rect x="200" y="178" width="290" height="58" rx="8" fill="var(--background)" stroke="var(--border)" stroke-width="1.5" />
    <text x="345" y="203" text-anchor="middle" font-size="14" font-weight="650" fill="var(--foreground)">RenderOnce 组件</text>
    <text x="345" y="221" text-anchor="middle" font-size="12" fill="var(--muted-foreground)">Button、Input、Checkbox — 每次重绘重建</text>
    <path d="M200 125 H148 Q136 125 136 113 V55 Q136 43 148 43 H196" stroke="var(--data-2)" stroke-width="1.5" fill="none" marker-end="url(#mm-arrow-zh)" />
    <text x="126" y="79" text-anchor="end" font-size="11.5" fill="var(--foreground)">点击 / 输入</text>
    <text x="126" y="96" text-anchor="end" font-size="11.5" font-family="var(--font-mono)" fill="var(--muted-foreground)">cx.notify()</text>
    <rect x="526" y="185" width="180" height="44" rx="8" fill="var(--background)" stroke="var(--border)" stroke-width="1.5" stroke-dasharray="4 3" />
    <text x="616" y="204" text-anchor="middle" font-size="12" font-weight="600" fill="var(--foreground)">Entity&lt;InputState&gt;</text>
    <text x="616" y="220" text-anchor="middle" font-size="11" fill="var(--muted-foreground)">由视图持有的持久状态</text>
    <path d="M526 207 H494" stroke="var(--muted-foreground)" stroke-width="1.5" stroke-dasharray="4 3" fill="none" marker-end="url(#mm-arrow-zh)" />
  </svg>
  <figcaption>视图通过 Entity 持有持久状态；<code>render()</code> 返回一次性元素树；事件回调调用 <code>cx.notify()</code> 触发下一帧重绘。</figcaption>
</figure>

- **Entity 跨帧存活**：你的视图（`Entity<View>`）与共享数据模型（`Entity<Model>`）负责持有持久状态。见 [Entity](./entity.md)。
- **Element 每次重绘新建**：`render` 返回一棵新的元素树；状态变化后调用 `cx.notify()` 通知重绘。见 [Render](./render.md)。
- **组件是每次重绘重建的值**：`Button`、`Input` 等控件实现了 [`RenderOnce`](./render-once.md)。它们仍可保留少量带 key 的元素状态（如焦点或动效）；而应用持有的持久状态（如输入框文本）放在由视图持有的 `Entity<InputState>` 中传入。

## 接下来读什么

- **持有与更新状态**：继续阅读 [Entity](./entity.md)、[Context](./context.md) 与 [Render](./render.md)。
- **选用现成控件**：浏览 [GPUI Component 组件目录](../component/index.md)与[图标与资源](./assets.md)。
- **组织真实应用**：查阅[设计指南](./design-guides.md)与编码指南中的[大型应用按业务能力组织 crate](./coding-guides.md#大型应用按业务能力组织-crate)。
- **测试与发布**：查看[测试](./test.md)、[无障碍](./accessibility.md)与[打包发布](./packaging.md)。

## 完整的有状态示例

想看看持久输入状态、事件订阅、复选框、开关和对话框如何组合在同一个视图中？下面的示例直接同步自经过编译和测试的 [`examples/ai_recipes/src/settings.rs`](https://github.com/longbridge/gpui-kit/blob/main/examples/ai_recipes/src/settings.rs)（可在仓库根目录运行 `cargo test -p gpui-kit-recipes --test settings` 验证）。

<details>
<summary>展开查看完整 Settings 示例（119 行）</summary>

<!-- recipe:settings:start -->
```rust
use gpui_kit::component::{
    ActiveTheme, IconName, WindowExt,
    button::Button,
    checkbox::Checkbox,
    form::{Field, Form},
    input::{Input, InputEvent, InputState},
    radio::RadioGroup,
    switch::Switch,
};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, Window, div,
};

pub struct Settings {
    name: Entity<InputState>,
    preview: SharedString,
    changes: usize,
    enabled: bool,
    remember: bool,
    delivery: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl Settings {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let subscription = cx.subscribe_in(&name, window, |this, state, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.preview = state.read(cx).value().to_string().into();
                this.changes += 1;
                cx.notify();
            }
        });
        Self {
            name,
            preview: "".into(),
            changes: 0,
            enabled: false,
            remember: false,
            delivery: Some(0),
            _subscriptions: vec![subscription],
        }
    }

    pub fn input(&self) -> Entity<InputState> {
        self.name.clone()
    }

    pub fn preview(&self) -> &SharedString {
        &self.preview
    }

    pub fn changes(&self) -> usize {
        self.changes
    }
}

impl Render for Settings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .p_4()
            .gap_3()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child("Profile")
            .child(
                Form::new()
                    .child(Field::new().label("Name").child(Input::new(&self.name)))
                    .child(Field::new().label("Preview").child(self.preview.clone()))
                    .child(
                        Field::new().label_indent(false).child(
                            Checkbox::new("remember")
                                .label("Remember name")
                                .checked(self.remember)
                                .on_change(cx.listener(|this, value, _, cx| {
                                    this.remember = *value;
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(
                        Field::new().label_indent(false).child(
                            Switch::new("enabled")
                                .label("Enable notifications")
                                .checked(self.enabled)
                                .on_change(cx.listener(|this, value, _, cx| {
                                    this.enabled = *value;
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(
                        Field::new().label("Delivery").child(
                            RadioGroup::new("delivery")
                                .children(["Immediately", "Daily summary"])
                                .selected_index(self.delivery)
                                .on_change(cx.listener(|this, value, _, cx| {
                                    this.delivery = Some(*value);
                                    cx.notify();
                                })),
                        ),
                    )
                    .footer(
                        Button::new("about")
                            .label("About…")
                            .icon(IconName::Info)
                            .on_click(|_, window, cx| {
                                window.open_dialog(cx, |dialog, _, _| {
                                    dialog.title("About").child("A complete GPUI Kit window")
                                });
                            }),
                    ),
            )
    }
}
```
<!-- recipe:settings:end -->

</details>

## 可选配置

常规 `gpui-kit` 桌面应用无需以下任何配置。

### 使用 GPUI Fast

启用 `gpui-fast` 可将渲染、布局与平台层从默认的上游 GPUI 快照切换为 [GPUI Fast](https://github.com/longbridge/gpui-fast)：

```toml
[dependencies]
gpui-kit = { version = "{{gpui_kit_version}}", features = ["gpui-fast"] }
```

业务代码与 `gpui_kit::*` 导入保持不变，无需 `[patch]` 或 crate 别名。在仓库根目录可分别运行 `cargo run` 与 `cargo run --features gpui-fast` 对比两个后端。

<details>
<summary>自定义依赖与多 crate 组合说明</summary>

- **跳过编译上游 GPUI**：设置 `default-features = false`，再显式开启 `gpui-fast` 和所需层（如 `component`、`assets`、`test-support`、`inspector`、`profiler`）。
- **Cargo feature 累加规则**：若 workspace 中其他 crate 启用了 `gpui-pre`，上游包仍会参与编译。不要把 `gpui-kit` 的 Fast 类型与直接依赖上游 GPUI 得到的类型混用。
- **单独依赖子 crate**：直接依赖 `gpui-base`、`gpui-component`、`gpui-kit-assets`、`gpui-fps`、`gpui-webview` 或 `gpui-shell` 时，也需开启各自的 `gpui-fast` feature（`gpui-kit-assets` 还需启用 `bundled` 才能使用 `Assets`、`AllAssets` 与 `icon_assets!`）。

</details>

### macOS 文字渲染：`font-kit`

:::note 使用 `gpui-kit` 可直接跳过
`gpui-kit` 已默认启用 macOS 文字渲染。本节**仅适用于**不经过 `gpui-kit`、直接依赖 `gpui-pre` 的应用。
:::

直接依赖 GPUI 时，请在 `gpui-pre-platform` 上开启 `font-kit`（并保持两个快照版本一致），否则 macOS 窗口会打开但不显示文字：

```toml
[dependencies]
gpui = { package = "gpui-pre", version = "={{gpui_pre_version}}" }
gpui_platform = { package = "gpui-pre-platform", version = "={{gpui_pre_version}}", features = ["font-kit"] }
```

可在 macOS 运行 `cargo tree -e features -i gpui-pre-macos` 确认列表中包含 `font-kit`。不要把 `features = ["font-kit"]` 加到 `gpui` 或 `gpui-kit` 上，也不要在 `gpui-kit` 项目中加入上述配置。
