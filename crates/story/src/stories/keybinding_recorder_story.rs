use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, Keystroke, ParentElement as _, Render, SharedString, Styled as _, Subscription,
    Window, div, px,
};

use gpui_kit::component::{
    Disableable as _, Sizable, Size, h_flex,
    keybinding_recorder::{KeybindingRecorder, KeybindingRecorderEvent, KeybindingRecorderState},
    v_flex,
};

use crate::{ChangeStorySize, section, story_toolbar};

pub struct KeybindingRecorderStory {
    focus_handle: FocusHandle,
    empty: Entity<KeybindingRecorderState>,
    bound: Entity<KeybindingRecorderState>,
    disabled: Entity<KeybindingRecorderState>,
    last_change: SharedString,
    size: Size,
    _subscriptions: Vec<Subscription>,
}

impl super::Story for KeybindingRecorderStory {
    fn title() -> &'static str {
        "KeybindingRecorder"
    }

    fn description() -> &'static str {
        "Record a single shortcut or a two-stroke chord."
    }

    fn new_view(window: &mut Window, cx: &mut App) -> Entity<impl Render> {
        Self::view(window, cx)
    }
}

impl KeybindingRecorderStory {
    pub fn view(window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self::new(window, cx))
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let empty = cx.new(|cx| KeybindingRecorderState::new(window, cx));
        let bound = cx.new(|cx| {
            KeybindingRecorderState::new(window, cx).default_value([
                Keystroke::parse("cmd-k").unwrap(),
                Keystroke::parse("cmd-s").unwrap(),
            ])
        });
        let disabled = cx.new(|cx| {
            KeybindingRecorderState::new(window, cx)
                .default_value([Keystroke::parse("ctrl-alt-delete").unwrap()])
        });
        let _subscriptions = vec![cx.subscribe(&bound, |this, _, event, cx| {
            let KeybindingRecorderEvent::Change(binding) = event;
            this.last_change = match binding {
                Some(binding) => {
                    let os = cx.platform_info().os;
                    let text = binding
                        .iter()
                        .map(|stroke| stroke.unparse(os))
                        .collect::<Vec<_>>()
                        .join(" ");
                    format!("Changed to {text}").into()
                }
                None => "Cleared".into(),
            };
            cx.notify();
        })];

        Self {
            focus_handle: cx.focus_handle(),
            empty,
            bound,
            disabled,
            last_change: "No change yet".into(),
            size: Size::default(),
            _subscriptions,
        }
    }
}

impl Focusable for KeybindingRecorderStory {
    fn focus_handle(&self, _: &gpui_kit::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for KeybindingRecorderStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_3()
            .on_action(cx.listener(|this, action: &ChangeStorySize, _, cx| {
                this.size = action.0;
                cx.notify();
            }))
            .child(story_toolbar(self.size))
            .child(
                section("Recorder")
                    .description(
                        "Click a field and press one or two keystrokes. Enter, blur, or a short pause commits; Escape or clicking again cancels.",
                    )
                    .w(px(560.))
                    .child(
                        v_flex()
                            .w_full()
                            .gap_3()
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_4()
                                    .child(div().child("Run"))
                                    .child(
                                        KeybindingRecorder::new(&self.empty)
                                            .with_size(self.size)
                                            .placeholder("Record a shortcut"),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_4()
                                    .child(div().child("Chord"))
                                    .child(
                                        KeybindingRecorder::new(&self.bound)
                                            .with_size(self.size)
                                            .accessibility_label("Chord"),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_4()
                                    .child(div().child("Disabled"))
                                    .child(
                                        KeybindingRecorder::new(&self.disabled)
                                            .with_size(self.size)
                                            .disabled(true),
                                    ),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .child(format!("Last change: {}", self.last_change)),
                            ),
                    ),
            )
    }
}
