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
        // A started stdin driver quits at the end of its input; the long
        // timeout only ends a run where it did not start.
        let quit_after = match std::env::var("GPUI_KIT_DRIVER").as_deref() {
            Ok("stdin") => Duration::from_secs(10),
            _ => Duration::from_millis(500),
        };
        cx.spawn(async move |cx| {
            cx.background_executor().timer(quit_after).await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
