use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, Size, StyledExt as _, h_flex,
    shortcut_input::{ShortcutInput, ShortcutInputEvent, ShortcutInputState},
    v_flex,
};
use gpui_kit::*;

use crate::{ChangeStorySize, section, story_toolbar};

pub struct ShortcutInputStory {
    new_tab: Entity<ShortcutInputState>,
    search: Entity<ShortcutInputState>,
    quit: Entity<ShortcutInputState>,
    last_change: Option<SharedString>,
    size: Size,
    _subscriptions: Vec<Subscription>,
}

impl super::Story for ShortcutInputStory {
    fn title() -> &'static str {
        "ShortcutInput"
    }

    fn description() -> &'static str {
        "Record a keyboard shortcut by pressing it."
    }

    fn new_view(window: &mut Window, cx: &mut App) -> Entity<impl Render> {
        Self::view(window, cx)
    }
}

impl ShortcutInputStory {
    pub fn view(window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self::new(window, cx))
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let os = cx.platform_info().os;
        let shortcut = |source| Keystroke::parse_with_os(source, os).unwrap();
        let new_tab = cx.new(|cx| {
            ShortcutInputState::new(window, cx).default_value(shortcut("secondary-shift-t"))
        });
        let search = cx.new(|cx| ShortcutInputState::new(window, cx));
        let quit =
            cx.new(|cx| ShortcutInputState::new(window, cx).default_value(shortcut("secondary-q")));
        let _subscriptions = [("New Tab", &new_tab), ("Search", &search)]
            .map(|(command, state)| {
                cx.subscribe(state, move |this, _, event, cx| {
                    let ShortcutInputEvent::Change(shortcut) = event;
                    let os = cx.platform_info().os;
                    this.last_change = Some(match shortcut {
                        Some(shortcut) => format!("{command}: {}", shortcut.unparse(os)).into(),
                        None => format!("{command}: cleared").into(),
                    });
                    cx.notify();
                })
            })
            .into();

        Self {
            new_tab,
            search,
            quit,
            last_change: None,
            size: Size::default(),
            _subscriptions,
        }
    }

    fn row(command: &'static str, input: ShortcutInput) -> impl IntoElement {
        h_flex()
            .w_full()
            .justify_between()
            .gap_4()
            .child(command)
            .child(input.accessibility_label(command).w(px(180.)))
    }
}

impl Focusable for ShortcutInputStory {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.new_tab.focus_handle(cx)
    }
}

impl Render for ShortcutInputStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_5()
            .on_action(cx.listener(|this, action: &ChangeStorySize, _, cx| {
                this.size = action.0;
                cx.notify();
            }))
            .child(story_toolbar(self.size))
            .child(
                section("Default")
                    .description(
                        "Click a field and press a shortcut. Backspace clears it and Escape leaves the field.",
                    )
                    .v_flex()
                    .w(px(400.))
                    .gap_3()
                    .child(Self::row(
                        "New Tab",
                        ShortcutInput::new(&self.new_tab)
                            .with_size(self.size)
                            .placeholder("Record shortcut"),
                    ))
                    .child(Self::row(
                        "Search",
                        ShortcutInput::new(&self.search)
                            .with_size(self.size)
                            .placeholder("Record shortcut"),
                    ))
                    .children(self.last_change.clone().map(|text| {
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(text)
                    })),
            )
            .child(section("Disabled").v_flex().w(px(400.)).child(Self::row(
                "Quit",
                ShortcutInput::new(&self.quit)
                    .with_size(self.size)
                    .disabled(true),
            )))
    }
}
