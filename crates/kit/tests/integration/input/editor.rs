//! Styled editor workflows driven through the production window and native events.

use gpui_kit::base::test_support::texts;
use gpui_kit::{
    App, AppContext, Background, ClipboardItem, Context, Entity, InputEvent, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollDelta, TestAppContext, Window,
    WindowHandle,
    component::{
        ActiveTheme as _,
        input::{Editor, EditorState, FoldRange},
    },
    div, point,
    prelude::*,
    px, size,
    test::TestWindowExt,
};

use crate::common;

struct EditorFixture {
    state: Entity<EditorState>,
    readonly: bool,
}

impl Render for EditorFixture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .child(Editor::new(&self.state).readonly(self.readonly).size_full())
    }
}

fn editor(
    cx: &mut TestAppContext,
    language: &'static str,
    value: &'static str,
) -> (WindowHandle<gpui_kit::base::Root>, Entity<EditorState>) {
    editor_with_readonly(cx, language, value, false)
}

fn editor_with_readonly(
    cx: &mut TestAppContext,
    language: &'static str,
    value: &'static str,
    readonly: bool,
) -> (WindowHandle<gpui_kit::base::Root>, Entity<EditorState>) {
    cx.update(gpui_kit::init);
    let (handle, view) = common::open_window(cx, Some(size(px(800.), px(480.))), |window, cx| {
        cx.new(|cx| EditorFixture {
            readonly,
            state: cx.new(|cx| {
                EditorState::new(window, cx)
                    .language(language)
                    .default_value(value)
            }),
        })
    });
    let state = cx.update(|cx| view.read(cx).state.clone());
    (handle, state)
}

fn add_cursor_below() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-alt-down"
    } else if cfg!(target_os = "windows") {
        "ctrl-alt-down"
    } else {
        "shift-alt-down"
    }
}

fn replace_shortcut() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-shift-f"
    } else {
        "ctrl-h"
    }
}

fn platform_shortcut(macos: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        macos
    } else {
        other
    }
}

fn add_cursor_above() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-alt-up"
    } else if cfg!(target_os = "windows") {
        "ctrl-alt-up"
    } else {
        "shift-alt-up"
    }
}

fn redo_shortcut() -> &'static str {
    platform_shortcut("cmd-shift-z", "ctrl-y")
}

#[gpui_kit::test]
fn nested_json_pairs_skip_their_generated_closers(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "json", "");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.input("[", cx);
        assert_eq!(state.read(cx).value(), "[]");
        assert_eq!(state.read(cx).selected_range(), 1..1);

        window.input("{", cx);
        assert_eq!(state.read(cx).value(), "[{}]");
        assert_eq!(state.read(cx).selected_range(), 2..2);
        window.input("}", cx);
        assert_eq!(state.read(cx).value(), "[{}]");
        assert_eq!(state.read(cx).selected_range(), 3..3);
        window.input("]", cx);
        assert_eq!(state.read(cx).value(), "[{}]");
        assert_eq!(state.read(cx).selected_range(), 4..4);
        window.input("!", cx);
        assert_eq!(
            window.find(("input", state.entity_id())).value(),
            Some("[{}]!")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn toggle_comment_uses_the_syntax_of_the_language(cx: &mut TestAppContext) {
    use gpui_kit::{KeyBinding, component::input::ToggleComments};

    for (language, value, commented) in [
        ("rust", "  a();\n", "  // a();\n"),
        ("jsonc", "  1\n", "  // 1\n"),
        ("py", "  a()\n", "  # a()\n"),
        ("sql", "  a\n", "  -- a\n"),
        ("css", "  a {}\n", "  /* a {} */\n"),
        ("html", "  <a>\n", "  <!-- <a> -->\n"),
        ("md", "  a\n", "  <!-- a -->\n"),
        ("text", "  a\n", "  a\n"),
    ] {
        let (handle, state) = editor(cx, language, value);
        cx.update_window(handle.into(), |_, window, cx| {
            let context = Some("Input && mode == editor");
            let shortcut = platform_shortcut("cmd-/", "ctrl-/");
            cx.bind_keys([KeyBinding::new(shortcut, ToggleComments, context)]);
            window.click(("input", state.entity_id()), cx);
            window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
            window.press(shortcut, cx);
            assert_eq!(state.read(cx).value(), commented, "{language}");
            window.press(shortcut, cx);
            assert_eq!(state.read(cx).value(), value, "{language}");
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn quoted_unicode_text_keeps_one_closer_and_a_collapsed_caret(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "json", "");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.input("\"", cx);
        assert_eq!(state.read(cx).value(), "\"\"");
        assert_eq!(state.read(cx).selected_range(), 1..1);
        window.input("中🦀", cx);
        assert_eq!(state.read(cx).value(), "\"中🦀\"");
        assert_eq!(state.read(cx).selected_range(), 8..8);
        window.input("\"", cx);
        assert_eq!(state.read(cx).value(), "\"中🦀\"");
        assert_eq!(state.read(cx).selected_range(), 9..9);
        window.input(",", cx);
        assert_eq!(state.read(cx).value(), "\"中🦀\",");
    })
    .unwrap();
}

#[gpui_kit::test]
fn plaintext_language_does_not_auto_close_or_split_brackets(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.input("{", cx);
        assert_eq!(state.read(cx).value(), "{");
        window.input("}", cx);
        window.press("left", cx);
        window.press("enter", cx);
        assert_eq!(state.read(cx).value(), "{\n}");
        assert_eq!(state.read(cx).selected_range(), 2..2);
        window.input("\"", cx);
        assert_eq!(state.read(cx).value(), "{\n\"}");
    })
    .unwrap();
}

#[gpui_kit::test]
fn paired_backspace_and_undo_preserve_unicode_neighbors(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "json", "中 ");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press("secondary-a", cx);
        window.press("right", cx);
        window.input("[", cx);
        assert_eq!(state.read(cx).value(), "中 []");
        assert_eq!(state.read(cx).selected_range(), 5..5);
        // Navigation establishes a distinct undo boundary before deletion.
        window.press("left", cx);
        window.press("right", cx);
        window.press("backspace", cx);
        assert_eq!(state.read(cx).value(), "中 ");
        assert_eq!(state.read(cx).selected_range(), 4..4);
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), "中 []");
        assert_eq!(state.read(cx).selected_range(), 5..5);
        window.input("]", cx);
        assert_eq!(state.read(cx).value(), "中 []");
        assert_eq!(state.read(cx).selected_range(), 6..6);
    })
    .unwrap();
}

#[gpui_kit::test]
fn enter_between_braces_indents_the_body_and_retains_the_closing_line(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "json", "{}");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press("secondary-a", cx);
        window.press("left", cx);
        window.press("right", cx);
        window.press("enter", cx);
        assert_eq!(state.read(cx).value(), "{\n  \n}");
        assert_eq!(state.read(cx).selected_range(), 4..4);
        window.input("\"key\": 1", cx);
        assert_eq!(state.read(cx).value(), "{\n  \"key\": 1\n}");
        window.press("down", cx);
        window.press("end", cx);
        window.press("enter", cx);
        assert_eq!(state.read(cx).value(), "{\n  \"key\": 1\n}\n");
        assert_eq!(state.read(cx).selected_range(), 15..15);
    })
    .unwrap();
}

#[gpui_kit::test]
fn python_enter_uses_colon_indent_and_outdents_before_a_closer(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "python", "if ready:");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press("secondary-a", cx);
        window.press("right", cx);
        window.press("enter", cx);
        assert_eq!(state.read(cx).value(), "if ready:\n  ");
        assert_eq!(state.read(cx).selected_range(), 12..12);
        window.input("value)", cx);
        window.press("left", cx);
        window.press("enter", cx);
        assert_eq!(state.read(cx).value(), "if ready:\n  value\n)");
        assert_eq!(state.read(cx).selected_range(), 18..18);
    })
    .unwrap();
}

#[gpui_kit::test]
fn tab_and_shift_tab_preserve_multiline_selection_and_undo(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "rust", "one\n  two");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press("secondary-a", cx);
        assert_eq!(state.read(cx).selected_range(), 0..9);
        window.press("tab", cx);
        assert_eq!(state.read(cx).value(), "  one\n    two");
        assert_eq!(state.read(cx).selected_range(), 2..13);
        window.press("shift-tab", cx);
        assert_eq!(state.read(cx).value(), "one\n  two");
        assert_eq!(state.read(cx).selected_range(), 0..9);
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), "  one\n    two");
        assert_eq!(state.read(cx).selected_range(), 2..13);
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), "one\n  two");
        assert_eq!(state.read(cx).selected_range(), 0..9);
    })
    .unwrap();
}

#[gpui_kit::test]
fn readonly_editor_rejects_indentation_and_keeps_multiline_text_copyable(cx: &mut TestAppContext) {
    let value = "  one\n    中🦀";
    let (handle, state) = editor_with_readonly(cx, "rust", value, true);
    cx.update_window(handle.into(), |_, window, cx| {
        for key in ["tab", "shift-tab"] {
            window.click(("input", state.entity_id()), cx);
            window.press("secondary-a", cx);
            window.press(key, cx);
            assert_eq!(state.read(cx).value(), value, "read-only {key}");
            assert_eq!(state.read(cx).selected_range(), 0..value.len());
            assert_eq!(
                window.find(("input", state.entity_id())).value(),
                Some(value)
            );
        }
        window.click(("input", state.entity_id()), cx);
        window.press("secondary-a", cx);
        window.press("secondary-c", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(value)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn keyboard_multicursor_replacement_undo_and_escape_keep_the_active_cursor(
    cx: &mut TestAppContext,
) {
    let (handle, state) = editor(cx, "rust", "ab\nab\nab");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press("secondary-a", cx);
        window.press("left", cx);
        window.press("right", cx);
        window.press(add_cursor_below(), cx);
        window.press(add_cursor_below(), cx);
        window.press("shift-right", cx);
        // Additional cursors do not replace the original primary selection.
        assert_eq!(state.read(cx).selected_range(), 1..2);
        window.input("X", cx);
        assert_eq!(state.read(cx).value(), "aX\naX\naX");
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), "ab\nab\nab");
        assert_eq!(state.read(cx).selected_range(), 1..2);
        // Replacing again proves undo restored all three selections.
        window.input("Y", cx);
        assert_eq!(state.read(cx).value(), "aY\naY\naY");
        window.press("escape", cx);
        window.input("!", cx);
        assert_eq!(state.read(cx).value(), "aY!\naY\naY");
        assert_eq!(state.read(cx).selected_range(), 3..3);
    })
    .unwrap();
}

#[gpui_kit::test]
fn multicursor_vertical_selection_replaces_and_undoes_each_range(cx: &mut TestAppContext) {
    let value = "abcd\nabcd\nabcd\nabcd\nabcd\nabcd";
    let (handle, state) = editor(cx, "plaintext", value);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press("secondary-a", cx);
        window.press("left", cx);
        window.press("right", cx);
        window.press("down", cx);
        assert_eq!(state.read(cx).cursor(), 6);
        let first = state.read(cx).cursor_layout().unwrap().0.center();
        for _ in 0..3 {
            window.press("down", cx);
        }
        assert_eq!(state.read(cx).cursor(), 21);
        let second = state.read(cx).cursor_layout().unwrap().0.center();
        assert_eq!(state.read(cx).scroll_offset().y, px(0.));

        // Native clicks at measured carets keep the two ranges apart, so
        // merging adjacent selections cannot hide a lost secondary cursor.
        for (position, alt) in [(first, false), (second, true)] {
            let modifiers = Modifiers {
                alt,
                ..Default::default()
            };
            window.dispatch_event(
                MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            window.dispatch_event(
                MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            window.dispatch_event(
                MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    modifiers,
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        }
        // Vertical selection must honor the column established by Alt-click,
        // without a horizontal movement to initialize the secondary anchor.
        assert_eq!(state.read(cx).selected_range(), 6..6);
        assert_eq!(state.read(cx).cursor(), 6);
        window.press("shift-up", cx);
        assert_eq!(state.read(cx).selected_range(), 1..6);
        assert_eq!(state.read(cx).cursor(), 1);
        assert_eq!(
            window.find(("input", state.entity_id())).value(),
            Some(value)
        );
        window.input("X", cx);
        assert_eq!(state.read(cx).value(), "aXbcd\nabcd\naXbcd\nabcd");
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), value);
        assert_eq!(state.read(cx).selected_range(), 1..6);
        assert_eq!(state.read(cx).cursor(), 1);
        // A second replacement proves Undo restored both reversed selections.
        window.input("Y", cx);
        let expected = "aYbcd\nabcd\naYbcd\nabcd";
        assert_eq!(state.read(cx).value(), expected);
        assert_eq!(
            window.find(("input", state.entity_id())).value(),
            Some(expected)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn search_keyboard_navigation_wraps_and_escape_returns_editor_focus(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "one two one");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press("secondary-a", cx);
        window.press("left", cx);
        window.press("secondary-f", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.within("search-panel").find("next").visible());
        window.input("one", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(state.read(cx).value(), "one two one");
        assert_eq!(state.read(cx).search_session().query, "one");
        assert_eq!(
            state
                .read(cx)
                .search_session()
                .matcher
                .matched_ranges()
                .as_ref(),
            &[0..3, 8..11]
        );
        assert_eq!(state.read(cx).search_session().matcher.current(), Some(0));
        window.press("enter", cx);
        assert_eq!(state.read(cx).search_session().matcher.current(), Some(1));
        window.press("enter", cx);
        assert_eq!(state.read(cx).search_session().matcher.current(), Some(0));
        window.press("shift-enter", cx);
        assert_eq!(state.read(cx).search_session().matcher.current(), Some(1));
        window.press("escape", cx);
        assert!(!state.read(cx).search_session().open);
        assert!(window.try_find("next").is_none());
        assert_eq!(
            window.find(("input", state.entity_id())).focused(),
            Some(true)
        );
        window.input("!", cx);
        assert_eq!(state.read(cx).value(), "!one two one");
    })
    .unwrap();
}

#[gpui_kit::test]
fn replace_overlay_tabs_to_replacement_and_replace_all_is_one_undo(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "cat dog cat");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press("secondary-a", cx);
        window.press("left", cx);
        window.press(replace_shortcut(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(state.read(cx).search_session().replace_mode);
        assert!(window.within("search-panel").find("replace-all").visible());
        window.input("cat", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(state.read(cx).search_session().query, "cat");
        assert_eq!(state.read(cx).search_session().matcher.len(), 2);
        window.press("tab", cx);
        window.input("fox", cx);
        window.press("shift-tab", cx);
        // Retyping the query proves Shift-Tab returned focus to search; if
        // focus stayed in replacement, Replace All would insert "cat".
        window.press("secondary-a", cx);
        window.input("cat", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(state.read(cx).search_session().query, "cat");
        assert_eq!(state.read(cx).value(), "cat dog cat");
        window.within("search-panel").click("replace-all", cx);
        assert_eq!(state.read(cx).value(), "fox dog fox");
        assert_eq!(state.read(cx).search_session().matcher.len(), 0);
        window.within("search-panel").click("close", cx);
        assert_eq!(
            window.find(("input", state.entity_id())).focused(),
            Some(true)
        );
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), "cat dog cat");
    })
    .unwrap();
}

fn custom_search_editor(
    cx: &mut TestAppContext,
) -> (
    WindowHandle<gpui_kit::base::Root>,
    Entity<EditorState>,
    String,
) {
    let value = (0..180)
        .map(|row| match row {
            20 | 90 => format!("Needle on row {row}"),
            140 => format!("needle on row {row}"),
            _ => format!("line {row}"),
        })
        .collect::<Vec<_>>()
        .join("\n");
    cx.update(gpui_kit::init);
    let (handle, view) = common::open_window(cx, Some(size(px(800.), px(480.))), |window, cx| {
        cx.new(|cx| EditorFixture {
            readonly: false,
            state: cx.new(|cx| {
                EditorState::new(window, cx)
                    .searchable(false)
                    .default_value(value.clone())
            }),
        })
    });
    let state = cx.update(|cx| view.read(cx).state.clone());
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
    })
    .unwrap();
    (handle, state, value)
}

fn scroll_custom_search_to_later_match(
    window: &mut Window,
    state: &Entity<EditorState>,
    cx: &mut gpui_kit::App,
) {
    let line_height = state.read(cx).cursor_layout().unwrap().1;
    let cursor = state.read(cx).cursor();
    window.scroll(
        ("input", state.entity_id()),
        ScrollDelta::Pixels(point(px(0.), -line_height * 80.)),
        cx,
    );
    let visible = state.read(cx).visible_row_range().unwrap();
    assert!(visible.start > 20, "the first match must be offscreen");
    assert!(visible.contains(&90), "the later match must be visible");
    assert_eq!(
        state.read(cx).cursor(),
        cursor,
        "scroll must not move the caret"
    );
}

#[gpui_kit::test]
fn custom_search_fresh_query_replaces_viewport_match_and_undoes(cx: &mut TestAppContext) {
    let (handle, state, value) = custom_search_editor(cx);
    let start = value.find("Needle on row 90").unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        scroll_custom_search_to_later_match(window, &state, cx);
        state.update(cx, |state, cx| {
            state.set_search_query("needle", true, cx);
            assert!(state.search_session().is_active());
            assert!(!state.search_session().open);
            // Replace immediately, without navigation or another rendered frame.
            assert!(state.replace_current_search_match("found", window, cx));
        });
        let mut expected = value.clone();
        expected.replace_range(start..start + "Needle".len(), "found");
        assert_eq!(state.read(cx).value(), expected);
        window.render_frame(cx);
        assert!(window.try_find("search-panel").is_none());
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), value);
    })
    .unwrap();
}

#[gpui_kit::test]
fn custom_search_retained_query_resumes_navigation_after_manual_scroll(cx: &mut TestAppContext) {
    let (handle, state, value) = custom_search_editor(cx);
    let middle = value.find("Needle on row 90").unwrap();
    let last = value.find("needle on row 140").unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        state.update(cx, |state, cx| {
            state.set_search_query("needle", true, cx);
            assert_eq!(state.next_search_match(cx), Some(middle..middle + 6));
            assert_eq!(state.next_search_match(cx), Some(last..last + 6));
            assert_eq!(state.previous_search_match(cx), Some(middle..middle + 6));
            state.close_search(cx);
        });
        window.render_frame(cx);
        window.scroll(
            ("input", state.entity_id()),
            ScrollDelta::Pixels(point(px(0.), px(10000.))),
            cx,
        );
        assert_eq!(state.read(cx).scroll_offset().y, px(0.));
        state.update(cx, |state, cx| {
            state.set_search_query("needle", true, cx);
            assert_eq!(state.search_session().matcher.current(), Some(1));
            assert!(!state.search_session().open);
            assert!(state.replace_current_search_match("found", window, cx));
        });
        let mut expected = value.clone();
        expected.replace_range(middle..middle + 6, "found");
        assert_eq!(state.read(cx).value(), expected);
        window.render_frame(cx);
        assert!(window.try_find("search-panel").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn custom_search_case_change_reanchors_replacement_to_viewport(cx: &mut TestAppContext) {
    let (handle, state, value) = custom_search_editor(cx);
    let start = value.find("Needle on row 90").unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        state.update(cx, |state, cx| state.set_search_query("Needle", true, cx));
        scroll_custom_search_to_later_match(window, &state, cx);
        state.update(cx, |state, cx| {
            state.set_search_query("Needle", false, cx);
            assert_eq!(state.search_session().matcher.len(), 2);
            assert!(!state.search_session().open);
            assert!(state.replace_current_search_match("found", window, cx));
        });
        let mut expected = value.clone();
        expected.replace_range(start..start + "Needle".len(), "found");
        assert_eq!(state.read(cx).value(), expected);
        window.render_frame(cx);
        assert!(window.try_find("search-panel").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn block_indent_outdent_preserves_reversed_selection_and_redo(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "one\n  two");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-down", "ctrl-end"), cx);
        window.press(platform_shortcut("cmd-shift-up", "ctrl-shift-home"), cx);
        assert_eq!(state.read(cx).selected_range(), 0..9);
        assert_eq!(state.read(cx).cursor(), 0);
        window.press("secondary-]", cx);
        assert_eq!(state.read(cx).value(), "  one\n    two");
        assert_eq!(state.read(cx).selected_range(), 2..13);
        assert_eq!(state.read(cx).cursor(), 2);
        window.press("secondary-[", cx);
        assert_eq!(state.read(cx).value(), "one\n  two");
        assert_eq!(state.read(cx).selected_range(), 0..9);
        assert_eq!(state.read(cx).cursor(), 0);
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), "  one\n    two");
        assert_eq!(state.read(cx).cursor(), 2);
        window.press(redo_shortcut(), cx);
        assert_eq!(state.read(cx).value(), "one\n  two");
        assert_eq!(state.read(cx).selected_range(), 0..9);
        assert_eq!(state.read(cx).cursor(), 0);
        // Moving the head right proves history kept the selection direction.
        window.press("shift-right", cx);
        assert_eq!(state.read(cx).selected_range(), 1..9);
        assert_eq!(state.read(cx).cursor(), 1);
    })
    .unwrap();
}

#[gpui_kit::test]
fn block_indent_at_a_caret_changes_only_its_line(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "one\ntwo\nthree");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("right", cx);
        window.press("down", cx);
        assert_eq!(state.read(cx).cursor(), 5);
        window.press("secondary-]", cx);
        assert_eq!(state.read(cx).value(), "one\n  two\nthree");
        assert_eq!(state.read(cx).selected_range(), 7..7);
        window.press("secondary-[", cx);
        assert_eq!(state.read(cx).value(), "one\ntwo\nthree");
        assert_eq!(state.read(cx).selected_range(), 5..5);
        window.press("secondary-[", cx);
        assert_eq!(state.read(cx).value(), "one\ntwo\nthree");
        assert_eq!(state.read(cx).cursor(), 5);
    })
    .unwrap();
}

#[gpui_kit::test]
fn outdent_removes_a_partial_indent_or_a_tab(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "one\n two\n\tthree\n   four");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-down", "ctrl-end"), cx);
        window.press(platform_shortcut("cmd-shift-up", "ctrl-shift-home"), cx);
        window.press("secondary-[", cx);
        assert_eq!(state.read(cx).value(), "one\ntwo\nthree\n four");
        assert_eq!(state.read(cx).selected_range(), 0..19);
        window.press("right", cx);
        window.press("shift-tab", cx);
        assert_eq!(state.read(cx).value(), "one\ntwo\nthree\nfour");
        assert_eq!(state.read(cx).cursor(), 18);
    })
    .unwrap();
}

#[gpui_kit::test]
fn block_indent_skips_the_line_a_selection_ends_at_the_start_of(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "one\ntwo\nthree");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("shift-down", cx);
        window.press("shift-down", cx);
        assert_eq!(state.read(cx).selected_range(), 0..8);
        window.press("secondary-]", cx);
        assert_eq!(state.read(cx).value(), "  one\n  two\nthree");
        assert_eq!(state.read(cx).selected_range(), 2..12);
        window.press("secondary-[", cx);
        assert_eq!(state.read(cx).value(), "one\ntwo\nthree");
        assert_eq!(state.read(cx).selected_range(), 0..8);
    })
    .unwrap();
}

#[gpui_kit::test]
fn block_indent_leaves_the_empty_lines_of_a_selection_empty(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "one\n\ntwo\n\r\nthree");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-down", "ctrl-end"), cx);
        window.press(platform_shortcut("cmd-shift-up", "ctrl-shift-home"), cx);
        window.press("secondary-]", cx);
        assert_eq!(state.read(cx).value(), "  one\n\n  two\n\r\n  three");
        assert_eq!(state.read(cx).selected_range(), 2..22);
        window.press("secondary-[", cx);
        assert_eq!(state.read(cx).value(), "one\n\ntwo\n\r\nthree");
        // A caret on an empty line still indents it.
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("down", cx);
        window.press("secondary-]", cx);
        assert_eq!(state.read(cx).value(), "one\n  \ntwo\n\r\nthree");
    })
    .unwrap();
}

#[gpui_kit::test]
fn word_and_document_movement_select_and_replace_across_lines(cx: &mut TestAppContext) {
    let value = "alpha beta\ngamma delta";
    let (handle, state) = editor(cx, "plaintext", value);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press(platform_shortcut("alt-right", "ctrl-right"), cx);
        assert_eq!(state.read(cx).selected_range(), 5..5);
        window.press(platform_shortcut("alt-shift-right", "ctrl-shift-right"), cx);
        assert_eq!(state.read(cx).selected_range(), 5..10);
        window.press(platform_shortcut("alt-left", "ctrl-left"), cx);
        assert_eq!(state.read(cx).selected_range(), 6..6);
        window.press(platform_shortcut("alt-shift-left", "ctrl-shift-left"), cx);
        assert_eq!(state.read(cx).selected_range(), 0..6);
        assert_eq!(state.read(cx).cursor(), 0);
        window.press(platform_shortcut("cmd-down", "ctrl-end"), cx);
        assert_eq!(state.read(cx).selected_range(), value.len()..value.len());
        window.press(platform_shortcut("cmd-shift-up", "ctrl-shift-home"), cx);
        assert_eq!(state.read(cx).selected_range(), 0..value.len());
        assert_eq!(state.read(cx).cursor(), 0);
        window.press("left", cx);
        window.press(platform_shortcut("cmd-shift-down", "ctrl-shift-end"), cx);
        assert_eq!(state.read(cx).cursor(), value.len());
        assert_eq!(state.read(cx).selected_range(), 0..value.len());
        window.input("中🦀", cx);
        assert_eq!(state.read(cx).value(), "中🦀");
        // Native input dispatches one keystroke per character. Replacing the
        // selection with 中 is atomic; typing 🦀 starts a separate typing run.
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), "中");
        assert_eq!(state.read(cx).selected_range(), 3..3);
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), value);
        assert_eq!(state.read(cx).selected_range(), 0..value.len());
        assert_eq!(state.read(cx).cursor(), value.len());
    })
    .unwrap();
}

#[gpui_kit::test]
fn page_movement_preserves_column_and_clamps_at_document_edges(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "");
    let value = vec!["abcd"; 100].join("\n");
    cx.update_window(handle.into(), |_, window, cx| {
        state.update(cx, |state, cx| state.set_value(value.clone(), window, cx));
        window.render_frame(cx);
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("right", cx);
        window.press("right", cx);
        window.press("pagedown", cx);
        let next_page = state.read(cx).cursor();
        assert!(next_page > 7 && next_page < value.len() - 5);
        assert_eq!(next_page % 5, 2);
        assert!(state.read(cx).scroll_offset().y < px(0.));
        window.press("pageup", cx);
        assert_eq!(state.read(cx).selected_range(), 2..2);
        window.press("pageup", cx);
        assert_eq!(state.read(cx).cursor(), 2);
        window.press(platform_shortcut("cmd-down", "ctrl-end"), cx);
        window.press("left", cx);
        window.press("left", cx);
        window.press("pagedown", cx);
        assert_eq!(state.read(cx).cursor(), value.len() - 2);
        assert_eq!(state.read(cx).value(), value);
    })
    .unwrap();
}

#[gpui_kit::test]
fn gutter_fold_and_unfold_change_vertical_navigation_without_editing(cx: &mut TestAppContext) {
    let value = "start\ninside\nend\ntail";
    let (handle, state) = editor(cx, "plaintext", value);
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        // Supply a deterministic language-provider fixture; folding itself is
        // exercised through the production gutter's native mouse handler.
        state.update(cx, |state, cx| {
            state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 2)], cx);
        });
        window.render_frame(cx);
        window.click(("fold-icon", 0usize), cx);
        window.press("down", cx);
        assert_eq!(state.read(cx).cursor(), 13);
        assert_eq!(state.read(cx).value(), value);
        window.click(("fold-icon", 0usize), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("down", cx);
        assert_eq!(state.read(cx).cursor(), 6);
        window.input("!", cx);
        assert_eq!(state.read(cx).value(), "start\n!inside\nend\ntail");
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), value);
    })
    .unwrap();
}

/// Assert that the brackets at `offsets`, and nothing else, have an outline in half
/// the text color that leaves the middle free.
fn assert_outlined(state: &Entity<EditorState>, offsets: &[usize], window: &Window, cx: &App) {
    let color: Background = cx.theme().foreground.opacity(0.5).into();
    let mut painted = window.painted_quads();
    painted.retain(|quad| quad.background == color);
    let mut painted = painted
        .iter()
        .map(|quad| quad.bounds.intersect(&quad.content_mask.bounds))
        .map(|bounds| bounds.map(|value| px(value.0 / window.scale_factor())))
        .collect::<Vec<_>>();
    for &offset in offsets {
        let bracket = state.read(cx).range_to_bounds(&(offset..offset + 1));
        let bracket = bracket.unwrap();
        let parts = painted
            .extract_if(.., |part| bracket.dilate(px(0.5)).contains(&part.center()))
            .collect::<Vec<_>>();
        let outline = parts.iter().copied().reduce(|all, part| all.union(&part));
        let outline = outline.unwrap_or_else(|| panic!("no outline at {offset}"));
        let is_painted = |at| parts.iter().any(|part| part.contains(&at));
        assert!(!is_painted(bracket.center()), "filled at {offset}");
        let sides = outline.inset(px(0.5));
        for side in [
            sides.top_center(),
            sides.right_center(),
            sides.bottom_center(),
            sides.left_center(),
        ] {
            assert!(is_painted(side), "open at {offset}: {parts:?}");
        }
        // An outline is aligned to device pixels.
        for off in [
            outline.origin - bracket.origin,
            outline.bottom_right() - bracket.bottom_right(),
        ] {
            let is_near = off.x.abs() <= px(1.) && off.y.abs() <= px(1.);
            assert!(is_near, "{outline:?} is not around {bracket:?}");
        }
    }
    assert!(
        painted.is_empty(),
        "outlined besides {offsets:?}: {painted:?}"
    );
}

#[gpui_kit::test]
fn the_bracket_at_the_caret_and_its_partner_are_outlined(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "json", r#"{"a": {}, "b": [1]}"#);
    // The outlines, like a selection, show only in the active window.
    cx.update_window(handle.into(), |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
    })
    .unwrap();
    for (keys, brackets) in [
        (vec![platform_shortcut("cmd-up", "ctrl-home")], vec![0, 18]),
        (vec!["right"; 2], vec![]),
        (
            vec![platform_shortcut("cmd-down", "ctrl-end"), "left", "left"],
            vec![15, 17],
        ),
        (vec!["2"], vec![15, 18]),
    ] {
        cx.update_window(handle.into(), |_, window, cx| {
            for key in keys {
                window.press(key, cx);
            }
        })
        .unwrap();
        // The outlines wait until the caret rests.
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(50));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            assert_outlined(&state, &brackets, window, cx);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn line_commands_run_from_the_keyboard_at_every_cursor(cx: &mut TestAppContext) {
    use gpui_kit::{
        KeyBinding,
        component::input::{CopyLineDown, CopyLineUp, DeleteLine, MoveLineDown, MoveLineUp},
    };

    let (handle, state) = editor(cx, "plaintext", "a\nb\nc\nd");
    cx.update_window(handle.into(), |_, window, cx| {
        let context = Some("Input && mode == editor");
        cx.bind_keys([
            KeyBinding::new("alt-up", MoveLineUp, context),
            KeyBinding::new("alt-down", MoveLineDown, context),
            KeyBinding::new("f5", CopyLineUp, context),
            KeyBinding::new("f6", CopyLineDown, context),
            KeyBinding::new("f7", DeleteLine, context),
        ]);
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press(add_cursor_below(), cx);

        window.press("alt-down", cx);
        assert_eq!(state.read(cx).value(), "c\na\nb\nd");
        window.press("alt-up", cx);
        assert_eq!(state.read(cx).value(), "a\nb\nc\nd");
        window.press("f6", cx);
        assert_eq!(state.read(cx).value(), "a\na\nb\nb\nc\nd");
        // The carets are in the lower copies, and stay above the next ones.
        window.press("f5", cx);
        window.input("!", cx);
        assert_eq!(state.read(cx).value(), "a\n!a\na\nb\n!b\nb\nc\nd");
        window.press("f7", cx);
        assert_eq!(state.read(cx).value(), "a\na\nb\nb\nc\nd");
        window.input("?", cx);
        assert_eq!(state.read(cx).value(), "a\na?\nb\nb?\nc\nd");
    })
    .unwrap();
}

#[gpui_kit::test]
fn multicursor_copy_cut_paste_and_redo_restore_every_selection(cx: &mut TestAppContext) {
    let value = "ab\ncd\nef";
    let (handle, state) = editor(cx, "plaintext", value);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        // Add upwards so clipboard order cannot accidentally follow creation order.
        window.press(platform_shortcut("cmd-down", "ctrl-end"), cx);
        window.press("home", cx);
        window.press(add_cursor_above(), cx);
        window.press(add_cursor_above(), cx);
        window.press("shift-right", cx);
        window.press("secondary-c", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("a\nc\ne")
        );
        assert_eq!(state.read(cx).value(), value);
        window.press("secondary-x", cx);
        assert_eq!(state.read(cx).value(), "b\nd\nf");
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("a\nc\ne")
        );
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), value);
        window.press(redo_shortcut(), cx);
        assert_eq!(state.read(cx).value(), "b\nd\nf");
        window.press("secondary-v", cx);
        assert_eq!(state.read(cx).value(), value);
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), "b\nd\nf");
        window.press(redo_shortcut(), cx);
        assert_eq!(state.read(cx).value(), value);
        window.press("escape", cx);
        window.input("!", cx);
        assert_eq!(state.read(cx).value(), "ab\ncd\ne!f");
    })
    .unwrap();
}

#[gpui_kit::test]
fn multicursor_paste_broadcasts_when_clipboard_line_count_differs(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "ab\ncd\nef");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("right", cx);
        window.press(add_cursor_below(), cx);
        window.press(add_cursor_below(), cx);
        cx.write_to_clipboard(ClipboardItem::new_string("中\n🦀".into()));
        window.press("secondary-v", cx);
        assert_eq!(state.read(cx).value(), "a中\n🦀b\nc中\n🦀d\ne中\n🦀f");
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), "ab\ncd\nef");
        window.input("!", cx);
        assert_eq!(state.read(cx).value(), "a!b\nc!d\ne!f");
    })
    .unwrap();
}

#[gpui_kit::test]
fn readonly_editor_rejects_native_mutations_and_keeps_search_available(cx: &mut TestAppContext) {
    let value = "alpha\nbeta";
    let (handle, state) = editor_with_readonly(cx, "plaintext", value, true);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press("secondary-a", cx);
        cx.write_to_clipboard(ClipboardItem::new_string("replacement".into()));
        window.input("ignored", cx);
        assert_eq!(state.read(cx).value(), value);
        for key in [
            "backspace",
            "delete",
            "enter",
            "secondary-v",
            "secondary-x",
            "secondary-]",
            "secondary-[",
            "secondary-z",
            redo_shortcut(),
        ] {
            window.press(key, cx);
            assert_eq!(state.read(cx).value(), value, "readonly {key}");
            assert_eq!(
                state.read(cx).selected_range(),
                0..value.len(),
                "readonly {key}"
            );
        }
        window.press("left", cx);
        window.press("down", cx);
        assert_eq!(state.read(cx).cursor(), 6);
        window.press("secondary-f", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("replace-mode").is_none());
        window.input("beta", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(
            state
                .read(cx)
                .search_session()
                .matcher
                .matched_ranges()
                .as_ref(),
            &[6..10]
        );
        window.press(replace_shortcut(), cx);
        assert!(!state.read(cx).search_session().replace_mode);
        assert!(window.try_find("replace-all").is_none());
        window.press("escape", cx);
        assert_eq!(
            window.find(("input", state.entity_id())).focused(),
            Some(true)
        );
        assert_eq!(state.read(cx).value(), value);
    })
    .unwrap();
}

#[gpui_kit::test]
fn search_case_toggle_recomputes_matches_and_buttons_wrap(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "Cat cat CAT");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("secondary-f", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("cat", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(
            state
                .read(cx)
                .search_session()
                .matcher
                .matched_ranges()
                .as_ref(),
            &[0..3, 4..7, 8..11]
        );
        window.within("search-panel").click("prev", cx);
        assert_eq!(state.read(cx).search_session().matcher.current(), Some(2));
        window.within("search-panel").click("next", cx);
        assert_eq!(state.read(cx).search_session().matcher.current(), Some(0));
        window.within("search-panel").click("case-insensitive", cx);
        assert!(!state.read(cx).search_session().case_insensitive);
        assert_eq!(
            state
                .read(cx)
                .search_session()
                .matcher
                .matched_ranges()
                .as_ref(),
            &[4..7]
        );
        window.within("search-panel").click("next", cx);
        assert_eq!(state.read(cx).search_session().matcher.current(), Some(0));
        window.within("search-panel").click("case-insensitive", cx);
        assert!(state.read(cx).search_session().case_insensitive);
        assert_eq!(state.read(cx).search_session().matcher.len(), 3);
        assert_eq!(state.read(cx).value(), "Cat cat CAT");
    })
    .unwrap();
}

#[gpui_kit::test]
fn search_whole_word_filters_navigation_and_persists_across_query_edits(cx: &mut TestAppContext) {
    let value = "cat catalog cat cat_2 cat dog dogma dog";
    let (handle, state) = editor(cx, "plaintext", value);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("secondary-f", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("cat", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(
            state
                .read(cx)
                .search_session()
                .matcher
                .matched_ranges()
                .as_ref(),
            &[0..3, 4..7, 12..15, 16..19, 22..25]
        );
        window.within("search-panel").click("whole-word", cx);
        assert!(state.read(cx).search_session().is_whole_word());
        assert_eq!(
            state
                .read(cx)
                .search_session()
                .matcher
                .matched_ranges()
                .as_ref(),
            &[0..3, 12..15, 22..25]
        );
        assert_eq!(state.read(cx).search_session().matcher.label(), "1/3");
        window.within("search-panel").click("prev", cx);
        assert_eq!(state.read(cx).search_session().matcher.current(), Some(2));
        window.within("search-panel").click("next", cx);
        assert_eq!(state.read(cx).search_session().matcher.current(), Some(0));

        // A host's custom search UI keeps the option across query edits, just
        // like case sensitivity; the panel uses the same Base call path.
        state.update(cx, |state, cx| {
            let case_insensitive = state.search_session().case_insensitive;
            state.set_search_query("dog", case_insensitive, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert!(state.read(cx).search_session().is_whole_word());
        assert_eq!(state.read(cx).search_session().query, "dog");
        assert_eq!(
            state
                .read(cx)
                .search_session()
                .matcher
                .matched_ranges()
                .as_ref(),
            &[26..29, 36..39]
        );
        assert_eq!(state.read(cx).search_session().matcher.label(), "1/2");
        assert_eq!(state.read(cx).value(), value);
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn search_whole_word_replace_all_uses_only_filtered_matches(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "cat catalog cat cat_2 cat");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press(replace_shortcut(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("cat", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(state.read(cx).search_session().matcher.len(), 5);
        window.press("tab", cx);
        window.input("fox", cx);
        window.press("shift-tab", cx);
        window.within("search-panel").click("whole-word", cx);
        assert_eq!(
            state
                .read(cx)
                .search_session()
                .matcher
                .matched_ranges()
                .as_ref(),
            &[0..3, 12..15, 22..25]
        );
        window.within("search-panel").click("replace-all", cx);
        assert_eq!(state.read(cx).value(), "fox catalog fox cat_2 fox");
        assert!(state.read(cx).search_session().matcher.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn search_regex_key_keeps_the_field_focused_while_a_pattern_is_typed(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "a.b axb a.b");
    // The field is the bordered box around the toggle that leaves out the
    // buttons beside it.
    let field_is_invalid = |window: &mut Window, cx: &App| {
        let scale = window.scale_factor();
        let panel = window.within("search-panel");
        let toggle = panel.find("regex").bounds().scale(scale);
        let next = panel.find("next").bounds().scale(scale);
        window.painted_quads().iter().any(|quad| {
            quad.border_color == cx.theme().danger
                && quad.bounds.contains(&toggle.origin)
                && !quad.bounds.contains(&next.origin)
        })
    };
    let says = |window: &Window, status: &str| {
        texts(window)
            .iter()
            .any(|text| text.path().contains(&"search-panel".into()) && text.text() == status)
    };
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("secondary-f", cx);
    })
    .unwrap();
    // What is typed, the counter it leaves, and whether it is a pattern.
    for (typed, status, invalid) in [
        ("a.b", "1/2", false),
        ("[", "Invalid", true),
        ("[z]", "0/0", false),
        ("a.b", "1/3", false),
    ] {
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.press("secondary-a", cx);
            window.input(typed, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(state.read(cx).search_session().query, typed);
            assert!(says(window, status), "{typed}");
            assert_eq!(field_is_invalid(window, cx), invalid, "{typed}");
            if !state.read(cx).search_session().is_regex() {
                window.press(platform_shortcut("cmd-alt-r", "alt-r"), cx);
                assert!(state.read(cx).search_session().is_regex());
            }
        })
        .unwrap();
    }
    cx.update_window(handle.into(), |_, window, cx| {
        window.within("search-panel").click("next", cx);
        assert_eq!(state.read(cx).search_session().matcher.current(), Some(1));

        // The button changes the same option, and follows the application.
        window.within("search-panel").click("regex", cx);
        for regex in [false, true] {
            state.update(cx, |state, cx| {
                assert!(!state.search_session().is_regex());
                state.set_search_regex(regex, cx);
            });
            window.render_frame(cx);
            let button = window.within("search-panel").find("regex");
            assert_eq!(button.checked(), Some(regex));
        }
        assert_eq!(state.read(cx).value(), "a.b axb a.b");
    })
    .unwrap();
}

#[gpui_kit::test]
fn search_regex_panel_keeps_a_pattern_of_several_lines(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "foo foobar foobar");
    let pattern = "(?x)foo # comment\nbar";
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        state.update(cx, |state, cx| {
            state.set_search_regex(true, cx);
            state.set_search_query(pattern, true, cx);
            state.next_search_match(cx);
        });
        window.press(replace_shortcut(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(state.read(cx).search_session().query, pattern);
        window.press("tab", cx);
        window.input("-", cx);
        window.within("search-panel").click("replace-one", cx);
        assert_eq!(state.read(cx).value(), "foo foobar -");

        // Without its line break, the comment would hide what is not valid.
        state.update(cx, |state, cx| {
            state.set_search_query("(?x)foo # comment\n[", true, cx);
        });
        window.render_frame(cx);
        assert!(state.read(cx).search_session().matcher.is_invalid());
        for button in ["prev", "next", "replace-one", "replace-all"] {
            let button = window.within("search-panel").find(button);
            assert_eq!(button.disabled(), Some(true));
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn search_in_selection_limits_the_panel_until_it_is_turned_off(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "foo\nfoo foobar\nfoo\nfoo");
    let matches = |cx: &App| {
        let matcher = &state.read(cx).search_session().matcher;
        matcher.matched_ranges().as_ref().clone()
    };
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("secondary-f", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("foo", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // Nothing is selected, so there is nothing to search in.
        let toggle = window.within("search-panel").find("in-selection");
        assert_eq!(toggle.disabled(), Some(true));
        assert_eq!(toggle.checked(), Some(false));
        assert_eq!(matches(cx).len(), 5);

        state.update(cx, |state, cx| state.set_selected_range(4..18, cx));
        window.render_frame(cx);
        let toggle = window.within("search-panel").find("in-selection");
        assert_ne!(toggle.disabled(), Some(true));
        window.within("search-panel").click("in-selection", cx);
        assert_eq!(state.read(cx).search_session().range(), Some(4..18));
        assert_eq!(matches(cx), [4..7, 8..11, 15..18]);

        // It keeps to that text when the selection moves away.
        state.update(cx, |state, cx| state.set_selected_range(0..0, cx));
        window.render_frame(cx);
        let toggle = window.within("search-panel").find("in-selection");
        assert_eq!(toggle.checked(), Some(true));
        assert_ne!(toggle.disabled(), Some(true));
        window.within("search-panel").click("prev", cx);
        assert_eq!(state.read(cx).search_session().matcher.label(), "3/3");
        window.within("search-panel").click("next", cx);
        assert_eq!(state.read(cx).search_session().matcher.label(), "1/3");

        window.within("search-panel").click("whole-word", cx);
        assert_eq!(matches(cx), [4..7, 15..18]);
        window.within("search-panel").click("whole-word", cx);

        window.within("search-panel").click("in-selection", cx);
        assert_eq!(state.read(cx).search_session().range(), None);
        assert_eq!(matches(cx).len(), 5);
        window.render_frame(cx);
        let toggle = window.within("search-panel").find("in-selection");
        assert_eq!(toggle.checked(), Some(false));
        assert_eq!(toggle.disabled(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn search_in_selection_starts_off_in_a_reopened_panel(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "foo foo foo");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        state.update(cx, |state, cx| state.set_selected_range(4..7, cx));
        window.press("secondary-f", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.within("search-panel").click("in-selection", cx);
        assert_eq!(state.read(cx).search_session().matcher.label(), "1/1");
        window.within("search-panel").click("close", cx);
        window.press("secondary-f", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let toggle = window.within("search-panel").find("in-selection");
        assert_eq!(toggle.checked(), Some(false));
        assert_eq!(state.read(cx).search_session().range(), None);
        assert_eq!(state.read(cx).search_session().matcher.len(), 3);
    })
    .unwrap();
}

#[gpui_kit::test]
fn search_panel_finds_a_selection_of_several_lines_until_its_field_is_edited(
    cx: &mut TestAppContext,
) {
    let (handle, state) = editor(cx, "plaintext", "a\n\tb ab");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        state.update(cx, |state, cx| state.set_selected_range(0..4, cx));
        window.press("secondary-f", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let matcher = &state.read(cx).search_session().matcher;
        assert_eq!(matcher.matched_ranges().as_ref(), &[0..4]);
        // The one-line field already shows this text.
        window.input("ab", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, _, cx| {
        let matcher = &state.read(cx).search_session().matcher;
        assert_eq!(matcher.matched_ranges().as_ref(), &[5..7]);
    })
    .unwrap();

    // The field would look empty with a line break and a tab alone.
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("escape", cx);
        state.update(cx, |state, cx| state.set_selected_range(1..3, cx));
        window.press("secondary-f", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let session = state.read(cx).search_session();
        assert!(session.open);
        assert_eq!(session.query, "");
        assert!(session.matcher.matched_ranges().is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn search_treats_regex_metacharacters_literally_and_handles_no_matches(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "a.b axb a.b");
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("secondary-f", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("a.b", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(
            state
                .read(cx)
                .search_session()
                .matcher
                .matched_ranges()
                .as_ref(),
            &[0..3, 8..11]
        );
        window.press("secondary-a", cx);
        window.input("[", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert!(state.read(cx).search_session().matcher.is_empty());
        window.within("search-panel").click("next", cx);
        window.within("search-panel").click("prev", cx);
        assert_eq!(state.read(cx).search_session().query, "[");
        assert_eq!(state.read(cx).value(), "a.b axb a.b");
        // Scoped dispatch verifies an observed input retains focus, without
        // assuming the panel or buttons expose focus/disabled snapshots.
        window.within("search-panel").press("enter", cx);
        window.within("search-panel").press("shift-enter", cx);
        assert_eq!(state.read(cx).search_session().matcher.current(), None);
        window.within("search-panel").press("secondary-a", cx);
        window.within("search-panel").press("backspace", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(state.read(cx).search_session().query, "");
        assert!(state.read(cx).search_session().matcher.is_empty());
        window.press("escape", cx);
        assert_eq!(state.read(cx).value(), "a.b axb a.b");
    })
    .unwrap();
}

#[gpui_kit::test]
fn replace_one_updates_unicode_match_offsets_and_undoes_atomically(cx: &mut TestAppContext) {
    let value = "🦀 cat cat 中";
    let (handle, state) = editor(cx, "plaintext", value);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press(replace_shortcut(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("cat", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(
            state
                .read(cx)
                .search_session()
                .matcher
                .matched_ranges()
                .as_ref(),
            &[5..8, 9..12]
        );
        window.press("tab", cx);
        window.input("猫", cx);
        window.within("search-panel").click("replace-one", cx);
        assert_eq!(state.read(cx).value(), "🦀 猫 cat 中");
        assert_eq!(
            state
                .read(cx)
                .search_session()
                .matcher
                .matched_ranges()
                .as_ref(),
            &[9..12]
        );
        window.within("search-panel").click("replace-one", cx);
        assert_eq!(state.read(cx).value(), "🦀 猫 猫 中");
        assert!(state.read(cx).search_session().matcher.is_empty());
        window.within("search-panel").click("replace-one", cx);
        assert_eq!(state.read(cx).value(), "🦀 猫 猫 中");
        assert!(state.read(cx).search_session().matcher.is_empty());
        window.within("search-panel").press("tab", cx);
        window.within("search-panel").click("close", cx);
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), "🦀 猫 cat 中");
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), value);
        window.press(redo_shortcut(), cx);
        assert_eq!(state.read(cx).value(), "🦀 猫 cat 中");
    })
    .unwrap();
}

#[gpui_kit::test]
fn replace_all_with_empty_replacement_preserves_unicode_suffix(cx: &mut TestAppContext) {
    let value = "🦀 cat cat 中";
    let (handle, state) = editor(cx, "plaintext", value);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press(replace_shortcut(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("cat", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(state.read(cx).search_session().matcher.len(), 2);
        window.within("search-panel").click("replace-all", cx);
        assert_eq!(state.read(cx).value(), "🦀   中");
        assert!(state.read(cx).search_session().matcher.is_empty());
        window.within("search-panel").click("close", cx);
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), value);
        window.press(redo_shortcut(), cx);
        assert_eq!(state.read(cx).value(), "🦀   中");
    })
    .unwrap();
}

#[gpui_kit::test]
fn multicursor_block_indent_outdent_is_one_history_entry(cx: &mut TestAppContext) {
    let value = "ab\ncd\nef";
    let (handle, state) = editor(cx, "plaintext", value);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("right", cx);
        window.press(add_cursor_below(), cx);
        window.press(add_cursor_below(), cx);
        window.press("secondary-]", cx);
        assert_eq!(state.read(cx).value(), "  ab\n  cd\n  ef");
        assert_eq!(state.read(cx).cursor(), 3);
        window.press("secondary-[", cx);
        assert_eq!(state.read(cx).value(), value);
        assert_eq!(state.read(cx).cursor(), 1);
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), "  ab\n  cd\n  ef");
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), value);
        window.press(redo_shortcut(), cx);
        assert_eq!(state.read(cx).value(), "  ab\n  cd\n  ef");
        window.input("!", cx);
        assert_eq!(state.read(cx).value(), "  a!b\n  c!d\n  e!f");
    })
    .unwrap();
}

#[gpui_kit::test]
fn word_deletion_at_multiple_cursors_restores_ranges_on_undo(cx: &mut TestAppContext) {
    let value = "one two\nred fox";
    let (handle, state) = editor(cx, "plaintext", value);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press(add_cursor_below(), cx);
        window.press(platform_shortcut("alt-delete", "ctrl-delete"), cx);
        assert_eq!(state.read(cx).value(), " two\n fox");
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), value);
        window.press("end", cx);
        window.press(platform_shortcut("alt-backspace", "ctrl-backspace"), cx);
        assert_eq!(state.read(cx).value(), "one \nred ");
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), value);
        window.input("!", cx);
        assert_eq!(state.read(cx).value(), "one two!\nred fox!");
    })
    .unwrap();
}

#[gpui_kit::test]
fn unwrapped_editor_scrolls_horizontally_and_navigates_logical_lines(cx: &mut TestAppContext) {
    let (handle, state) = editor(cx, "plaintext", "");
    let first_line = "abcdefghij".repeat(80);
    let value = format!("{first_line}\nlast");
    cx.update_window(handle.into(), |_, window, cx| {
        state.update(cx, |state, cx| {
            state.set_soft_wrap(false, window, cx);
            state.set_value(value.clone(), window, cx);
        });
        window.render_frame(cx);
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("end", cx);
        assert_eq!(state.read(cx).cursor(), first_line.len());
        assert!(state.read(cx).scroll_offset().x < px(0.));
        assert_eq!(state.read(cx).scroll_offset().y, px(0.));
        window.press("down", cx);
        assert_eq!(state.read(cx).cursor(), value.len());
        window.press("up", cx);
        assert_eq!(state.read(cx).cursor(), first_line.len());
        window.press("shift-home", cx);
        assert_eq!(state.read(cx).selected_range(), 0..first_line.len());
        window.press("secondary-c", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(first_line.as_str())
        );
        window.input("X", cx);
        assert_eq!(state.read(cx).value(), "X\nlast");
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), value);
        assert_eq!(state.read(cx).selected_range(), 0..first_line.len());
    })
    .unwrap();
}

#[gpui_kit::test]
fn open_replace_panel_tracks_live_readonly_changes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, view) = common::open_window(cx, Some(size(px(800.), px(480.))), |window, cx| {
        cx.new(|cx| EditorFixture {
            readonly: false,
            state: cx.new(|cx| {
                EditorState::new(window, cx)
                    .language("plaintext")
                    .default_value("cat cat")
            }),
        })
    });
    let state = cx.update(|cx| view.read(cx).state.clone());
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press(replace_shortcut(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("cat", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(state.read(cx).search_session().matcher.len(), 2);
        window.press("tab", cx);
        window.input("dog", cx);
        assert!(window.within("search-panel").find("replace-all").visible());
        // An application may revoke edit permission while replacement has focus.
        view.update(cx, |view, cx| {
            view.readonly = true;
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(state.read(cx).search_session().open);
        assert!(!state.read(cx).search_session().replace_mode);
        assert!(window.try_find("replace-mode").is_none());
        assert!(window.try_find("replace-one").is_none());
        assert!(window.try_find("replace-all").is_none());
        assert_eq!(state.read(cx).value(), "cat cat");
        window.within("search-panel").click("next", cx);
        assert_eq!(state.read(cx).search_session().matcher.current(), Some(1));
        view.update(cx, |view, cx| {
            view.readonly = false;
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.within("search-panel").click("replace-mode", cx);
        assert!(state.read(cx).search_session().replace_mode);
        window.within("search-panel").press("secondary-a", cx);
        window.within("search-panel").input("fox", cx);
        window.within("search-panel").click("replace-all", cx);
        assert_eq!(state.read(cx).value(), "fox fox");
        window.within("search-panel").click("close", cx);
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), "cat cat");
    })
    .unwrap();
}

#[gpui_kit::test]
fn shift_end_then_down_preserves_editor_visual_row_end_affinity(cx: &mut TestAppContext) {
    let value = "x".repeat(600);
    let (handle, state) = editor(cx, "plaintext", "");
    cx.update_window(handle.into(), |_, window, cx| {
        state.update(cx, |state, cx| {
            state.set_soft_wrap(true, window, cx);
            state.set_value(value.clone(), window, cx);
        });
        window.render_frame(cx);
        window.click(("input", state.entity_id()), cx);
        let start = platform_shortcut("cmd-up", "ctrl-home");
        let end = platform_shortcut("cmd-right", "end");
        let select_end = platform_shortcut("cmd-shift-right", "shift-end");
        window.press(start, cx);
        let first_row_top = state.read(cx).cursor_layout().unwrap().0.top();
        window.press(end, cx);
        let first_end = state.read(cx).cursor();
        let first_caret = state.read(cx).cursor_layout().unwrap().0;
        assert!(first_end > 3 && first_end < value.len());
        assert_eq!(first_caret.top(), first_row_top);

        // Measure the next visual row independently, starting at its left edge.
        // No font width or wrap-column constant is part of the contract.
        window.press(start, cx);
        window.press("down", cx);
        window.press(end, cx);
        let second_end = state.read(cx).cursor();
        let second_caret = state.read(cx).cursor_layout().unwrap().0;
        assert!(second_end > first_end && second_end < value.len());
        assert!(second_caret.top() > first_caret.top());

        for down in ["shift-down", "down"] {
            window.press(start, cx);
            for _ in 0..3 {
                window.press("right", cx);
            }
            window.press(select_end, cx);
            assert_eq!(state.read(cx).selected_range(), 3..first_end);
            assert_eq!(state.read(cx).cursor(), first_end);
            assert_eq!(state.read(cx).cursor_layout().unwrap().0, first_caret);
            window.press(down, cx);
            assert_eq!(state.read(cx).cursor(), second_end, "{down}");
            assert_eq!(
                state.read(cx).cursor_layout().unwrap().0,
                second_caret,
                "{down}"
            );
            let expected = if down == "shift-down" {
                3..second_end
            } else {
                second_end..second_end
            };
            assert_eq!(state.read(cx).selected_range(), expected, "{down}");
        }
        assert_eq!(state.read(cx).value(), value);
    })
    .unwrap();
}

#[gpui_kit::test]
fn visual_end_does_not_scroll_a_fully_visible_wrapped_editor_row(cx: &mut TestAppContext) {
    let value = "x".repeat(600);
    let (handle, state) = editor(cx, "plaintext", "");
    let height = cx
        .update_window(handle.into(), |_, window, cx| {
            state.update(cx, |state, cx| {
                state.set_soft_wrap(true, window, cx);
                state.set_cursor_surrounding_lines(Some(0), window, cx);
                state.set_value(value.clone(), window, cx);
            });
            window.render_frame(cx);
            let (_, line_height) = state.read(cx).cursor_layout().unwrap();
            px(480.) - state.read(cx).input_bounds().size.height + line_height * 2.
        })
        .unwrap();
    cx.simulate_window_resize(handle.into(), size(px(800.), height));
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("down", cx);
        let before = state.read(cx).scroll_offset();
        let row_start = state.read(cx).cursor();
        let top = state.read(cx).cursor_layout().unwrap().0.top();
        window.press(platform_shortcut("cmd-right", "end"), cx);
        assert!(state.read(cx).cursor() > row_start && state.read(cx).cursor() < value.len());
        assert_eq!(state.read(cx).scroll_offset(), before);
        let caret = state.read(cx).cursor_layout().unwrap().0;
        let viewport = state.read(cx).input_bounds();
        assert_eq!(caret.top(), top);
        assert!(caret.top() + before.y >= viewport.top());
        assert!(caret.bottom() + before.y <= viewport.bottom());
        assert_eq!(state.read(cx).value(), value);
    })
    .unwrap();
}

#[gpui_kit::test]
fn typing_replaces_the_selected_occurrences(cx: &mut TestAppContext) {
    use gpui_kit::{
        KeyBinding,
        component::input::{SelectAllOccurrences, SelectNextOccurrence},
    };

    let value = "id ids\nid id";
    let (handle, state) = editor(cx, "plaintext", value);
    cx.update_window(handle.into(), |_, window, cx| {
        let context = Some("Input && mode == editor");
        cx.bind_keys([
            KeyBinding::new("f5", SelectNextOccurrence, context),
            KeyBinding::new("f6", SelectAllOccurrences, context),
        ]);
        window.click(("input", state.entity_id()), cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);

        window.press("f5", cx);
        window.press("f5", cx);
        window.input("x", cx);
        assert_eq!(state.read(cx).value(), "x ids\nx id");
        window.press("secondary-z", cx);
        assert_eq!(state.read(cx).value(), value);

        // The selections are the two again, and the next one follows them.
        window.press("f5", cx);
        window.input("x", cx);
        assert_eq!(state.read(cx).value(), "x ids\nx x");
        window.press("secondary-z", cx);
        window.press("escape", cx);
        window.press(platform_shortcut("cmd-up", "ctrl-home"), cx);
        window.press("f6", cx);
        window.input("a", cx);
        assert_eq!(state.read(cx).value(), "a ids\na a");
    })
    .unwrap();
}
