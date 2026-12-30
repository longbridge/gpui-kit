//! What a screen reader learns about the editor's gutter.

use crate::common;
use gpui_kit::component::input::{Editor, EditorState, FoldRange};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext as _, Context, Entity, TestAppContext, Window, div, prelude::*, px, size,
};

struct EditorFixture {
    state: Entity<EditorState>,
}

impl Render for EditorFixture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .child(Editor::new(&self.state).size_full())
    }
}

/// The labels of the elements with `role` in the last frame's accessibility tree.
fn accessible_labels(window: &Window, role: &str) -> Vec<String> {
    let json = window.debug_a11y_tree_json().expect("accessibility tree");
    let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
    tree["nodes"]
        .as_object()
        .unwrap()
        .values()
        .map(|node| &node["aria"])
        .filter(|aria| aria["role"] == role)
        .map(|aria| aria["label"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// A fold arrow is an icon with no text, so a screen reader would read every
/// foldable block in the gutter as a bare "button". Each arrow is named after
/// what pressing it does.
#[gpui_kit::test]
fn gutter_fold_arrows_are_named_for_screen_readers(cx: &mut TestAppContext) {
    // GPUI Fast's test window builds accessibility data only when asked to.
    // Re-run in a child so the flag is set before any frame, without changing
    // the process environment during parallel tests.
    if std::env::var("GPUI_A11Y_ACTIVE").as_deref() != Ok("1") {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "editor_a11y::gutter_fold_arrows_are_named_for_screen_readers",
                "--nocapture",
            ])
            .env("GPUI_A11Y_ACTIVE", "1")
            .status()
            .unwrap();
        assert!(status.success(), "accessibility check failed: {status}");
        return;
    }

    cx.update(gpui_kit::init);
    let (handle, view) = common::open_window(cx, Some(size(px(800.), px(480.))), |window, cx| {
        cx.new(|cx| EditorFixture {
            state: cx.new(|cx| {
                EditorState::new(window, cx)
                    .language("plaintext")
                    .default_value("start\ninside\nend\ntail")
            }),
        })
    });
    let state = cx.update(|cx| view.read(cx).state.clone());
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        state.update(cx, |state, cx| {
            state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 2)], cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(accessible_labels(window, "Button"), ["Fold"]);
        window.click(("fold-icon", 0usize), cx);
        window.draw(cx).clear(cx);
        assert_eq!(accessible_labels(window, "Button"), ["Unfold"]);
    })
    .unwrap();
}

/// The search panel's fields show no placeholder, so without a name a screen
/// reader reads each one as a bare "edit".
#[gpui_kit::test]
fn search_panel_fields_are_named_for_screen_readers(cx: &mut TestAppContext) {
    // See `gutter_fold_arrows_are_named_for_screen_readers` for why this re-runs.
    if std::env::var("GPUI_A11Y_ACTIVE").as_deref() != Ok("1") {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "editor_a11y::search_panel_fields_are_named_for_screen_readers",
                "--nocapture",
            ])
            .env("GPUI_A11Y_ACTIVE", "1")
            .status()
            .unwrap();
        assert!(status.success(), "accessibility check failed: {status}");
        return;
    }

    cx.update(gpui_kit::init);
    let (handle, view) = common::open_window(cx, Some(size(px(800.), px(480.))), |window, cx| {
        cx.new(|cx| EditorFixture {
            state: cx.new(|cx| EditorState::new(window, cx).default_value("one two one")),
        })
    });
    let state = cx.update(|cx| view.read(cx).state.clone());
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press("secondary-f", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(accessible_labels(window, "TextInput"), ["Search"]);
        window.within("search-panel").click("replace-mode", cx);
        window.render_frame(cx);
        let mut labels = accessible_labels(window, "TextInput");
        labels.sort();
        assert_eq!(labels, ["Replace", "Search"]);
    })
    .unwrap();
}
