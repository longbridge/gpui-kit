use crate::common;
#[path = "input/completions.rs"]
mod completions;
#[path = "input/composition.rs"]
mod composition;
#[path = "input/constraints.rs"]
mod constraints;
#[path = "input/editing.rs"]
mod editing;
#[path = "input/editor.rs"]
mod editor;
#[path = "input/history.rs"]
mod history;
#[path = "input/hover.rs"]
mod hover;
#[path = "input/inlay_hints.rs"]
mod inlay_hints;
#[path = "input/lifecycle.rs"]
mod lifecycle;
#[path = "input/rename.rs"]
mod rename;
#[path = "input/signature_help.rs"]
mod signature_help;
#[path = "input/textarea.rs"]
mod textarea;
use gpui_component::input::{Input, InputState};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext, Context, Entity, TestAppContext, Window, WindowHandle, div, prelude::*, px,
};

struct Inputs {
    first: Entity<InputState>,
    second: Entity<InputState>,
    guarded: Entity<InputState>,
    secret: Entity<InputState>,
    disabled: bool,
    readonly: bool,
}
impl Render for Inputs {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(Input::new(&self.first).id("first").w(px(240.)))
            .child(Input::new(&self.second).id("second").w(px(240.)))
            .child(
                Input::new(&self.guarded)
                    .id("guarded")
                    .w(px(240.))
                    .disabled(self.disabled)
                    .readonly(self.readonly),
            )
            .child(
                Input::new(&self.secret)
                    .id("secret")
                    .mask_toggle()
                    .w(px(240.)),
            )
    }
}
fn inputs(cx: &mut TestAppContext) -> (WindowHandle<gpui_kit::base::Root>, Entity<Inputs>) {
    cx.update(gpui_component::init);
    common::open_window(cx, None, |window, cx| {
        cx.new(|cx| Inputs {
            first: cx.new(|cx| InputState::new(window, cx)),
            second: cx.new(|cx| InputState::new(window, cx)),
            guarded: cx.new(|cx| InputState::new(window, cx).default_value("fixed")),
            secret: cx.new(|cx| InputState::new(window, cx).masked(true)),
            disabled: false,
            readonly: false,
        })
    })
}

#[gpui_kit::test]
fn text_goes_only_to_the_focused_input(cx: &mut TestAppContext) {
    let (handle, handle_content) = inputs(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("first", cx);
        window.input("A🦀", cx);
        let previous = window.find("first");
        window.click("second", cx);
        window.input("中文", cx);
        assert_eq!(window.find("first").focused(), Some(false));
        assert_eq!(window.find("second").focused(), Some(true));
        assert_eq!(window.find("first").value(), Some("A🦀"));
        assert_eq!(window.find("second").value(), Some("中文"));
        assert_eq!(previous.focused(), Some(true));
    })
    .unwrap();
    common::update_content(handle, &handle_content, cx, |view, _, cx| {
        assert_eq!(view.first.read(cx).value(), "A🦀");
        assert_eq!(view.second.read(cx).value(), "中文");
    })
    .unwrap();
}

#[gpui_kit::test]
fn readonly_and_disabled_inputs_reject_native_typing(cx: &mut TestAppContext) {
    let (handle, handle_content) = inputs(cx);
    for disabled in [false, true] {
        common::update_content(handle, &handle_content, cx, |view, _, cx| {
            view.disabled = disabled;
            view.readonly = !disabled;
            cx.notify();
        })
        .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("guarded", cx);
            window.input("ignored", cx);
            let input = window.find("guarded");
            assert_eq!(input.disabled(), None);
            assert_eq!(input.value(), Some("fixed"));
        })
        .unwrap();
        common::update_content(handle, &handle_content, cx, |view, _, cx| {
            assert_eq!(view.guarded.read(cx).value(), "fixed")
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn masked_input_handles_typing_without_reporting_secret_value(cx: &mut TestAppContext) {
    let (handle, handle_content) = inputs(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("secret", cx);
        window.input("secret", cx);
        let secret = window.find("secret");
        assert_eq!(secret.focused(), Some(true));
        assert_eq!(secret.value(), None);
    })
    .unwrap();
    common::update_content(handle, &handle_content, cx, |view, _, cx| {
        assert_eq!(view.secret.read(cx).value(), "secret")
    })
    .unwrap();
}

struct Cleanable {
    query: Entity<InputState>,
}
impl Render for Cleanable {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            Input::new(&self.query)
                .id("query")
                .cleanable(true)
                .w(px(240.)),
        )
    }
}

#[gpui_kit::test]
fn clear_button_is_named(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let (handle, _) = common::open_window(cx, None, |window, cx| {
        cx.new(|cx| Cleanable {
            query: cx.new(|cx| InputState::new(window, cx).default_value("query")),
        })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(window.within("query").find("clean").label(), Some("Clear"));
    })
    .unwrap();
}

struct Prompted {
    name: Entity<InputState>,
}
impl Render for Prompted {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            Input::new(&self.name)
                .id("name")
                .aria_label("Project name")
                .w(px(240.)),
        )
    }
}

#[gpui_kit::test]
fn placeholder_is_read_from_the_editor_and_is_not_a_value(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let (handle, _) = common::open_window(cx, None, |window, cx| {
        cx.new(|cx| Prompted {
            name: cx.new(|cx| InputState::new(window, cx).placeholder("Untitled")),
        })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        let name = window.find("name");
        assert_eq!(name.label(), Some("Project name"));
        assert_eq!(name.placeholder(), Some("Untitled"));
        assert_eq!(name.value(), Some(""));
    })
    .unwrap();
}

#[gpui_kit::test]
fn masked_input_is_a_password_field(cx: &mut TestAppContext) {
    let (handle, _) = inputs(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            window.find("secret").role(),
            Some(gpui_kit::Role::PasswordInput)
        );
        assert_eq!(window.find("first").role(), Some(gpui_kit::Role::TextInput));
    })
    .unwrap();
}

#[gpui_kit::test]
fn mask_toggle_is_named_for_the_action_it_takes(cx: &mut TestAppContext) {
    let (handle, _) = inputs(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            window.within("secret").find("toggle-mask").label(),
            Some("Show password")
        );
        window.within("secret").click("toggle-mask", cx);
        assert_eq!(
            window.within("secret").find("toggle-mask").label(),
            Some("Hide password")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn existing_gpui_keyboard_editing_updates_observed_value(cx: &mut TestAppContext) {
    let (handle, handle_content) = inputs(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("first", cx);
        window.input("ab", cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle.into(), "backspace");
    cx.update_window(handle.into(), |_, window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        assert_eq!(window.find("first").value(), Some("a"));
    })
    .unwrap();
    common::update_content(handle, &handle_content, cx, |view, _, cx| {
        assert_eq!(view.first.read(cx).value(), "a")
    })
    .unwrap();
}

struct ScopedInputs {
    left: Entity<InputState>,
    right: Entity<InputState>,
}
impl Render for ScopedInputs {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div().id("left").child(
                    Input::new(&self.left)
                        .id("name")
                        .aria_label("Contact name")
                        .w(px(240.)),
                ),
            )
            .child(
                div().id("right").child(
                    Input::new(&self.right)
                        .id("name")
                        .aria_label("Contact name")
                        .w(px(240.)),
                ),
            )
    }
}
fn scoped_inputs(
    cx: &mut TestAppContext,
) -> (WindowHandle<gpui_kit::base::Root>, Entity<ScopedInputs>) {
    cx.update(gpui_component::init);
    common::open_window(cx, None, |window, cx| {
        cx.new(|cx| ScopedInputs {
            left: cx.new(|cx| InputState::new(window, cx)),
            right: cx.new(|cx| InputState::new(window, cx)),
        })
    })
}

#[gpui_kit::test]
fn scoped_keyboard_uses_the_focused_input_in_the_selected_scope(cx: &mut TestAppContext) {
    let (handle, _) = scoped_inputs(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        for scope in ["left", "right"] {
            let name = window.within(scope).find("name");
            assert_eq!(name.role(), Some(gpui_kit::Role::TextInput));
            assert_eq!(name.label(), Some("Contact name"));
            assert_eq!(name.value(), Some(""));
            assert_eq!(name.bounds().size.width, px(240.));
        }
        let mut dialog = window.within("right");
        dialog.click("name", cx);
        dialog.input("Ada中", cx);
        dialog.press("backspace", cx);
        assert_eq!(dialog.find("name").value(), Some("Ada"));
        // Printable keys retain GPUI's text fallback, while named control
        // keys use the same scoped command routing without synthetic text.
        dialog.press("shift-a", cx);
        assert_eq!(dialog.find("name").value(), Some("AdaA"));
        window.press("space", cx);
        assert_eq!(window.within("right").find("name").value(), Some("AdaA "));
        assert_eq!(window.within("left").find("name").value(), Some(""));
    })
    .unwrap();
}

#[gpui_kit::test]
fn scoped_keyboard_rejects_focus_outside_the_selected_scope(cx: &mut TestAppContext) {
    let (handle, _) = scoped_inputs(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.within("left").click("name", cx);
        for typing in [false, true] {
            let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut dialog = window.within("right");
                if typing {
                    dialog.input("wrong", cx);
                } else {
                    dialog.press("a", cx);
                }
            }))
            .expect_err("scoped keyboard must reject focus in another scope");
            let message = error.downcast_ref::<String>().unwrap();
            assert!(message.contains("no observed keyboard focus inside scope"));
        }
        assert_eq!(window.within("left").find("name").value(), Some(""));
        assert_eq!(window.within("right").find("name").value(), Some(""));
    })
    .unwrap();
}
