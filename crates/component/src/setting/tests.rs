use super::*;
use crate::{
    Root,
    group_box::GroupBoxVariant,
    setting::{SettingGroup, SettingItem, SettingSection},
};
use gpui::{
    Context, KeyBinding, Render, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext,
    actions, point, size,
};

actions!(settings_test, [Dismiss]);

struct SettingsHost {
    pages: Vec<SettingPage>,
    state: Option<Entity<SettingsState>>,
    /// Escape presses that reached the host, like an enclosing dialog's.
    dismissed: usize,
}

impl Render for SettingsHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = Settings::new("search-test")
            .pages(self.pages.clone())
            .default_selected_index(SelectIndex {
                page_ix: 1,
                group_ix: None,
            })
            .render(window, cx)
            .into_any_element();
        self.state = Some(window.use_keyed_state("search-test", cx, |_, _| unreachable!()));
        div()
            .size_full()
            .key_context("SettingsHost")
            .on_action(cx.listener(|this, _: &Dismiss, _, _| this.dismissed += 1))
            .child(settings)
    }
}

fn item(keyword: &'static str) -> SettingItem {
    item_with_height(keyword, 80.)
}

fn item_with_height(keyword: &'static str, height: f32) -> SettingItem {
    SettingItem::render(move |options, _, _| {
        let selector = format!(
            "setting-{}-{}-{}",
            options.page_ix(),
            options.group_ix(),
            options.item_ix()
        );
        div()
            .h(px(height))
            .child("Setting")
            .debug_selector(move || selector)
    })
    .keywords([keyword])
}

fn setup(cx: &mut TestAppContext) -> (Entity<SettingsHost>, &mut VisualTestContext) {
    cx.update(|cx| {
        crate::init(cx);
        crate::Theme::global_mut(cx).font_size = px(16.);
        cx.bind_keys([KeyBinding::new("escape", Dismiss, Some("SettingsHost"))]);
    });
    let pages = vec![
        SettingPage::new("General").group(SettingGroup::new().item(item("language"))),
        SettingPage::new("Appearance").default_open(true).groups([
            SettingGroup::new().item(item("unrelated")),
            SettingGroup::new()
                .title("Colors")
                .item(item("theme colors")),
            SettingGroup::new()
                .title("Fonts")
                .items([item("unrelated"), item("theme font")]),
        ]),
        SettingPage::new("Editor").group(SettingGroup::new().item(item("theme editor"))),
    ];
    let mut host = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|_| SettingsHost {
            pages,
            state: None,
            dismissed: 0,
        });
        host = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    draw(cx);
    (host.unwrap(), cx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn search(host: &Entity<SettingsHost>, query: &str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let input = host
            .read(cx)
            .state
            .as_ref()
            .unwrap()
            .read(cx)
            .search_input
            .clone();
        input.update(cx, |input, cx| input.set_value(query, window, cx));
    });
    draw(cx);
}

fn selection(host: &Entity<SettingsHost>, cx: &mut VisualTestContext) -> (usize, Option<usize>) {
    cx.update(|_, cx| {
        let selected = host
            .read(cx)
            .state
            .as_ref()
            .unwrap()
            .read(cx)
            .selected_index;
        (selected.page_ix, selected.group_ix)
    })
}

fn click_nav(y: f32, cx: &mut VisualTestContext) {
    // Fixed-size fixture with a 16px rem; click the label area, away from carets.
    cx.simulate_click(point(px(50.), px(y)), Default::default());
    draw(cx);
}

#[gpui::test]
fn search_preserves_the_page_and_clicks_use_original_indices(cx: &mut TestAppContext) {
    let (host, cx) = setup(cx);
    // The old numeric index is still in range, but would point to Editor.
    search(&host, "theme", cx);
    assert_eq!(selection(&host, cx), (1, None));
    assert!(cx.debug_bounds("setting-1-1-0").is_some());
    assert!(cx.debug_bounds("setting-2-0-0").is_none());

    // Only Appearance matches; the old implementation renders a blank page.
    search(&host, "font", cx);
    assert_eq!(selection(&host, cx), (1, None));
    assert!(cx.debug_bounds("setting-1-2-1").is_some());

    // Select Editor from the compressed result list, then clear the query.
    search(&host, "theme", cx);
    click_nav(156., cx);
    assert_eq!(selection(&host, cx), (2, None));
    search(&host, "", cx);
    assert_eq!(selection(&host, cx), (2, None));
    assert!(cx.debug_bounds("setting-2-0-0").is_some());

    // The current page disappears: choose the first matching page.
    search(&host, "font", cx);
    assert_eq!(selection(&host, cx), (1, None));
    assert!(cx.debug_bounds("setting-1-2-1").is_some());
    search(&host, "no matching setting", cx);
    assert_eq!(selection(&host, cx), (1, None));
    assert!(cx.debug_bounds("setting-1-2-1").is_none());
    assert!(cx.debug_bounds("settings-no-results").is_some());
    search(&host, "", cx);
    assert_eq!(selection(&host, cx), (1, None));
    assert!(cx.debug_bounds("settings-no-results").is_none());
}

#[gpui::test]
fn the_shown_pages_title_folds_and_unfolds_its_groups(cx: &mut TestAppContext) {
    // Row centers: General 68, Appearance 104, then its Colors 136 and Fonts
    // 168 and Editor 204, or Editor 140 while Appearance is folded.
    let (host, cx) = setup(cx);
    assert_eq!(selection(&host, cx), (1, None));

    // Appearance is on display, so its title folds it: Editor moves up.
    click_nav(104., cx);
    assert_eq!(selection(&host, cx), (1, None));
    click_nav(140., cx);
    assert_eq!(selection(&host, cx), (2, None));

    // Going to a folded page opens it.
    click_nav(104., cx);
    assert_eq!(selection(&host, cx), (1, None));
    click_nav(136., cx);
    assert_eq!(selection(&host, cx), (1, Some(1)));

    // Going to an open page keeps it open.
    click_nav(204., cx);
    assert_eq!(selection(&host, cx), (2, None));
    click_nav(104., cx);
    assert_eq!(selection(&host, cx), (1, None));
    click_nav(168., cx);
    assert_eq!(selection(&host, cx), (1, Some(2)));

    // With one of its groups selected, the title folds and unfolds it too.
    click_nav(104., cx);
    click_nav(140., cx);
    assert_eq!(selection(&host, cx), (2, None));
    click_nav(104., cx);
    click_nav(104., cx);
    click_nav(104., cx);
    click_nav(136., cx);
    assert_eq!(selection(&host, cx), (1, Some(1)));
}

#[gpui::test]
fn escape_clears_the_search_and_passes_through_when_empty(cx: &mut TestAppContext) {
    let (host, cx) = setup(cx);
    let input = cx.update(|_, cx| {
        host.read(cx)
            .state
            .as_ref()
            .unwrap()
            .read(cx)
            .search_input
            .clone()
    });
    cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
    draw(cx);
    cx.simulate_input("font");
    draw(cx);
    assert!(cx.debug_bounds("setting-1-1-0").is_none());

    // A query is cleared, and the host does not see the Escape.
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!(cx.update(|_, cx| input.read(cx).value()), "");
    assert!(cx.debug_bounds("setting-1-1-0").is_some());
    assert_eq!(cx.update(|_, cx| host.read(cx).dismissed), 0);

    // An empty query leaves Escape to the host.
    cx.simulate_keystrokes("escape");
    assert_eq!(cx.update(|_, cx| host.read(cx).dismissed), 1);
}

#[gpui::test]
fn scrolling_marks_the_group_at_the_top(cx: &mut TestAppContext) {
    let (host, cx) = setup(cx);
    cx.update(|_, cx| {
        host.update(cx, |host, cx| {
            host.pages[1].groups[1].items = vec![item_with_height("theme colors", 900.)];
            cx.notify();
        });
    });
    draw(cx);
    assert_eq!(selection(&host, cx), (1, None));

    let scroll = |delta: f32, cx: &mut VisualTestContext| {
        cx.simulate_event(ScrollEvent {
            position: point(px(600.), px(400.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
            ..Default::default()
        });
        draw(cx);
    };
    // Past the untitled first group, Colors reaches the top.
    scroll(-200., cx);
    assert_eq!(selection(&host, cx), (1, Some(1)));
    // At the end of the list, the last group is marked.
    scroll(-2000., cx);
    assert_eq!(selection(&host, cx), (1, Some(2)));
    // Back at the top, the untitled group marks the page itself.
    scroll(4000., cx);
    assert_eq!(selection(&host, cx), (1, None));
}

#[gpui::test]
fn empty_search_keeps_input_editable_and_restores_selected_page(cx: &mut TestAppContext) {
    let (host, cx) = setup(cx);
    let input = cx.update(|window, cx| {
        let input = host
            .read(cx)
            .state
            .as_ref()
            .unwrap()
            .read(cx)
            .search_input
            .clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        input
    });
    draw(cx);
    assert!(cx.debug_bounds("settings-no-results").is_none());

    cx.simulate_input("no matching setting");
    draw(cx);
    assert!(cx.debug_bounds("settings-no-results").is_some());
    assert!(cx.debug_bounds("setting-1-2-1").is_none());
    assert_eq!(selection(&host, cx), (1, None));
    cx.update(|window, cx| {
        assert!(input.read(cx).focus_handle(cx).is_focused(window));
    });

    // Continue typing without refocusing while the empty state is visible.
    cx.simulate_input("x");
    draw(cx);
    cx.update(|window, cx| {
        assert_eq!(input.read(cx).value(), "no matching settingx");
        assert!(input.read(cx).focus_handle(cx).is_focused(window));
    });
    assert!(cx.debug_bounds("settings-no-results").is_some());

    #[cfg(target_os = "macos")]
    cx.simulate_keystrokes("cmd-a backspace");
    #[cfg(not(target_os = "macos"))]
    cx.simulate_keystrokes("ctrl-a backspace");
    draw(cx);
    cx.update(|window, cx| {
        assert!(input.read(cx).value().is_empty());
        assert!(input.read(cx).focus_handle(cx).is_focused(window));
    });
    assert!(cx.debug_bounds("settings-no-results").is_none());
    assert_eq!(selection(&host, cx), (1, None));
    assert!(cx.debug_bounds("setting-1-2-1").is_some());
}

#[gpui::test]
fn search_preserves_group_and_item_identity(cx: &mut TestAppContext) {
    let (host, cx) = setup(cx);
    // Make the target group require scrolling, with an unnamed group before it.
    cx.update(|_, cx| {
        host.update(cx, |host, cx| {
            host.pages[1].groups[1].items = vec![item_with_height("theme colors", 450.)];
            cx.notify();
        });
    });
    draw(cx);
    click_nav(156., cx);
    assert_eq!(selection(&host, cx), (1, Some(2)));
    search(&host, "theme", cx);
    assert_eq!(selection(&host, cx), (1, Some(2)));
    assert!(cx.debug_bounds("setting-1-2-1").is_some());
    assert!(cx.debug_bounds("setting-1-2-0").is_none());
    // Click Fonts after the leading page/group/item have been filtered out.
    click_nav(120., cx);
    assert_eq!(selection(&host, cx), (1, Some(2)));
    let target = cx.debug_bounds("setting-1-2-1").unwrap();
    assert!(target.top() >= px(0.) && target.bottom() <= px(700.));
    search(&host, "font", cx);
    assert_eq!(selection(&host, cx), (1, Some(2)));
    search(&host, "", cx);
    assert_eq!(selection(&host, cx), (1, Some(2)));
    search(&host, "colors", cx);
    assert_eq!(selection(&host, cx), (1, None));
    assert!(cx.debug_bounds("setting-1-1-0").is_some());
}

#[gpui::test]
fn search_placeholder_follows_the_locale_and_keeps_the_page(cx: &mut TestAppContext) {
    let (host, cx) = setup(cx);
    let (state, input) = cx.update(|_, cx| {
        let state = host.read(cx).state.clone().unwrap();
        let input = state.read(cx).search_input.clone();
        (state, input)
    });

    // The locale is process-wide and tests run in parallel, so stand in for a
    // switch with a state that was created under another locale.
    cx.update(|window, cx| {
        state.update(cx, |state, _| {
            state.selected_index = SelectIndex {
                page_ix: 2,
                group_ix: None,
            };
        });
        input.update(cx, |input, cx| {
            let placeholder = t!("Settings.search_placeholder", locale = "zh-CN");
            input.set_placeholder(placeholder, window, cx);
        });
        // As an application does after `set_locale`.
        window.refresh();
    });
    draw(cx);

    cx.update(|_, cx| {
        let placeholder = input.read(cx).presentation().placeholder().clone();
        assert_eq!(placeholder, &*t!("Settings.search_placeholder"));
    });
    assert_eq!(selection(&host, cx), (2, None));
}

#[gpui::test]
fn footer_follows_group_search_visibility(cx: &mut TestAppContext) {
    let (host, cx) = setup(cx);
    cx.update(|_, cx| {
        host.update(cx, |host, cx| {
            host.pages[1].groups[2] = host.pages[1].groups[2].clone().footer(|_, _| {
                div()
                    .child("Changes apply to this device only.")
                    .debug_selector(|| "font-footer".into())
            });
            cx.notify();
        });
    });
    search(&host, "font", cx);
    assert!(cx.debug_bounds("setting-1-2-1").is_some());
    assert!(cx.debug_bounds("font-footer").is_some());

    // Footer copy does not independently make a group match the query.
    search(&host, "colors", cx);
    assert!(cx.debug_bounds("setting-1-1-0").is_some());
    assert!(cx.debug_bounds("font-footer").is_none());

    search(&host, "font", cx);
    assert!(cx.debug_bounds("font-footer").is_some());
    assert_eq!(selection(&host, cx), (1, None));
}

#[gpui::test]
fn resetting_search_results_leaves_hidden_settings_unchanged(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};

    let (_, cx) = setup(cx);
    let visible = Rc::new(Cell::new(false));
    let hidden = Rc::new(Cell::new(true));
    let resettable_item = |keyword, dirty: &Rc<Cell<bool>>| {
        let read = dirty.clone();
        let reset = dirty.clone();
        item(keyword).on_reset(move |_| read.get(), move |_, _| reset.set(false))
    };
    let group = SettingGroup::new().items([
        resettable_item("theme", &visible),
        resettable_item("hidden", &hidden),
    ]);
    cx.update(|window, cx| {
        assert!(!group.is_resettable("theme", cx));
        visible.set(true);
        assert!(group.is_resettable("theme", cx));
        group.reset("theme", window, cx);
    });
    assert!(!visible.get());
    assert!(hidden.get());
}

struct VariantHost {
    pages: Vec<SettingPage>,
    outline: bool,
}

impl Render for VariantHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut settings = Settings::new("variant-test").pages(self.pages.clone());
        if self.outline {
            settings = settings.with_group_variant(GroupBoxVariant::Outline);
        }
        div()
            .size_full()
            .child(settings.render(window, cx).into_any_element())
    }
}

fn variant_pages(override_first_group: bool) -> Vec<SettingPage> {
    let first = if override_first_group {
        SettingGroup::new().variant(GroupBoxVariant::Normal)
    } else {
        SettingGroup::new()
    };
    vec![SettingPage::new("General").groups([
        first.item(item("plain")),
        SettingGroup::new().item(item("outlined")),
    ])]
}

#[gpui::test]
fn group_variant_overrides_the_settings_default(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::init(cx);
        crate::Theme::global_mut(cx).font_size = px(16.);
    });

    let open_window = |pages, outline, cx: &mut TestAppContext| {
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| VariantHost { pages, outline });
            Root::new(view, window, cx)
        });
        cx.simulate_resize(size(px(1000.), px(700.)));
        draw(cx);
        (
            cx.debug_bounds("setting-0-0-0").unwrap(),
            cx.debug_bounds("setting-0-1-0").unwrap(),
        )
    };

    // Baseline: no global variant, so both groups present their items directly.
    let (baseline_first, baseline_second) = open_window(variant_pages(false), false, cx);
    // A global Outline default with the first group overriding back to Normal.
    let (overridden_first, inherited_second) = open_window(variant_pages(true), true, cx);

    // The override presents the group exactly like the settings-level default.
    assert_eq!(
        f64::from(overridden_first.top() - baseline_first.top()),
        0.,
        "the overridden group must lose the global Outline chrome"
    );
    // A group without the override keeps the global Outline chrome:
    // a 1px border and 16px padding above its items.
    assert_eq!(
        f64::from(inherited_second.top() - baseline_second.top()),
        17.,
        "groups without an override must keep the settings-level variant"
    );
}

#[gpui::test]
fn selecting_a_group_from_another_page_scrolls_to_it(cx: &mut TestAppContext) {
    let (host, cx) = setup(cx);
    // Push Fonts below the viewport.
    cx.update(|_, cx| {
        host.update(cx, |host, cx| {
            host.pages[1].groups[1].items = vec![item_with_height("theme colors", 900.)];
            cx.notify();
        });
    });
    draw(cx);
    let select = |page_ix, group_ix: Option<usize>, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let state = host.read(cx).state.clone().unwrap();
            state.update(cx, |state, cx| {
                state.set_selected_index(SelectIndex { page_ix, group_ix }, cx)
            });
        });
        draw(cx);
    };

    // Leaving the page drops its list state; the jump back must not land at the top.
    select(0, None, cx);
    select(1, Some(2), cx);
    let target = cx.debug_bounds("setting-1-2-1").unwrap();
    assert!(target.top() >= px(0.) && target.bottom() <= px(700.));
}

/// Settings driven by a state the host owns, as an application would.
struct StateHost {
    pages: Vec<SettingPage>,
    state: Entity<SettingsState>,
}

impl Render for StateHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            Settings::new("state-test")
                .state(&self.state)
                .pages(self.pages.clone()),
        )
    }
}

#[gpui::test]
fn an_application_state_selects_searches_and_reads_the_page(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::init(cx);
        crate::Theme::global_mut(cx).font_size = px(16.);
    });
    let pages = vec![
        SettingPage::new("General").group(SettingGroup::new().item(item("language"))),
        SettingPage::new("Appearance").groups([
            SettingGroup::new().item(item_with_height("unrelated", 900.)),
            SettingGroup::new().title("Fonts").item(item("theme font")),
        ]),
        SettingPage::new("Editor").group(SettingGroup::new().item(item("theme editor"))),
    ];
    let mut state = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let settings = cx.new(|cx| SettingsState::new(window, cx));
        state = Some(settings.clone());
        let view = cx.new(|_| StateHost {
            pages,
            state: settings,
        });
        Root::new(view, window, cx)
    });
    let state = state.unwrap();
    cx.simulate_resize(size(px(1000.), px(700.)));
    draw(cx);
    let selected = |cx: &mut VisualTestContext| cx.update(|_, cx| state.read(cx).selected_index());
    assert_eq!(selected(cx), SelectIndex::default());
    assert!(cx.debug_bounds("setting-0-0-0").is_some());

    // Open a page at a group below the fold, after the settings were shown.
    cx.update(|_, cx| {
        state.update(cx, |state, cx| {
            state.set_selected_index(
                SelectIndex {
                    page_ix: 1,
                    group_ix: Some(1),
                },
                cx,
            )
        })
    });
    draw(cx);
    let fonts = cx.debug_bounds("setting-1-1-0").unwrap();
    assert!(fonts.top() >= px(0.) && fonts.bottom() <= px(700.));

    // A search from outside filters as typing would, and the page on display
    // is read back from the state.
    cx.update(|window, cx| state.update(cx, |state, cx| state.set_query("editor", window, cx)));
    draw(cx);
    assert!(cx.debug_bounds("setting-2-0-0").is_some());
    assert_eq!(
        selected(cx),
        SelectIndex {
            page_ix: 2,
            group_ix: None,
        }
    );
    let query = cx.update(|_, cx| state.read(cx).search_input.read(cx).value());
    assert_eq!(query, "editor");

    // Its focus handle is the search box's, to type in it at once.
    cx.update(|window, cx| {
        let handle = state.focus_handle(cx);
        window.focus(&handle, cx);
        let input = state.read(cx).search_input.read(cx).focus_handle(cx);
        assert!(input.is_focused(window));
    });
}

#[gpui::test]
fn sections_head_the_pages_after_them_and_hide_without_results(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let page = |keyword| SettingPage::new(keyword).group(SettingGroup::new().item(item(keyword)));
    let settings = Settings::new("sections-test")
        .page(page("general"))
        .section(SettingSection::new("Editor").pages([page("font"), page("theme")]))
        .section(SettingSection::new("Empty"))
        .section(SettingSection::new("Network").page(page("proxy")))
        .page(page("about"));
    let sections = |query: &str, cx: &mut TestAppContext| {
        cx.update(|cx| settings.sidebar_sections(&SettingsFilter::new(&settings.pages, query, cx)))
    };

    // Pages outside a section have no heading; an empty section is never
    // shown.
    assert_eq!(
        sections("", cx),
        vec![
            (None, vec![0]),
            (Some(0), vec![1, 2]),
            (Some(2), vec![3]),
            (None, vec![4])
        ]
    );
    // A heading stays while one of its pages matches, by its original index.
    assert_eq!(sections("theme", cx), vec![(Some(0), vec![2])]);
    assert_eq!(sections("proxy", cx), vec![(Some(2), vec![3])]);
}

#[gpui::test]
fn the_state_observer_follows_the_search_box(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};

    cx.update(|cx| {
        crate::init(cx);
        crate::Theme::global_mut(cx).font_size = px(16.);
    });
    let pages = vec![
        SettingPage::new("General").group(SettingGroup::new().item(item("language"))),
        SettingPage::new("Editor").group(SettingGroup::new().item(item("theme editor"))),
    ];
    let mut state = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let settings = cx.new(|cx| SettingsState::new(window, cx));
        state = Some(settings.clone());
        let view = cx.new(|_| StateHost {
            pages,
            state: settings,
        });
        Root::new(view, window, cx)
    });
    let state = state.unwrap();
    cx.simulate_resize(size(px(1000.), px(700.)));
    draw(cx);

    let notified = Rc::new(Cell::new(0));
    let _observation = cx.update(|_, cx| {
        let notified = notified.clone();
        cx.observe(&state, move |_, _| notified.set(notified.get() + 1))
    });

    // Typing notifies the state, and the state reads back what was typed. The
    // query keeps the General page, so the frame that follows does not move the
    // selection and cannot be the source of the notification.
    cx.update(|window, cx| {
        let handle = state.read(cx).search_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    notified.set(0);
    cx.simulate_input("language");
    assert!(notified.get() > 0);
    assert_eq!(cx.update(|_, cx| state.read(cx).query(cx)), "language");

    // A query set from outside notifies the observer too, as `set_value` emits
    // no change event of its own.
    notified.set(0);
    cx.update(|window, cx| state.update(cx, |state, cx| state.set_query("theme", window, cx)));
    assert!(notified.get() > 0);
    assert_eq!(cx.update(|_, cx| state.read(cx).query(cx)), "theme");
}
