---
title: Dialog
description: 在应用内容上方显示浮层内容的对话框组件。
---

# Dialog

Dialog 用于创建普通对话框、确认框和提示弹窗。它支持遮罩层、键盘快捷键以及多种自定义能力。

## 导入

```rust
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::WindowExt;
```

## 用法

### 对话框的渲染位置

窗口的 [Root](./root.md) 会自动挂载并渲染对话框层。使用 `gpui_kit::open_window` 打开窗口，或将应用视图包裹在 `Root::new` 中即可，无需在视图中手动渲染浮层。

### 基础对话框

```rust
window.open_dialog(cx, |dialog, _, _| {
    dialog
        .title("Welcome")
        .child("This is a dialog dialog.")
})
```

### 构建器生命周期与初始焦点

`open_dialog` 的构建器可能在对话框层重新构建时再次执行。它不是只执行一次的构造函数，也不保证在每个显示帧执行。`open_alert_dialog`、`open_sheet` 和 `open_sheet_at` 遵循相同的构建契约。构建器应保持轻量且幂等；持久实体应在打开前创建，并将其句柄传入构建器，以便重新构建时保留编辑状态。

`open_dialog` 会先将焦点交给对话框外壳，绘制后再移到第一个控件；`footer` 之前没有可聚焦的控件时，移到 `footer` 里的 `primary()` 按钮。若需要聚焦其他内容，应在构建器内使用一次性标记，每次打开时单独创建。在后续重新构建时无条件设置焦点，会抢走其他控件或嵌套对话框的焦点。

```rust
use std::cell::Cell;
use gpui_kit::{AppContext as _, Focusable as _};
use gpui_kit::component::{WindowExt as _, input::{Input, InputState}};

let input = cx.new(|cx| InputState::new(window, cx).placeholder("URL"));
let initial_focus = Cell::new(true);
window.open_dialog(cx, move |dialog, window, cx| {
    if initial_focus.replace(false) {
        input.focus_handle(cx).focus(window, cx);
    }
    dialog.title("导入").child(Input::new(&input))
});
```

### 表单对话框

```rust
let input = cx.new(|cx| InputState::new(window, cx));

window.open_dialog(cx, |dialog, _, _| {
    dialog
        .title("User Information")
        .child(
            v_flex()
                .gap_3()
                .child("Please enter your details:")
                .child(Input::new(&input))
        )
        .footer(|_, _, _, _| {
            vec![
                Button::new("ok")
                    .primary()
                    .label("Submit")
                    .on_click(|_, window, cx| {
                        window.close_dialog(cx);
                    }),
                Button::new("cancel")
                    .label("Cancel")
                    .on_click(|_, window, cx| {
                        window.close_dialog(cx);
                    }),
            ]
        })
})
```

### 带图标的对话框

```rust
window.open_dialog(cx, |dialog, _, cx| {
    dialog
        .child(
            h_flex()
                .gap_3()
                .child(Icon::new(IconName::TriangleAlert)
                    .size_6()
                    .text_color(cx.theme().warning))
                .child("This action cannot be undone.")
        )
})
```

### 可滚动内容

```rust
use gpui_kit::component::text::markdown;

window.open_dialog(cx, |dialog, window, cx| {
    dialog
        .h(px(450.))
        .title("Long Content")
        .child(markdown(long_markdown_text))
})
```

Dialog 不会超出窗口。宽度最多为视口宽度减去两侧各 16px 的边距，高度最多为顶部偏移到底部
16px 边距之间的空间，因此标题和底部操作区始终可见，正文在内部滚动。`w`、`max_w`、`h` 和
`margin_top` 在这些限制内生效；本来就放得下的 Dialog 会保持其设定尺寸和默认位置。

调用 `.centered()` 可让 Dialog 垂直居中，替代 `margin_top` 指定的位置。
居中后仍受窗口边距限制。

用 `child` 添加的内容会自动滚动。`content` 里可能有需要固定的标题和底部操作区，因此不会自动滚动，
需要让中间的部分自己滚动：

```rust
use gpui_kit::component::{scroll::ScrollableElement, v_flex};

dialog.content(|content, _, _| {
    content
        .min_h_0()
        .child(DialogHeader::new().child(DialogTitle::new().child("Settings")))
        .child(v_flex().flex_1().overflow_y_scrollbar().child(form.clone()))
        .child(DialogFooter::new().child(Button::new("close").label("Close")))
})
```

### 常用选项

```rust
window.open_dialog(cx, |dialog, _, _| {
    dialog
        .title("Custom Dialog")
        .overlay(true)
        .overlay_closable(true)
        .keyboard(true)
        .close_button(false)
        .child("Dialog content")
})
```

### 入场动画

`Dialog` 和 `AlertDialog` 共用 `DialogEntrance`。默认的 `SlideDown` 保留从窗口顶部滑入的效果；`Fade` 在最终位置淡入；`FadeSlide` 淡入时按主题定义的短移动距离向下移动；`None` 立即显示弹窗和遮罩。

```rust
use gpui_kit::component::dialog::DialogEntrance;

window.open_dialog(cx, |dialog, _, _| {
    dialog.title("设置").entrance(DialogEntrance::FadeSlide)
});
```

`Fade` 和 `FadeSlide` 使用主题的普通动画时长及入场缓动。`FadeSlide` 在完成窗口边界定位后施加偏移，移动距离不会超过弹窗上方的可用空间。启用 reduced motion 时，所有方式都会立即显示最终状态。关闭时会反向播放弹窗的位移，并让弹窗与遮罩一起淡出；启用 reduced motion 或使用 `None` 时仍然立即关闭。

### 操作按钮

`Dialog` 自己的按钮放在 [`footer`](#dialogfooter) 里并派发 `Confirm` / `Cancel`；`on_ok`、`on_cancel` 决定 Enter 与 Esc 的行为。需要默认按钮的确认框请用 [AlertDialog](./alert-dialog.md)。

### 嵌套对话框

```rust
window.open_dialog(cx, |dialog, _, _| {
    dialog
        .title("First Dialog")
        .child("This is the first dialog")
        .footer(|_, _, _, _| {
            vec![
                Button::new("open-another")
                    .label("Open Another Dialog")
                    .on_click(|_, window, cx| {
                        window.open_dialog(cx, |dialog, _, _| {
                            dialog
                                .title("Second Dialog")
                                .child("This is nested")
                        });
                    }),
            ]
        })
})
```

### 自定义样式

```rust
window.open_dialog(cx, |dialog, _, cx| {
    dialog
        .rounded(cx.theme().radius_lg)
        .bg(cx.theme().cyan)
        .text_color(cx.theme().info_foreground)
        .title("Custom Style")
        .child("Styled dialog content")
})
```

### 自定义内边距

```rust
window.open_dialog(cx, |dialog, _, _| {
    dialog
        .p_3()
        .title("Custom Padding")
        .child("Dialog with custom spacing")
})
```

### 代码中主动关闭

```rust
window.close_dialog(cx);

Button::new("submit")
    .primary()
    .label("Submit")
    .on_click(|_, window, cx| {
        window.close_dialog(cx);
    })
```

`open_dialog` 返回一个 `DialogId`。保存它，之后可以关闭这个弹窗，即使上面已经叠了别的弹窗（例如它自己的任务结束时）。焦点留在上层弹窗里。

```rust
let id = window.open_dialog(cx, |dialog, _, _| dialog.title("Pending approvals"));
// 之后，最后一个审批处理完时：
window.close_dialog_by_id(id, cx);
```

`active_dialog` 返回最上层弹窗的 `DialogId`。把它和保存的 id 比较，就可以只在上面没有别的弹窗时才关闭自己的弹窗：

```rust
if window.active_dialog(cx) == Some(id) {
    window.close_dialog(cx);
}
```

## 声明式 API

现在 Dialog 也支持声明式写法，可以通过 header、title、description、footer 等组件来组织内容。

### 导入

```rust
use gpui_kit::component::dialog::{
    Dialog, DialogHeader, DialogTitle, DialogDescription, DialogFooter,
};
```

### 触发器模式

```rust
Dialog::new(cx)
    .trigger(
        Button::new("open-dialog")
            .outline()
            .label("Open Dialog")
    )
    .content(|content, _, cx| {
        content
            .child(
                DialogHeader::new()
                    .child(DialogTitle::new().child("Account Created"))
                    .child(DialogDescription::new().child(
                        "Your account has been created successfully!",
                    ))
            )
            .child(
                DialogFooter::new()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().muted)
                    .child(
                        Button::new("cancel")
                            .outline()
                            .label("Cancel")
                            .on_click(|_, window, cx| {
                                window.close_dialog(cx);
                            })
                    )
                    .child(
                        Button::new("ok")
                            .primary()
                            .label("Save Changes")
                    )
            )
    })
```

### 内容构建器模式

```rust
window.open_dialog(cx, |dialog, _, _| {
    dialog
        .w(px(400.))
        .content(|content, _, _| {
            content
                .child(
                    DialogHeader::new()
                        .child(DialogTitle::new().child("Custom Width"))
                        .child(DialogDescription::new().child(
                            "This dialog has a custom width of 400px.",
                        ))
                )
                .child(div().child(
                    "Content area with custom width configuration."
                ))
                .child(
                    DialogFooter::new()
                        .justify_center()
                        .child(
                            Button::new("cancel")
                                .flex_1()
                                .outline()
                                .label("Cancel")
                                .on_click(|_, window, cx| {
                                    window.close_dialog(cx);
                                })
                        )
                        .child(
                            Button::new("done")
                                .flex_1()
                                .primary()
                                .label("Done")
                                .on_click(|_, window, cx| {
                                    window.close_dialog(cx);
                                })
                        )
                )
        })
})
```

### 相关子组件

#### DialogHeader

用于容纳标题和描述区域：

```rust
DialogHeader::new()
    .child(DialogTitle::new().child("Title"))
    .child(DialogDescription::new().child("Description"))
```

#### DialogTitle

用于显示主标题：

```rust
DialogTitle::new()
    .child("Account Settings")
```

#### DialogDescription

用于显示标题下方的说明文字：

```rust
DialogDescription::new()
    .child("Update your account settings and preferences here.")
```

#### DialogFooter

用于放置底部操作按钮和页脚内容：

```rust
DialogFooter::new()
    .bg(cx.theme().muted)
    .border_t_1()
    .border_color(cx.theme().border)
    .child(Button::new("cancel").outline().label("Cancel"))
    .child(Button::new("save").primary().label("Save"))
```

## API 变化

### Dialog::new() 签名变化

`Dialog::new()` 现在不再需要 `window` 参数：

```rust
// Old API (deprecated)
Dialog::new(window, cx)

// New API
Dialog::new(cx)
```

### content 构建方式变化

`.content()` 现在接收 builder function，而不是预先构造好的 `DialogContent`：

```rust
// Old approach (still works)
dialog.child(DialogHeader::new()...)

// New declarative API
dialog.content(|content, window, cx| {
    content
        .child(DialogHeader::new()...)
        .child(DialogFooter::new()...)
})
```

## 最佳实践

1. 优先使用 `DialogHeader`、`DialogTitle`、`DialogDescription` 和 `DialogFooter`
2. 简单场景优先用 trigger 模式
3. 复杂逻辑或复杂状态更适合 `window.open_dialog` + builder
4. 尽量保持语义结构完整，标题和说明建议成对出现
5. 所有操作按钮尽量放在 `DialogFooter` 中保持一致性
6. 对内容尺寸敏感的弹窗，建议显式设置宽度
