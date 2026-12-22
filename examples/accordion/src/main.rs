//! Expandable sections built with `Accordion`.
//!
//! `Accordion` owns the layout, animation and keyboard accessibility of the
//! sections; the application owns which of them are open. `on_toggle_click`
//! reports the requested set of open indices, and the example writes it back
//! on the next render.
//!
//! Run: `cargo run -p accordion`

extern crate gpui_kit as gpui;
use std::collections::HashSet;

use gpui_kit::component::{
    ActiveTheme as _, IconName, StyledExt as _,
    accordion::{Accordion, AccordionItem},
    h_flex, v_flex,
};
use gpui_kit::*;

struct Example {
    /// Indices of the sections currently open.
    open: HashSet<usize>,
}

impl Example {
    fn new() -> Self {
        Self {
            open: HashSet::from([0]),
        }
    }

    /// One section. `open` is a controlled value: it only changes when the
    /// accordion's callback stores the new set.
    fn item(
        &self,
        item: AccordionItem,
        index: usize,
        icon: IconName,
        title: &'static str,
        body: &'static str,
    ) -> AccordionItem {
        item.open(self.open.contains(&index))
            .icon(icon)
            .title(title)
            .child(body)
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .p_8()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_xl().font_semibold().child("Accordion"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(
                                "Click a header, or focus it and press Enter, to expand a section.",
                            ),
                    ),
            )
            .child(
                div().w(px(480.)).child(
                    Accordion::new("accordion-example")
                        // Let several sections stay open at the same time.
                        .multiple(true)
                        .item(|this| {
                            self.item(
                                this,
                                0,
                                IconName::Info,
                                "Is it accessible?",
                                "Yes. Each header is a button with an aria-expanded state, so a \
                                 screen reader announces whether its section is open, and the \
                                 whole group can be reached with the keyboard.",
                            )
                        })
                        .item(|this| {
                            self.item(
                                this,
                                1,
                                IconName::Inbox,
                                "Can it hold any content?",
                                "An item takes any element as its content, not just text. The \
                                 height animation measures whatever you put in it.",
                            )
                        })
                        .item(|this| {
                            self.item(
                                this,
                                2,
                                IconName::Moon,
                                "Is it animated?",
                                "Yes. Expanding and collapsing animates the height of the \
                                 content while the chevron rotates to follow it.",
                            )
                        })
                        .item(|this| {
                            // A disabled item has a header that cannot be activated.
                            this.title("Disabled item")
                                .disabled(true)
                                .child("This section cannot be expanded.")
                        })
                        .on_toggle_click(cx.listener(|this, open: &[usize], _, cx| {
                            this.open = open.iter().copied().collect();
                            cx.notify();
                        })),
                ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("Open sections:")
                    .child({
                        let mut open: Vec<_> = self.open.iter().copied().collect();
                        open.sort_unstable();
                        open.iter()
                            .map(|index| (index + 1).to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    }),
            )
    }
}

fn main() {
    // `Assets` bundles the icons components draw; without it they render blank.
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            // This must be called before using any GPUI Component features.
            gpui_kit::init(cx);

            let window_options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(640.), px(560.)), cx)),
                ..Default::default()
            };

            // Opens a window with a `Root` wrapping the view, so overlays work.
            gpui_kit::open_window(window_options, cx, |_, cx| cx.new(|_| Example::new()))
                .detach_and_log_err(cx);
        });
}
