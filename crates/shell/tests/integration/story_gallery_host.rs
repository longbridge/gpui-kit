#![cfg(feature = "components")]
#[cfg(feature = "gpui-fast")]
extern crate gpui_fast as gpui;

use std::{ops::Deref as _, path::Path};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px};

struct ScriptRoot(Entity<gpui_shell::ScriptView>);

#[gpui::test]
fn input_group_comment_story_posts_once_and_cancels_the_next_draft(cx: &mut TestAppContext) {
    cx.update(gpui_shell::components::init);
    let runtime = gpui_shell::components::new_isolated_runtime().expect("runtime");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/js_story");
    let loaded = runtime
        .load_application(&root, "fixtures/input-group.js")
        .expect("load Input Group Story");
    let mounted = std::rc::Rc::new(std::cell::RefCell::new(None));
    let capture = mounted.clone();
    let window = cx.add_window(move |window, cx| {
        let view = runtime
            .mount_application(&loaded, window, cx)
            .expect("mount Input Group Story");
        *capture.borrow_mut() = Some(view.clone());
        gpui_component::Root::new(view, window, cx)
    });
    let mut context = VisualTestContext::from_window(*window.deref(), cx);
    let view = mounted.borrow().clone().unwrap();
    let draw = |context: &mut VisualTestContext| {
        context.run_until_parked();
        context.update(|window, cx| window.draw(cx).clear(cx));
        context.update(|_, cx| {
            assert_eq!(view.read(cx).build_error(), None);
            view.read(cx).snapshot().unwrap().debug_tree()
        })
    };
    let bounds = |context: &mut VisualTestContext, id: &'static str| {
        context.update(|window, _| {
            gpui_base::test_support::find(window, &[], &id.into())
                .expect("Story element")
                .bounds()
        })
    };
    draw(&mut context);
    let editor = bounds(&mut context, "ig-extra-comment");
    context.simulate_click(
        editor.origin + point(px(12.), px(12.)),
        Modifiers::default(),
    );
    context.simulate_input("你好🙂");
    let draft = draw(&mut context);
    assert!(draft.contains("Draft: 你好🙂"), "{draft}");
    let post = bounds(&mut context, "ig-extra-comment-post");
    context.simulate_click(post.center(), Modifiers::default());
    let posted = draw(&mut context);
    assert!(posted.contains("Posted: 你好🙂"), "{posted}");
    assert!(posted.contains("Draft: —"), "{posted}");

    context.simulate_click(
        editor.origin + point(px(12.), px(12.)),
        Modifiers::default(),
    );
    context.simulate_input("New draft");
    draw(&mut context);
    let cancel = bounds(&mut context, "ig-extra-comment-cancel");
    context.simulate_click(cancel.center(), Modifiers::default());
    let cancelled = draw(&mut context);
    assert!(cancelled.contains("Posted: 你好🙂"), "{cancelled}");
    assert!(cancelled.contains("Draft: —"), "{cancelled}");
    assert!(!cancelled.contains("New draft"), "{cancelled}");
}

impl gpui::Render for ScriptRoot {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        self.0.clone()
    }
}

#[gpui::test]
fn interactive_examples_keep_their_state_across_redraws(cx: &mut TestAppContext) {
    cx.update(gpui_shell::components::init);
    let runtime = gpui_shell::components::new_isolated_runtime().expect("runtime");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/js_story");
    let loaded = runtime
        .load_application(&root, "fixtures/interaction.js")
        .expect("load Story interaction fixture");
    let mounted = std::rc::Rc::new(std::cell::RefCell::new(None));
    let mounted_for_window = mounted.clone();
    let runtime_for_window = runtime;
    let window = cx.add_window(move |window, cx| {
        let view = runtime_for_window
            .mount_application(&loaded, window, cx)
            .expect("mount Story interaction fixture");
        *mounted_for_window.borrow_mut() = Some(view.clone());
        ScriptRoot(view)
    });
    let mut context = VisualTestContext::from_window(*window.deref(), cx);
    let view = mounted.borrow().clone().expect("mounted view");

    let draw = |context: &mut VisualTestContext| {
        context.update(|window, cx| window.draw(cx).clear(cx));
        context.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.build_error(), None);
            view.snapshot().expect("snapshot").debug_tree()
        })
    };

    let initial = draw(&mut context);
    assert!(initial.contains("compact:false"), "{initial}");
    assert!(initial.contains("preview:false"), "{initial}");

    context.simulate_click(point(px(110.), px(48.)), Modifiers::default());
    context.run_until_parked();
    let switched = draw(&mut context);
    assert!(switched.contains("compact:true"), "{switched}");

    context.simulate_click(point(px(90.), px(168.)), Modifiers::default());
    context.run_until_parked();
    let toggled = draw(&mut context);
    assert!(toggled.contains("preview:true"), "{toggled}");
}

#[gpui::test]
fn input_story_accepts_text_and_keeps_it_across_redraws(cx: &mut TestAppContext) {
    cx.update(gpui_shell::components::init);
    let runtime = gpui_shell::components::new_isolated_runtime().expect("runtime");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/js_story");
    let loaded = runtime
        .load_application(&root, "fixtures/input.js")
        .expect("load Input Story fixture");
    let mounted = std::rc::Rc::new(std::cell::RefCell::new(None));
    let mounted_for_window = mounted.clone();
    let runtime_for_window = runtime;
    let window = cx.add_window(move |window, cx| {
        let view = runtime_for_window
            .mount_application(&loaded, window, cx)
            .expect("mount Input Story fixture");
        *mounted_for_window.borrow_mut() = Some(view.clone());
        ScriptRoot(view)
    });
    let mut context = VisualTestContext::from_window(*window.deref(), cx);
    let view = mounted.borrow().clone().expect("mounted view");
    let draw = |context: &mut VisualTestContext| {
        context.update(|window, cx| window.draw(cx).clear(cx));
        context.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.build_error(), None);
            view.snapshot().expect("snapshot").debug_tree()
        })
    };

    draw(&mut context);
    context.simulate_click(point(px(30.), px(30.)), Modifiers::default());
    context.simulate_keystrokes("roadmap");
    context.run_until_parked();
    draw(&mut context);
    draw(&mut context);
}

#[gpui::test]
fn dock_story_materializes_real_panels_dock_and_tabs(cx: &mut TestAppContext) {
    cx.update(gpui_shell::components::init);
    let runtime = gpui_shell::components::new_isolated_runtime().expect("runtime");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/js_story");
    let loaded = runtime
        .load_application(&root, "fixtures/dock.js")
        .expect("load Dock Story fixture");
    let mounted = std::rc::Rc::new(std::cell::RefCell::new(None));
    let mounted_for_window = mounted.clone();
    let runtime_for_window = runtime;
    let window = cx.add_window(move |window, cx| {
        let view = runtime_for_window
            .mount_application(&loaded, window, cx)
            .expect("mount Dock Story fixture");
        *mounted_for_window.borrow_mut() = Some(view.clone());
        ScriptRoot(view)
    });
    let mut context = VisualTestContext::from_window(*window.deref(), cx);
    context.update(|window, cx| window.draw(cx).clear(cx));
    context.run_until_parked();
    context.update(|window, cx| window.draw(cx).clear(cx));

    let view = mounted.borrow().clone().expect("mounted view");
    context.update(|_, cx| {
        let view = view.read(cx);
        assert_eq!(view.build_error(), None);
        let tree = view.snapshot().expect("snapshot").debug_tree();
        assert!(tree.contains("dock_area"), "{tree}");
        assert!(tree.contains(":tab_bar(fn)"), "{tree}");
        assert!(tree.contains(":dock(fn)"), "{tree}");
    });
}

/// The resize edge never ended the resize it started, so base never settled
/// it and a script never heard `layout_changed` for it.
#[gpui::test]
fn a_dock_resize_edge_reports_each_finished_resize(cx: &mut TestAppContext) {
    cx.update(gpui_shell::components::init);
    let runtime = gpui_shell::components::new_isolated_runtime().expect("runtime");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/js_story");
    let loaded = runtime
        .load_application(&root, "fixtures/dock-resize.js")
        .expect("load dock resize fixture");
    let mounted = std::rc::Rc::new(std::cell::RefCell::new(None));
    let capture = mounted.clone();
    let window = cx.add_window(move |window, cx| {
        let view = runtime
            .mount_application(&loaded, window, cx)
            .expect("mount dock resize fixture");
        *capture.borrow_mut() = Some(view.clone());
        ScriptRoot(view)
    });
    let mut context = VisualTestContext::from_window(*window.deref(), cx);
    let view = mounted.borrow().clone().unwrap();
    let draw = |context: &mut VisualTestContext| {
        context.run_until_parked();
        context.update(|window, cx| window.draw(cx).clear(cx));
        context.update(|_, cx| {
            assert_eq!(view.read(cx).build_error(), None);
            view.read(cx).snapshot().unwrap().debug_tree()
        })
    };
    // The script re-renders on `layout_changed`, so this reads the dock as it
    // was when it last reported a change.
    let state = |context: &mut VisualTestContext| {
        let tree = draw(context);
        let field = |label: &str| {
            tree.split(label)
                .nth(1)
                .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or_else(|| panic!("no {label:?} in {tree}"))
        };
        (field("Layout changes: "), field("left: "))
    };
    // The edge is the left dock's last 4px, in a dock area at the window's
    // left edge.
    let edge = |width: usize| point(px(width as f32 - 2.), px(200.));
    let left = gpui::MouseButton::Left;
    let none = Modifiers::default();

    draw(&mut context);
    let (before, width) = state(&mut context);
    assert_eq!(width, 200);

    let start = edge(width);
    context.simulate_mouse_down(start, left, none);
    context.simulate_mouse_move(start + point(px(6.), px(0.)), left, none);
    context.simulate_mouse_move(start + point(px(40.), px(0.)), left, none);
    context.simulate_mouse_up(start + point(px(40.), px(0.)), left, none);
    let (changes, width) = state(&mut context);
    assert_eq!(changes, before + 1);
    assert!(width > 200, "the drag resized the dock: {width}");

    // A release outside the window never arrives; the next move without the
    // button settles the resize instead, at the last position with it down.
    let start = edge(width);
    context.simulate_mouse_down(start, left, none);
    context.simulate_mouse_move(start + point(px(6.), px(0.)), left, none);
    context.simulate_mouse_move(start + point(px(30.), px(0.)), left, none);
    context.simulate_mouse_move(start + point(px(60.), px(0.)), None, none);
    context.simulate_mouse_move(start + point(px(90.), px(0.)), None, none);
    let (changes, width) = state(&mut context);
    assert_eq!(changes, before + 2);
    assert_eq!(width, f32::from(start.x + px(30.)) as usize);

    // Had the moves without the button gone on resizing, the edge would not
    // be where the reported width puts it, and this drag would miss it.
    let start = edge(width);
    context.simulate_mouse_down(start, left, none);
    context.simulate_mouse_move(start + point(px(6.), px(0.)), left, none);
    context.simulate_mouse_move(start + point(px(10.), px(0.)), left, none);
    context.simulate_mouse_up(start + point(px(10.), px(0.)), left, none);
    assert_eq!(
        state(&mut context),
        (before + 3, f32::from(start.x + px(10.)) as usize)
    );
}

#[gpui::test]
fn every_registered_story_example_materializes(cx: &mut TestAppContext) {
    cx.update(gpui_shell::components::init);
    let surfaces = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let registered_surfaces = surfaces.clone();
    let selected = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
    let selected_surface = selected.clone();
    gpui_shell::export_module(
        gpui_shell::HostModule::new("story-gallery-fixture")
            .function("register_surfaces", move |args| {
                *registered_surfaces.borrow_mut() = args
                    .get(0)
                    .and_then(gpui_shell::HostValue::as_array)
                    .expect("fixture surface list")
                    .iter()
                    .map(|value| value.as_str().expect("surface name").to_owned())
                    .collect();
                Ok(gpui_shell::HostValue::Null)
            })
            .function("selected_surface", move |_| {
                Ok(gpui_shell::HostValue::from(
                    selected_surface.borrow().clone(),
                ))
            }),
    )
    .expect("register fixture host module");
    struct FixtureModule;
    impl Drop for FixtureModule {
        fn drop(&mut self) {
            gpui_shell::clear_exported_modules();
        }
    }
    let _fixture_module = FixtureModule;
    let runtime = gpui_shell::components::new_isolated_runtime().expect("runtime");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/js_story");
    let loaded = runtime
        .load_application(&root, "fixtures/all-examples.js")
        .expect("load all Story examples fixture");
    let mounted = std::rc::Rc::new(std::cell::RefCell::new(None));
    let mounted_for_window = mounted.clone();
    let runtime_for_window = runtime;
    let window = cx.add_window(move |window, cx| {
        let view = runtime_for_window
            .mount_application(&loaded, window, cx)
            .expect("mount all Story examples fixture");
        *mounted_for_window.borrow_mut() = Some(view.clone());
        ScriptRoot(view)
    });
    let mut context = VisualTestContext::from_window(*window.deref(), cx);
    let view = mounted.borrow().clone().expect("mounted view");
    let surfaces = surfaces.borrow().clone();
    assert!(
        surfaces.len() > 1,
        "fixture must enumerate registered surfaces"
    );
    assert_eq!(
        surfaces
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        surfaces.len(),
        "fixture surfaces must be unique"
    );
    assert!(surfaces.iter().any(|surface| surface == "VirtualList"));
    assert!(surfaces.iter().any(|surface| surface == "TabBar"));
    assert!(!surfaces.iter().any(|surface| surface == "Tab"));
    for surface in surfaces {
        *selected.borrow_mut() = Some(surface.clone());
        context.update(|_, cx| view.update(cx, |view, cx| view.refresh(cx)));
        context.update(|window, cx| window.draw(cx).clear(cx));
        context.run_until_parked();
        context.update(|window, cx| window.draw(cx).clear(cx));
        context.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.build_error(), None, "surface: {surface}");
            let tree = view.snapshot().expect("surface snapshot").debug_tree();
            if surface == "VirtualList" {
                assert!(tree.contains("v_virtual_list"), "{surface}: {tree}");
                assert!(tree.contains("10,000 projects"), "{surface}: {tree}");
            } else {
                assert!(
                    tree.contains(&format!("fixture-{surface}-")),
                    "{surface}: {tree}"
                );
            }
        });
    }
}
