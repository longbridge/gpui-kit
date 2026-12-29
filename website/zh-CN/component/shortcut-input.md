---
title: ShortcutInput
description: 录制快捷键的输入框，用于应用设置中的快捷键页面。
---

# ShortcutInput

ShortcutInput 用来录制快捷键，例如设置页中让用户为“新建标签页”按下快捷键的那一行。获得焦点后，下一次按下的按键连同修饰键会成为它的值。显示方式与菜单一致：macOS 上是 `⌃⇧T`，其他平台是 `Ctrl+Shift+T`。

有焦点时，所有按键都归它处理，应用的快捷键不会触发。

## 导入

```rust
use gpui_kit::component::shortcut_input::{ShortcutInput, ShortcutInputEvent, ShortcutInputState};
```

## 用法

### 基本用法

随视图创建一次状态，并在快捷键变化时保存：

```rust
use gpui_kit::component::shortcut_input::{ShortcutInput, ShortcutInputEvent, ShortcutInputState};
use gpui_kit::*;

struct KeymapSettings {
    new_tab: Entity<ShortcutInputState>,
    _subscription: Subscription,
}

impl KeymapSettings {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let new_tab = cx.new(|cx| {
            ShortcutInputState::new(window, cx)
                .default_value(Keystroke::parse("ctrl-shift-t").unwrap())
        });
        let _subscription = cx.subscribe(&new_tab, |_, _, event, cx| {
            let ShortcutInputEvent::Change(shortcut) = event;
            let os = cx.platform_info().os;
            match shortcut {
                Some(shortcut) => println!("New Tab: {}", shortcut.unparse(os)),
                None => println!("New Tab has no shortcut"),
            }
        });

        Self { new_tab, _subscription }
    }
}

impl Render for KeymapSettings {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ShortcutInput::new(&self.new_tab)
            .accessibility_label("New Tab")
            .placeholder("Record shortcut")
            .w(px(180.))
    }
}
```

值的类型是 GPUI 的 `Keystroke`。`unparse` 把它写成可保存的文本，`Keystroke::parse_with_os` 读回这段文本，`KeyBinding::load` 把它绑定到 action。

### 设置快捷键

`set_value` 不会触发 `Change`：

```rust
state.update(cx, |state, cx| {
    state.set_value(Keystroke::parse("cmd-k").unwrap(), window, cx);
    // 没有快捷键
    state.set_value(None, window, cx);
});
```

### 尺寸

```rust
ShortcutInput::new(&state).small()
ShortcutInput::new(&state) // Medium
ShortcutInput::new(&state).large()
```

### 禁用

禁用后不能获得焦点，也不会录制：

```rust
ShortcutInput::new(&state).disabled(true)
```

## 录制规则

点击或按 Tab 可以聚焦。有焦点时：

| 用户按下 | 快捷键 |
| --- | --- |
| 单个按键，可带修饰键（`Ctrl+Shift+T`、`F11`、`Cmd+K`） | 成为新的值；与原值不同时触发 `Change` |
| 只按修饰键（Shift、Control） | 不变，继续等待按键 |
| 只按 Backspace 或 Delete | 清除，`Change` 报告 `None` |
| 只按 Escape | 不变，失去焦点并停止录制 |
| Tab 或 Shift+Tab | 不变，焦点照常移动 |

长按按键不会重复录制。点击其他位置会失去焦点并停止录制。

它只保存一个快捷键，不支持 `cmd-k cmd-s` 这样的按键序列。录下的就是 GPUI 匹配快捷键时使用的 `Keystroke`，因此在部分平台上 Shift+1 会录成 `!`。

操作系统保留的按键（例如 Command+Tab、Ctrl+Alt+Delete）不会传给应用，无法录制。

## 无障碍

屏幕阅读器会读到一个以 `accessibility_label` 命名的按钮，它的值是当前快捷键。名称应写快捷键对应的命令，例如“新建标签页”。

## API 参考

- [ShortcutInput]
- [ShortcutInputState]
- [ShortcutInputEvent]

[ShortcutInput]: https://docs.rs/gpui-component/latest/gpui_component/shortcut_input/struct.ShortcutInput.html
[ShortcutInputState]: https://docs.rs/gpui-component/latest/gpui_component/shortcut_input/struct.ShortcutInputState.html
[ShortcutInputEvent]: https://docs.rs/gpui-component/latest/gpui_component/shortcut_input/enum.ShortcutInputEvent.html
