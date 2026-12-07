//! #4353: re-render a view when its bounds change, with on_prepaint + window.on_next_frame.
use gpui_kit::{
    App, Context, Entity, Pixels, Size, TestAppContext, Window, WindowHandle, base::ElementExt as _,
    base::Root, div, prelude::*, px, size,
};

// Same as tests/common::open_window: a synchronous test window with the Kit Root.
fn open_window<V: Render>(
    cx: &mut TestAppContext,
    size: Size<Pixels>,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> (WindowHandle<Root>, Entity<V>) {
    let mut content = None;
    let window = cx.open_window(size, |window, cx: &mut Context<Root>| {
        let view = build(window, cx);
        content = Some(view.clone());
        Root::new(view, window, cx)
    });
    (window, content.unwrap())
}

struct Grid {
    /// Width stored from prepaint; render reads it to lay out columns.
    width: Pixels,
    /// Width each render saw, in order.
    rendered: Vec<Pixels>,
    /// true: the recipe on the issue. false: cx.notify() straight from prepaint.
    next_frame: bool,
}

impl Render for Grid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.rendered.push(self.width);
        let columns = (self.width / px(100.)).floor().max(1.) as usize;
        let view = cx.entity().downgrade();
        let next_frame = self.next_frame;
        div()
            .size_full()
            .child(format!("{columns} columns"))
            .on_prepaint(move |bounds, window, cx| {
                let Some(view) = view.upgrade() else { return };
                let changed = view.update(cx, |grid, _| {
                    let changed = grid.width != bounds.size.width;
                    grid.width = bounds.size.width;
                    changed
                });
                if changed {
                    let id = view.entity_id();
                    if next_frame {
                        window.on_next_frame(move |_, cx| cx.notify(id));
                    } else {
                        cx.notify(id);
                    }
                }
            })
    }
}

fn run(cx: &mut TestAppContext, next_frame: bool) -> Vec<(Pixels, Pixels)> {
    cx.update(gpui_kit::init);
    let (handle, grid) = open_window(cx, size(px(640.), px(480.)), |_, cx| {
        cx.new(|_| Grid { width: px(0.), rendered: vec![], next_frame })
    });
    let mut seen = vec![];
    for width in [640., 900., 300.] {
        if width != 640. {
            cx.simulate_window_resize(handle.into(), size(px(width), px(480.)));
        }
        cx.run_until_parked();
        cx.run_until_parked();
        let (stored, last_render) = cx.update(|cx| {
            let g = grid.read(cx);
            (g.width, *g.rendered.last().unwrap())
        });
        println!(
            "next_frame={next_frame} window={width}: prepaint bounds {stored:?}, last render saw {last_render:?}, renders so far {:?}",
            cx.update(|cx| grid.read(cx).rendered.clone())
        );
        seen.push((stored, last_render));
    }
    seen
}

#[gpui_kit::test]
fn on_next_frame_rerenders_after_bounds_change(cx: &mut TestAppContext) {
    for (stored, rendered) in run(cx, true) {
        assert_eq!(rendered, stored, "render must see the new bounds");
    }
}

#[gpui_kit::test]
fn notify_during_prepaint_is_dropped(cx: &mut TestAppContext) {
    let seen = run(cx, false);
    assert!(
        seen.iter().any(|(stored, rendered)| stored != rendered),
        "control: expected a stale render when notifying during draw, got {seen:?}"
    );
}
