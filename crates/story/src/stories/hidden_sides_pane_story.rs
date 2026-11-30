use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, IndexPath, Sizable, Size, StyledExt as _, h_flex,
    hidden_sides_pane::{HiddenSidesPane, PaneSide},
    input::{InputEvent, InputState, NumberInput},
    scroll::ScrollableElement as _,
    select::{Select, SelectEvent, SelectState},
    switch::Switch,
    table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow},
    tag::Tag,
    v_flex,
};
use gpui_kit::*;

use std::time::Duration;

use crate::{section, story_toolbar};

/// Interactive example of the [`HiddenSidesPane`] with a live control
/// panel: the edge Select pins a side (None hands the strip back to the
/// mouse rules), the trigger distance and the animation duration fields
/// drive the other builder options while the pane runs. The caller owns
/// the pinned side — the Select writes it, the pane reports it back.
pub struct HiddenSidesPaneStory {
    focus_handle: FocusHandle,
    pin: bool,
    pinned: Option<PaneSide>,
    trigger_px: f64,
    duration_ms: f64,
    side_select: Entity<SelectState<Vec<&'static str>>>,
    trigger_input: Entity<InputState>,
    duration_input: Entity<InputState>,
    last_event: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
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

/// The State column as a token-colored tag.
fn state_tag(state: &str) -> Tag {
    match state {
        "edited" => Tag::warning().outline().child(state.to_string()),
        "saved" => Tag::success().outline().child(state.to_string()),
        _ => Tag::new().child(state.to_string()),
    }
    .xsmall()
}

impl HiddenSidesPaneStory {
    pub fn view(window: &mut Window, cx: &mut App) -> Entity<Self> {
        let side_select = cx.new(|cx| {
            SelectState::new(
                vec!["Top", "Right", "Bottom", "Left"],
                Some(IndexPath::default().row(0)),
                window,
                cx,
            )
        });
        let trigger_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("px")
                .default_value("16")
                .min(0.)
        });
        let duration_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("ms")
                .default_value("200")
                .min(0.)
        });

        cx.new(|cx| {
            let _subscriptions = vec![
                cx.subscribe_in(&side_select, window, Self::on_side_select_event),
                cx.subscribe_in(&trigger_input, window, Self::on_trigger_input_event),
                cx.subscribe_in(&duration_input, window, Self::on_duration_input_event),
            ];

            Self {
                focus_handle: cx.focus_handle(),
                pin: false,
                pinned: Some(PaneSide::Top),
                trigger_px: 16.,
                duration_ms: 200.,
                side_select,
                trigger_input,
                duration_input,
                last_event: None,
                _subscriptions,
            }
        })
    }

    fn event_label(&self) -> SharedString {
        self.last_event
            .clone()
            .unwrap_or_else(|| "No pin change yet.".into())
    }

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
            cx.notify();
        }
    }
    /// Live builder options: the pane reads these fields every render.
    fn on_trigger_input_event(
        &mut self,
        state: &Entity<InputState>,
        _: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Ok(value) = state.read(cx).value().parse::<f64>() {
            self.trigger_px = value;
            cx.notify();
        }
    }

    fn on_duration_input_event(
        &mut self,
        state: &Entity<InputState>,
        _: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Ok(value) = state.read(cx).value().parse::<f64>() {
            self.duration_ms = value;
            cx.notify();
        }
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
        let field = |label: &'static str, input: NumberInput| {
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(input)
        };
        let event_label = self.event_label();

        let toolbar_band = band("Toolbar — slides from the top");
        let outline_panel = v_flex()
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
            .child(
                Button::new("drawer-done")
                    .secondary()
                    .xsmall()
                    .label("Done"),
            );
        let palette = v_flex()
            .w(rems(5.))
            .h_full()
            .justify_center()
            .gap_2()
            .p_2()
            .text_sm()
            .text_color(theme.tab_foreground)
            .bg(theme.tokens.tab_active)
            .child(div().child("Palette"));
        let files: [(&str, &str, &str, &str); 12] = [
            ("src/main.rs", "12.4 kB", "2 days ago", "saved"),
            ("src/pane.rs", "8.1 kB", "3 hours ago", "edited"),
            ("src/theme.rs", "6.0 kB", "yesterday", "saved"),
            ("src/input.rs", "31.9 kB", "yesterday", "edited"),
            ("src/table.rs", "14.8 kB", "today", "edited"),
            ("src/motion.rs", "5.5 kB", "4 days ago", "saved"),
            ("src/switch.rs", "3.2 kB", "3 days ago", "saved"),
            ("tests/pane.rs", "4.7 kB", "5 days ago", "saved"),
            ("docs/guide.md", "18.2 kB", "1 week ago", "edited"),
            ("assets/logo.svg", "2.3 kB", "2 weeks ago", "saved"),
            ("Cargo.toml", "1.1 kB", "today", "saved"),
            ("README.md", "9.6 kB", "2 days ago", "saved"),
        ];
        let hover = theme.table_hover;

        let content = v_flex()
            .size_full()
            .gap_2()
            .p_3()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child("Files — sample data"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Approach an edge to slide a node in; the widgets keep their own mouse events."),
                    ),
            )
            .child(
                div()
                    .id("hs-files-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        Table::new()
                            .accessibility_label("Sample files")
                            .child(
                                TableHeader::new().child(
                                    TableRow::new()
                                        .child(
                                            TableHead::new().w(px(160.)).child(
                                                h_flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .child("File")
                                                    .child(
                                                        Icon::new(IconName::ChevronUp).size_3(),
                                                    ),
                                            ),
                                        )
                                        .child(
                                            TableHead::new()
                                                .text_right()
                                                .w(px(70.))
                                                .child("Size"),
                                        )
                                        .child(
                                            TableHead::new().w(px(110.)).child("Modified"),
                                        )
                                        .child(
                                            TableHead::new()
                                                .text_right()
                                                .child("State"),
                                        ),
                                ),
                            )
                            .child(
                                TableBody::new().children(
                                    files
                                        .iter()
                                        .map(|(file, size, modified, state)| {
                                            TableRow::new()
                                                .hover(|this| this.bg(hover))
                                                .child(
                                                    TableCell::new()
                                                        .w(px(160.))
                                                        .child(file.to_string()),
                                                )
                                                .child(
                                                    TableCell::new()
                                                        .text_right()
                                                        .child(size.to_string()),
                                                )
                                                .child(
                                                    TableCell::new().child(modified.to_string()),
                                                )
                                                .child(
                                                    TableCell::new()
                                                        .text_right()
                                                        .child(state_tag(state)),
                                                )
                                        })
                                        .collect::<Vec<_>>(),
                                ),
                            ),
                    ),
            );

        v_flex()
            .w_full()
            .gap_3()
            .child(story_toolbar(Size::default()))
            .child(
                section("Controls")
                    .description(
                        "Pin keeps a side open; unpinned, the pane is in mouse-edge mode: slide-in on approach, auto-hide on leave. The fields are live.",
                    )
                    .w_full()
                    .child(
                        h_flex()
                            .items_end()
                            .flex_wrap()
                            .gap_4()
                            .child(
                                v_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("Pin"),
                                    )
                                    .child(
                                        Switch::new("pin-toggle")
                                            .checked(self.pin)
                                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                                this.pin = *checked;
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("Pinned edge"),
                                    )
                                    .child(Select::new(&self.side_select).disabled(!self.pin)),
                            )
                            .child(field(
                                "Trigger distance (px)",
                                NumberInput::new(&self.trigger_input)
                                    .suffix(div().text_xs().child("px"))
                                    .stepper(true),
                            ))
                            .child(field(
                                "Animation (ms)",
                                NumberInput::new(&self.duration_input)
                                    .suffix(div().text_xs().child("ms"))
                                    .stepper(true),
                            ))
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
                        "One pane driven by the controls above: slide-in on the trigger edge, auto-hide on leave, pin without the delay.",
                    )
                    .w_full()
                    .child(
                        HiddenSidesPane::new("hidden-sides-live")
                            .content(content)
                            .top(toolbar_band)
                            .left(outline_panel)
                            .bottom(drawer)
                            .right(palette)
                            .trigger_distance(px(self.trigger_px as f32))
                            .animation_duration(Duration::from_millis(
                                self.duration_ms.max(0.) as u64
                            ))
                            .pinned_side(self.pin.then(|| self.pinned).flatten())
                            .on_pinned_change({
                                let view = cx.entity();
                                move |side, _, cx| {
                                    view.update(cx, |this, cx| {
                                        this.last_event = Some(match side {
                                            Some(side) => format!("pinned: {side:?}").into(),
                                            None => "unpinned".into(),
                                        });
                                        cx.notify();
                                    });
                                }
                            })
                            .h(px(240.)),
                    ),
            )
    }
}
