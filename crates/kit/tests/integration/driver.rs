//! The driver's command executor against headless test windows. Each command
//! runs through `driver::Session`, the same executor the running driver uses.
use crate::common;
use gpui_kit::component::{
    Disableable as _,
    button::Button,
    checkbox::Checkbox,
    input::{Input, InputState},
    menu::DropdownMenu as _,
    select::{SearchableVec, Select, SelectState},
    slider::{Slider, SliderState, SliderValue},
};
use gpui_kit::driver::{self, Session};
use gpui_kit::test::{TestSupportExt as _, TestWindowExt};
use gpui_kit::{
    AnyWindowHandle, AppContext, ClickEvent, Context, Entity, FocusHandle, TestAppContext, Window,
    actions, div, prelude::*, px, size,
};
use serde_json::Value;
use std::time::Duration;

actions!(driver_test, [Save]);

struct Form {
    agree: bool,
    changes: usize,
    slider: Entity<SliderState>,
    name: Entity<InputState>,
    focus: FocusHandle,
    saved: bool,
    clicks: Vec<usize>,
}

impl Form {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            agree: false,
            changes: 0,
            slider: cx.new(|_| SliderState::new().step(1.).default_value(10.)),
            name: cx.new(|cx| InputState::new(window, cx)),
            focus,
            saved: false,
            clicks: Vec::new(),
        }
    }
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("form")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .p_4()
            .gap_2()
            .on_action(cx.listener(|this, _: &Save, _, cx| {
                this.saved = true;
                cx.notify();
            }))
            .child(
                Checkbox::new("agree")
                    .label("Agree")
                    .checked(self.agree)
                    .on_change(cx.listener(|this, checked, _, cx| {
                        this.agree = *checked;
                        this.changes += 1;
                        cx.notify();
                    })),
            )
            .child(Checkbox::new("locked").label("Locked").disabled(true))
            .child(div().w(px(264.)).child(Slider::new(&self.slider)))
            .child(
                Input::new(&self.name)
                    .id("name")
                    .aria_label("Name")
                    .w(px(240.)),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("commands")
                            .label("Commands")
                            .dropdown_menu(|menu, _, _| menu.menu("Save", Box::new(Save))),
                    )
                    .child(
                        div()
                            .id("hint")
                            .test_support()
                            .child("Hint")
                            .tooltip(|_, cx| cx.new(|_| HintTip).into()),
                    )
                    .child(Button::new("dup-a").label("Again"))
                    .child(Button::new("dup-b").label("Again")),
            )
            .child(
                div()
                    .id("target")
                    .test_support()
                    .w(px(120.))
                    .h(px(24.))
                    .child("Click target")
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        this.clicks.push(event.click_count());
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("rows")
                    .test_support()
                    .h(px(120.))
                    .overflow_y_scroll()
                    .children((0..50).map(|ix| {
                        div()
                            .id(("row", ix as usize))
                            .test_support()
                            .h(px(24.))
                            .child(format!("Row {ix}"))
                    })),
            )
    }
}

struct HintTip;

impl Render for HintTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().id("hint-tip").test_support().child("Shows a hint")
    }
}

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Form>) {
    let (handle, form) = common::open_window(cx, Some(size(px(640.), px(720.))), |window, cx| {
        cx.new(|cx| Form::new(window, cx))
    });
    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
        .unwrap();
    (handle.into(), form)
}

fn session(window: AnyWindowHandle) -> Session {
    let mut session = Session::new();
    session.add_window(window);
    session
}

#[track_caller]
fn run(session: &mut Session, line: &str, cx: &mut TestAppContext) -> Value {
    let reply = cx
        .update(|cx| session.execute(line, cx))
        .expect("a command line");
    assert!(!reply.contains('\n'), "a reply is one line: {reply}");
    serde_json::from_str(&reply).unwrap_or_else(|error| panic!("{error}: {reply}"))
}

#[track_caller]
fn ok(session: &mut Session, line: &str, cx: &mut TestAppContext) -> Value {
    let reply = run(session, line, cx);
    assert_eq!(reply["ok"], true, "{line}: {reply}");
    reply
}

#[track_caller]
fn fails(session: &mut Session, line: &str, cx: &mut TestAppContext) -> String {
    let reply = run(session, line, cx);
    assert_eq!(reply["ok"], false, "{line}: {reply}");
    reply["error"].as_str().unwrap().to_string()
}

#[gpui_kit::test]
fn checkbox_clicks_toggle_and_a_disabled_checkbox_refuses(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (window, form) = open(cx);
    let mut session = session(window);
    ok(&mut session, "click id:agree", cx);
    cx.read_entity(&form, |form, _| {
        assert_eq!((form.agree, form.changes), (true, 1))
    });
    let found = ok(&mut session, "find id:agree", cx);
    assert_eq!(found["count"], 1);
    assert_eq!(found["elements"][0]["checked"], true);
    assert_eq!(found["elements"][0]["role"], "checkbox");

    let error = fails(&mut session, "click id:locked", cx);
    assert!(error.contains("disabled"), "{error}");
    cx.read_entity(&form, |form, _| assert_eq!(form.changes, 1));
}

#[gpui_kit::test]
fn driver_click_matches_window_click(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (by_test, expected) = open(cx);
    let (by_driver, actual) = open(cx);
    cx.update_window(by_test, |_, window, cx| window.click("agree", cx))
        .unwrap();
    ok(&mut session(by_driver), "click id:agree", cx);
    let state = |form: &Entity<Form>, cx: &mut TestAppContext| {
        cx.read_entity(form, |form, _| (form.agree, form.changes))
    };
    assert_eq!(state(&expected, cx), state(&actual, cx));
    let snapshot = |window, cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let agree = window.find("agree");
            (agree.checked(), agree.focused(), agree.bounds())
        })
        .unwrap()
    };
    assert_eq!(snapshot(by_test, cx), snapshot(by_driver, cx));
}

#[gpui_kit::test]
fn slider_follows_a_drag(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (window, form) = open(cx);
    let track = cx
        .update_window(window, |_, window, _| {
            window.find("slider-bar-container").bounds()
        })
        .unwrap();
    let y = f32::from(track.center().y);
    let from = f32::from(track.left()) + f32::from(track.size.width) * 0.1;
    let to = f32::from(track.left()) + f32::from(track.size.width) * 0.8;
    ok(
        &mut session(window),
        &format!("drag {from} {y} {to} {y} steps=4"),
        cx,
    );
    let value = cx.read_entity(&form, |form, cx| form.slider.read(cx).value());
    assert_eq!(value, SliderValue::Single(80.));

    // A paced drag is the same press, moves and release, spread over time.
    let reply = ok(
        &mut session(window),
        &format!("drag {to} {y} {from} {y} duration=200"),
        cx,
    );
    assert_eq!(reply["to"]["x"], from);
    let value = cx.read_entity(&form, |form, cx| form.slider.read(cx).value());
    assert_eq!(value, SliderValue::Single(10.));
}

#[gpui_kit::test]
fn input_takes_typed_text_and_keystrokes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (window, form) = open(cx);
    let mut session = session(window);
    ok(&mut session, "click label:Name", cx);
    ok(&mut session, "type Ada 中文 😀", cx);
    let found = ok(&mut session, "find id:name", cx);
    assert_eq!(found["elements"][0]["value"], "Ada 中文 😀");
    assert_eq!(found["elements"][0]["focused"], true);
    ok(&mut session, "key secondary-a", cx);
    ok(&mut session, r#"type "Grace""#, cx);
    let value = cx.read_entity(&form, |form, cx| form.name.read(cx).value());
    assert_eq!(value, "Grace");
    let reply = ok(&mut session, r#"type delay=40 " Hopper 👋""#, cx);
    assert_eq!(reply["characters"], 9);
    let value = cx.read_entity(&form, |form, cx| form.name.read(cx).value());
    assert_eq!(value, "Grace Hopper 👋");
    let error = fails(&mut session, "key cmd-nonsense-key", cx);
    assert!(error.contains("invalid keystroke"), "{error}");
}

#[gpui_kit::test]
fn scrolling_moves_list_rows(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (window, _) = open(cx);
    let mut session = session(window);
    let top = |session: &mut Session, cx: &mut TestAppContext| {
        ok(session, "find id:row-0", cx)["elements"][0]["bounds"]["y"]
            .as_f64()
            .unwrap()
    };
    let before = top(&mut session, cx);
    ok(&mut session, "scroll id:rows 0 -96", cx);
    assert_eq!(top(&mut session, cx), before - 96.);
    ok(&mut session, "scroll id:rows 0 2 line", cx);
    assert!(top(&mut session, cx) > before - 96.);
}

#[gpui_kit::test]
fn hovering_shows_a_tooltip(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let (window, _) = open(cx);
    ok(&mut session(window), "move id:hint", cx);
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    let shown = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("hint-tip").is_some_and(|tip| tip.visible())
        })
        .unwrap();
    assert!(shown, "the tooltip appears after the hover delay");
}

#[gpui_kit::test]
fn a_menu_item_is_clickable_right_after_opening(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (window, form) = open(cx);
    let mut session = session(window);
    ok(&mut session, "click id:commands", cx);
    ok(&mut session, "click label:Save within=popup-menu", cx);
    cx.run_until_parked();
    cx.read_entity(&form, |form, _| assert!(form.saved));
}

#[gpui_kit::test]
fn clicks_count_within_the_interval(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (window, form) = open(cx);
    let mut session = session(window);
    let reply = ok(&mut session, "click id:target count=2", cx);
    assert_eq!(reply["clicks"], 2);
    // A separate command within 500ms continues the sequence.
    assert_eq!(ok(&mut session, "click id:target", cx)["clicks"], 3);
    cx.executor().advance_clock(Duration::from_millis(600));
    assert_eq!(ok(&mut session, "click id:target", cx)["clicks"], 1);
    cx.read_entity(&form, |form, _| assert_eq!(form.clicks, vec![1, 2, 3, 1]));
}

#[gpui_kit::test]
fn unresolvable_targets_are_errors(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (window, _) = open(cx);
    let mut session = session(window);
    let error = fails(&mut session, "click label:Nowhere", cx);
    assert!(
        error.contains("no element matches") && error.contains("Agree"),
        "{error}"
    );
    let error = fails(&mut session, "click label:Again", cx);
    assert!(error.contains("2 elements match"), "{error}");
    ok(&mut session, "click label:Again nth=1", cx);
    let error = fails(&mut session, "click label:Again nth=5", cx);
    assert!(error.contains("out of range"), "{error}");
    let error = fails(&mut session, "click id:row-40", cx);
    assert!(error.contains("not visible"), "{error}");
    let error = fails(&mut session, "click 5000 10", cx);
    assert!(error.contains("outside the window"), "{error}");
    let error = fails(&mut session, "explode now", cx);
    assert!(error.contains("unknown command"), "{error}");
    assert_eq!(ok(&mut session, "find label:Nowhere", cx)["count"], 0);
    assert_eq!(cx.update(|cx| session.execute("# a comment", cx)), None);
}

#[gpui_kit::test]
fn a_failed_command_does_not_stop_the_next(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (window, form) = open(cx);
    let mut session = session(window);
    fails(&mut session, "click id:missing", cx);
    fails(&mut session, "click", cx);
    ok(&mut session, "click id:agree", cx);
    cx.read_entity(&form, |form, _| assert!(form.agree));
}

#[gpui_kit::test]
fn target_selects_among_windows(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (first, first_form) = open(cx);
    let (second, second_form) = open(cx);
    let mut session = session(first);
    session.add_window(second);
    let windows = ok(&mut session, "windows", cx);
    let windows = windows["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["target"], true);
    assert_eq!(windows[1]["target"], false);
    let id = second.window_id().as_u64();
    assert_eq!(ok(&mut session, &format!("target {id}"), cx)["id"], id);
    ok(&mut session, "click id:agree", cx);
    cx.read_entity(&first_form, |form, _| assert!(!form.agree));
    cx.read_entity(&second_form, |form, _| assert!(form.agree));
    let error = fails(&mut session, "target 不存在", cx);
    assert!(error.contains("no window"), "{error}");

    cx.update_window(second, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    let error = fails(&mut session, "click id:agree", cx);
    assert!(error.contains("closed"), "{error}");
}

#[gpui_kit::test]
fn a_window_can_deny_input(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (window, form) = open(cx);
    cx.update_window(window, |_, window, _| driver::deny_input(window))
        .unwrap();
    let mut session = session(window);
    let error = fails(&mut session, "click id:agree", cx);
    assert!(error.contains("denies driver input"), "{error}");
    fails(&mut session, "type hello", cx);
    fails(&mut session, "type delay=10 hello", cx);
    fails(&mut session, "drag id:agree 1 1 duration=100", cx);
    fails(&mut session, "key enter", cx);
    assert_eq!(ok(&mut session, "find id:agree", cx)["count"], 1);
    assert_eq!(
        ok(&mut session, "windows", cx)["windows"][0]["denied"],
        true
    );
    cx.read_entity(&form, |form, _| assert!(!form.agree));
}

struct Picker {
    language: Entity<SelectState<SearchableVec<&'static str>>>,
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .p_4()
            .w(px(240.))
            .child(Select::new(&self.language).accessibility_label("Language"))
    }
}

#[gpui_kit::test]
fn a_select_option_is_found_and_chosen_by_label(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, picker) = common::open_window(cx, Some(size(px(480.), px(360.))), |window, cx| {
        let language = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(vec!["Rust", "Go", "C++"]),
                None,
                window,
                cx,
            )
        });
        cx.new(|_| Picker { language })
    });
    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
        .unwrap();
    let mut session = session(handle.into());
    ok(&mut session, "click label:Language", cx);
    let found = ok(&mut session, "find label:Go", cx);
    assert_eq!(found["count"], 1);
    assert_eq!(found["elements"][0]["role"], "listitem");
    ok(&mut session, "click label:Go", cx);
    cx.run_until_parked();
    let language = cx.read_entity(&picker, |picker, _| picker.language.clone());
    cx.read_entity(&language, |language, _| {
        assert_eq!(language.selected_value(), Some(&"Go"))
    });
}
