#![cfg(feature = "components")]
#[cfg(feature = "gpui-fast")]
extern crate gpui_fast as gpui;

use std::{cell::RefCell, fs, ops::Deref as _, path::PathBuf, rc::Rc};

use gpui::{Modifiers, TestAppContext, VisualTestContext, point, px};

struct TempApp(PathBuf);

impl TempApp {
    fn new(source: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("gpui-shell-input-host-{}", std::process::id()));
        fs::create_dir(&path).expect("create temporary application directory");
        fs::write(path.join("main.js"), source).expect("write temporary application entry");
        Self(path)
    }
}

impl Drop for TempApp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("remove temporary application directory");
    }
}

fn draw(context: &mut VisualTestContext) {
    context.run_until_parked();
    context.update(|window, cx| window.draw(cx).clear(cx));
}

/// `focus()` puts the caret in the field, so typing lands there.
///
/// Both modules' states are covered. The first field takes the keyboard from
/// `init`, before it has ever been drawn; the others take it from a click on a
/// plain element that is not focusable itself. The base textarea's `focus` is
/// the handler, so the arguments a handler gets must not matter to it.
#[gpui::test]
fn a_script_moves_the_keyboard_between_text_fields(cx: &mut TestAppContext) {
    let source = r#"
import { View, div } from "gpui-kit";
import { Input as BaseInput, InputState as BaseInputState, Textarea as BaseTextarea, TextareaState as BaseTextareaState } from "gpui-base";
import { Input, InputState, Textarea, TextareaState } from "gpui-component";
export default class App extends View {
  init() {
    this.fields = [BaseInputState.new(), BaseTextareaState.new(), InputState(), TextareaState()];
    this.next = 1;
    this.refused = 0;
    this.fields[0].focus();
  }
  render() {
    for (const field of this.fields) {
      try { field.focus(); } catch (error) { this.refused += error instanceof TypeError ? 1 : 0; }
    }
    const [input, area, styled, styled_area] = this.fields;
    return div().w(300).h(400)
      .child(div().id("next").w(300).h(40)
        .on_click((_event, cx) => { this.fields[++this.next].focus(); cx.notify(); })
        .child(`typed ${this.fields.map(field => field.value()).join("|")} refused ${this.refused > 0 && this.refused % 4 === 0}`))
      .child(div().id("area").w(300).h(40).on_click(area.focus).child("area"))
      .child(BaseInput.new(input).h(40))
      .child(BaseTextarea.new(area).h(80))
      .child(new Input(styled))
      .child(new Textarea(styled_area).h(80));
  }
}
"#;
    cx.update(gpui_shell::components::init);
    let app = TempApp::new(source);
    let runtime = gpui_shell::components::new_isolated_runtime().expect("runtime");
    let loaded = runtime
        .load_application(&app.0, "main.js")
        .expect("load application");
    let mounted = Rc::new(RefCell::new(None));
    let window = cx.add_window({
        let mounted = mounted.clone();
        move |window, cx| {
            let view = runtime
                .mount_application(&loaded, window, cx)
                .expect("mount application");
            *mounted.borrow_mut() = Some(view.clone());
            gpui_component::Root::new(view, window, cx)
        }
    });
    let view = mounted.borrow().clone().expect("mounted view");
    let mut context = VisualTestContext::from_window(*window.deref(), cx);
    draw(&mut context);

    context.simulate_input("a");
    for (row, text) in [(60., "b"), (20., "c"), (20., "d")] {
        context.simulate_click(point(px(10.), px(row)), Modifiers::default());
        draw(&mut context);
        context.simulate_input(text);
    }
    context.update(|_, cx| view.update(cx, |view, cx| view.refresh(cx)));
    draw(&mut context);
    let tree = context.update(|_, cx| {
        assert_eq!(view.read(cx).build_error(), None);
        view.read(cx).snapshot().expect("snapshot").debug_tree()
    });
    assert!(tree.contains("typed a|b|c|d"), "{tree}");
    assert!(
        tree.contains("refused true"),
        "focus() must throw during render: {tree}"
    );
}
