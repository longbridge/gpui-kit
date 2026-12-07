//! #4353 in a real window: resize the window from code and log what each render saw.
//! MODE=notify uses cx.notify() straight from prepaint (dropped); default is the recipe.
use gpui_kit::{base::ElementExt as _, *};
use std::time::Duration;

struct Grid {
    width: Pixels,
    next_frame: bool,
}

impl Render for Grid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let columns = (self.width / px(100.)).floor().max(1.) as usize;
        println!("render: stored width {:?} -> {columns} columns", self.width);
        let view = cx.entity().downgrade();
        let next_frame = self.next_frame;
        div()
            .size_full()
            .child(format!("{columns} columns at {:?}", self.width))
            .on_prepaint(move |bounds, window, cx| {
                let Some(view) = view.upgrade() else { return };
                let changed = view.update(cx, |grid, _| {
                    let changed = grid.width != bounds.size.width;
                    grid.width = bounds.size.width;
                    changed
                });
                if changed {
                    println!("prepaint: bounds width now {:?}", bounds.size.width);
                    let id = view.entity_id();
                    if next_frame {
                        window.on_next_frame(move |_, cx| { println!("on_next_frame: notify"); cx.notify(id) });
                    } else {
                        cx.notify(id);
                    }
                }
            })
    }
}

fn main() {
    let next_frame = std::env::var("MODE").as_deref() != Ok("notify");
    println!("mode: {}", if next_frame { "on_next_frame (recipe)" } else { "notify during prepaint" });
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let opts = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(100.), px(100.)), size(px(640.), px(300.))))),
                ..Default::default()
            };
            let opening = cx.open_window(opts, move |_, cx| cx.new(|_| Grid { width: px(0.), next_frame }));
            cx.spawn(async move |cx| {
                let window = opening.await.unwrap();
                for w in [900., 300., 500.] {
                    cx.background_executor().timer(Duration::from_millis(800)).await;
                    println!("--- resize window to {w}");
                    window.update(cx, |_, window, _| window.resize(size(px(w), px(300.)))).ok();
                }
                cx.background_executor().timer(Duration::from_millis(800)).await;
                window
                    .update(cx, |grid, window, _| {
                        println!(
                            "FINAL: window content width {:?}, stored width {:?}",
                            window.viewport_size().width,
                            grid.width
                        );
                    })
                    .ok();
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}
