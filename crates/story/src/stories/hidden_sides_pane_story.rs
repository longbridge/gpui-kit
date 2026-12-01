use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, IconName, IndexPath, Sizable, Size, StyledExt as _, h_flex,
    hidden_sides_pane::{HiddenSidesPane, PaneSide},
    scroll::ScrollableElement as _,
    select::{Select, SelectEvent, SelectState},
    switch::Switch,
    v_flex,
};
use gpui_kit::*;

use crate::{section, story_toolbar};

/// Interactive example of the [`HiddenSidesPane`]: a hover-opened toolbar
/// and outline along the edges of a dock-like work area. The edge grips
/// toggle the pin too — click a thin edge grip or Tab to it and press
/// Enter — and the Select mirrors the caller-owned pinned side.
pub struct HiddenSidesPaneStory {
    focus_handle: FocusHandle,
    pin: bool,
    pinned: Option<PaneSide>,
    side_select: Entity<SelectState<Vec<&'static str>>>,
    last_event: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl super::Story for HiddenSidesPaneStory {
    fn title() -> &'static str {
        "Hidden Sides Pane"
    }

    fn description() -> &'static str {
        "A pane whose side nodes slide over the content when the pointer approaches an edge."
    }

    fn new_view(window: &mut Window, cx: &mut App) -> Entity<impl Render> {
        let side_select = cx.new(|cx| {
            SelectState::new(
                vec!["Top", "Right", "Bottom", "Left"],
                Some(IndexPath::default().row(0)),
                window,
                cx,
            )
        });

        cx.new(|cx| {
            let _subscriptions =
                vec![cx.subscribe_in(&side_select, window, Self::on_side_select_event)];

            Self {
                focus_handle: cx.focus_handle(),
                pin: false,
                pinned: Some(PaneSide::Top),
                side_select,
                last_event: None,
                _subscriptions,
            }
        })
    }
}

impl Focusable for HiddenSidesPaneStory {
    fn focus_handle(&self, _: &gpui_kit::App) -> gpui_kit::FocusHandle {
        self.focus_handle.clone()
    }
}

impl HiddenSidesPaneStory {
    /// The edge Select drives the caller-owned pinned side.
    fn on_side_select_event(
        &mut self,
        _: &Entity<SelectState<Vec<&'static str>>>,
        event: &SelectEvent<Vec<&'static str>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let SelectEvent::Confirm(Some(value)) = event {
            self.pinned = match *value {
                "Top" => Some(PaneSide::Top),
                "Right" => Some(PaneSide::Right),
                "Bottom" => Some(PaneSide::Bottom),
                "Left" => Some(PaneSide::Left),
                _ => None,
            };
            self.pin = self.pinned.is_some();
            cx.notify();
        }
    }

    fn set_pinned(&mut self, side: Option<PaneSide>, cx: &mut Context<Self>) {
        self.pinned = side;
        self.pin = side.is_some();
        self.last_event = Some(match side {
            Some(side) => format!("pinned: {side:?}").into(),
            None => "unpinned".into(),
        });
        cx.notify();
    }
}

impl Render for HiddenSidesPaneStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();

        let toolbar = h_flex()
            .w_full()
            .h(rems(3.))
            .items_center()
            .gap_2()
            .px_3()
            .text_sm()
            .text_color(theme.tab_foreground)
            .bg(theme.tokens.tab_active)
            .child("Toolbar — hover the top edge")
            .child(
                Button::new("pane-add")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Plus)
                    .accessibility_label("Add"),
            )
            .child(
                Button::new("pane-copy")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Copy)
                    .accessibility_label("Copy"),
            );
        let outline = v_flex()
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
        let content = v_flex()
            .size_full()
            .gap_2()
            .p_3()
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(theme.foreground)
                    .child("Editor"),
            )
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "Approach an edge to slide a node in; the widgets keep their own mouse events.",
            ))
            .child(
                div()
                    .id("pane-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .p_3()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("The work area keeps its size: the hidden nodes slide over it."),
            );

        let event_label = self
            .last_event
            .clone()
            .unwrap_or_else(|| "No pin change yet.".into());

        v_flex()
            .w_full()
            .gap_3()
            .child(story_toolbar(Size::default()))
            .child(
                section("Controls")
                    .description(
                        "Pin keeps a side open; unpinned, the pane is in mouse-edge mode. The edge grips toggle the pin from the keyboard too.",
                    )
                    .w_full()
                    .child(
                        h_flex()
                            .items_end()
                            .flex_wrap()
                            .gap_4()
                            .child(
                                v_flex().gap_1().child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("Pin"),
                                ).child(
                                    Switch::new("pin-toggle")
                                        .checked(self.pin)
                                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                            this.set_pinned(
                                                checked.then(|| this.pinned.unwrap_or(PaneSide::Top)),
                                                cx,
                                            );
                                        })),
                                ),
                            )
                            .child(
                                v_flex().gap_1().child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("Pinned edge"),
                                ).child(Select::new(&self.side_select)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(event_label),
                            ),
                    ),
            )
            .child(
                section("Live pane")
                    .description(
                        "One pane driven by the controls above: slide-in on the trigger edge, auto-hide on leave, pin without the mouse.",
                    )
                    .w_full()
                    .child(
                        HiddenSidesPane::new("hidden-sides-live")
                            .content(content)
                            .top(toolbar)
                            .left(outline)
                            .side_size(PaneSide::Top, rems(3.))
                            .side_size(PaneSide::Left, rems(8.))
                            .trigger_distance(px(16.))
                            .pinned_side(self.pin.then(|| self.pinned).flatten())
                            .on_pinned_change({
                                let view = cx.entity();
                                move |side, _, cx| {
                                    view.update(cx, |this, cx| this.set_pinned(*side, cx));
                                }
                            })
                            .h(px(240.)),
                    ),
            )
    }
}
