use gpui_kit::component::{
    ActiveTheme as _, Size, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    hidden_sides_pane::{HiddenSidesPane, PaneSide},
    switch::Switch,
    v_flex,
};
use gpui_kit::*;

use std::time::Duration;

use crate::{section, story_toolbar};

/// Interactive example of the [`HiddenSidesPane`]: one content, four hidden
/// side nodes, and the pointer sliding them over it. The caller owns the
/// pinned side — the switch writes it, the pane reports it back.
pub struct HiddenSidesPaneStory {
    focus_handle: FocusHandle,
    pin_drawer: bool,
    last_event: Option<SharedString>,
}

impl super::Story for HiddenSidesPaneStory {
    fn title() -> &'static str {
        "Hidden Sides Pane"
    }

    fn description() -> &'static str {
        "A pane with hidden side nodes that slide over the content when the pointer approaches an edge."
    }

    fn new_view(window: &mut Window, cx: &mut App) -> Entity<impl Render> {
        Self::view(window, cx)
    }
}

impl Focusable for HiddenSidesPaneStory {
    fn focus_handle(&self, _: &gpui_kit::App) -> gpui_kit::FocusHandle {
        self.focus_handle.clone()
    }
}

impl HiddenSidesPaneStory {
    pub fn view(_window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self {
            focus_handle: cx.focus_handle(),
            pin_drawer: false,
            last_event: None,
        })
    }

    fn event_label(&self) -> SharedString {
        self.last_event
            .clone()
            .unwrap_or_else(|| "No pin change yet.".into())
    }
}

impl Render for HiddenSidesPaneStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let band = |text: &'static str| {
            h_flex()
                .items_center()
                .gap_2()
                .px_3()
                .text_sm()
                .text_color(theme.tab_foreground)
                .bg(theme.tokens.tab_active)
                .child(text)
        };
        let top_band = band("Toolbar — slides from the top");
        let right_band = band("Palette — pinned, mouse rules off");
        let event_label = self.event_label();

        let left_panel = v_flex()
            .w(rems(8.))
            .h_full()
            .gap_2()
            .p_3()
            .text_sm()
            .text_color(theme.tab_foreground)
            .bg(theme.tokens.tab_active)
            .child(div().font_semibold().child("Outline"))
            .child(div().child("Introduction"))
            .child(div().child("Setup"))
            .child(div().child("Usage"));

        let drawer = h_flex()
            .w_full()
            .h(rems(6.))
            .items_center()
            .justify_between()
            .px_3()
            .text_sm()
            .text_color(theme.tab_foreground)
            .bg(theme.tokens.tab_active)
            .child(div().child("Settings drawer — slides from the bottom"))
            .child(Button::new("drawer-done").secondary().label("Done"));

        // AnyElement is not cloneable, so the demo content is built per pane.
        let content = || {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .child("Move the pointer within 16px of an edge; leave to auto-hide."),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Side nodes overlay the content; they never push it."),
                )
                .into_any_element()
        };

        let pinned = self.pin_drawer.then_some(PaneSide::Bottom);

        v_flex()
            .w_full()
            .gap_3()
            .child(story_toolbar(Size::default()))
            .child(
                section("Default")
                    .description(
                        "Top and left side nodes, the 16px trigger and the 200ms slide of the reference.",
                    )
                    .w_full()
                    .child(
                        HiddenSidesPane::new("hidden-sides-default")
                            .content(content())
                            .top(top_band)
                            .left(left_panel)
                            .h(px(220.)),
                    ),
            )
            .child(
                section("Pinned drawer")
                    .description(
                        "The caller owns the pinned side: the switch pins the bottom drawer, the pane reports it back without the animation delay.",
                    )
                    .w_full()
                    .children([h_flex()
                        .items_center()
                        .gap_4()
                        .child(
                            Switch::new("pin-drawer-toggle")
                                .checked(self.pin_drawer)
                                .label("Pin drawer")
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.pin_drawer = *checked;
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(event_label),
                        )])
                    .child(
                        HiddenSidesPane::new("hidden-sides-drawer")
                            .content(v_flex().size_full().items_center().justify_center().child(
                                div().text_sm().child("Content of the drawer pane."),
                            ))
                            .bottom(drawer)
                            .pinned_side(pinned)
                            .on_pinned_change({
                                let view = cx.entity();
                                move |side, _, cx| {
                                    view.update(cx, |this, cx| {
                                        this.last_event = Some(match side {
                                            Some(PaneSide::Bottom) => "pinned: Bottom".into(),
                                            Some(_) => "pinned".into(),
                                            None => "unpinned".into(),
                                        });
                                        cx.notify();
                                    });
                                }
                            })
                            .animation_duration(Duration::from_millis(280))
                            .h(px(180.)),
                    ),
            )
            .child(
                section("Palette, mouse off")
                    .description(
                        "trigger_distance(0) turns every mouse rule off; only the pin shows the side.",
                    )
                    .w_full()
                    .child(
                        HiddenSidesPane::new("hidden-sides-palette")
                            .content(v_flex().size_full().items_center().justify_center().child(
                                div().text_sm().child("Content of the palette pane."),
                            ))
                            .right(right_band)
                            .trigger_distance(px(0.))
                            .pinned_side(Some(PaneSide::Right))
                            .side_size(PaneSide::Right, rems(5.))
                            .h(px(140.)),
                    ),
            )
    }
}
