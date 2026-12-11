//! An alert titled with plain text must still reach assistive technology.
//!
//! The title and a plain-string message are drawn as bare text, which GPUI
//! keeps out of the accessibility tree, so `Alert` has to name them itself.

#[cfg(feature = "gpui-fast")]
extern crate gpui_fast as gpui;

use gpui::{
    Context, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, div, px, size,
};
use gpui_component::{alert::Alert, h_flex, init};

struct Harness;

impl Render for Harness {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        h_flex().size_full().child(
            Alert::info("alert", "Maintenance starts Friday at 22:00 UTC.")
                .title("Scheduled maintenance"),
        )
    }
}

#[gpui::test]
fn alert_title_and_plain_message_reach_assistive_technology(cx: &mut TestAppContext) {
    cx.update(init);
    let (_, cx) = cx.add_window_view(|_, _| Harness);
    cx.simulate_resize(size(px(400.), px(200.)));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_accessibility_activation();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("accessibility tree");
    let tree: serde_json::Value = serde_json::from_str(&json).expect("valid tree json");
    let mut named = Vec::new();
    for aria in tree["nodes"]
        .as_object()
        .expect("nodes")
        .values()
        .map(|node| &node["aria"])
    {
        if let Some(value) = aria["value"].as_str() {
            named.push(value.to_string());
        }
    }

    for expected in [
        "Scheduled maintenance",
        "Maintenance starts Friday at 22:00 UTC.",
    ] {
        assert!(
            named.iter().any(|name| name == expected),
            "{expected:?} must be named for assistive technology, got {named:?}"
        );
    }
}
