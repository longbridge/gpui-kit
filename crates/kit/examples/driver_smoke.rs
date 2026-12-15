//! Opens one hidden window and quits. CI runs it with `GPUI_KIT_DRIVER` set and
//! without debug assertions, to check that the `driver` feature alone stays off
//! and that `driver-in-release` starts it.

extern crate gpui_kit as gpui;
use gpui_kit::*;
use std::time::Duration;

struct Empty;

impl Render for Empty {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn main() {
    gpui_kit::application().run(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(
            WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            },
            cx,
            |_, cx| cx.new(|_| Empty),
        )
        .detach();
        cx.spawn(async |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
