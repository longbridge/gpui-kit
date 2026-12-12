extern crate gpui_kit as gpui;
use gpui_kit::component::{ActiveTheme as _, Placement, button::*};
use gpui_kit::*;

struct TooltipTopEdgeExample;

impl Render for TooltipTopEdgeExample {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .bg(cx.theme().background)
            // Keep the trigger pinned to the top edge to exercise tooltip flipping.
            .child(
                div().absolute().top_0().left(px(24.)).child(
                    Button::new("top-edge-tooltip")
                        .primary()
                        .label("Hover for tooltip")
                        .tooltip("This tooltip should appear below the trigger near the top edge.")
                        .tooltip_placement(Placement::Top),
                ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(64.))
                    .left(px(24.))
                    .max_w(px(420.))
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        "Hover the top button. The tooltip should flip below the trigger without changing the original visual gap.",
                    ),
            )
    }
}

fn main() {
    let app = gpui_kit::application();

    app.run(move |cx| {
        gpui_kit::init(cx);

        let window_options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(520.), px(260.)), cx)),
            ..Default::default()
        };

        gpui_kit::open_window(window_options, cx, |_, cx| {
            cx.new(|_| TooltipTopEdgeExample)
        })
        .detach_and_log_err(cx);
    });
}
