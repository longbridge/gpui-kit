---
title: KeybindingRecorder
description: 记录用户下一次按下的按键组合的输入框。
---

# KeybindingRecorder

用于键位设置的可聚焦快捷键记录控件。它用空格分隔的 [`Kbd`](kbd) 标签显示已记录的快捷键，未设置时显示占位文本，并捕获最多两段按键（包含修饰键和特殊键）。

记录器保存最多两段 `Keystroke` 的序列，例如 `cmd-k cmd-s`。录制期间，所有非修饰键（包括 Tab）都会追加为一段；达到两段、按 Enter、失去焦点，或最后一段后的短暂停会提交该序列；按 Escape 或再次点击输入框会取消录制并保留原值。

## 导入

```rust
use gpui_kit::component::keybinding_recorder::{
    KeybindingRecorder, KeybindingRecorderEvent, KeybindingRecorderState,
};
```

## 用法

### 基础用法

随视图创建一次 `KeybindingRecorderState`，并订阅它的事件。应用负责保存并持久化得到的快捷键：

```rust
use gpui_kit::component::keybinding_recorder::{
    KeybindingRecorder, KeybindingRecorderEvent, KeybindingRecorderState,
};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, Keystroke, ParentElement as _, Render,
    Subscription, Window, div,
};

struct KeymapSettings {
    run: Entity<KeybindingRecorderState>,
    _subscriptions: Vec<Subscription>,
}

impl KeymapSettings {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let run = cx.new(|cx| {
            KeybindingRecorderState::new(window, cx).default_value([
                Keystroke::parse("ctrl-k").unwrap(),
                Keystroke::parse("ctrl-s").unwrap(),
            ])
        });
        let _subscriptions = vec![cx.subscribe(&run, |this, _, event, cx| {
            let KeybindingRecorderEvent::Change(binding) = event;
            // 把 `binding` 保存到应用的键位配置。
            println!("run shortcut changed: {binding:?}");
            cx.notify();
        })];
        Self { run, _subscriptions }
    }
}

impl Render for KeymapSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().w_64().child(
            KeybindingRecorder::new(&self.run)
                .accessibility_label("Run")
                .placeholder("未设置"),
        )
    }
}
```

点击输入框，或在它获得焦点时按 Enter/Space，即可开始录制。每个非修饰键会追加一段，最多两段。达到两段、按 Enter、失去焦点，或最后一段后的短暂停会提交该序列并发出 `KeybindingRecorderEvent::Change(Some(strokes))`。按 Escape 或再次点击会丢弃草稿并保留原值。清除按钮会发出 `Change(None)`。

### 尺寸与禁用状态

```rust
use gpui_kit::component::{Disableable as _, Sizable as _};

KeybindingRecorder::new(&state).with_size(Size::Small)
KeybindingRecorder::new(&state).with_size(Size::Large)
KeybindingRecorder::new(&state).disabled(true)
```

### 清除按钮与占位文本

```rust
KeybindingRecorder::new(&state)
    .placeholder("未设置快捷键")
    .cleanable(false)
```

`cleanable(true)` 是默认值：当已绑定快捷键且控件未禁用时显示清除按钮。使用 `KeybindingRecorderState::set_value` 传入序列可以在不发出变更事件的情况下替换快捷键，传入空序列可以静默清除。

## API 参考

- [KeybindingRecorder]
- [KeybindingRecorderState]
- [KeybindingRecorderEvent]

### KeybindingRecorderState

- `new(window, cx)`：创建未绑定快捷键的记录器状态。
- `default_value(strokes)`：设置初始序列，不发出变更事件。
- `value()`：以 `&[Keystroke]` 返回当前绑定的序列，未设置时为空。
- `set_value(strokes, cx)`：替换序列，不发出变更事件。
- `is_recording()`：是否正在等待下一段按键。
- `clear(cx)`：清除快捷键并发出 `Change(None)`。

`KeybindingRecorderEvent::Change(Option<Vec<Keystroke>>)` 在记录到快捷键时携带 `Some(strokes)`，清除时携带 `None`。

### KeybindingRecorder

实现 `Sizable`、`Disableable`、`FocusableExt`、`Styled` 和 `RenderOnce`：

- `placeholder(text)`：未绑定快捷键时显示的文本。
- `accessibility_label(label)`：控件的无障碍名称。
- `accessibility_id(id)`：提供给无障碍客户端的标识符。
- `cleanable(bool)`：已绑定时是否显示清除按钮（默认 `true`）。

[KeybindingRecorder]: https://docs.rs/gpui-component/latest/gpui_component/keybinding_recorder/struct.KeybindingRecorder.html
[KeybindingRecorderState]: https://docs.rs/gpui-component/latest/gpui_component/keybinding_recorder/struct.KeybindingRecorderState.html
[KeybindingRecorderEvent]: https://docs.rs/gpui-component/latest/gpui_component/keybinding_recorder/enum.KeybindingRecorderEvent.html
