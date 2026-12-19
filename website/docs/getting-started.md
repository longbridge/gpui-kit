---
title: Getting Started
description: Create, run, and understand your first GPUI Kit desktop application in three short steps.
order: -2
---

# Getting Started

Build a desktop window with a label and a button in about 40 lines of Rust, then learn the three-part mental model behind every GPUI Kit app.

Complete [Installation](./installation.md) first if you have not set up Rust and your platform build tools yet.

## 1. Create a project and add `gpui-kit`

```sh
cargo new gpui-hello
cd gpui-hello
cargo add gpui-kit@{{gpui_kit_version}}
```

Or add `gpui-kit = "{{gpui_kit_version}}"` under `[dependencies]` in `Cargo.toml` (see [Installation](./installation.md#3-add-gpui-kit) for what the crate bundles).

## 2. Write your first view

Replace `src/main.rs` with:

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

## 3. Run it

```sh
cargo run
```

The first build compiles all dependencies and takes a few minutes. When the window opens, you will see **Hello, World!** above a **Click me** button; clicking the button prints `Clicked!` in your terminal.

## How it works

1. **`application().with_assets(assets::Assets)`** creates the desktop app and registers the bundled icons.
2. **`init(cx)`** initializes GPUI Kit layers and component themes. Call it once before opening any window or creating components.
3. **`open_window(...)`** turns your closure's `Entity<HelloWorld>` into a window wrapped by [`Root`](./window.md), which hosts dialogs, sheets, and notifications automatically. Return your content view, not another `Root`.
4. **`impl Render for HelloWorld`** returns an [element tree](./element.md) each time the window redraws. Using `Label` instead of a bare string exposes the text to screen readers.

## The mental model

Every GPUI Kit view follows one short loop:

<figure class="mental-model-figure">
  <svg viewBox="0 0 720 250" role="img" aria-label="GPUI render loop: Entity<View> produces an Element tree built from RenderOnce components, with persistent state held in owned entities and updates triggered by events and cx.notify().">
    <defs>
      <marker id="mm-arrow-en" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6.5" markerHeight="6.5" orient="auto-start-reverse">
        <path d="M0 1L9 5L0 9z" fill="var(--muted-foreground)" />
      </marker>
    </defs>
    <rect x="200" y="14" width="290" height="58" rx="8" fill="var(--secondary)" stroke="var(--data-2)" stroke-width="1.5" />
    <text x="345" y="39" text-anchor="middle" font-size="14" font-weight="650" fill="var(--foreground)">Entity&lt;View&gt;</text>
    <text x="345" y="57" text-anchor="middle" font-size="12" fill="var(--muted-foreground)">lives across frames and owns state</text>
    <path d="M345 72 v22" stroke="var(--muted-foreground)" stroke-width="1.5" fill="none" marker-end="url(#mm-arrow-en)" />
    <text x="358" y="88" font-size="11.5" font-family="var(--font-mono)" fill="var(--muted-foreground)">render()</text>
    <rect x="200" y="96" width="290" height="58" rx="8" fill="var(--background)" stroke="var(--border)" stroke-width="1.5" />
    <text x="345" y="121" text-anchor="middle" font-size="14" font-weight="650" fill="var(--foreground)">Element tree</text>
    <text x="345" y="139" text-anchor="middle" font-size="12" fill="var(--muted-foreground)">rebuilt on redraw, then discarded</text>
    <path d="M345 154 v22" stroke="var(--muted-foreground)" stroke-width="1.5" fill="none" marker-end="url(#mm-arrow-en)" />
    <text x="358" y="170" font-size="11.5" fill="var(--muted-foreground)">composed from</text>
    <rect x="200" y="178" width="290" height="58" rx="8" fill="var(--background)" stroke="var(--border)" stroke-width="1.5" />
    <text x="345" y="203" text-anchor="middle" font-size="14" font-weight="650" fill="var(--foreground)">RenderOnce components</text>
    <text x="345" y="221" text-anchor="middle" font-size="12" fill="var(--muted-foreground)">Button, Input, Checkbox — rebuilt each render</text>
    <path d="M200 125 H148 Q136 125 136 113 V55 Q136 43 148 43 H196" stroke="var(--data-2)" stroke-width="1.5" fill="none" marker-end="url(#mm-arrow-en)" />
    <text x="126" y="79" text-anchor="end" font-size="11.5" fill="var(--foreground)">click / input</text>
    <text x="126" y="96" text-anchor="end" font-size="11.5" font-family="var(--font-mono)" fill="var(--muted-foreground)">cx.notify()</text>
    <rect x="526" y="185" width="180" height="44" rx="8" fill="var(--background)" stroke="var(--border)" stroke-width="1.5" stroke-dasharray="4 3" />
    <text x="616" y="204" text-anchor="middle" font-size="12" font-weight="600" fill="var(--foreground)">Entity&lt;InputState&gt;</text>
    <text x="616" y="220" text-anchor="middle" font-size="11" fill="var(--muted-foreground)">lasting state you pass in</text>
    <path d="M526 207 H494" stroke="var(--muted-foreground)" stroke-width="1.5" stroke-dasharray="4 3" fill="none" marker-end="url(#mm-arrow-en)" />
  </svg>
  <figcaption>Views hold persistent state in entities; <code>render()</code> returns disposable elements; events call <code>cx.notify()</code> to schedule the next frame.</figcaption>
</figure>

- **Entities live across frames.** Your view (`Entity<View>`) and shared models (`Entity<Model>`) hold lasting state. See [Entity](./entity.md).
- **Elements are rebuilt each redraw.** `render` returns a fresh element tree; call `cx.notify()` whenever state changes. See [Render](./render.md).
- **Components are values rebuilt each render.** `Button`, `Input`, and friends implement [`RenderOnce`](./render-once.md). Application-owned state, like the text in an `Input`, lives in an `Entity<InputState>` that your view owns and passes in.

## Complete stateful example

To see how retained `InputState`, `cx.subscribe_in`, `Checkbox`, `Switch`, `RadioGroup`, and `window.open_dialog` fit into one view, expand the compiled recipe below or read [`examples/ai_recipes/src/settings.rs`](https://github.com/longbridge/gpui-kit/blob/main/examples/ai_recipes/src/settings.rs) (`cargo test -p gpui-kit-recipes --test settings`).

<details data-llms-summary="*(119-line compiled Settings recipe omitted in compact Markdown export; read the full source at examples/ai_recipes/src/settings.rs.)*">
<summary>View the complete Settings recipe (119 lines)</summary>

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

## Next steps

- **Own and update state:** continue to [Entity](./entity.md), [Context](./context.md), and [Render](./render.md).
- **Pick ready-made controls:** explore the [GPUI Component catalog](../component/index.md) and [Icons & Assets](./assets.md).
- **Structure a real app:** read the [Design Guides](./design-guides.md) and [Organize large applications by capability](./coding-guides.md#organize-large-applications-by-capability).
- **Test and ship:** check [Testing](./test.md), [Accessibility](./accessibility.md), and [Packaging](./packaging.md).
- **Alternative backends & direct GPUI:** see [FAQ](./faq.md#configuring-gpui-fast) for the optional `gpui-fast` backend, `gpui-pre`, and direct-GPUI macOS `font-kit` setup.
