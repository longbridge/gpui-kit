use super::*;
use crate::{
    Root,
    group_box::GroupBoxVariant,
    setting::{SettingField, SettingGroup, SettingItem, SettingSection},
};
use gpui::{
    Context, KeyBinding, Modifiers, MouseButton, Render, ScrollDelta, ScrollEvent, TestAppContext,
    VisualTestContext, actions, point, size,
};
use std::time::Duration;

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

/// Settings with sections, as [`StateHost`] without them.
struct SectionsHost {
    state: Entity<SettingsState>,
}

impl Render for SectionsHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let page =
            |keyword| SettingPage::new(keyword).group(SettingGroup::new().item(item(keyword)));
        div().size_full().child(
            Settings::new("sections-keyboard-test")
                .state(&self.state)
                .page(page("general"))
                .section(SettingSection::new("Editor").pages([page("font"), page("theme")])),
        )
    }
}

#[gpui::test]
fn the_arrow_keys_move_across_the_sidebar_sections(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut state = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let host = cx.new(|cx| SectionsHost {
            state: cx.new(|cx| SettingsState::new(window, cx)),
        });
        state = Some(host.read(cx).state.clone());
        Root::new(host, window, cx)
    });
    let state = state.unwrap();
    cx.simulate_resize(size(px(1000.), px(700.)));
    draw(cx);
    cx.update(|window, cx| {
        let handle = state.focus_handle(cx);
        window.focus(&handle, cx);
    });
    draw(cx);

    // From the search box, one Tab reaches the pages, and the arrow keys
    // move on from the page outside a section to the pages in it.
    let page_after = |keys: &[&str], cx: &mut VisualTestContext| {
        for keys in keys {
            cx.simulate_keystrokes(keys);
            draw(cx);
        }
        cx.update(|_, cx| state.read(cx).selected_index().page_ix)
    };
    assert_eq!(page_after(&["tab", "down", "enter"], cx), 1);
    assert_eq!(page_after(&["end", "enter"], cx), 2);
    assert_eq!(page_after(&["home", "enter"], cx), 0);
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

/// Settings sized from their first frame, so a reveal asked for before it
/// is laid out at the size the test measures.
fn open_state_host(
    pages: Vec<SettingPage>,
    reveal_at_creation: Option<&'static str>,
    cx: &mut TestAppContext,
) -> (
    Entity<StateHost>,
    Entity<SettingsState>,
    &'static mut VisualTestContext,
) {
    cx.update(|cx| {
        crate::init(cx);
        crate::Theme::global_mut(cx).font_size = px(16.);
    });
    let mut host = None;
    let window = cx.open_window(size(px(1000.), px(700.)), |window, cx| {
        let state = cx.new(|cx| SettingsState::new(window, cx));
        if let Some(id) = reveal_at_creation {
            state.update(cx, |state, cx| state.reveal_item(id, cx));
        }
        let view = cx.new(|_| StateHost { pages, state });
        host = Some(view.clone());
        Root::new(view, window, cx)
    });
    let host = host.unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    let state = cx.update(|_, cx| host.read(cx).state.clone());
    // The hold of a revealed item's tint counts only while it is active.
    cx.update(|window, _| window.activate_window());
    draw(cx);
    (host, state, cx)
}

/// Delivers the frame the window asked for, if any, and returns how many
/// requests it carried.
fn next_frame(cx: &mut VisualTestContext) -> usize {
    let requests = cx.update(|window, cx| window.simulate_next_frame(cx));
    draw(cx);
    requests
}

fn reveal(state: &Entity<SettingsState>, id: &'static str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| state.update(cx, |state, cx| state.reveal_item(id, cx)));
    draw(cx);
    next_frame(cx);
}

fn is_in_view(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(selector)
        .is_some_and(|bounds| bounds.top() >= px(0.) && bounds.bottom() <= px(700.))
}

fn reveal_pages() -> Vec<SettingPage> {
    vec![
        SettingPage::new("General")
            .group(SettingGroup::new().item(item("language").id("language"))),
        SettingPage::new("Appearance").groups([
            SettingGroup::new().item(item("intro")),
            // Scrolling to the group leaves the font size below the fold.
            SettingGroup::new().title("Fonts").items([
                item_with_height("font family", 900.).id("font-family"),
                item("font size").id("font-size"),
            ]),
        ]),
        SettingPage::new("Editor")
            .group(SettingGroup::new().item(item("theme editor").id("editor-theme"))),
    ]
}

#[gpui::test]
fn revealing_an_item_shows_its_page_and_scrolls_it_into_view(cx: &mut TestAppContext) {
    // Asked for before the settings were ever drawn.
    let (_, state, cx) = open_state_host(reveal_pages(), Some("font-size"), cx);
    next_frame(cx);
    let selected = |cx: &mut VisualTestContext| {
        let selected = cx.update(|_, cx| state.read(cx).selected_index());
        (selected.page_ix, selected.group_ix)
    };
    assert_eq!(selected(cx), (1, Some(1)));
    assert!(is_in_view("setting-1-1-1", cx));

    // An item in an untitled group marks its page.
    reveal(&state, "language", cx);
    assert_eq!(selected(cx), (0, None));
    assert!(is_in_view("setting-0-0-0", cx));

    // A search that hides the item is cleared.
    cx.update(|window, cx| state.update(cx, |state, cx| state.set_query("editor", window, cx)));
    draw(cx);
    assert_eq!(selected(cx), (2, None));
    reveal(&state, "font-size", cx);
    assert_eq!(cx.update(|_, cx| state.read(cx).query(cx)), "");
    assert_eq!(selected(cx), (1, Some(1)));
    assert!(is_in_view("setting-1-1-1", cx));

    // One it leaves shown is kept.
    cx.update(|window, cx| state.update(cx, |state, cx| state.set_query("editor", window, cx)));
    draw(cx);
    reveal(&state, "editor-theme", cx);
    assert_eq!(cx.update(|_, cx| state.read(cx).query(cx)), "editor");
    assert_eq!(selected(cx), (2, None));
}

#[gpui::test]
fn revealing_an_unknown_id_changes_nothing(cx: &mut TestAppContext) {
    let (_, state, cx) = open_state_host(reveal_pages(), None, cx);
    cx.update(|window, cx| state.update(cx, |state, cx| state.set_query("font", window, cx)));
    draw(cx);
    let before = cx.update(|_, cx| state.read(cx).selected_index());

    cx.update(|_, cx| state.update(cx, |state, cx| state.reveal_item("missing", cx)));
    draw(cx);
    assert_eq!(cx.update(|_, cx| state.read(cx).selected_index()), before);
    assert_eq!(cx.update(|_, cx| state.read(cx).query(cx)), "font");
    assert!(cx.update(|_, cx| state.read(cx).revealed.is_none()));
    assert_eq!(next_frame(cx), 0);
}

#[cfg(debug_assertions)]
#[gpui::test]
#[should_panic(expected = "more than one setting item has the id")]
fn a_duplicate_id_is_caught_in_debug_builds(cx: &mut TestAppContext) {
    let mut pages = reveal_pages();
    pages.push(
        SettingPage::new("Advanced").group(SettingGroup::new().item(item("dup").id("language"))),
    );
    let (_, state, cx) = open_state_host(pages, None, cx);
    reveal(&state, "language", cx);
}

/// Records the identity of the keyed state an item's element holds.
#[derive(IntoElement)]
struct IdentityProbe {
    name: &'static str,
    seen: std::rc::Rc<std::cell::RefCell<Vec<(&'static str, gpui::EntityId)>>>,
}

impl RenderOnce for IdentityProbe {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state("identity", cx, |_, _| ());
        self.seen.borrow_mut().push((self.name, state.entity_id()));
        div()
            .h(px(80.))
            .child(self.name)
            .debug_selector(move || self.name.into())
    }
}

#[gpui::test]
fn an_id_follows_its_item_when_a_sibling_is_added_before_it(cx: &mut TestAppContext) {
    use std::{cell::RefCell, rc::Rc};

    let seen = Rc::new(RefCell::new(Vec::new()));
    let probe = |name: &'static str| {
        let seen = seen.clone();
        SettingItem::render(move |_, _, _| IdentityProbe {
            name,
            seen: seen.clone(),
        })
    };
    let pages = |extra: bool| {
        let items = extra
            .then(|| probe("added").keywords(["added"]))
            .into_iter()
            .chain([
                probe("plain"),
                probe("keyed").id("keyed"),
                // Long enough to push a later item below the fold.
                item_with_height("tall", 900.),
                probe("target").id("target"),
            ]);
        vec![SettingPage::new("General").group(SettingGroup::new().items(items))]
    };
    let identity = |name: &str| {
        seen.borrow()
            .iter()
            .rev()
            .find(|(seen, _)| *seen == name)
            .map(|(_, id)| *id)
            .unwrap()
    };

    let (host, state, cx) = open_state_host(pages(false), None, cx);
    let (plain, keyed) = (identity("plain"), identity("keyed"));

    cx.update(|_, cx| {
        host.update(cx, |host, cx| {
            host.pages = pages(true);
            cx.notify();
        })
    });
    draw(cx);
    // Without an id, an item is still keyed by its position: the added item
    // takes the state the first item had.
    assert_eq!(identity("added"), plain);
    assert_ne!(identity("plain"), plain);
    assert_eq!(identity("keyed"), keyed);

    reveal(&state, "target", cx);
    assert!(is_in_view("target", cx));
}

/// The tints painted at full strength. A rounded quad is painted in pieces
/// that share its bounds, so count the bounds.
fn painted_tints(cx: &mut VisualTestContext) -> usize {
    cx.update(|window, cx| {
        let tint: gpui::Background = cx.theme().selection.into();
        let mut bounds = window
            .painted_quads()
            .into_iter()
            .filter(|quad| quad.background == tint)
            .map(|quad| quad.bounds)
            .collect::<Vec<_>>();
        bounds.dedup();
        bounds.len()
    })
}

fn reveal_state(state: &Entity<SettingsState>, cx: &mut VisualTestContext) -> Option<bool> {
    cx.update(|_, cx| state.read(cx).revealed.as_ref().map(|item| item.fading))
}

/// Plays the tint's fade-in to its end.
fn fade_in(cx: &mut VisualTestContext) {
    let duration = cx.update(|_, cx| cx.theme().motion.duration_normal);
    cx.executor().advance_clock(duration);
    draw(cx);
    next_frame(cx);
}

#[gpui::test]
fn the_tint_fades_in_holds_without_frames_and_fades_out(cx: &mut TestAppContext) {
    let (_, state, cx) = open_state_host(reveal_pages(), None, cx);
    // Settles the scrollbar the reveal shows. The fade moves nothing, so it
    // still plays.
    cx.update(|_, cx| cx.set_reduce_motion(true));
    assert_eq!(painted_tints(cx), 0);

    reveal(&state, "font-size", cx);
    assert_eq!(painted_tints(cx), 0, "the tint fades in");
    fade_in(cx);
    assert_eq!(painted_tints(cx), 1);
    // The tint holds without drawing.
    assert_eq!(next_frame(cx), 0);

    // Counted from the reveal, which the fade-in follows.
    let hold = crate::setting::reveal::HIGHLIGHT_MAX_HOLD
        - cx.update(|_, cx| cx.theme().motion.duration_normal);
    cx.executor().advance_clock(hold - Duration::from_millis(1));
    draw(cx);
    assert_eq!(reveal_state(&state, cx), Some(false));
    assert_eq!(next_frame(cx), 0);

    cx.executor().advance_clock(Duration::from_millis(1));
    draw(cx);
    assert_eq!(reveal_state(&state, cx), Some(true));
    let fade = cx.update(|_, cx| cx.theme().motion.duration_slow);
    cx.executor().advance_clock(fade / 2);
    assert!(next_frame(cx) > 0, "the tint fades");
    assert_eq!(painted_tints(cx), 0);

    // Revealed again while it fades, the tint turns back.
    reveal(&state, "font-size", cx);
    assert_eq!(reveal_state(&state, cx), Some(false));
    fade_in(cx);
    assert_eq!(painted_tints(cx), 1);

    cx.update(|_, cx| state.update(cx, |state, cx| state.fade_highlight(cx)));
    cx.executor().advance_clock(fade);
    draw(cx);
    next_frame(cx);
    assert_eq!(reveal_state(&state, cx), None);
    assert_eq!(next_frame(cx), 0);
}

#[gpui::test]
fn the_hold_starts_when_the_window_is_active(cx: &mut TestAppContext) {
    let (_, state, cx) = open_state_host(reveal_pages(), None, cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    assert!(cx.update(|window, _| window.is_window_active()));
    cx.deactivate_window();
    assert!(!cx.update(|window, _| window.is_window_active()));

    reveal(&state, "font-size", cx);
    fade_in(cx);
    cx.executor()
        .advance_clock(crate::setting::reveal::HIGHLIGHT_MAX_HOLD * 3);
    draw(cx);
    assert_eq!(reveal_state(&state, cx), Some(false));
    assert_eq!(painted_tints(cx), 1);
    assert_eq!(next_frame(cx), 0);

    cx.update(|window, _| window.activate_window());
    draw(cx);
    cx.executor()
        .advance_clock(crate::setting::reveal::HIGHLIGHT_MAX_HOLD - Duration::from_millis(1));
    draw(cx);
    assert_eq!(reveal_state(&state, cx), Some(false));
    cx.executor().advance_clock(Duration::from_millis(1));
    draw(cx);
    assert_eq!(reveal_state(&state, cx), Some(true));
}

#[gpui::test]
fn working_in_the_settings_ends_the_hold(cx: &mut TestAppContext) {
    let (_, state, cx) = open_state_host(reveal_pages(), None, cx);
    let at = point(px(600.), px(300.));
    let interactions: [Box<dyn Fn(&mut VisualTestContext)>; 3] = [
        Box::new(move |cx| cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none())),
        Box::new(move |cx| {
            cx.simulate_event(ScrollEvent {
                position: at,
                delta: ScrollDelta::Pixels(point(px(0.), px(-20.))),
                ..Default::default()
            })
        }),
        Box::new({
            let state = state.clone();
            move |cx| {
                cx.update(|window, cx| window.focus(&state.focus_handle(cx), cx));
                cx.simulate_keystrokes("a");
            }
        }),
    ];
    for interact in interactions {
        reveal(&state, "font-size", cx);
        fade_in(cx);
        assert_eq!(reveal_state(&state, cx), Some(false));
        interact(cx);
        draw(cx);
        assert_eq!(reveal_state(&state, cx), Some(true));
        let fade = cx.update(|_, cx| cx.theme().motion.duration_slow);
        cx.executor().advance_clock(fade);
        draw(cx);
        assert_eq!(reveal_state(&state, cx), None);
    }
}

#[gpui::test]
fn a_reveal_is_announced(cx: &mut TestAppContext) {
    let titled = |title: &'static str, id: &'static str| {
        SettingItem::new(title, SettingField::switch(|_| false, |_, _| {})).id(id)
    };
    let pages = vec![
        SettingPage::new("General").group(SettingGroup::new().item(titled("Language", "language"))),
        SettingPage::new("Appearance").group(SettingGroup::new().title("Fonts").items([
            titled("Line Height", "line-height"),
            item("custom").id("custom"),
        ])),
    ];
    let (_, state, cx) = open_state_host(pages, None, cx);
    // The announcement is drawn for assistive technology, so connect one:
    // without it the element is skipped and there is nothing to read.
    cx.simulate_accessibility_activation();
    draw(cx);
    let announcement = |cx: &mut VisualTestContext| {
        cx.debug_bounds("settings-reveal-announcement").map(|_| {
            cx.update(|_, cx| {
                state
                    .read(cx)
                    .revealed
                    .as_ref()
                    .unwrap()
                    .announcement
                    .clone()
            })
        })
    };
    assert_eq!(announcement(cx), None);

    reveal(&state, "line-height", cx);
    assert_eq!(announcement(cx).as_deref(), Some("Line Height"));
    // A custom item has no title of its own.
    reveal(&state, "custom", cx);
    assert_eq!(announcement(cx).as_deref(), Some("Fonts"));
}

#[cfg(feature = "test-support")]
fn folded_page_pages() -> Vec<SettingPage> {
    vec![
        SettingPage::new("General").group(SettingGroup::new().item(item("language"))),
        SettingPage::new("Appearance").group(SettingGroup::new().item(item("theme"))),
        SettingPage::new("Editor").groups([
            SettingGroup::new().title("Fonts").item(item("font")),
            SettingGroup::new().title("Tabs").item(item("tab size")),
            SettingGroup::new()
                .title("Cursor")
                .item(item("cursor style").id("cursor-style")),
        ]),
    ]
}

/// A sidebar row by its label: whether it is expanded and selected, or
/// `None` while it is not drawn.
#[cfg(feature = "test-support")]
fn sidebar_row(
    label: &str,
    cx: &mut VisualTestContext,
) -> Option<(Option<bool>, Option<bool>, gpui::Bounds<Pixels>)> {
    cx.update(|window, _| {
        gpui_base::test_support::find_all(window, &[], &"sidebar-item".into())
            .into_iter()
            .find(|row| row.label() == Some(label))
            .map(|row| (row.expanded(), row.selected(), row.bounds()))
    })
}

#[cfg(feature = "test-support")]
#[gpui::test]
fn the_sidebar_unfolds_the_page_the_state_goes_to(cx: &mut TestAppContext) {
    let (host, state, cx) = open_state_host(folded_page_pages(), None, cx);
    let expanded = |label, cx: &mut VisualTestContext| sidebar_row(label, cx).map(|row| row.0);
    let selected = |label, cx: &mut VisualTestContext| sidebar_row(label, cx).map(|row| row.1);
    assert_eq!(expanded("Editor", cx), Some(Some(false)));
    assert_eq!(selected("Tabs", cx), None);

    // Going to a group of a folded page shows the group as selected.
    cx.update(|_, cx| {
        state.update(cx, |state, cx| {
            state.set_selected_index(
                SelectIndex {
                    page_ix: 2,
                    group_ix: Some(1),
                },
                cx,
            )
        })
    });
    draw(cx);
    assert_eq!(expanded("Editor", cx), Some(Some(true)));
    assert_eq!(selected("Tabs", cx), Some(Some(true)));

    // The user folds the page on display, and it stays folded.
    let (_, _, bounds) = sidebar_row("Editor", cx).unwrap();
    cx.simulate_click(
        point(bounds.left() + px(16.), bounds.center().y),
        Default::default(),
    );
    draw(cx);
    assert_eq!(expanded("Editor", cx), Some(Some(false)));
    for _ in 0..2 {
        cx.update(|_, cx| host.update(cx, |_, cx| cx.notify()));
        draw(cx);
    }
    assert_eq!(expanded("Editor", cx), Some(Some(false)));
    assert_eq!(selected("Editor", cx), Some(Some(true)));

    // Revealing an item on it from another page unfolds it again.
    cx.update(|_, cx| {
        state.update(cx, |state, cx| {
            state.set_selected_index(SelectIndex::default(), cx)
        })
    });
    draw(cx);
    reveal(&state, "cursor-style", cx);
    assert_eq!(
        cx.update(|_, cx| state.read(cx).selected_index()),
        SelectIndex {
            page_ix: 2,
            group_ix: Some(2),
        }
    );
    assert_eq!(expanded("Editor", cx), Some(Some(true)));
    assert_eq!(selected("Cursor", cx), Some(Some(true)));
}

#[cfg(feature = "test-support")]
#[gpui::test]
fn a_reveal_before_the_first_frame_unfolds_its_page(cx: &mut TestAppContext) {
    let (_, _, cx) = open_state_host(folded_page_pages(), Some("cursor-style"), cx);
    next_frame(cx);
    assert_eq!(sidebar_row("Editor", cx).map(|row| row.0), Some(Some(true)));
    assert_eq!(sidebar_row("Cursor", cx).map(|row| row.1), Some(Some(true)));
}

#[gpui::test]
fn searchable_false_leaves_out_the_search_field(cx: &mut TestAppContext) {
    struct Host(bool);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Settings::new("settings").searchable(self.0).pages([
                SettingPage::new("General").group(SettingGroup::new().item(item("language"))),
                SettingPage::new("Appearance").group(SettingGroup::new().item(item("theme"))),
            ])
        }
    }

    fn text_inputs(searchable: bool, cx: &mut TestAppContext) -> usize {
        let (_, cx) = cx.add_window_view(move |_, _| Host(searchable));
        cx.simulate_accessibility_activation();
        draw(cx);
        let tree = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("the accessibility tree is captured");
        let tree: serde_json::Value = serde_json::from_str(&tree).expect("tree json parses");
        tree["nodes"]
            .as_object()
            .expect("nodes")
            .values()
            .filter(|node| node["aria"]["role"] == "TextInput")
            .count()
    }

    cx.update(crate::init);
    assert_eq!(text_inputs(true, cx), 1);
    assert_eq!(text_inputs(false, cx), 0);
}

#[gpui::test]
fn without_the_search_field_the_state_focuses_the_pages(cx: &mut TestAppContext) {
    struct Host(Entity<SettingsState>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let page =
                |keyword| SettingPage::new(keyword).group(SettingGroup::new().item(item(keyword)));
            div().size_full().child(
                Settings::new("settings")
                    .state(&self.0)
                    .searchable(false)
                    .page(page("general"))
                    .section(SettingSection::new("Editor").pages([page("font"), page("theme")])),
            )
        }
    }

    cx.update(crate::init);
    let mut state = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let host = cx.new(|cx| Host(cx.new(|cx| SettingsState::new(window, cx))));
        state = Some(host.read(cx).0.clone());
        Root::new(host, window, cx)
    });
    let state = state.unwrap();
    cx.simulate_resize(size(px(1000.), px(700.)));
    draw(cx);

    // Focusing the state puts the arrow keys on the pages at once, and on the
    // section with the page on display.
    let page_after = |keys: &str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.focus(&state.focus_handle(cx), cx));
        draw(cx);
        cx.simulate_keystrokes(keys);
        draw(cx);
        cx.update(|_, cx| state.read(cx).selected_index().page_ix)
    };
    assert_eq!(page_after("down enter", cx), 1);
    assert_eq!(page_after("down enter", cx), 2);
}

/// A composition reaches the setting when it is committed. Until then the field
/// shows it, rather than the setting's value, which does not have it yet.
#[gpui::test]
fn a_text_field_keeps_the_text_an_input_method_composes(cx: &mut TestAppContext) {
    use crate::{WindowExt as _, input::AnyInputState};
    use gpui::EntityInputHandler as _;

    #[derive(Default)]
    struct Name(gpui::SharedString);
    impl gpui::Global for Name {}

    cx.update(|cx| cx.set_global(Name("abcd".into())));
    let item = SettingItem::new(
        "Name",
        SettingField::input(
            |cx| cx.global::<Name>().0.clone(),
            |value, cx| cx.global_mut::<Name>().0 = value,
        ),
    );
    let page = SettingPage::new("General").group(SettingGroup::new().items([item]));
    let (_, _, cx) = open_state_host(vec![page], None, cx);
    let editor = cx.update(|window, _| {
        gpui_base::test_support::snapshots(window)
            .into_iter()
            .filter(|element| element.path().contains(&"item-0".into()))
            .max_by_key(|element| element.path().len())
            .unwrap()
    });
    cx.simulate_click(editor.bounds().center(), Modifiers::default());
    cx.simulate_keystrokes("home right right");
    draw(cx);

    // What an input method does to the focused field, a frame apart.
    let input = |cx: &mut VisualTestContext, text: &str, marked: bool| {
        let text = cx.update(|window, cx| {
            let Some(AnyInputState::Input(state)) = window.focused_input(cx) else {
                panic!("the field is focused");
            };
            state.update(cx, |state, cx| {
                if marked {
                    state.replace_and_mark_text_in_range(None, text, None, window, cx);
                } else {
                    state.replace_text_in_range(None, text, window, cx);
                }
            });
            state
        });
        cx.run_until_parked();
        draw(cx);
        text.read_with(cx, |state, _| state.value())
    };
    assert_eq!(input(cx, "n", true), "abncd");
    assert_eq!(input(cx, "ni", true), "abnicd");
    assert_eq!(cx.update(|_, cx| cx.global::<Name>().0.clone()), "abcd");
    assert_eq!(input(cx, "你", false), "ab你cd");
    assert_eq!(cx.update(|_, cx| cx.global::<Name>().0.clone()), "ab你cd");
}

#[gpui::test]
fn search_ignores_spaces_around_the_query(cx: &mut TestAppContext) {
    let (host, cx) = setup(cx);
    // A space typed after the word still finds the setting the word finds.
    search(&host, "font ", cx);
    assert!(cx.debug_bounds("setting-1-2-1").is_some());
    assert!(cx.debug_bounds("settings-no-results").is_none());

    search(&host, "  theme", cx);
    assert!(cx.debug_bounds("setting-1-1-0").is_some());
    assert!(cx.debug_bounds("setting-1-2-1").is_some());

    // Spaces alone are no query: every setting shows.
    search(&host, "   ", cx);
    assert!(cx.debug_bounds("setting-1-0-0").is_some());
    assert!(cx.debug_bounds("settings-no-results").is_none());
}

/// The text and number fields at one position keep their input between
/// renders, but write to the setting they show, within its current limits.
#[gpui::test]
fn a_field_writes_to_the_setting_it_shows(cx: &mut TestAppContext) {
    use crate::setting::NumberFieldOptions;

    #[derive(Default)]
    struct Values(std::collections::BTreeMap<&'static str, String>);
    impl gpui::Global for Values {}

    fn value(key: &'static str, cx: &App) -> String {
        cx.global::<Values>()
            .0
            .get(key)
            .cloned()
            .unwrap_or_default()
    }

    let pages = |name: &'static str, size: &'static str, max: f64| {
        let options = NumberFieldOptions {
            min: 0.,
            max,
            ..Default::default()
        };
        vec![
            SettingPage::new("General").group(SettingGroup::new().items([
                SettingItem::new(
                    "Name",
                    SettingField::input(
                        move |cx| value(name, cx).into(),
                        move |value, cx| {
                            cx.global_mut::<Values>().0.insert(name, value.to_string());
                        },
                    ),
                ),
                SettingItem::new(
                    "Size",
                    SettingField::number_input(
                        options,
                        move |cx| value(size, cx).parse().unwrap_or(0.),
                        move |value, cx| {
                            cx.global_mut::<Values>().0.insert(size, value.to_string());
                        },
                    ),
                ),
            ])),
        ]
    };

    cx.update(|cx| cx.set_global(Values::default()));
    let (host, _, cx) = open_state_host(pages("name-a", "size-a", 10.), None, cx);
    cx.update(|_, cx| {
        host.update(cx, |host, cx| {
            host.pages = pages("name-b", "size-b", 100.);
            cx.notify();
        })
    });
    draw(cx);

    for (item, text) in [("item-0", "Ada"), ("item-1", "50")] {
        // The editor is the innermost element of the item.
        let editor = cx.update(|window, _| {
            gpui_base::test_support::snapshots(window)
                .into_iter()
                .filter(|element| element.path().contains(&item.into()))
                .max_by_key(|element| element.path().len())
                .unwrap()
        });
        cx.simulate_click(editor.bounds().center(), Modifiers::default());
        cx.simulate_input(text);
        draw(cx);
    }
    let values = cx.update(|_, cx| cx.global::<Values>().0.clone());
    assert_eq!(
        values.into_iter().collect::<Vec<_>>(),
        [("name-b", "Ada".to_string()), ("size-b", "50".to_string())]
    );
}
