use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _,
    button::Button,
    dock::{
        BasePanel, BottomDockSpan, DockArea, DockAreaState, DockLayout, DockPlacement, DockSkin,
        Panel, PanelEvent, PanelStyle, panel_handle, register_panel,
    },
    menu::PopupMenuItem,
    tab::TabVariant,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Window, div, px,
};

use crate::story_toolbar_group;

struct DemoPanelSpec {
    name: &'static str,
    title: &'static str,
    body: &'static str,
    closable: bool,
}

const EXPLORER: usize = 0;
const SEARCH: usize = 1;
const OUTLINE: usize = 2;
const EDITOR: usize = 3;
const PREVIEW: usize = 4;
const TERMINAL: usize = 5;
const PROBLEMS: usize = 6;

/// Every demo panel, used both to build the initial layout and to rebuild a
/// panel from its name when a saved layout is restored.
static DEMO_PANELS: [DemoPanelSpec; 7] = [
    DemoPanelSpec {
        name: "DockStoryExplorer",
        title: "Explorer",
        body: "Drag this tab into the center to open it beside the editor.",
        closable: true,
    },
    DemoPanelSpec {
        name: "DockStorySearch",
        title: "Search",
        body: "Two panels can share one tab group.",
        closable: true,
    },
    DemoPanelSpec {
        name: "DockStoryOutline",
        title: "Outline",
        body: "Side docks resize from their inner edge and collapse from the tab bar.",
        closable: true,
    },
    DemoPanelSpec {
        name: "DockStoryEditor",
        title: "Editor",
        body: "Drop a tab near an edge to split this group.",
        closable: false,
    },
    DemoPanelSpec {
        name: "DockStoryPreview",
        title: "Preview",
        body: "Drag the divider to resize the two center groups.",
        closable: true,
    },
    DemoPanelSpec {
        name: "DockStoryTerminal",
        title: "Terminal",
        body: "The bottom dock shares the workspace column.",
        closable: true,
    },
    DemoPanelSpec {
        name: "DockStoryProblems",
        title: "Problems",
        body: "No problems detected.",
        closable: true,
    },
];

struct DemoPanel {
    spec: &'static DemoPanelSpec,
    focus_handle: FocusHandle,
}

impl DemoPanel {
    fn new(spec: &'static DemoPanelSpec, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self {
            spec,
            focus_handle: cx.focus_handle(),
        })
    }

    fn register(cx: &mut App) {
        for spec in &DEMO_PANELS {
            register_panel(cx, spec.name, move |_, _, cx| {
                panel_handle(Self::new(spec, cx))
            });
        }
    }
}

impl EventEmitter<PanelEvent> for DemoPanel {}

impl Focusable for DemoPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl BasePanel for DemoPanel {
    fn panel_name(&self) -> &'static str {
        self.spec.name
    }

    fn closable(&self, _: &App) -> bool {
        self.spec.closable
    }
}

impl Panel for DemoPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        SharedString::from(self.spec.title)
    }
}

impl Render for DemoPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .text_color(cx.theme().foreground)
            .child(self.spec.body)
    }
}

pub struct DockStory {
    dock_area: Entity<DockArea>,
    skin: Rc<DockSkin>,
    close_button_visible: bool,
    tab_variant: TabVariant,
    saved_layout: Option<DockAreaState>,
}

impl super::Story for DockStory {
    fn title() -> &'static str {
        "Dock"
    }

    fn description() -> &'static str {
        "Drag tabs between groups or towards an edge to split the workspace."
    }

    fn paddings() -> gpui_kit::Pixels {
        px(0.)
    }

    fn new_view(window: &mut Window, cx: &mut App) -> Entity<impl Render> {
        DemoPanel::register(cx);
        let (dock_area, skin) = DockSkin::dock_area("dock-story", Some(1), window, cx);
        let panel =
            |index: usize, cx: &mut App| panel_handle(DemoPanel::new(&DEMO_PANELS[index], cx));

        dock_area.update(cx, |area, cx| {
            area.set_center(
                DockLayout::h_split()
                    .child(DockLayout::tabs().panel_view(panel(EDITOR, cx), cx), None)
                    .child(
                        DockLayout::tabs().panel_view(panel(PREVIEW, cx), cx),
                        Some(px(320.)),
                    ),
                window,
                cx,
            );
            area.set_dock(
                DockPlacement::Left,
                DockLayout::tabs()
                    .panel_view(panel(EXPLORER, cx), cx)
                    .panel_view(panel(SEARCH, cx), cx),
                window,
                cx,
            );
            area.set_dock(
                DockPlacement::Right,
                DockLayout::tabs().panel_view(panel(OUTLINE, cx), cx),
                window,
                cx,
            );
            area.set_dock(
                DockPlacement::Bottom,
                DockLayout::tabs()
                    .panel_view(panel(TERMINAL, cx), cx)
                    .panel_view(panel(PROBLEMS, cx), cx),
                window,
                cx,
            );
            for (placement, size) in [
                (DockPlacement::Left, px(220.)),
                (DockPlacement::Right, px(200.)),
                (DockPlacement::Bottom, px(160.)),
            ] {
                area.set_dock_size(placement, size, window, cx);
                area.set_dock_collapsible(placement, true, window, cx);
            }
        });
        skin.set_toggle_button_visible(true, cx);

        cx.new(|_| Self {
            dock_area,
            skin,
            close_button_visible: false,
            tab_variant: TabVariant::default(),
            saved_layout: None,
        })
    }
}

impl Render for DockStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close_button_visible = self.close_button_visible;
        let collapsed_tab_bar_visible = self.skin.is_collapsed_tab_bar_visible();
        let tab_variant = self.tab_variant;
        let panel_style = self.skin.panel_style();
        let split_divider_line_visible = self.skin.is_split_divider_line_visible();
        let toggle_button_visible = self.skin.is_toggle_button_visible();
        let locked = self.dock_area.read(cx).is_locked();
        let bottom_dock_span = self.dock_area.read(cx).bottom_dock_span();
        let story = cx.entity();
        v_flex()
            .size_full()
            .child(
                story_toolbar_group()
                    .p_2()
                    .child(
                        Button::new("dock-save-layout")
                            .label("Save layout")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.saved_layout = Some(this.dock_area.read(cx).dump(cx));
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("dock-restore-layout")
                            .label("Restore layout")
                            .disabled(self.saved_layout.is_none())
                            .on_click(cx.listener(|this, _, window, cx| {
                                let Some(state) = this.saved_layout.clone() else {
                                    return;
                                };
                                if let Err(err) = this
                                    .dock_area
                                    .update(cx, |area, cx| area.load(state, window, cx))
                                {
                                    tracing::error!("Failed to restore dock layout: {err}");
                                }
                            })),
                    )
                    .dropdown_child(
                        Button::new("dock-options").label("Options"),
                        move |menu, window, cx| {
                            menu.submenu("Panel style", window, cx, {
                                let story = story.clone();
                                move |menu, window, _| {
                                    [("Auto", PanelStyle::Auto), ("Tab bar", PanelStyle::TabBar)]
                                        .into_iter()
                                        .fold(menu, |menu, (label, style)| {
                                            menu.item(
                                                PopupMenuItem::new(label)
                                                    .checked(panel_style == style)
                                                    .on_click(window.listener_for(
                                                        &story,
                                                        move |this, _, _, cx| {
                                                            this.skin.set_panel_style(style, cx);
                                                            cx.notify();
                                                        },
                                                    )),
                                            )
                                        })
                                }
                            })
                            .item(PopupMenuItem::new("Lock layout").checked(locked).on_click(
                                window.listener_for(&story, |this, _, window, cx| {
                                    this.dock_area.update(cx, |area, cx| {
                                        let locked = !area.is_locked();
                                        area.set_locked(locked, window, cx);
                                    });
                                    cx.notify();
                                }),
                            ))
                            .submenu("Bottom dock span", window, cx, {
                                let story = story.clone();
                                move |menu, window, _| {
                                    [
                                        ("Center", BottomDockSpan::Center),
                                        ("Left and center", BottomDockSpan::LeftAndCenter),
                                        ("Center and right", BottomDockSpan::CenterAndRight),
                                        ("Full", BottomDockSpan::Full),
                                    ]
                                    .into_iter()
                                    .fold(
                                        menu,
                                        |menu, (label, span)| {
                                            menu.item(
                                                PopupMenuItem::new(label)
                                                    .checked(bottom_dock_span == span)
                                                    .on_click(window.listener_for(
                                                        &story,
                                                        move |this, _, _, cx| {
                                                            this.dock_area.update(
                                                                cx,
                                                                |area, cx| {
                                                                    area.set_bottom_dock_span(
                                                                        span, cx,
                                                                    );
                                                                },
                                                            );
                                                            cx.notify();
                                                        },
                                                    )),
                                            )
                                        },
                                    )
                                }
                            })
                            .submenu("Tab variant", window, cx, {
                                let story = story.clone();
                                move |menu, window, _| {
                                    [
                                        ("Tab", TabVariant::Tab),
                                        ("Outline", TabVariant::Outline),
                                        ("Pill", TabVariant::Pill),
                                        ("Segmented", TabVariant::Segmented),
                                        ("Underline", TabVariant::Underline),
                                        ("Folder", TabVariant::Folder),
                                    ]
                                    .into_iter()
                                    .fold(
                                        menu,
                                        |menu, (label, variant)| {
                                            menu.item(
                                                PopupMenuItem::new(label)
                                                    .checked(tab_variant == variant)
                                                    .on_click(window.listener_for(
                                                        &story,
                                                        move |this, _, _, cx| {
                                                            this.tab_variant = variant;
                                                            this.skin.set_tab_variant(variant, cx);
                                                            cx.notify();
                                                        },
                                                    )),
                                            )
                                        },
                                    )
                                }
                            })
                            .separator()
                            .item(
                                PopupMenuItem::new("Tab close buttons")
                                    .checked(close_button_visible)
                                    .on_click(window.listener_for(&story, |this, _, _, cx| {
                                        this.close_button_visible = !this.close_button_visible;
                                        this.skin.set_close_button_visible(
                                            this.close_button_visible,
                                            cx,
                                        );
                                        cx.notify();
                                    })),
                            )
                            .item(
                                PopupMenuItem::new("Collapsed bottom tab bar")
                                    .checked(collapsed_tab_bar_visible)
                                    .on_click(window.listener_for(&story, |this, _, _, cx| {
                                        let visible = !this.skin.is_collapsed_tab_bar_visible();
                                        this.skin.set_collapsed_tab_bar_visible(visible, cx);
                                        cx.notify();
                                    })),
                            )
                            .item(
                                PopupMenuItem::new("Split divider lines")
                                    .checked(split_divider_line_visible)
                                    .on_click(window.listener_for(&story, |this, _, _, cx| {
                                        let visible = !this.skin.is_split_divider_line_visible();
                                        this.skin.set_split_divider_line_visible(visible, cx);
                                        cx.notify();
                                    })),
                            )
                            .item(
                                PopupMenuItem::new("Dock toggle buttons")
                                    .checked(toggle_button_visible)
                                    .on_click(window.listener_for(&story, |this, _, _, cx| {
                                        let visible = !this.skin.is_toggle_button_visible();
                                        this.skin.set_toggle_button_visible(visible, cx);
                                        cx.notify();
                                    })),
                            )
                        },
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(self.dock_area.clone()),
            )
    }
}
