//! `.disabled(true)` on the components whose native control reads it from
//! something other than an element of its own: a form control, a picker, or
//! the data of a menu or a questionnaire.

#![cfg(feature = "components")]
#[cfg(feature = "gpui-fast")]
extern crate gpui_fast as gpui;

use std::{
    cell::RefCell,
    fs,
    ops::Deref as _,
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use gpui::{Entity, Modifiers, OwnedMenuItem, TestAppContext, VisualTestContext, point, px};

static NEXT_APP: AtomicU64 = AtomicU64::new(0);

struct TempApp(PathBuf);

impl TempApp {
    fn new(source: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "gpui-shell-disabled-host-{}-{}",
            std::process::id(),
            NEXT_APP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).expect("create temporary application directory");
        fs::write(path.join("main.js"), source).expect("write application entry");
        Self(path)
    }
}

impl Drop for TempApp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("remove temporary application directory");
    }
}

fn mount(
    cx: &mut TestAppContext,
    source: &str,
) -> (VisualTestContext, Entity<gpui_shell::ScriptView>, TempApp) {
    cx.update(gpui_shell::components::init);
    let runtime = gpui_shell::components::new_isolated_runtime().expect("runtime");
    let app = TempApp::new(source);
    let loaded = runtime.load_application(&app.0, "main.js").expect("load");
    let mounted = Rc::new(RefCell::new(None));
    let capture = mounted.clone();
    let window = cx.add_window(move |window, cx| {
        let view = runtime
            .mount_application(&loaded, window, cx)
            .expect("mount");
        *capture.borrow_mut() = Some(view.clone());
        gpui_component::Root::new(view, window, cx)
    });
    let context = VisualTestContext::from_window(*window.deref(), cx);
    let view = mounted.borrow().clone().unwrap();
    (context, view, app)
}

/// Draws a frame of what the script renders now, and returns its description.
fn draw(context: &mut VisualTestContext, view: &Entity<gpui_shell::ScriptView>) -> String {
    context.update(|_, cx| view.update(cx, |view, cx| view.refresh(cx)));
    context.run_until_parked();
    context.update(|window, cx| window.draw(cx).clear(cx));
    context.update(|_, cx| {
        assert_eq!(view.read(cx).build_error(), None);
        view.read(cx).snapshot().unwrap().debug_tree()
    })
}

#[gpui::test]
fn a_disabled_input_takes_no_text(cx: &mut TestAppContext) {
    for (disabled, expected) in [(false, "text:typed;"), (true, "text:;")] {
        let source = r#"
import { div, View } from "gpui-kit";
import { Input, InputState } from "gpui-component";
export default class App extends View {
  init() { this.input = InputState(); }
  render() {
    return div().size_full()
      .child(new Input(this.input).disabled(DISABLED).absolute().left(0).top(0).w(200).h(32))
      .child(`text:${this.input.value()};`);
  }
}
"#
        .replace("DISABLED", &disabled.to_string());
        let (mut context, view, _app) = mount(cx, &source);
        draw(&mut context, &view);
        context.simulate_click(point(px(40.), px(16.)), Modifiers::default());
        context.simulate_input("typed");
        let tree = draw(&mut context, &view);
        assert!(tree.contains(expected), "disabled({disabled}): {tree}");
    }
}

#[gpui::test]
fn a_disabled_picker_does_not_open(cx: &mut TestAppContext) {
    let rows = r#"() => [{ id: "alpha", label: "Alpha" }, { id: "beta", label: "Beta" }]"#;
    let pick = "(value, cx) => { this.picked = value; cx.notify(); }";
    for picker in [
        format!(r#"new Select("people", {rows}, row => div().child(row.label), {pick})"#),
        format!(r#"new Combobox("people", {rows}, {pick}, () => {{}}).searchable(false)"#),
    ] {
        for (disabled, expected) in [(false, "picked:alpha;"), (true, "picked:none;")] {
            let source = format!(
                r#"
import {{ div, View }} from "gpui-kit";
import {{ Combobox, Select }} from "gpui-component";
export default class App extends View {{
  init() {{ this.picked = "none"; }}
  render() {{
    return div().size_full()
      .child({picker}.disabled({disabled}))
      .child(div().absolute().left(0).bottom(0).child(`picked:${{this.picked}};`));
  }}
}}
"#
            );
            let (mut context, view, _app) = mount(cx, &source);
            draw(&mut context, &view);
            context.simulate_click(point(px(20.), px(20.)), Modifiers::default());
            draw(&mut context, &view);
            context.simulate_click(point(px(20.), px(55.)), Modifiers::default());
            let tree = draw(&mut context, &view);
            assert!(tree.contains(expected), "disabled({disabled}): {tree}");
        }
    }
}

#[gpui::test]
fn a_disabled_menu_and_menu_item_are_disabled_in_the_application_menus(cx: &mut TestAppContext) {
    let (mut context, view, _app) = mount(
        cx,
        r#"
import { View } from "gpui-kit";
import { Menu, MenuBar, MenuItem } from "gpui-component";
export default class App extends View {
  render() {
    return new MenuBar("main-menu")
      .child(new Menu("File")
        .child(new MenuItem("Open", "file.open"))
        .child(new MenuItem("Quit", "app.quit").disabled(true)))
      .child(new Menu("Edit").disabled(true).child(new MenuItem("Undo", "edit.undo")));
  }
}
"#,
    );
    draw(&mut context, &view);
    draw(&mut context, &view);
    context.update(|_, cx| {
        let menus = gpui_component::GlobalState::global(cx).app_menus();
        assert_eq!(
            menus.iter().map(|menu| menu.disabled).collect::<Vec<_>>(),
            [false, true]
        );
        let disabled = menus[0]
            .items
            .iter()
            .map(|item| matches!(item, OwnedMenuItem::Action { disabled: true, .. }))
            .collect::<Vec<_>>();
        assert_eq!(disabled, [false, true]);
    });
}

#[gpui::test]
fn a_disabled_questionnaire_choice_cannot_be_chosen(cx: &mut TestAppContext) {
    let (mut context, view, _app) = mount(
        cx,
        r#"
import { div, View } from "gpui-kit";
import { Questionnaire, QuestionnaireChoice, QuestionnaireItem } from "gpui-component";
export default class App extends View {
  render() {
    return div().w(500).h(400)
      .child(new Questionnaire("questions").shortcuts("letters")
        .child(new QuestionnaireItem("skipped", "Not asked").disabled(true)
          .child(new QuestionnaireChoice("one", "One")))
        .child(new QuestionnaireItem("tools", "Which tools?")
          .child(new QuestionnaireChoice("editor", "Editor"))
          .child(new QuestionnaireChoice("terminal", "Terminal").disabled(true))
          .child(new QuestionnaireChoice("browser", "Browser"))));
  }
}
"#,
    );
    draw(&mut context, &view);
    // Each choice that can be chosen has a letter: two of the three in the
    // second question, which is the first one asked.
    assert!(context.debug_bounds("kbd:b").is_some());
    assert!(context.debug_bounds("kbd:c").is_none());
}
