use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::Deserialize;

use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable, Size, StyledExt as _,
    button::{Button, ButtonGroup, ButtonVariants},
    h_flex,
    menu::PopupMenuItem,
    tab::{Tab, TabBar},
    theme::Theme,
    v_flex,
};

use crate::{ChangeStorySize, section, story_toolbar};

#[derive(Action, Clone, PartialEq, Eq, Deserialize)]
#[action(namespace = tabs_story, no_json)]
struct ToggleMoreMenu;

#[derive(Action, Clone, PartialEq, Eq, Deserialize)]
#[action(namespace = tabs_story, no_json)]
struct SetMaxTabWidth(usize);

/// The max tab widths to choose from in the story, `None` leaves tabs uncapped.
const MAX_WIDTHS: [Option<f32>; 5] = [None, Some(60.), Some(90.), Some(120.), Some(160.)];

/// One hover-preview card for the Preview section, built from the hovered
/// tab's index: the three content families a card can hold — a text note,
/// theme token boxes, and buttons — cycle across the bar's tabs. The theme
/// is captured cloned because `TabBar::preview_content` demands a `'static`
/// closure with no `App` in reach.
fn preview_card(ix: usize, theme: &Theme) -> AnyElement {
    let heading = |text: String| div().text_sm().font_semibold().child(text);

    match ix % 3 {
        0 => v_flex()
            .gap_1()
            .w(px(220.))
            .child(heading(format!("Tab {} note", ix + 1)))
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "Rest on a tab to read this card; the strip builds it from the tab's index.",
            ))
            .into_any_element(),
        1 => v_flex()
            .gap_2()
            .child(heading("Theme tokens".into()))
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .size_6()
                            .rounded(theme.radius)
                            .bg(theme.primary)
                            .border_1()
                            .border_color(theme.border),
                    )
                    .child(
                        div()
                            .size_6()
                            .rounded(theme.radius)
                            .bg(theme.accent)
                            .border_1()
                            .border_color(theme.border),
                    )
                    .child(
                        div()
                            .size_6()
                            .rounded(theme.radius)
                            .bg(theme.secondary)
                            .border_1()
                            .border_color(theme.border),
                    )
                    .child(
                        div()
                            .size_6()
                            .rounded(theme.radius)
                            .bg(theme.border)
                            .border_1()
                            .border_color(theme.border),
                    ),
            )
            .into_any_element(),
        _ => v_flex()
            .gap_2()
            .child(heading(format!("Tab {} actions", ix + 1)))
            .child(Button::new(format!("preview-card-primary-{ix}")).label("Primary"))
            .child(
                Button::new(format!("preview-card-secondary-{ix}"))
                    .secondary()
                    .label("Secondary"),
            )
            .child(
                Button::new(format!("preview-card-ghost-{ix}"))
                    .ghost()
                    .label("Ghost"),
            )
            .into_any_element(),
    }
}

pub struct TabsStory {
    focus_handle: FocusHandle,
    active_tab_ix: usize,
    dynamic_active_tab_ix: usize,
    dynamic_tabs: Vec<usize>,
    dynamic_next_tab_id: usize,
    dynamic_scroll_handle: ScrollHandle,
    size: Size,
    menu: bool,
    max_width_ix: usize,
}

impl super::Story for TabsStory {
    fn title() -> &'static str {
        "Tabs"
    }

    fn description() -> &'static str {
        "A set of layered sections of content—known as tab panels—that are displayed one at a time."
    }

    fn new_view(window: &mut Window, cx: &mut App) -> Entity<impl Render> {
        Self::view(window, cx)
    }
}

impl TabsStory {
    pub fn view(window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self::new(window, cx))
    }

    fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            active_tab_ix: 0,
            dynamic_active_tab_ix: 0,
            dynamic_tabs: vec![0, 1, 2],
            dynamic_next_tab_id: 3,
            dynamic_scroll_handle: ScrollHandle::new(),
            size: Size::default(),
            menu: false,
            max_width_ix: 0,
        }
    }

    fn set_active_tab(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Self>) {
        self.active_tab_ix = ix;
        cx.notify();
    }

    fn set_dynamic_active_tab(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Self>) {
        self.dynamic_active_tab_ix = ix;
        cx.notify();
    }

    fn add_dynamic_tab(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let id = self.dynamic_next_tab_id;
        self.dynamic_next_tab_id += 1;
        self.dynamic_tabs.push(id);
        self.dynamic_active_tab_ix = self.dynamic_tabs.len() - 1;
        self.dynamic_scroll_handle
            .scroll_to_item(self.dynamic_active_tab_ix);
        cx.notify();
    }

    /// Keep the dynamic tabs `keep` picks, given each one's index and the
    /// index of the tab whose menu was used; one tab always stays.
    fn close_dynamic_tabs(
        &mut self,
        ix: usize,
        keep: fn(usize, usize) -> bool,
        cx: &mut Context<Self>,
    ) {
        let mut at = 0;
        let before = self.dynamic_tabs.clone();
        self.dynamic_tabs.retain(|_| {
            at += 1;
            keep(at - 1, ix)
        });
        if self.dynamic_tabs.is_empty() {
            self.dynamic_tabs = vec![before[ix]];
        }
        self.dynamic_active_tab_ix = self.dynamic_active_tab_ix.min(self.dynamic_tabs.len() - 1);
        cx.notify();
    }

    fn remove_last_dynamic_tab(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.dynamic_tabs.len() <= 1 {
            return;
        }

        self.dynamic_tabs.pop();
        if self.dynamic_active_tab_ix >= self.dynamic_tabs.len() {
            self.dynamic_active_tab_ix = self.dynamic_tabs.len() - 1;
        }
        cx.notify();
    }
}

impl Focusable for TabsStory {
    fn focus_handle(&self, _: &gpui_kit::App) -> gpui_kit::FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TabsStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let max_width = MAX_WIDTHS[self.max_width_ix].map(px);
        let max_width_label = |width: Option<f32>| match width {
            Some(width) => format!("{width:.0}px"),
            None => "Unlimited".into(),
        };

        v_flex()
            .w_full()
            .gap_3()
            .on_action(cx.listener(|this, action: &ChangeStorySize, _, cx| {
                this.size = action.0;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleMoreMenu, _, cx| {
                this.menu = !this.menu;
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &SetMaxTabWidth, _, cx| {
                this.max_width_ix = action.0;
                cx.notify();
            }))
            .child(
                story_toolbar(self.size)
                    .dropdown_child(
                        Button::new("tabs-max-width").label(format!(
                            "Max width: {}",
                            max_width_label(MAX_WIDTHS[self.max_width_ix])
                        )),
                        {
                            let max_width_ix = self.max_width_ix;
                            move |menu, _, _| {
                                MAX_WIDTHS
                                    .iter()
                                    .enumerate()
                                    .fold(menu, |menu, (ix, width)| {
                                        menu.menu_with_check(
                                            max_width_label(*width),
                                            ix == max_width_ix,
                                            Box::new(SetMaxTabWidth(ix)),
                                        )
                                    })
                            }
                        },
                    )
                    .dropdown_child(Button::new("tabs-options").label("Options"), {
                        let menu = self.menu;
                        move |popup, _, _| {
                            popup.menu_with_check("More menu", menu, Box::new(ToggleMoreMenu))
                        }
                    }),
            )
            .child(
                section("Tabs").w_full().child(
                    TabBar::new("tabs")
                        .w_full()
                        .with_size(self.size)
                        .menu(self.menu)
                        .when_some(max_width, |this, max_width| this.max_width(max_width))
                        .selected_index(self.active_tab_ix)
                        .on_click(cx.listener(|this, ix: &usize, window, cx| {
                            this.set_active_tab(*ix, window, cx);
                        }))
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .prefix(
                            h_flex()
                                .mx_1()
                                .child(
                                    Button::new("back")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::ArrowLeft),
                                )
                                .child(
                                    Button::new("forward")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::ArrowRight),
                                ),
                        )
                        .child(Tab::new().label("Account"))
                        .child(Tab::new().label("Profile").disabled(true))
                        .child(Tab::new().label("Documents"))
                        .child(Tab::new().label("Mail"))
                        .child(Tab::new().label("Appearance"))
                        .child(Tab::new().label("Settings"))
                        .child(Tab::new().label("About"))
                        .child(Tab::new().label("License"))
                        .suffix(
                            h_flex()
                                .mx_1()
                                .child(Button::new("inbox").ghost().xsmall().icon(IconName::Inbox))
                                .child(
                                    Button::new("more")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Ellipsis),
                                ),
                        ),
                ),
            )
            .child(
                section("Underline Tabs").w_full().child(
                    TabBar::new("underline")
                        .w_full()
                        .underline()
                        .with_size(self.size)
                        .menu(self.menu)
                        .when_some(max_width, |this, max_width| this.max_width(max_width))
                        .selected_index(self.active_tab_ix)
                        .on_click(cx.listener(|this, ix: &usize, window, cx| {
                            this.set_active_tab(*ix, window, cx);
                        }))
                        .child("Account")
                        .child("Profile")
                        .child("Documents")
                        .child("Mail")
                        .child("Appearance")
                        .child("Settings")
                        .child("About")
                        .child("License"),
                ),
            )
            .child(
                section("Pill Tabs").w_full().child(
                    TabBar::new("pill")
                        .w_full()
                        .pill()
                        .with_size(self.size)
                        .menu(self.menu)
                        .when_some(max_width, |this, max_width| this.max_width(max_width))
                        .selected_index(self.active_tab_ix)
                        .on_click(cx.listener(|this, ix: &usize, window, cx| {
                            this.set_active_tab(*ix, window, cx);
                        }))
                        .child(Tab::new().label("Account"))
                        .child(Tab::new().label("Profile").disabled(true))
                        .child(Tab::new().label("Documents & Files"))
                        .child(Tab::new().label("Mail"))
                        .child(Tab::new().label("Appearance"))
                        .child(Tab::new().label("Settings"))
                        .child(Tab::new().label("About"))
                        .child(Tab::new().label("License")),
                ),
            )
            .child(
                section("Outline Tabs").w_full().child(
                    TabBar::new("outline")
                        .w_full()
                        .outline()
                        .with_size(self.size)
                        .menu(self.menu)
                        .when_some(max_width, |this, max_width| this.max_width(max_width))
                        .selected_index(self.active_tab_ix)
                        .on_click(cx.listener(|this, ix: &usize, window, cx| {
                            this.set_active_tab(*ix, window, cx);
                        }))
                        .child(Tab::new().label("Account"))
                        .child(Tab::new().label("Profile").disabled(true))
                        .child(Tab::new().label("Documents & Files"))
                        .child(Tab::new().label("Mail"))
                        .child(Tab::new().label("Appearance"))
                        .child(Tab::new().label("Settings"))
                        .child(Tab::new().label("About"))
                        .child(Tab::new().label("License")),
                ),
            )
            .child(
                section("Segmented Tabs").w_full().child(
                    TabBar::new("segmented")
                        .w_full()
                        .segmented()
                        .with_size(self.size)
                        .menu(self.menu)
                        .when_some(max_width, |this, max_width| this.max_width(max_width))
                        .selected_index(self.active_tab_ix)
                        .on_click(cx.listener(|this, ix: &usize, window, cx| {
                            this.set_active_tab(*ix, window, cx);
                        }))
                        .child(IconName::Bot)
                        .child(IconName::Calendar)
                        .child(IconName::Map)
                        .children(vec!["Appearance", "Settings", "About", "License"]),
                ),
            )
            .child(
                section("Folder Tabs").w_full().child(
                    v_flex()
                        .w_full()
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded(cx.theme().radius_lg)
                        .overflow_hidden()
                        .child(
                            TabBar::new("folder")
                                .w_full()
                                .folder()
                                .with_size(self.size)
                                .menu(self.menu)
                                .when_some(max_width, |this, max_width| this.max_width(max_width))
                                .selected_index(self.active_tab_ix)
                                .on_click(cx.listener(|this, ix: &usize, window, cx| {
                                    this.set_active_tab(*ix, window, cx);
                                }))
                                .children(
                                    [
                                        "Account",
                                        "Profile",
                                        "Documents",
                                        "Mail",
                                        "Appearance",
                                        "Settings",
                                        "About",
                                        "License",
                                    ]
                                    .into_iter()
                                    .map(|label| {
                                        Tab::new().label(label).suffix(
                                            Button::new(format!("folder-tab-close-{label}"))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::Close),
                                        )
                                    }),
                                )
                                .suffix(
                                    Button::new("folder-new-tab")
                                        .ghost()
                                        .xsmall()
                                        .mx_1()
                                        .icon(IconName::Plus),
                                ),
                        )
                        .child(div().h_20().bg(cx.theme().tab_active)),
                ),
            )
            .child(
                section("Dynamic Tabs")
                    .description(
                        "Tabs can be added, removed, and composed with prefix and suffix content. Right-click a tab to close it, the others, or those to its right.",
                    )
                    .w_full()
                    .child(
                        ButtonGroup::new("dynamic-tab-actions")
                            .outline()
                            .compact()
                            .child(
                                Button::new("add-tab")
                                    .label("Add Tab")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_dynamic_tab(window, cx);
                                    })),
                            )
                            .child(Button::new("remove-tab").label("Remove Last").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.remove_last_dynamic_tab(window, cx);
                                }),
                            )),
                    )
                    .child(
                        TabBar::new("segmented-dynamic")
                            .track_scroll(&self.dynamic_scroll_handle)
                            .w_full()
                            .segmented()
                            .with_size(self.size)
                            .when_some(max_width, |this, max_width| this.max_width(max_width))
                            .selected_index(self.dynamic_active_tab_ix)
                            .on_click(cx.listener(|this, ix: &usize, window, cx| {
                                this.set_dynamic_active_tab(*ix, window, cx);
                            }))
                            .context_menu({
                                let view = cx.entity();
                                move |ix, menu, _, _| {
                                    let close = |label: &str, keep: fn(usize, usize) -> bool| {
                                        let view = view.clone();
                                        PopupMenuItem::new(label.to_string()).on_click(
                                            move |_, _, cx| {
                                                view.update(cx, |this, cx| {
                                                    this.close_dynamic_tabs(ix, keep, cx);
                                                });
                                            },
                                        )
                                    };
                                    menu.item(close("Close", |at, ix| at != ix))
                                        .item(close("Close Others", |at, ix| at == ix))
                                        .item(close("Close to the Right", |at, ix| at <= ix))
                                }
                            })
                            .children(self.dynamic_tabs.iter().enumerate().map(|(ix, id)| {
                                let label = format!("Tab {id}");
                                Tab::new()
                                    .px_2()
                                    .prefix(Icon::new(IconName::BookOpen))
                                    .label(label)
                                    .suffix(
                                        Button::new(format!("dynamic-tab-close-{id}"))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Close),
                                    )
                                    .selected(self.dynamic_active_tab_ix == ix)
                            })),
                    ),
            )
            .child(
                section("Preview")
                    .description(
                        "Rest on a tab and the bar shows a hover card; preview_content builds it from the tab's index.",
                    )
                    .w_full()
                    .child(
                        TabBar::new("tab-preview")
                            .w_full()
                            .with_size(self.size)
                            .tab_preview(true)
                            .preview_content({
                                let theme = cx.theme().clone();
                                move |ix| preview_card(ix, &theme)
                            })
                            .child(Tab::new().label("Overview"))
                            .child(Tab::new().label("Tokens"))
                            .child(Tab::new().label("Actions"))
                            .child(Tab::new().label("Notes"))
                            .child(Tab::new().label("More")),
                    ),
            )
            .child(
                section("Filling Space")
                    .description("Segmented tabs can share the available width equally.")
                    .w_full()
                    .child(
                        TabBar::new("flex tabs")
                            .w_full()
                            .segmented()
                            .with_size(self.size)
                            .when_some(max_width, |this, max_width| this.max_width(max_width))
                            .selected_index(self.active_tab_ix)
                            .on_click(cx.listener(|this, ix: &usize, window, cx| {
                                this.set_active_tab(*ix, window, cx);
                            }))
                            .child(Tab::new().flex_1().label("About"))
                            .child(Tab::new().flex_1().label("Profile")),
                    ),
            )
    }
}
