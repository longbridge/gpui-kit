//! #4357: per-checkbox color with gpui-base Checkbox + CheckboxIndicator.
fn main() {
    #[cfg(target_os = "macos")]
    imp::run();
}

#[cfg(target_os = "macos")]
mod imp {
    use gpui_kit::{
        App, AppContext, ElementId, HeadlessAppContext, Hsla, Rgba, SharedString, Window,
        assets::Assets,
        base::{Checkbox, CheckboxIndicator, CheckboxState},
        component::{ActiveTheme, Icon, IconName, Theme, ThemeMode, checkbox::Checkbox as KitCheckbox},
        div, hsla,
        prelude::*,
        px, size, test::TestWindowExt as _,
    };
    use std::sync::Arc;

    // The recipe posted on the issue, unchanged except for the gpui_kit paths.
    #[derive(IntoElement)]
    pub struct ColorCheckbox {
        id: ElementId,
        label: SharedString,
        checked: bool,
        color: Hsla,
    }

    impl RenderOnce for ColorCheckbox {
        fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
            let color = self.color;
            let state = if self.checked { CheckboxState::Checked } else { CheckboxState::Unchecked };
            Checkbox::new(self.id)
                .checked(self.checked)
                .on_change(|_next, _, _, _| {})
                .flex()
                .items_center()
                .gap_2()
                .child(
                    CheckboxIndicator::new()
                        .state(state)
                        .size(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_1()
                        .rounded(px(4.))
                        .border_color(cx.theme().input)
                        .bg(cx.theme().input_background())
                        .styles(|s| s.checked(|st| st.bg(color).border_color(color)))
                        .when(self.checked, |this| {
                            this.child(Icon::new(IconName::Check).size_3().text_color(gpui_kit::white()))
                        }),
                )
                .child(div().child(self.label))
        }
    }

    const RED: Hsla = Hsla { h: 0., s: 0.85, l: 0.5, a: 1. };
    fn green() -> Hsla { hsla(140. / 360., 0.7, 0.4, 1.) }
    fn orange() -> Hsla { hsla(30. / 360., 0.95, 0.5, 1.) }

    struct Demo;
    impl Render for Demo {
        fn render(&mut self, _: &mut Window, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(ColorCheckbox { id: "red".into(), label: "Red (checked)".into(), checked: true, color: RED })
                .child(ColorCheckbox { id: "green".into(), label: "Green (checked)".into(), checked: true, color: green() })
                .child(ColorCheckbox { id: "orange".into(), label: "Orange (unchecked)".into(), checked: false, color: orange() })
                .child(KitCheckbox::new("stock").label("gpui_component::Checkbox (theme primary)").checked(true))
        }
    }

    fn ready<T: 'static>(task: gpui_kit::Task<T>) -> T {
        use std::future::Future as _;
        let mut task = std::pin::pin!(task);
        match task.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
            std::task::Poll::Ready(o) => o,
            std::task::Poll::Pending => panic!("not finished"),
        }
    }

    fn close(a: [u8; 3], b: Rgba) -> bool {
        let e = [b.r, b.g, b.b].map(|c| (c * 255.).round() as i32);
        (0..3).all(|i| (a[i] as i32 - e[i]).abs() <= 6)
    }

    fn shoot(mode: ThemeMode, out: &str) {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(gpui_kit::init);
        cx.update(|cx| Theme::change(mode, None, cx));
        let opening = cx.update(|cx| {
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds {
                        origin: Default::default(),
                        size: size(px(360.), px(170.)),
                    })),
                    focus: false,
                    show: false,
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Demo),
            )
        });
        cx.run_until_parked();
        let (handle, _) = ready(opening).unwrap();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        let image = cx.capture_screenshot(handle).expect("offscreen rendering");
        image.save(out).unwrap();
        let scale = image.width() as f32 / 360.;
        // Indicator interior: x = 16 (padding) + 3, rows at y = 16 + 8 + n * (row + 12).
        let px_at = |x: f32, y: f32| {
            let p = image.get_pixel((x * scale) as u32, (y * scale) as u32).0;
            [p[0], p[1], p[2]]
        };
        // Find the row centers by scanning the indicator column for non-background runs.
        let bg = px_at(5., 5.);
        let mut rows = vec![];
        let mut inside = false;
        let mut start = 0.;
        let mut y = 0.;
        while y < 170. {
            let p = px_at(19., y);
            let differs = p != bg;
            if differs && !inside { inside = true; start = y; }
            if !differs && inside { inside = false; rows.push((start + y) / 2.); }
            y += 0.5;
        }
        println!("{mode:?}: indicator rows at {rows:?}");
        let sample = |row: usize| px_at(19.5, rows[row] + 4.5);
        let (red, grn, primary) = (Rgba::from(RED), Rgba::from(green()), cx.update(|cx| Rgba::from(cx.theme().primary)));
        println!("  red row    {:?} expect {:?}", sample(0), red);
        println!("  green row  {:?} expect {:?}", sample(1), grn);
        println!("  orange row {:?} (unchecked -> input_background)", sample(2));
        println!("  stock row  {:?} theme primary {:?}", sample(3), primary);
        assert!(close(sample(0), red), "red indicator");
        assert!(close(sample(1), grn), "green indicator");
        assert!(!close(sample(2), Rgba::from(orange())), "unchecked must not use the color");
        println!("  OK -> {out}");
    }

    pub fn run() {
        let dir = std::env::var("SHOT_DIR").unwrap_or_else(|_| "/tmp".into());
        shoot(ThemeMode::Light, &format!("{dir}/issue-4357-light.png"));
        shoot(ThemeMode::Dark, &format!("{dir}/issue-4357-dark.png"));
    }
}
