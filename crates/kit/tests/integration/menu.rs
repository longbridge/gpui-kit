use crate::common;
use gpui_kit::component::{
    GlobalState, WindowExt as _,
    button::Button,
    input::{Copy, Input, InputState, SelectAll, Textarea, TextareaState},
    menu::{AppMenuBar, ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
    popover::Popover,
    text::{TextView, TextViewState},
};
use gpui_kit::test::{ClickOptions, TestAppContextExt, TestSupportExt, TestWindowExt};
use gpui_kit::{
    Anchor, AnyView, AnyWindowHandle, App, AppContext, ClipboardItem, Context, Entity, FocusHandle,
    Focusable as _, InputEvent, KeyDownEvent, KeyUpEvent, Keystroke, LongPressEvent, Menu,
    MenuItem, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Role,
    ScrollDelta, StyleRefinement, TestAppContext, TouchPhase, Window, WindowHandle, actions,
    base::{Positioner, Root},
    deferred, div, point,
    prelude::*,
    px, size,
};
use std::{cell::Cell, rc::Rc, time::Duration};

actions!(menu_test, [Save, Unavailable]);
struct Commands {
    saved: bool,
    focus: gpui_kit::FocusHandle,
}
impl Render for Commands {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("workspace")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .p_4()
            .on_action(cx.listener(|this, _: &Save, _, cx| {
                this.saved = true;
                cx.notify();
            }))
            .on_action(|_: &Unavailable, _, _| panic!("disabled command dispatched"))
            .child(
                Button::new("commands")
                    .label("Commands")
                    .dropdown_menu(|menu, window, cx| {
                        menu.menu_with_disabled("Unavailable", Box::new(Unavailable), true)
                            .menu("Save", Box::new(Save))
                            .submenu("More", window, cx, |menu, _, _| {
                                menu.menu("Save copy", Box::new(Save))
                            })
                            .item(
                                PopupMenuItem::submenu(
                                    "Unavailable submenu",
                                    PopupMenu::build(window, cx, |menu, _, _| {
                                        menu.menu("Unavailable", Box::new(Unavailable))
                                    }),
                                )
                                .disabled(true),
                            )
                            .submenu("More commands", window, cx, |menu, _, _| {
                                menu.menu_with_disabled("Unavailable", Box::new(Unavailable), true)
                                    .menu("Save copy", Box::new(Save))
                            })
                    }),
            )
            .child(div().id("result").test_support().child(if self.saved {
                div().id("saved").test_support().child("Saved")
            } else {
                div().id("unsaved").test_support().child("Unsaved")
            }))
    }
}
#[gpui_kit::test]
async fn menu_skips_disabled_commands_confirms_and_restores_focus(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(480.))), |window, cx| {
        let view = cx.new(|cx| Commands {
            saved: false,
            focus: cx.focus_handle(),
        });
        view.read(cx).focus.clone().focus(window, cx);
        view
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("commands", cx);
        assert_eq!(window.find("popup-menu").focused(), Some(true));
        window.within("popup-menu").click(0usize, cx);
        assert!(window.find("unsaved").visible());
        window.within("popup-menu").press("down", cx);
        assert_eq!(
            window.within("popup-menu").find(1usize).selected(),
            Some(true)
        );
        window.within("popup-menu").press("enter", cx);
    })
    .unwrap();
    cx.wait_for(handle.into(), Duration::from_secs(1), |window, _| {
        window.try_find("popup-menu").is_none() && window.try_find("saved").is_some()
    })
    .await;
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(window.find("workspace").focused(), Some(true));
        window.click("commands", cx);
        window.press("escape", cx);
    })
    .unwrap();
    cx.wait_for(handle.into(), Duration::from_secs(1), |window, _| {
        window.try_find("popup-menu").is_none()
    })
    .await;
}

struct Placement;
impl Render for Placement {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(
                Button::new("placement")
                    .label("Placement")
                    .dropdown_menu(|menu, _, _| {
                        menu.menu_with_check("Left", true, Box::new(Save))
                            .menu_with_check("Right", false, Box::new(Save))
                            .separator()
                            .menu("Reset", Box::new(Save))
                    }),
            )
    }
}

/// The check a menu draws beside an item is its state for assistive
/// technology too, so a screen reader can say which option is chosen. An
/// option left unchecked says so, and a plain command has no check state.
#[gpui_kit::test]
fn a_checked_menu_item_reports_its_check(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(480.))), |_, cx| {
        cx.new(|_| Placement)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("placement", cx);
        let menu = window.within("popup-menu");
        assert_eq!(menu.find(0usize).checked(), Some(true));
        assert_eq!(menu.find(1usize).checked(), Some(false));
        assert_eq!(menu.find(3usize).checked(), None);
    })
    .unwrap();
}

#[gpui_kit::test]
fn activating_a_submenu_enters_it_without_dismissing_its_parent(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for keyboard in [false, true] {
        let (handle, commands) =
            common::open_window(cx, Some(size(px(640.), px(480.))), |window, cx| {
                let view = cx.new(|cx| Commands {
                    saved: false,
                    focus: cx.focus_handle(),
                });
                view.read(cx).focus.clone().focus(window, cx);
                view
            });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("commands", cx);
            if keyboard {
                let mut menu = window.within("popup-menu");
                menu.press("down", cx);
                menu.press("down", cx);
                assert_eq!(menu.find(2usize).selected(), Some(true));
                menu.press("enter", cx);
            } else {
                window.within("popup-menu").click(2usize, cx);
            }
            assert_eq!(
                window.within("submenu").find("popup-menu").focused(),
                Some(true)
            );
            assert_eq!(window.within("submenu").find(0usize).selected(), Some(true));
            assert_eq!(window.find_all("popup-menu").len(), 2);
            assert!(!commands.read(cx).saved);
        })
        .unwrap();
        press_context_menu_key(handle.into(), "enter", cx);
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(commands.read(cx).saved);
            assert!(window.try_find("popup-menu").is_none());
            assert_eq!(window.find("workspace").focused(), Some(true));

            // A disabled submenu neither opens on hover nor on Enter.
            window.click("commands", cx);
            window.within("popup-menu").hover(3usize, cx);
            window.press("enter", cx);
            assert_eq!(window.find_all("popup-menu").len(), 1);
            assert!(window.try_find("submenu").is_none());
            assert_eq!(window.find("popup-menu").focused(), Some(true));
        })
        .unwrap();
        press_context_menu_key(handle.into(), "escape", cx);
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("popup-menu").is_none());
            assert_eq!(window.find("workspace").focused(), Some(true));
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn submenu_activation_skips_disabled_items(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, commands) =
        common::open_window(cx, Some(size(px(640.), px(480.))), |window, cx| {
            let view = cx.new(|cx| Commands {
                saved: false,
                focus: cx.focus_handle(),
            });
            view.read(cx).focus.clone().focus(window, cx);
            view
        });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("commands", cx);
        // Hover does not select a disabled row, and Enter executes nothing.
        window.within("popup-menu").hover(0usize, cx);
        assert_eq!(
            window.within("popup-menu").find(0usize).selected(),
            Some(false)
        );
        window.press("enter", cx);
        assert!(window.try_find("popup-menu").is_some());
        assert!(!commands.read(cx).saved);
        window.within("popup-menu").click(4usize, cx);
        assert_eq!(window.within("submenu").find(1usize).selected(), Some(true));
        // Pointing at a disabled row drops the selection the submenu opened
        // with, so Enter cannot run "Save copy" from under another row.
        window.within("submenu").hover(0usize, cx);
        assert_eq!(
            window.within("submenu").find(0usize).selected(),
            Some(false)
        );
        assert_eq!(
            window.within("submenu").find(1usize).selected(),
            Some(false)
        );
        window.press("enter", cx);
        assert_eq!(window.find_all("popup-menu").len(), 2);
        assert!(!commands.read(cx).saved);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn hovering_submenu_opens_and_clicking_item_dismisses_the_chain(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(480.))), |window, cx| {
        let view = cx.new(|cx| Commands {
            saved: false,
            focus: cx.focus_handle(),
        });
        view.read(cx).focus.clone().focus(window, cx);
        view
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("commands", cx);
        let mut menu = window.within("popup-menu");
        menu.hover(2usize, cx);
        assert_eq!(menu.find(2usize).selected(), Some(true));
    })
    .unwrap();
    // Submenus already own a native "submenu" identity scope.
    cx.wait_for(handle.into(), Duration::from_secs(1), |window, _| {
        window.try_find("submenu").is_some()
    })
    .await;
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(
            window.within("submenu").find(0usize).label(),
            Some("Save copy")
        );
        window.within("submenu").click(0usize, cx);
    })
    .unwrap();
    cx.wait_for(handle.into(), Duration::from_secs(1), |window, _| {
        window.try_find("saved").is_some()
    })
    .await;
    cx.update_window(handle.into(), |_, window, _| {
        assert!(window.try_find("submenu").is_none());
        assert!(window.try_find("popup-menu").is_none());
    })
    .unwrap();
}

/// A scrollable menu whose only submenu item is the last of 31 rows, so it
/// starts scrolled out of the 160px viewport.
struct ScrollableCommands {
    focus: gpui_kit::FocusHandle,
}
impl Render for ScrollableCommands {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("workspace")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .p_4()
            .child(
                Button::new("commands")
                    .label("Commands")
                    .dropdown_menu(|menu, window, cx| {
                        (0..30)
                            .fold(menu.scrollable(true).max_h(px(160.)), |menu, ix| {
                                menu.menu(format!("Item {ix}"), Box::new(Save))
                            })
                            .submenu("More", window, cx, |menu, _, _| {
                                menu.menu("Save copy", Box::new(Save))
                            })
                    }),
            )
    }
}

/// The submenu is painted as a deferred draw outside the items container, so
/// the container's `overflow_y_scroll` clip must not hide it and its items
/// must still be hit-testable.
#[gpui_kit::test]
async fn submenu_opens_unclipped_from_a_scrollable_menu(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(480.))), |window, cx| {
        let view = cx.new(|cx| ScrollableCommands {
            focus: cx.focus_handle(),
        });
        view.read(cx).focus.clone().focus(window, cx);
        view
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("commands", cx);
        let mut menu = window.within("popup-menu");
        // `up` wraps to the last item and scrolls it into view, where the
        // pointer can reach it.
        menu.press("up", cx);
        assert!(menu.find(30usize).visible(), "{:?}", menu.find(30usize));
        menu.hover(30usize, cx);
        assert_eq!(menu.find(30usize).selected(), Some(true));
    })
    .unwrap();
    cx.wait_for(handle.into(), Duration::from_secs(1), |window, _| {
        window.try_find("submenu").is_some()
    })
    .await;
    cx.update_window(handle.into(), |_, window, cx| {
        let submenu = window.find("submenu");
        let viewport = gpui_kit::Bounds::new(Default::default(), window.viewport_size());
        assert!(submenu.visible(), "submenu is clipped: {submenu:?}");
        assert!(
            viewport.contains(&submenu.bounds().origin)
                && viewport.contains(&submenu.bounds().bottom_right()),
            "submenu {:?} is outside the window {viewport:?}",
            submenu.bounds()
        );
        let mut submenu = window.within("submenu");
        assert_eq!(submenu.find(0usize).label(), Some("Save copy"));
        submenu.click(0usize, cx);
    })
    .unwrap();
    cx.wait_for(handle.into(), Duration::from_secs(1), |window, _| {
        window.try_find("popup-menu").is_none()
    })
    .await;
}

/// 48 options in a menu that shows about five at a time, like a time picker,
/// with `checked` as the current one.
struct ScrollableOptions {
    checked: Option<usize>,
}
impl Render for ScrollableOptions {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let checked = self.checked;
        div()
            .size_full()
            .p_4()
            .child(
                Button::new("options")
                    .label("Options")
                    .dropdown_menu(move |menu, _, _| {
                        (0..48).fold(menu.scrollable(true).max_h(px(160.)), |menu, ix| {
                            menu.menu_with_check(
                                format!("Option {ix}"),
                                checked == Some(ix),
                                Box::new(Save),
                            )
                        })
                    }),
            )
    }
}

fn open_scrollable_options(checked: Option<usize>, cx: &mut TestAppContext) -> AnyWindowHandle {
    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(480.))), |_, cx| {
        cx.new(|_| ScrollableOptions { checked })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("options", cx);
    })
    .unwrap();
    handle.into()
}

/// How far the item `ix` of the open menu sits below the top of the menu.
fn menu_item_top(window: &mut Window, ix: usize) -> Pixels {
    let menu_top = window.find("popup-menu").bounds().top();
    window.within("popup-menu").find(ix).bounds().top() - menu_top
}

/// A scrollable menu opens scrolled so its checked item is the first one in
/// view, as a native picker opens on its current value, and leaves scrolling
/// to the user after that. A menu with nothing checked opens on its first item.
#[gpui_kit::test]
fn a_scrollable_menu_opens_on_its_checked_item(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let handle = open_scrollable_options(None, cx);
    let first_item_top = cx
        .update_window(handle, |_, window, cx| {
            let top = menu_item_top(window, 0);
            window.render_frame(cx);
            window.render_frame(cx);
            assert!(window.within("popup-menu").find(0usize).visible());
            assert_eq!(menu_item_top(window, 0), top);
            top
        })
        .unwrap();

    let handle = open_scrollable_options(Some(30), cx);
    cx.update_window(handle, |_, window, cx| {
        // The items are measured on the menu's first frame, and it scrolls on
        // the next one.
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        assert!(menu.find(30usize).visible(), "{:?}", menu.find(30usize));
        assert!(!menu.find(0usize).visible());
        assert_eq!(menu_item_top(window, 30), first_item_top);

        // It does not scroll back once the user scrolls it.
        window.within("popup-menu").scroll(
            30usize,
            ScrollDelta::Pixels(point(px(0.), px(60.))),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(menu_item_top(window, 30), first_item_top + px(60.));
    })
    .unwrap();
}

/// A menu of 20 items, the most that does not mark it scrollable, that opens
/// as a dropdown, as a context menu and as a submenu, with `checked` as the
/// current option.
struct ShortWindowMenus {
    checked: Option<usize>,
}
impl ShortWindowMenus {
    const LAST: usize = 19;

    fn items(menu: PopupMenu, checked: Option<usize>) -> PopupMenu {
        (0..=Self::LAST).fold(menu, |menu, ix| {
            menu.menu_with_check(format!("Item {ix}"), checked == Some(ix), Box::new(Save))
        })
    }
}
impl Render for ShortWindowMenus {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let checked = self.checked;
        div()
            .size_full()
            .p_2()
            .child(
                Button::new("dropdown")
                    .label("Dropdown")
                    .dropdown_menu(move |menu, _, _| Self::items(menu, checked)),
            )
            .child(
                Button::new("parent")
                    .label("Parent")
                    .dropdown_menu(move |menu, window, cx| {
                        menu.submenu("More", window, cx, move |menu, _, _| {
                            Self::items(menu, checked)
                        })
                    }),
            )
            .child(
                div()
                    .id("context")
                    .test_support()
                    .size_20()
                    .context_menu(move |menu, _, _| Self::items(menu, checked)),
            )
    }
}

fn open_short_window(
    height: f32,
    checked: Option<usize>,
    cx: &mut TestAppContext,
) -> AnyWindowHandle {
    let (handle, _) = common::open_window(cx, Some(size(px(750.), px(height))), |_, cx| {
        cx.new(|_| ShortWindowMenus { checked })
    });
    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
        .unwrap();
    handle.into()
}

/// The menu `id` keeps `margin` from the edges of a window it would be taller
/// than, and the wheel and the
/// keyboard both bring its last item into view.
fn assert_scrolls_to_its_last_item(
    window: &mut Window,
    id: &'static str,
    margin: Pixels,
    cx: &mut App,
) {
    const LAST: usize = ShortWindowMenus::LAST;

    window.render_frame(cx);
    let menu = window.find(id).bounds();
    let height = window.viewport_size().height;
    assert!(
        menu.top() >= margin && menu.bottom() <= height - margin,
        "{id} {menu:?} is not {margin:?} clear of the edges of a window {height:?} high"
    );
    assert!(!window.within(id).find(LAST).visible());

    let assert_last_in_view = |window: &mut Window| {
        let last = window.within(id).find(LAST);
        assert!(
            last.visible() && last.bounds().bottom() <= menu.bottom(),
            "{last:?} is not in view in {menu:?}"
        );
    };
    window.within(id).press("end", cx);
    window.render_frame(cx);
    assert_last_in_view(window);

    window.within(id).press("home", cx);
    window.render_frame(cx);
    assert!(!window.within(id).find(LAST).visible());
    window
        .within(id)
        .scroll(1usize, ScrollDelta::Pixels(point(px(0.), px(-2000.))), cx);
    window.render_frame(cx);
    assert_last_in_view(window);
}

/// A menu too short to be marked scrollable still scrolls in a window it does
/// not fit, however it was opened.
#[gpui_kit::test]
async fn a_menu_taller_than_the_window_scrolls(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let handle = open_short_window(320., None, cx);
    cx.update_window(handle, |_, window, cx| {
        window.click("dropdown", cx);
        assert_scrolls_to_its_last_item(window, "popup-menu", px(8.), cx);
    })
    .unwrap();

    let handle = open_short_window(320., None, cx);
    cx.update_window(handle, |_, window, cx| window.right_click("context", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        assert_scrolls_to_its_last_item(window, "popup-menu", px(8.), cx);
    })
    .unwrap();

    let handle = open_short_window(320., None, cx);
    cx.update_window(handle, |_, window, cx| {
        window.click("parent", cx);
        window.within("popup-menu").hover(0usize, cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(1), |window, _| {
        window.try_find("submenu").is_some()
    })
    .await;
    cx.update_window(handle, |_, window, cx| {
        window.press("right", cx);
        assert_scrolls_to_its_last_item(window, "submenu", px(4.), cx);
    })
    .unwrap();
}

/// A menu that fits the window keeps its full height, even past the half of
/// the window a scrollable menu is capped at, and has nothing to scroll.
#[gpui_kit::test]
fn a_menu_that_fits_the_window_keeps_its_height(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let heights = [700., 1400.].map(|height| {
        let handle = open_short_window(height, Some(ShortWindowMenus::LAST), cx);
        cx.update_window(handle, |_, window, cx| {
            window.click("dropdown", cx);
            window.render_frame(cx);
            window.render_frame(cx);
            let menu = window.find("popup-menu").bounds();
            let first = window.within("popup-menu").find(0usize);
            assert!(first.visible());
            let top = first.bounds().top();
            window.within("popup-menu").scroll(
                1usize,
                ScrollDelta::Pixels(point(px(0.), px(-100.))),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(window.within("popup-menu").find(0usize).bounds().top(), top);
            menu.size.height
        })
        .unwrap()
    });
    assert_eq!(heights[0], heights[1]);
    assert!(heights[0] > px(450.), "{heights:?}");
}

/// A menu that scrolls only because the window is short opens on its checked
/// item, as one marked scrollable does.
#[gpui_kit::test]
fn a_menu_taller_than_the_window_opens_on_its_checked_item(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let handle = open_short_window(320., Some(ShortWindowMenus::LAST), cx);
    cx.update_window(handle, |_, window, cx| {
        window.click("dropdown", cx);
        // Measured on the first frame, scrolled on the next one.
        window.render_frame(cx);
        window.render_frame(cx);
        let last = window.within("popup-menu").find(ShortWindowMenus::LAST);
        assert!(last.visible(), "{last:?}");
    })
    .unwrap();
}

/// Shows `menu` as all there is in a window, and sizes the window to it after
/// each of a few draws, as an application with a popup window of its own does.
/// Returns the menu's height at each draw.
fn fit_window_to_menu(
    window: AnyWindowHandle,
    draws: usize,
    cx: &mut TestAppContext,
) -> Vec<Pixels> {
    (0..draws)
        .map(|_| {
            let menu = cx
                .update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    window.find("popup-menu").bounds().size
                })
                .unwrap();
            cx.simulate_window_resize(window, menu);
            menu.height
        })
        .collect()
}

fn numbered_items(menu: PopupMenu, count: usize) -> PopupMenu {
    (0..count).fold(menu, |menu, ix| {
        menu.menu(format!("Item {ix}"), Box::new(Save))
    })
}

/// The window an application shows a menu in follows the menu, so it does not
/// limit it: the menu keeps its height, grows with its items, and is not held
/// to a window that opened shorter.
#[gpui_kit::test]
fn a_menu_in_a_window_sized_to_it_keeps_its_height(cx: &mut TestAppContext) {
    type Configure = fn(PopupMenu) -> PopupMenu;

    cx.update(gpui_kit::init);
    let menus: [(&str, Configure, bool); 3] = [
        (
            "scrollable with max_h",
            |menu| menu.scrollable(true).max_h(px(300.)),
            true,
        ),
        ("max_h", |menu| menu.max_h(px(300.)), true),
        ("neither", |menu| menu, false),
    ];
    for (name, configure, capped) in menus {
        let open = |height: f32, cx: &mut TestAppContext| {
            let (window, menu) =
                common::open_window(cx, Some(size(px(400.), px(height))), |window, cx| {
                    PopupMenu::build(window, cx, |menu, _, _| numbered_items(configure(menu), 4))
                });
            (AnyWindowHandle::from(window), menu)
        };

        let (window, menu) = open(600., cx);
        let heights = fit_window_to_menu(window, 5, cx);
        assert!(heights[0] > px(100.), "{name}: {heights:?}");
        assert_eq!(heights, [heights[0]; 5], "{name}");

        let (short, _) = open(40., cx);
        assert_eq!(fit_window_to_menu(short, 3, cx), [heights[0]; 3], "{name}");

        let rebuild = |count: usize, cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                menu.update(cx, |menu, cx| {
                    menu.rebuild(window, cx, |menu, _, _| numbered_items(menu, count))
                })
            })
            .unwrap();
            fit_window_to_menu(window, 3, cx)
        };
        let grown = rebuild(8, cx);
        assert!(grown[0] > heights[0] + px(80.), "{name}: {grown:?}");
        assert_eq!(grown, [grown[0]; 3], "{name}");

        // Only its own `max_h` stops it.
        let full = rebuild(16, cx);
        assert_eq!(full, [full[0]; 3], "{name}");
        if capped {
            assert_eq!(full[0], px(300.), "{name}");
        } else {
            assert!(full[0] > px(400.), "{name}: {full:?}");
        }
    }
}

/// Menus opened over a window, with a `max_h` taller than it.
struct TallCapMenus;
impl TallCapMenus {
    fn items(menu: PopupMenu) -> PopupMenu {
        ShortWindowMenus::items(menu.max_h(px(600.)), None)
    }
}
impl Render for TallCapMenus {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_2()
            .child(
                Button::new("dropdown")
                    .label("Dropdown")
                    .dropdown_menu(|menu, _, _| Self::items(menu)),
            )
            .child(
                Button::new("parent")
                    .label("Parent")
                    .dropdown_menu(|menu, window, cx| {
                        menu.submenu("More", window, cx, |menu, _, _| Self::items(menu))
                    }),
            )
            .child(
                div()
                    .id("context")
                    .test_support()
                    .size_20()
                    .context_menu(|menu, _, _| Self::items(menu)),
            )
    }
}

/// A `max_h` taller than the window does not let a menu opened over it run
/// past its edges.
#[gpui_kit::test]
async fn a_menu_with_a_max_h_taller_than_the_window_scrolls(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let open = |cx: &mut TestAppContext| {
        let (window, _) = common::open_window(cx, Some(size(px(750.), px(320.))), |_, cx| {
            cx.new(|_| TallCapMenus)
        });
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        AnyWindowHandle::from(window)
    };

    for trigger in ["dropdown", "context"] {
        let window = open(cx);
        cx.update_window(window, |_, window, cx| match trigger {
            "context" => window.right_click(trigger, cx),
            _ => window.click(trigger, cx),
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            assert_scrolls_to_its_last_item(window, "popup-menu", px(8.), cx);
        })
        .unwrap();
    }

    let window = open(cx);
    cx.update_window(window, |_, window, cx| {
        window.click("parent", cx);
        window.within("popup-menu").hover(0usize, cx);
    })
    .unwrap();
    assert_submenu_scrolls(window, cx).await;
}

async fn assert_submenu_scrolls(window: AnyWindowHandle, cx: &mut TestAppContext) {
    cx.wait_for(window, Duration::from_secs(1), |window, _| {
        window.try_find("submenu").is_some()
    })
    .await;
    cx.update_window(window, |_, window, cx| {
        window.press("right", cx);
        assert_scrolls_to_its_last_item(window, "submenu", px(4.), cx);
    })
    .unwrap();
}

/// A menu of 20 items as the content of an open popover.
struct MenuInPopover {
    menu: Entity<PopupMenu>,
}
impl Render for MenuInPopover {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let menu = self.menu.clone();
        div().size_full().p_2().child(
            Popover::new("popover")
                .appearance(false)
                .default_open(true)
                .trigger(Button::new("trigger").label("Open"))
                .content(move |_, _, _| menu.clone()),
        )
    }
}

/// A menu an application shows in a popover stays inside the window as a
/// dropdown does.
#[gpui_kit::test]
fn a_menu_in_a_popover_stays_inside_the_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for max_height in [None, Some(px(600.))] {
        let (window, host) =
            common::open_window(cx, Some(size(px(750.), px(320.))), |window, cx| {
                let menu = PopupMenu::build(window, cx, |menu, _, _| {
                    let menu = ShortWindowMenus::items(menu, None);
                    match max_height {
                        Some(height) => menu.max_h(height),
                        None => menu,
                    }
                });
                cx.new(|_| MenuInPopover { menu })
            });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            host.read(cx).menu.focus_handle(cx).focus(window, cx);
            window.render_frame(cx);
            assert_scrolls_to_its_last_item(window, "popup-menu", px(8.), cx);
        })
        .unwrap();
    }
}

/// A sheet is as tall as the window leaves it and does not follow the keyboard,
/// so a menu in it stops at the window's height and scrolls by itself.
#[gpui_kit::test]
fn a_menu_in_a_sheet_scrolls_to_its_highlighted_item(cx: &mut TestAppContext) {
    const LAST: usize = ShortWindowMenus::LAST;

    cx.update(gpui_kit::init);
    for max_height in [None, Some(px(600.))] {
        let (window, _) = common::open_window(cx, Some(size(px(750.), px(320.))), |_, cx| {
            cx.new(|_| gpui_kit::EmptyView)
        });
        let window = AnyWindowHandle::from(window);
        cx.update_window(window, |_, window, cx| {
            let menu = PopupMenu::build(window, cx, |menu, _, _| {
                let menu = ShortWindowMenus::items(menu, None);
                match max_height {
                    Some(height) => menu.max_h(height),
                    None => menu,
                }
            });
            let content = menu.clone();
            window.open_sheet(cx, move |sheet, _, _| sheet.child(content.clone()));
            window.render_frame(cx);
            menu.focus_handle(cx).focus(window, cx);
        })
        .unwrap();
        // Past the 150 ms entrance of the sheet.
        cx.executor().advance_clock(Duration::from_millis(160));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let menu = window.find("popup-menu").bounds();
            assert_eq!(menu.size.height, px(304.), "max_h: {max_height:?}");

            window.within("popup-menu").press("end", cx);
            window.render_frame(cx);
            let last = window.within("popup-menu").find(LAST).bounds();
            assert!(last.bottom() <= menu.bottom(), "{last:?} below {menu:?}");
        })
        .unwrap();
    }
}

/// A menu that moves between the page and a popup.
struct MovingMenu {
    menu: Entity<PopupMenu>,
    in_popup: bool,
    /// Whether the menu has another element path in the page than in the popup.
    other_path: bool,
}
impl Render for MovingMenu {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().map(|this| {
            if self.in_popup {
                this.child(
                    Positioner::corner(Anchor::TopLeft, point(px(20.), px(20.)))
                        .margin(px(8.))
                        .child(self.menu.clone()),
                )
            } else if self.other_path {
                this.child(div().id("page").child(self.menu.clone()))
            } else {
                this.child(self.menu.clone())
            }
        })
    }
}

/// The window limits a menu for as long as it is in a popup, also when the
/// menu is drawn again without what is around it.
///
/// GPUI Fast cannot tell a menu that moved to the page at the same path from
/// one drawn again on its own in the popup, so it stays limited there.
#[gpui_kit::test]
fn a_menu_is_limited_by_the_window_only_while_in_a_popup(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for other_path in [true, false] {
        let (window, host) =
            common::open_window(cx, Some(size(px(750.), px(320.))), |window, cx| {
                let menu =
                    PopupMenu::build(window, cx, |menu, _, _| ShortWindowMenus::items(menu, None));
                cx.new(|_| MovingMenu {
                    menu,
                    in_popup: false,
                    other_path,
                })
            });
        let window = AnyWindowHandle::from(window);
        let menu = host.read_with(cx, |host, _| host.menu.clone());

        let back_in_page = if cfg!(feature = "gpui-fast") && !other_path {
            304.
        } else {
            566.
        };
        for (in_popup, height) in [
            (false, 566.),
            (true, 304.),
            (false, back_in_page),
            (true, 304.),
        ] {
            host.update(cx, |host, cx| {
                host.in_popup = in_popup;
                cx.notify();
            });
            let height_now = |cx: &mut TestAppContext| {
                cx.update_window(window, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.find("popup-menu").bounds().size.height
                })
                .unwrap()
            };
            // GPUI Fast knows the menu's room from its first draw.
            height_now(cx);
            for _ in 0..3 {
                menu.update(cx, |_, cx| cx.notify());
                assert_eq!(
                    height_now(cx),
                    px(height),
                    "in a popup: {in_popup}, other path: {other_path}"
                );
            }
        }
    }
}

/// A view with a menu in it, drawn on its own when only the menu changes.
struct MenuPanel {
    menu: Entity<PopupMenu>,
}
impl Render for MenuPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().child(self.menu.clone())
    }
}

/// A page that shows a panel in a popover, or nothing for a dialog to go over.
struct PanelHost {
    panel: Entity<MenuPanel>,
    popover: bool,
}
impl Render for PanelHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let panel = self.panel.clone();
        div().size_full().when(self.popover, |this| {
            this.child(
                Popover::new("popover")
                    .default_open(true)
                    .trigger(Button::new("trigger").label("Open"))
                    .content(move |_, _, _| panel.clone()),
            )
        })
    }
}

/// A menu in a popover or a dialog is still limited when only it is drawn again.
#[gpui_kit::test]
fn a_menu_drawn_again_in_a_library_popup_is_limited_by_the_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for popover in [true, false] {
        let (window, host) =
            common::open_window(cx, Some(size(px(750.), px(320.))), |window, cx| {
                let menu =
                    PopupMenu::build(window, cx, |menu, _, _| ShortWindowMenus::items(menu, None));
                let panel = cx.new(|_| MenuPanel { menu });
                cx.new(|_| PanelHost { panel, popover })
            });
        let window = AnyWindowHandle::from(window);
        let panel = host.read_with(cx, |host, _| host.panel.clone());
        let menu = panel.read_with(cx, |panel, _| panel.menu.clone());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            if !popover {
                window.open_dialog(cx, move |dialog, _, _| dialog.child(panel.clone()));
            }
            window.render_frame(cx);
            window.render_frame(cx);
        })
        .unwrap();
        for _ in 0..3 {
            menu.update(cx, |_, cx| cx.notify());
            cx.update_window(window, |_, window, cx| {
                window.draw(cx).clear(cx);
                let menu = window.find("popup-menu");
                assert_eq!(menu.bounds().size.height, px(304.), "popover: {popover}");
            })
            .unwrap();
        }
    }
}

/// Where [`LateMenuHost`] puts its panel.
#[derive(Clone, Copy, Debug, PartialEq)]
enum LateMenuPlace {
    Page,
    Popup,
    DeferredPopup,
    Sheet,
}

/// A view that shows its menu later, on its own.
struct LateMenuPanel {
    menu: Option<Entity<PopupMenu>>,
}
impl Render for LateMenuPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(160.)).h(px(700.)).children(self.menu.clone())
    }
}

struct LateMenuHost {
    panel: Entity<LateMenuPanel>,
    place: LateMenuPlace,
    renders: usize,
}
impl Render for LateMenuHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let popup = || {
            Positioner::corner(Anchor::TopLeft, point(px(20.), px(20.)))
                .margin(px(8.))
                .child(self.panel.clone())
        };
        div().size_full().map(|this| match self.place {
            LateMenuPlace::Page => this.child(self.panel.clone()),
            LateMenuPlace::Popup => this.child(popup()),
            LateMenuPlace::DeferredPopup => this.child(deferred(popup())),
            LateMenuPlace::Sheet => this,
        })
    }
}

/// Runs what waits for the next frame, then draws it. Returns how much waited.
fn next_frame(window: AnyWindowHandle, cx: &mut TestAppContext) -> usize {
    cx.update_window(window, |_, window, cx| {
        let waiting = window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
        waiting
    })
    .unwrap()
}

/// A menu that a view in an open popup shows later is limited without a change
/// in anything else. GPUI Fast may draw only that view, so the menu asks for one
/// frame of the whole window each time it appears. A menu that knows it is
/// limited does not ask.
#[gpui_kit::test]
fn a_menu_shown_later_in_an_open_popup_is_limited_by_the_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (place, height, renders_of_host) in [
        (LateMenuPlace::Page, 566., [1, 1]),
        (LateMenuPlace::Popup, 304., [1, 1]),
        // Drawn with its host anyway, twice as its room is measured.
        (LateMenuPlace::DeferredPopup, 304., [2, 1]),
        (LateMenuPlace::Sheet, 304., [0, 0]),
    ] {
        let (window, host) = common::open_window(cx, Some(size(px(750.), px(320.))), |_, cx| {
            let panel = cx.new(|_| LateMenuPanel { menu: None });
            cx.new(|_| LateMenuHost {
                panel,
                place,
                renders: 0,
            })
        });
        let window = AnyWindowHandle::from(window);
        let panel = host.read_with(cx, |host, _| host.panel.clone());
        if place == LateMenuPlace::Sheet {
            let panel = panel.clone();
            cx.update_window(window, |_, window, cx| {
                window.open_sheet(cx, move |sheet, _, _| sheet.child(panel.clone()));
                window.render_frame(cx);
            })
            .unwrap();
            // Past the 150 ms entrance of the sheet.
            cx.executor().advance_clock(Duration::from_millis(160));
        }
        for _ in 0..4 {
            next_frame(window, cx);
        }

        let menu = cx
            .update_window(window, |_, window, cx| {
                PopupMenu::build(window, cx, |menu, _, _| ShortWindowMenus::items(menu, None))
            })
            .unwrap();
        for opening in 0..2 {
            let renders = host.read_with(cx, |host, _| host.renders);
            panel.update(cx, |panel, cx| {
                panel.menu = Some(menu.clone());
                cx.notify();
            });
            for _ in 0..5 {
                next_frame(window, cx);
            }
            assert_eq!(next_frame(window, cx), 0, "{place:?} waits for more frames");
            if cfg!(feature = "gpui-fast") {
                let whole = host.read_with(cx, |host, _| host.renders) - renders;
                assert_eq!(
                    whole, renders_of_host[opening],
                    "{place:?}, opening {opening}"
                );
            }
            cx.update_window(window, |_, window, _| {
                let menu = window.find("popup-menu").bounds();
                assert_eq!(menu.size.height, px(height), "{place:?}, {opening}");
            })
            .unwrap();

            panel.update(cx, |panel, cx| {
                panel.menu = None;
                cx.notify();
            });
            next_frame(window, cx);
        }

        // The menu, then the window, is gone before the frame it asked for.
        for close_window in [false, true] {
            panel.update(cx, |panel, cx| {
                panel.menu = Some(menu.clone());
                cx.notify();
            });
            if close_window {
                cx.update_window(window, |_, window, _| window.remove_window())
                    .unwrap();
                cx.run_until_parked();
                continue;
            }
            panel.update(cx, |panel, cx| {
                panel.menu = None;
                cx.notify();
            });
            for _ in 0..3 {
                next_frame(window, cx);
            }
            assert_eq!(next_frame(window, cx), 0, "{place:?}");
        }
    }
}

/// A page that builds a new menu on every render.
struct RebuiltMenu;
impl Render for RebuiltMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().child(PopupMenu::build(window, cx, |menu, _, _| {
            ShortWindowMenus::items(menu, None)
        }))
    }
}

/// The frame that a new menu asks for builds another new menu, which must not
/// ask again.
#[gpui_kit::test]
fn a_menu_built_on_every_render_does_not_draw_the_window_without_end(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (window, _) = common::open_window(cx, Some(size(px(750.), px(320.))), |_, cx| {
        cx.new(|_| RebuiltMenu)
    });
    for _ in 0..4 {
        next_frame(window.into(), cx);
    }
    for _ in 0..3 {
        assert_eq!(next_frame(window.into(), cx), 0);
    }
}

/// A menu drawn as a cached view, in a popover or in a `Positioner` of the
/// application's own.
struct CachedMenu {
    menu: Entity<PopupMenu>,
    popover: bool,
}
impl Render for CachedMenu {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let style = StyleRefinement::default().w(px(160.)).h(px(700.));
        let menu = AnyView::from(self.menu.clone());
        div().size_full().map(|this| {
            if self.popover {
                this.child(
                    Popover::new("popover")
                        .default_open(true)
                        .trigger(Button::new("trigger").label("Open"))
                        .content(move |_, _, _| menu.clone().cached(style.clone())),
                )
            } else {
                this.child(
                    Positioner::corner(Anchor::TopLeft, point(px(20.), px(20.)))
                        .margin(px(8.))
                        .child(menu.cached(style)),
                )
            }
        })
    }
}

/// A cached view renders as it is prepainted, later than what is around it.
#[gpui_kit::test]
fn a_cached_menu_in_a_popup_is_limited_by_the_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for popover in [false, true] {
        let (window, host) =
            common::open_window(cx, Some(size(px(750.), px(320.))), |window, cx| {
                let menu =
                    PopupMenu::build(window, cx, |menu, _, _| ShortWindowMenus::items(menu, None));
                cx.new(|_| CachedMenu { menu, popover })
            });
        let menu = host.read_with(cx, |host, _| host.menu.clone());
        // A popover opens on its second frame, and GPUI Fast knows the menu's
        // room from its first draw.
        cx.update_window(window.into(), |_, window, cx| {
            for _ in 0..3 {
                window.render_frame(cx);
            }
        })
        .unwrap();
        for frame in 0..3 {
            menu.update(cx, |_, cx| cx.notify());
            cx.update_window(window.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                let height = window.find("popup-menu").bounds().size.height;
                assert_eq!(height, px(304.), "popover: {popover}, frame {frame}");
            })
            .unwrap();
        }
    }
}

/// A menu that is part of the page.
struct MenuInPage {
    menu: Entity<PopupMenu>,
}
impl Render for MenuInPage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .child(div().w_40().child(self.menu.clone()))
    }
}

/// A submenu is placed over the window whatever shows its parent, so it stays
/// inside.
#[gpui_kit::test]
async fn a_submenu_of_a_menu_in_the_page_stays_inside_the_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (window, page) = common::open_window(cx, Some(size(px(750.), px(320.))), |window, cx| {
        let menu = PopupMenu::build(window, cx, |menu, window, cx| {
            menu.submenu("More", window, cx, |menu, _, _| TallCapMenus::items(menu))
        });
        cx.new(|_| MenuInPage { menu })
    });
    let window = AnyWindowHandle::from(window);
    cx.update_window(window, |_, window, cx| {
        page.read(cx).menu.focus_handle(cx).focus(window, cx);
        window.render_frame(cx);
        window.within("popup-menu").hover(0usize, cx);
    })
    .unwrap();
    assert_submenu_scrolls(window, cx).await;
}

/// 48 commands behind a context menu that shows about five at a time, with
/// `checked` as a toggle that is on.
struct CheckedCommands {
    checked: usize,
}
impl Render for CheckedCommands {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let checked = self.checked;
        div()
            .id("commands")
            .test_support()
            .size_full()
            .context_menu(move |menu, _, _| {
                (0..48).fold(menu.scrollable(true).max_h(px(160.)), |menu, ix| {
                    menu.menu_with_check(format!("Command {ix}"), ix == checked, Box::new(Save))
                })
            })
    }
}

/// A context menu holds commands, and its checks show toggles rather than a
/// current value, so it opens on its first command however far down a checked
/// one is.
#[gpui_kit::test]
fn a_scrollable_context_menu_opens_on_its_first_item(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(480.))), |_, cx| {
        cx.new(|_| CheckedCommands { checked: 46 })
    });
    let handle: AnyWindowHandle = handle.into();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click("commands", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let top = menu_item_top(window, 0);
        // A picker scrolls to its checked item by now.
        window.render_frame(cx);
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        assert!(menu.find(0usize).visible(), "{:?}", menu.find(0usize));
        assert!(!menu.find(46usize).visible());
        assert_eq!(menu_item_top(window, 0), top);
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_menu_bar_title_is_a_menu_item_that_says_whether_it_is_open(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| {
        GlobalState::global_mut(cx).set_app_menus(vec![Menu::new("File").owned()]);
    });
    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(480.))), |_, cx| {
        cx.new(|cx| CheckedMenuBar {
            menu_bar: AppMenuBar::new(cx),
        })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("menu").role(), Some(Role::MenuItem));
        assert_eq!(window.find("menu").expanded(), Some(false));
        window.click("menu", cx);
        window.render_frame(cx);
        assert_eq!(window.find("menu").expanded(), Some(true));
    })
    .unwrap();
}

/// A context menu whose first command opens a submenu of 48 commands that
/// shows about five at a time, with `checked` as a toggle that is on.
struct CheckedSubmenuCommands {
    checked: usize,
}
impl Render for CheckedSubmenuCommands {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let checked = self.checked;
        div()
            .id("commands")
            .test_support()
            .size_full()
            .context_menu(move |menu, window, cx| {
                menu.submenu("More", window, cx, move |menu, _, _| {
                    (0..48).fold(menu.scrollable(true).max_h(px(160.)), |menu, ix| {
                        menu.menu_with_check(format!("Command {ix}"), ix == checked, Box::new(Save))
                    })
                })
            })
    }
}

/// A submenu of a context menu holds commands too, so it opens on its first
/// command rather than jumping to a checked one.
#[gpui_kit::test]
async fn a_scrollable_context_submenu_opens_on_its_first_item(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(480.))), |_, cx| {
        cx.new(|_| CheckedSubmenuCommands { checked: 46 })
    });
    let handle: AnyWindowHandle = handle.into();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click("commands", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").hover(0usize, cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(1), |window, _| {
        window.try_find("submenu").is_some()
    })
    .await;
    cx.update_window(handle, |_, window, cx| {
        // A picker scrolls to its checked item by now.
        window.render_frame(cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let submenu = window.within("submenu");
        assert!(submenu.find(0usize).visible(), "{:?}", submenu.find(0usize));
        assert!(!submenu.find(46usize).visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn an_open_menu_bar_menu_survives_a_reload(cx: &mut TestAppContext) {
    let set_menu = |item: &'static str, cx: &mut App| {
        let menu = Menu::new("File").items([MenuItem::action(item, Save)]);
        GlobalState::global_mut(cx).set_app_menus(vec![menu.owned()]);
    };
    cx.update(gpui_kit::init);
    cx.update(|cx| set_menu("Save", cx));
    let (handle, view) = common::open_window(cx, Some(size(px(640.), px(480.))), |_, cx| {
        cx.new(|cx| CheckedMenuBar {
            menu_bar: AppMenuBar::new(cx),
        })
    });
    let menu_bar = view.read_with(cx, |view, _| view.menu_bar.clone());
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("menu", cx);
        window.render_frame(cx);

        set_menu("Save all", cx);
        menu_bar.update(cx, |menu_bar, cx| menu_bar.reload(cx));
        window.render_frame(cx);
        assert!(
            window
                .within("popup-menu")
                .try_find_by_label("Save")
                .is_some()
        );

        window.click("menu", cx);
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
        window.click("menu", cx);
        window.render_frame(cx);
        assert!(
            window
                .within("popup-menu")
                .try_find_by_label("Save all")
                .is_some()
        );
    })
    .unwrap();
}

/// A menu bar whose only menu has 48 commands, with `checked` as a toggle
/// that is on. The menu grows past the item count that makes a menu scroll.
struct CheckedMenuBar {
    menu_bar: Entity<AppMenuBar>,
}
impl Render for CheckedMenuBar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.menu_bar.clone())
    }
}

/// A menu bar menu holds commands, and its checks show toggles, so it opens
/// on its first command, as native menu bar menus do.
#[gpui_kit::test]
fn a_long_menu_bar_menu_opens_on_its_first_item(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| {
        let items: Vec<_> = (0..48)
            .map(|ix| MenuItem::action(format!("Command {ix}"), Save).checked(ix == 46))
            .collect();
        let menu = Menu::new("View").items(items);
        GlobalState::global_mut(cx).set_app_menus(vec![menu.owned()]);
    });

    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(480.))), |_, cx| {
        cx.new(|cx| CheckedMenuBar {
            menu_bar: AppMenuBar::new(cx),
        })
    });
    let handle: AnyWindowHandle = handle.into();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("menu", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let top = menu_item_top(window, 0);
        // A picker scrolls to its checked item by now.
        window.render_frame(cx);
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        assert!(menu.find(0usize).visible(), "{:?}", menu.find(0usize));
        assert!(!menu.find(46usize).visible());
        assert_eq!(menu_item_top(window, 0), top);
    })
    .unwrap();
}

/// A menu bar menu too short to be marked scrollable stays inside a window it
/// does not fit.
#[gpui_kit::test]
fn a_menu_bar_menu_taller_than_the_window_scrolls(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| {
        let items: Vec<_> = (0..=ShortWindowMenus::LAST)
            .map(|ix| MenuItem::action(format!("Item {ix}"), Save))
            .collect();
        let menu = Menu::new("View").items(items);
        GlobalState::global_mut(cx).set_app_menus(vec![menu.owned()]);
    });

    let (window, _) = common::open_window(cx, Some(size(px(640.), px(320.))), |_, cx| {
        cx.new(|cx| CheckedMenuBar {
            menu_bar: AppMenuBar::new(cx),
        })
    });
    let window = AnyWindowHandle::from(window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("menu", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        // Its popup sits 4px lower than the 8px margin puts it.
        assert_scrolls_to_its_last_item(window, "popup-menu", px(4.), cx);
    })
    .unwrap();
}

struct FocusedMenuBar {
    menu_bar: Entity<AppMenuBar>,
    focus: FocusHandle,
}

impl Render for FocusedMenuBar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.menu_bar.clone()).child(
            div()
                .track_focus(&self.focus)
                .on_action(|_: &Save, _, _| {}),
        )
    }
}

#[gpui_kit::test]
fn a_menu_bar_disables_what_nothing_handles(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| {
        cx.on_action(|_: &Copy, _| {});
        let menu = Menu::new("File").items([
            MenuItem::action("Focused", Save),
            MenuItem::action("Global", Copy),
            MenuItem::action("Unhandled", Unavailable),
        ]);
        GlobalState::global_mut(cx).set_app_menus(vec![menu.owned()]);
    });
    for focused in [true, false] {
        let (handle, _) = common::open_window(cx, Some(size(px(640.), px(480.))), |window, cx| {
            cx.new(|cx| {
                let focus = cx.focus_handle();
                if focused {
                    focus.focus(window, cx);
                }
                FocusedMenuBar {
                    menu_bar: AppMenuBar::new(cx),
                    focus,
                }
            })
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("menu", cx);
            window.render_frame(cx);
            let menu = window.within("popup-menu");
            assert_eq!(menu.find_by_label("Focused").disabled(), None);
            assert_eq!(menu.find_by_label("Global").disabled(), None);
            assert_eq!(
                menu.find_by_label("Unhandled").disabled(),
                focused.then_some(true)
            );
        })
        .unwrap();
    }
}

struct TitleBarMenuBar {
    menu_bar: Entity<AppMenuBar>,
    focus: FocusHandle,
}

impl Render for TitleBarMenuBar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(
                div()
                    .on_action(|_: &Save, _, _| {})
                    .child(self.menu_bar.clone()),
            )
            .child(div().track_focus(&self.focus))
    }
}

#[gpui_kit::test]
fn a_menu_bar_item_is_the_same_after_moving_from_another_menu(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| {
        let menus = ["File", "Edit"].map(|name| {
            let item = MenuItem::action("Title bar only", Save);
            Menu::new(name).items([item]).owned()
        });
        GlobalState::global_mut(cx).set_app_menus(menus.into());
    });
    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(480.))), |window, cx| {
        cx.new(|cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            TitleBarMenuBar {
                menu_bar: AppMenuBar::new(cx),
                focus,
            }
        })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.within(0usize).click("menu", cx);
        window.render_frame(cx);
        let item = window.within("popup-menu").find_by_label("Title bar only");
        assert_eq!(item.disabled(), Some(true), "opened directly");

        window.press("right", cx);
        window.render_frame(cx);
        let item = window.within("popup-menu").find_by_label("Title bar only");
        assert_eq!(item.disabled(), Some(true), "after moving to the next menu");
    })
    .unwrap();
}

struct FocusMovingMenuBar {
    menu_bar: Entity<AppMenuBar>,
    editor: FocusHandle,
    search: FocusHandle,
}

impl Render for FocusMovingMenuBar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let search = self.search.clone();
        div()
            .size_full()
            .child(self.menu_bar.clone())
            .child(
                div()
                    .track_focus(&self.editor)
                    .on_action(|_: &Save, _, _| {})
                    .on_action(move |_: &Copy, window, cx| search.focus(window, cx)),
            )
            .child(div().track_focus(&self.search))
    }
}

/// A command such as Find moves the focus to its search box, and it stays there.
#[gpui_kit::test]
fn a_menu_bar_keeps_the_focus_where_its_command_moved_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| {
        let menu = Menu::new("Edit").items([
            MenuItem::action("Stays", Save),
            MenuItem::action("Moves", Copy),
        ]);
        GlobalState::global_mut(cx).set_app_menus(vec![menu.owned()]);
    });
    for (item, moves) in [(0usize, false), (1usize, true)] {
        let (handle, view) =
            common::open_window(cx, Some(size(px(640.), px(480.))), |window, cx| {
                cx.new(|cx| {
                    let editor = cx.focus_handle();
                    editor.focus(window, cx);
                    FocusMovingMenuBar {
                        menu_bar: AppMenuBar::new(cx),
                        editor,
                        search: cx.focus_handle(),
                    }
                })
            });
        let handle: AnyWindowHandle = handle.into();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("menu", cx);
            window.render_frame(cx);
            window.within("popup-menu").click(item, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("popup-menu").is_none(), "item {item}");
            let view = view.read(cx);
            let expected = if moves { &view.search } else { &view.editor };
            assert_eq!(window.focused(cx).as_ref(), Some(expected), "item {item}");
        })
        .unwrap();
    }
}

struct ContextMenuInputs {
    source: Entity<TextareaState>,
    other: Entity<InputState>,
    action_target: Option<FocusHandle>,
}

impl Render for ContextMenuInputs {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let action_target = self.action_target.clone();
        div()
            .size_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .id("source-menu")
                    .w(px(320.))
                    .child(Textarea::new(&self.source).h(px(120.)))
                    .context_menu(move |menu, window, cx| {
                        menu.when_some(action_target.clone(), |menu, target| {
                            menu.action_context(target)
                        })
                        .menu("Copy", Box::new(Copy))
                        .submenu("More", window, cx, |menu, _, _| {
                            menu.menu("Copy", Box::new(Copy))
                                .menu("Select all", Box::new(SelectAll))
                        })
                    }),
            )
            .child(Input::new(&self.other).id("other-input").w(px(320.)))
            .child(
                div()
                    .id("unrelated-menu")
                    .test_support()
                    .w(px(120.))
                    .h(px(40.))
                    .child("Other commands")
                    .context_menu(|menu, _, _| {
                        menu.item(PopupMenuItem::new("Other").on_click(|_, _, _| {}))
                    }),
            )
    }
}

fn assert_selection_menu(
    source: &Entity<TextareaState>,
    other: &Entity<InputState>,
    window: &mut Window,
    cx: &mut App,
) {
    // The first opening frame can still have laid out the input before the
    // menu takes focus. Always check a subsequent frame as well.
    window.render_frame(cx);
    assert_eq!(window.find("popup-menu").focused(), Some(true));
    assert!(!source.focus_handle(cx).is_focused(window));
    assert!(source.read(cx).has_selection_focus(window, cx));
    assert_eq!(source.read(cx).selected_range(), 6..10);
    assert!(!other.read(cx).has_selection_focus(window, cx));
    assert_eq!(other.read(cx).selected_range(), 0..5);
}

fn press_context_menu_key(handle: AnyWindowHandle, key: &str, cx: &mut TestAppContext) {
    let keystroke = cx.update(|cx| Keystroke::parse_with_os(key, cx.platform_info().os).unwrap());
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(
            KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }
            .to_platform_input(),
            cx,
        );
    })
    .unwrap();
    // Native key-down and key-up arrive in separate app updates. Process the
    // dismissal subscription before key-up can redraw and refocus the menu.
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn context_menu_preserves_only_its_inputs_selection_and_keyboard_actions(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, inputs) = common::open_window(cx, Some(size(px(640.), px(480.))), |window, cx| {
        cx.new(|cx| ContextMenuInputs {
            source: cx.new(|cx| TextareaState::new(window, cx).context_menu(false)),
            other: cx.new(|cx| InputState::new(window, cx)),
            action_target: None,
        })
    });
    let (source, other) = inputs.read_with(cx, |inputs, _| {
        (inputs.source.clone(), inputs.other.clone())
    });
    let source_id = ("input", source.entity_id());
    cx.update_window(handle.into(), |_, window, cx| {
        window.activate_window();
        window.click("other-input", cx);
        window.input("other", cx);
        window.press("secondary-a", cx);
        window.click(source_id, cx);
        window.input("alpha\ncopy", cx);
        for _ in 0..4 {
            window.press("shift-left", cx);
        }
    })
    .unwrap();
    cx.run_until_parked();

    // First use automatic ownership, then an explicit action target for Copy.
    for explicit_target in [false, true] {
        inputs.update(cx, |inputs, cx| {
            inputs.action_target = explicit_target.then(|| source.focus_handle(cx));
            cx.notify();
        });
        cx.update_window(handle.into(), |_, window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("stale".into()));
            window.right_click(source_id, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            assert_selection_menu(&source, &other, window, cx);
            if !explicit_target {
                // Replace the menu at a point inside the same input, outside
                // the old menu's bounds.
                let position = source.read(cx).input_bounds().origin + point(px(4.), px(4.));
                window.dispatch_event(
                    MouseDownEvent {
                        button: MouseButton::Right,
                        position,
                        click_count: 1,
                        first_mouse: false,
                        modifiers: Default::default(),
                    }
                    .to_platform_input(),
                    cx,
                );
                window.dispatch_event(
                    MouseUpEvent {
                        button: MouseButton::Right,
                        position,
                        click_count: 1,
                        modifiers: Default::default(),
                    }
                    .to_platform_input(),
                    cx,
                );
            }
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            assert_selection_menu(&source, &other, window, cx);
            window.press("down", cx);
            assert_eq!(
                window.within("popup-menu").find(0usize).selected(),
                Some(true)
            );
            if !explicit_target {
                window.press("down", cx);
                window.press("right", cx);
                assert_eq!(
                    window.within("submenu").find("popup-menu").focused(),
                    Some(true)
                );
                assert!(source.read(cx).has_selection_focus(window, cx));
            }
        })
        .unwrap();
        press_context_menu_key(
            handle.into(),
            if explicit_target { "enter" } else { "escape" },
            cx,
        );
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("popup-menu").is_none());
            assert!(
                source.focus_handle(cx).is_focused(window),
                "focus must return to the source after explicit_target={explicit_target}: focused={:?}, source={:?}",
                window.focused(cx),
                source.focus_handle(cx),
            );
            assert_eq!(source.read(cx).selected_range(), 6..10);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(if explicit_target { "copy" } else { "stale" })
            );
        })
        .unwrap();
    }

    cx.update_window(handle.into(), |_, window, cx| {
        window.right_click("unrelated-menu", cx)
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("popup-menu").focused(), Some(true));
        assert!(!source.read(cx).has_selection_focus(window, cx));
        assert!(!other.read(cx).has_selection_focus(window, cx));
    })
    .unwrap();
    press_context_menu_key(handle.into(), "escape", cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.right_click(source_id, cx)
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_selection_menu(&source, &other, window, cx);
        window.hover("other-input", cx);
        let position = window.find("other-input").bounds().center();
        window.dispatch_event(
            MouseDownEvent {
                button: MouseButton::Left,
                position,
                click_count: 1,
                first_mouse: false,
                modifiers: Default::default(),
            }
            .to_platform_input(),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        let position = window.find("other-input").bounds().center();
        window.dispatch_event(
            MouseUpEvent {
                button: MouseButton::Left,
                position,
                click_count: 1,
                modifiers: Default::default(),
            }
            .to_platform_input(),
            cx,
        );
        window.press("secondary-a", cx);
        window.input("destination", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
        assert_eq!(window.find("other-input").focused(), Some(true));
        assert_eq!(other.read(cx).value().as_ref(), "destination");
        assert_eq!(source.read(cx).value().as_ref(), "alpha\ncopy");
        assert!(!source.read(cx).has_selection_focus(window, cx));
    })
    .unwrap();
}

#[gpui_kit::test]
fn right_click_on_unfocused_input_keeps_selection(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, inputs) = common::open_window(cx, Some(size(px(640.), px(480.))), |window, cx| {
        cx.new(|cx| ContextMenuInputs {
            source: cx.new(|cx| TextareaState::new(window, cx).context_menu(false)),
            other: cx.new(|cx| InputState::new(window, cx)),
            action_target: None,
        })
    });
    let source = inputs.read_with(cx, |inputs, _| inputs.source.clone());
    let source_id = ("input", source.entity_id());
    cx.update_window(handle.into(), |_, window, cx| {
        source.update(cx, |state, cx| {
            state.set_value("alpha\ncopy", window, cx);
            state.set_selected_range(6..10, cx);
        });
        window.click("other-input", cx);
        window.render_frame(cx);
        assert!(!source.focus_handle(cx).is_focused(window));
        window.right_click(source_id, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("popup-menu").focused(), Some(true));
        assert_eq!(source.read(cx).selected_range(), 6..10);
        assert!(
            source.read(cx).has_selection_focus(window, cx),
            "the newly focused input was missed by ContextMenu ownership lookup"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn submenu_select_all_uses_the_parent_input_action_target(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, inputs) = common::open_window(cx, Some(size(px(640.), px(480.))), |window, cx| {
        cx.new(|cx| ContextMenuInputs {
            source: cx.new(|cx| TextareaState::new(window, cx).context_menu(false)),
            other: cx.new(|cx| InputState::new(window, cx)),
            action_target: None,
        })
    });
    let (source, other) = inputs.read_with(cx, |inputs, _| {
        (inputs.source.clone(), inputs.other.clone())
    });
    let source_id = ("input", source.entity_id());
    inputs.update(cx, |inputs, cx| {
        inputs.action_target = Some(source.focus_handle(cx));
        cx.notify();
    });
    cx.update_window(handle.into(), |_, window, cx| {
        source.update(cx, |state, cx| {
            state.set_value("alpha\ncopy", window, cx);
            state.set_selected_range(6..10, cx);
        });
        window.click("other-input", cx);
        window.input("other", cx);
        window.right_click(source_id, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("down", cx);
        window.press("down", cx);
        window.press("right", cx);
        window
            .within("submenu")
            .within("popup-menu")
            .hover(1usize, cx);
    })
    .unwrap();
    cx.run_until_parked();
    // Native pointer events run in separate app updates. Let dismissal
    // subscriptions run before another frame can refocus the open menu.
    cx.update_window(handle.into(), |_, window, cx| {
        let position = window
            .within("submenu")
            .within("popup-menu")
            .find(1usize)
            .bounds()
            .center();
        window.dispatch_event(
            MouseDownEvent {
                button: MouseButton::Left,
                position,
                click_count: 1,
                first_mouse: false,
                modifiers: Default::default(),
            }
            .to_platform_input(),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        let position = window
            .within("submenu")
            .within("popup-menu")
            .find(1usize)
            .bounds()
            .center();
        window.dispatch_event(
            MouseUpEvent {
                button: MouseButton::Left,
                position,
                click_count: 1,
                modifiers: Default::default(),
            }
            .to_platform_input(),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
        assert_eq!(source.read(cx).selected_range(), 0..10);
        assert_eq!(source.read(cx).value().as_ref(), "alpha\ncopy");
        assert_eq!(other.read(cx).value().as_ref(), "other");
        assert!(source.focus_handle(cx).is_focused(window));
    })
    .unwrap();
}

/// Pointing at another item closes a submenu the keyboard had entered, so the
/// parent menu must take focus back for its keys to keep working.
#[gpui_kit::test]
fn hovering_away_from_a_keyboard_entered_submenu_refocuses_its_parent(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, inputs) = common::open_window(cx, Some(size(px(640.), px(480.))), |window, cx| {
        cx.new(|cx| ContextMenuInputs {
            source: cx.new(|cx| TextareaState::new(window, cx).context_menu(false)),
            other: cx.new(|cx| InputState::new(window, cx)),
            action_target: None,
        })
    });
    let source_id = inputs.read_with(cx, |inputs, _| ("input", inputs.source.entity_id()));
    let mut press = Point::default();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        press = window.find(source_id).bounds().center();
        window.right_click(source_id, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("down", cx);
        window.press("down", cx);
        // There is room on the right, so the submenu opens there.
        window.press("right", cx);
        window.render_frame(cx);
        assert_eq!(
            window.within("submenu").find("popup-menu").focused(),
            Some(true)
        );

        // The menu opens at the press, so its first item lies just below it.
        let parent = window
            .find_all("popup-menu")
            .into_iter()
            .map(|menu| menu.bounds())
            .find(|bounds| bounds.contains(&(press + point(px(8.), px(8.)))))
            .unwrap();
        let first_item = window
            .find_all(0usize)
            .into_iter()
            .map(|item| item.bounds())
            .find(|bounds| parent.contains(&bounds.center()))
            .unwrap();
        window.dispatch_event(
            MouseMoveEvent {
                position: first_item.center(),
                pressed_button: None,
                modifiers: Default::default(),
            }
            .to_platform_input(),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("submenu").is_none());
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
    })
    .unwrap();
}

struct LongPressMenus {
    input: Entity<InputState>,
    text: Entity<TextViewState>,
}

impl Render for LongPressMenus {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .id("row")
                    .test_support()
                    .w(px(320.))
                    .h(px(40.))
                    .child("Long press me")
                    .context_menu(|menu, _, _| menu.menu("Copy", Box::new(Copy))),
            )
            .child(
                div()
                    .w(px(320.))
                    .child(Input::new(&self.input).id("row-input"))
                    .context_menu(|menu, _, _| menu.menu("Copy", Box::new(Copy))),
            )
            .child(
                div()
                    .id("text-row")
                    .test_support()
                    .w(px(320.))
                    .h(px(80.))
                    .child(TextView::new(&self.text).selectable(true))
                    .context_menu(|menu, _, _| menu.menu("Copy", Box::new(Copy))),
            )
    }
}

fn long_press(window: &mut Window, cx: &mut App, position: Point<Pixels>) {
    for phase in [TouchPhase::Started, TouchPhase::Ended] {
        window.dispatch_event(
            LongPressEvent {
                phase,
                start_position: position,
                position,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    }
}

fn long_press_menus(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<LongPressMenus>) {
    cx.update(gpui_kit::init);
    common::open_window(cx, Some(size(px(640.), px(480.))), |window, cx| {
        cx.new(|cx| LongPressMenus {
            input: cx.new(|cx| InputState::new(window, cx).default_value("quick select")),
            text: cx.new(|cx| TextViewState::markdown("quick select", cx)),
        })
    })
}

/// A finger has no right button, so a long press opens the same menu.
#[gpui_kit::test]
fn long_press_opens_the_context_menu(cx: &mut TestAppContext) {
    let (handle, _) = long_press_menus(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let row = window.find("row").bounds();
        long_press(window, cx, row.center());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
    })
    .unwrap();
}

/// An input inside the trigger keeps its own long press.
#[gpui_kit::test]
fn long_press_on_an_input_in_a_context_menu_trigger_selects(cx: &mut TestAppContext) {
    let (handle, view) = long_press_menus(cx);
    let input = view.read_with(cx, |view, _| view.input.clone());
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let bounds = window.find("row-input").bounds();
        long_press(
            window,
            cx,
            point(bounds.left() + px(24.), bounds.center().y),
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(input.read(cx).selected_range(), 0..5);
        assert!(window.try_find("popup-menu").is_none());
    })
    .unwrap();
}

/// Window-level text selection takes priority over the trigger's menu.
#[gpui_kit::test]
fn long_press_on_text_in_a_context_menu_trigger_selects(cx: &mut TestAppContext) {
    let (handle, _) = long_press_menus(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let bounds = window.find("text-row").bounds();
        long_press(
            window,
            cx,
            point(bounds.left() + px(24.), bounds.top() + px(10.)),
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            gpui_kit::base::TextSelection::selected_text(window, cx).trim(),
            "quick"
        );
        assert!(gpui_kit::base::TextSelection::touch_selection(window, cx).is_some());
        assert!(window.try_find("popup-menu").is_none());
    })
    .unwrap();
}

/// Blank space in a selectable text row still opens the object's menu.
#[gpui_kit::test]
fn long_press_on_blank_space_in_a_text_trigger_opens_the_menu(cx: &mut TestAppContext) {
    let (handle, _) = long_press_menus(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let bounds = window.find("text-row").bounds();
        long_press(
            window,
            cx,
            point(bounds.right() - px(12.), bounds.bottom() - px(12.)),
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(gpui_kit::base::TextSelection::selected_text(window, cx).is_empty());
        assert!(window.try_find("popup-menu").is_some());
    })
    .unwrap();
}

struct NestedContextMenus {
    inner_chosen: Rc<Cell<usize>>,
    outer_chosen: Rc<Cell<usize>>,
}

impl Render for NestedContextMenus {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let inner_chosen = self.inner_chosen.clone();
        let outer_chosen = self.outer_chosen.clone();
        div().size_full().p_4().child(
            div()
                .id("card")
                .flex()
                .flex_col()
                .gap_4()
                .w(px(320.))
                .child(
                    div()
                        .id("card-title")
                        .test_support()
                        .h(px(40.))
                        .child("Card"),
                )
                .child(
                    Button::new("share")
                        .label("Share")
                        .context_menu(move |menu, _, _| {
                            let chosen = inner_chosen.clone();
                            menu.item(PopupMenuItem::new("Copy link").on_click(move |_, _, _| {
                                chosen.set(chosen.get() + 1);
                            }))
                        }),
                )
                .context_menu(move |menu, _, _| {
                    let chosen = outer_chosen.clone();
                    menu.item(PopupMenuItem::new("Remove card").on_click(move |_, _, _| {
                        chosen.set(chosen.get() + 1);
                    }))
                }),
        )
    }
}

#[gpui_kit::test]
fn nested_context_menu_uses_the_innermost_right_click_target(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let inner_chosen = Rc::new(Cell::new(0));
    let outer_chosen = Rc::new(Cell::new(0));
    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(480.))), |_, cx| {
        cx.new(|_| NestedContextMenus {
            inner_chosen: inner_chosen.clone(),
            outer_chosen: outer_chosen.clone(),
        })
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click("share", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let mut menu = window.within("popup-menu");
        assert!(menu.find_by_label("Copy link").visible());
        assert!(menu.try_find_by_label("Remove card").is_none());
        menu.press("down", cx);
        assert_eq!(menu.find_by_label("Copy link").selected(), Some(true));
    })
    .unwrap();
    press_context_menu_key(handle.into(), "enter", cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
        assert_eq!(inner_chosen.get(), 1);
        assert_eq!(outer_chosen.get(), 0);
        window.right_click("card-title", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        assert!(menu.find_by_label("Remove card").visible());
        assert!(menu.try_find_by_label("Copy link").is_none());
    })
    .unwrap();
    press_context_menu_key(handle.into(), "escape", cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
        assert_eq!(inner_chosen.get(), 1);
        assert_eq!(outer_chosen.get(), 0);
        window.right_click("card-title", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let mut menu = window.within("popup-menu");
        menu.press("down", cx);
        assert_eq!(menu.find_by_label("Remove card").selected(), Some(true));
    })
    .unwrap();
    press_context_menu_key(handle.into(), "enter", cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
        assert_eq!(inner_chosen.get(), 1);
        assert_eq!(outer_chosen.get(), 1);
    })
    .unwrap();
}

/// A context menu over the whole window, with one submenu.
struct WindowMenu {
    parent_width: f32,
    submenu_width: f32,
}
impl Render for WindowMenu {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let parent_width = self.parent_width;
        let submenu_width = self.submenu_width;
        div()
            .id("window-menu")
            .test_support()
            .size_full()
            .context_menu(move |menu, window, cx| {
                menu.min_w(px(parent_width))
                    .submenu("More", window, cx, move |menu, _, _| {
                        menu.min_w(px(submenu_width))
                            .menu("Save copy", Box::new(Save))
                    })
            })
    }
}

/// Opens [`WindowMenu`]'s menu at the window's `x` and its submenu, and
/// gives back the submenu item's bounds and the submenu's.
async fn open_submenu_at(
    x: f32,
    parent_width: f32,
    submenu_width: f32,
    cx: &mut TestAppContext,
) -> (gpui_kit::Bounds<Pixels>, gpui_kit::Bounds<Pixels>) {
    cx.update(gpui_kit::init);
    let (handle, _) = common::open_window(cx, Some(size(px(800.), px(480.))), |_, cx| {
        cx.new(|_| WindowMenu {
            parent_width,
            submenu_width,
        })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let options = ClickOptions::new()
            .with_offset(point(px(x), px(40.)))
            .with_button(MouseButton::Right);
        window.click_with_options("window-menu", options, cx);
    })
    .unwrap();
    cx.run_until_parked();
    // The pointer rests on the first item, which opens its submenu; the
    // parent is the menu that isn't inside another.
    let parent_menu = |window: &mut Window| {
        window
            .find_all("popup-menu")
            .into_iter()
            .min_by_key(|menu| menu.path().len())
            .expect("the menu")
            .bounds()
    };
    let item = cx
        .update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let parent = parent_menu(window);
            let item = window
                .find_all(0usize)
                .into_iter()
                .map(|item| item.bounds())
                .find(|bounds| parent.contains(&bounds.center()))
                .expect("the submenu's item");
            if window.try_find("submenu").is_none() {
                window.dispatch_event(
                    MouseMoveEvent {
                        position: item.center(),
                        pressed_button: None,
                        modifiers: Default::default(),
                    }
                    .to_platform_input(),
                    cx,
                );
            }
            item
        })
        .unwrap();
    cx.wait_for(handle.into(), Duration::from_secs(1), |window, _| {
        window.try_find("submenu").is_some()
    })
    .await;
    let submenu = cx
        .update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find("submenu").bounds()
        })
        .unwrap();
    (item, submenu)
}

/// A submenu with room on the right opens there, though its menu is within
/// the 500 px cap on a menu's width of the window's right edge.
#[gpui_kit::test]
async fn a_submenu_with_room_opens_on_the_right(cx: &mut TestAppContext) {
    let (item, submenu) = open_submenu_at(400., 128., 128., cx).await;
    assert!(
        item.left() + px(500.) > px(800.) && item.right() + submenu.size.width < px(800.),
        "the menu {item:?} is within 500 px of the right edge, with room after it"
    );
    assert!(
        submenu.center().x > item.right(),
        "the submenu {submenu:?} opens right of {item:?}"
    );
}

/// A submenu without room on the right opens on the left.
#[gpui_kit::test]
async fn a_submenu_by_the_window_s_edge_opens_on_the_left(cx: &mut TestAppContext) {
    let (item, submenu) = open_submenu_at(790., 128., 128., cx).await;
    assert!(
        submenu.center().x < item.left(),
        "the submenu {submenu:?} opens left of {item:?}"
    );
}

/// The first layout must use the measured submenu width, not its parent's width.
#[gpui_kit::test]
async fn submenus_with_different_widths_choose_the_side_that_fits(cx: &mut TestAppContext) {
    let (item, submenu) = open_submenu_at(420., 128., 320., cx).await;
    assert!(
        submenu.right() <= item.left(),
        "wide submenu {submenu:?} should open left of {item:?}"
    );

    let (item, submenu) = open_submenu_at(330., 300., 128., cx).await;
    assert!(
        submenu.center().x > item.right(),
        "narrow submenu {submenu:?} should open right of {item:?}"
    );
}

#[gpui_kit::test]
fn a_menu_bar_menu_opens_afresh_after_moving_away(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| {
        let menus = ["File", "Edit"].map(|name| {
            Menu::new(name)
                .items([MenuItem::action("Save", Save)])
                .owned()
        });
        GlobalState::global_mut(cx).set_app_menus(menus.into());
    });
    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(480.))), |_, cx| {
        cx.new(|cx| CheckedMenuBar {
            menu_bar: AppMenuBar::new(cx),
        })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.within(0usize).click("menu", cx);
        window.render_frame(cx);
        window.press("down", cx);
        window.render_frame(cx);
        assert_eq!(
            window.within("popup-menu").find_by_label("Save").selected(),
            Some(true)
        );

        window.press("right", cx);
        window.render_frame(cx);
        window.press("left", cx);
        window.render_frame(cx);
        assert_eq!(
            window.within("popup-menu").find_by_label("Save").selected(),
            Some(false)
        );
    })
    .unwrap();
}
