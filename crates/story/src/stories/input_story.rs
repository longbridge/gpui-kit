use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement, IntoElement, ParentElement as _,
    Render, Role, Styled, Subscription, Task, Window, div,
};

use crate::{ChangeStorySize, section, story_toolbar};
use gpui_kit::component::{button::*, input::*, label::Label, list::*, *};

pub fn init(_: &mut App) {}

const METRICS: [&str; 7] = [
    "cpu.load",
    "cpu.temperature",
    "disk.cpu_wait",
    "disk.read_bytes",
    "memory.available",
    "memory.used",
    "network.received_bytes",
];

/// Searches like a remote service: replacing the task `perform_search` returns
/// drops it, so the timer is the debounce and an older query never lands.
struct MetricDelegate {
    input: Entity<InputState>,
    items: Vec<&'static str>,
    selected: Option<IndexPath>,
}

impl MetricDelegate {
    fn new(input: Entity<InputState>) -> Self {
        Self {
            input,
            items: Vec::new(),
            selected: None,
        }
    }
}

impl ListDelegate for MetricDelegate {
    type Item = ListItem;

    fn perform_search(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        let query = query.to_lowercase();
        cx.spawn_in(window, async move |list, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(150))
                .await;
            _ = list.update(cx, |list, cx| {
                list.delegate_mut().items = METRICS
                    .into_iter()
                    .filter(|metric| metric.contains(&query) && *metric != query)
                    .collect();
                cx.notify();
            });
        })
    }

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.items.len()
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let metric = self.items.get(ix.row)?;
        Some(ListItem::new(ix.row).child(*metric))
    }

    fn set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
        self.selected = ix;
    }

    fn confirm(&mut self, _: bool, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        let Some(metric) = self.selected.and_then(|ix| self.items.get(ix.row)) else {
            return;
        };
        self.input
            .update(cx, |input, cx| input.replace_all(*metric, window, cx));
    }
}

pub struct InputStory {
    tokens: Entity<super::input_tokens::TokenExample>,
    completion: Entity<super::input_completion::CompletionExample>,
    input1: Entity<InputState>,
    input2: Entity<InputState>,
    input_esc: Entity<InputState>,
    input_text_centered: Entity<InputState>,
    input_text_right: Entity<InputState>,
    mask_input: Entity<InputState>,
    disabled_input: Entity<InputState>,
    readonly_input: Entity<InputState>,
    prefix_input1: Entity<InputState>,
    suffix_input1: Entity<InputState>,
    both_input1: Entity<InputState>,
    complete_input: Entity<InputState>,
    complete_disabled_input: Entity<InputState>,
    small_input: Entity<InputState>,
    phone_input: Entity<InputState>,
    mask_input2: Entity<InputState>,
    currency_input: Entity<InputState>,
    custom_input: Entity<InputState>,
    custom_menu_input: Entity<InputState>,
    color_input: Entity<InputState>,
    metric_input: Entity<InputState>,
    metric_list: Entity<ListState<MetricDelegate>>,
    content_type_inputs: Vec<ContentTypeInput>,
    size: gpui_kit::component::Size,

    _subscriptions: Vec<Subscription>,
}

struct ContentTypeInput {
    label: &'static str,
    content_type: InputContentType,
    input: Entity<InputState>,
    mask_toggle: bool,
}

impl super::Story for InputStory {
    fn title() -> &'static str {
        "Input"
    }

    fn description() -> &'static str {
        "Capture and validate short-form text, credentials, identifiers, and formatted values."
    }

    fn closable() -> bool {
        false
    }

    fn new_view(window: &mut Window, cx: &mut App) -> Entity<impl Render> {
        Self::view(window, cx)
    }
}

impl InputStory {
    pub fn view(window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self::new(window, cx))
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input1 = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value("Hello 世界，this is GPUI component, this is a long text.")
        });

        let input2 = cx.new(|cx| InputState::new(window, cx).placeholder("Enter text here..."));
        let input_esc = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter text and clear it by pressing ESC")
                .clean_on_escape()
        });

        let mask_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Enter your password...")
                .default_value("this-is-password-中文🚀🎉")
        });

        let prefix_input1 =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search some thing..."));
        let suffix_input1 = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("This input only support [a-zA-Z0-9] characters.")
                .pattern(regex::Regex::new(r"^[a-zA-Z0-9]*$").unwrap())
        });
        let both_input1 = cx.new(|cx| {
            InputState::new(window, cx).placeholder("This input have prefix and suffix.")
        });
        let complete_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search account...")
                .default_value("jane.doe@example.com")
        });
        let complete_disabled_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search account...")
                .default_value("disabled.account@example.com")
        });

        let phone_input = cx.new(|cx| InputState::new(window, cx).mask_pattern("(999)-999-9999"));
        let mask_input2 = cx.new(|cx| InputState::new(window, cx).mask_pattern("AAA-###-AAA"));
        let currency_input = cx.new(|cx| {
            InputState::new(window, cx).mask_pattern(MaskPattern::Number {
                separator: Some(','),
                fraction: Some(3),
            })
        });
        let custom_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Custom Input use monospace, 0123456789.")
                .context_menu(false)
        });

        let custom_menu_input = cx
            .new(|cx| InputState::new(window, cx).placeholder("Input with custom context menu..."));

        let metric_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Metric, such as cpu.load"));
        let metric_list =
            cx.new(|cx| ListState::new(MetricDelegate::new(metric_input.clone()), window, cx));
        let color_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Type something...")
                .default_value("Custom text color input")
        });

        let input_text_centered = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter text to test center layout...")
                .default_value("Centered Text")
        });

        let input_text_right = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter text to test right layout...")
                .default_value("Right Aligned Text")
        });

        let content_type_inputs = vec![
            Self::new_content_type_input(
                window,
                cx,
                "Name",
                InputContentType::Name,
                "Full name",
                "Jane Doe",
                false,
            ),
            Self::new_content_type_input(
                window,
                cx,
                "Username",
                InputContentType::Username,
                "Username",
                "jane.doe",
                false,
            ),
            Self::new_content_type_input(
                window,
                cx,
                "Password",
                InputContentType::Password,
                "Current password",
                "current-password",
                true,
            ),
            Self::new_content_type_input(
                window,
                cx,
                "New password",
                InputContentType::NewPassword,
                "New password",
                "new-password",
                true,
            ),
            Self::new_content_type_input(
                window,
                cx,
                "One-time code",
                InputContentType::OneTimeCode,
                "123456",
                "123456",
                false,
            ),
            Self::new_content_type_input(
                window,
                cx,
                "Email",
                InputContentType::EmailAddress,
                "Email address",
                "jane.doe@example.com",
                false,
            ),
            Self::new_content_type_input(
                window,
                cx,
                "Telephone",
                InputContentType::TelephoneNumber,
                "Telephone number",
                "+1 415 555 0198",
                false,
            ),
            Self::new_content_type_input(
                window,
                cx,
                "URL",
                InputContentType::Url,
                "Website URL",
                "https://example.com",
                false,
            ),
            Self::new_content_type_input(
                window,
                cx,
                "Credit card number",
                InputContentType::CreditCardNumber,
                "Card number",
                "4242 4242 4242 4242",
                false,
            ),
            Self::new_content_type_input(
                window,
                cx,
                "Credit card expiration",
                InputContentType::CreditCardExpiration,
                "MM/YY",
                "12/28",
                false,
            ),
            Self::new_content_type_input(
                window,
                cx,
                "Credit card security code",
                InputContentType::CreditCardSecurityCode,
                "CVC",
                "123",
                true,
            ),
            Self::new_content_type_input(
                window,
                cx,
                "Postal code",
                InputContentType::PostalCode,
                "Postal code",
                "94107",
                false,
            ),
        ];

        let _subscriptions = vec![
            cx.subscribe_in(&input1, window, Self::on_input_event),
            cx.subscribe_in(&input2, window, Self::on_input_event),
            cx.subscribe_in(&phone_input, window, Self::on_input_event),
        ];

        Self {
            tokens: super::input_tokens::TokenExample::new(false, window, cx),
            completion: super::input_completion::CompletionExample::new(window, cx),
            input1,
            input2,
            input_esc,
            mask_input,
            disabled_input: cx
                .new(|cx| InputState::new(window, cx).default_value("This is disabled input")),
            readonly_input: cx
                .new(|cx| InputState::new(window, cx).default_value("This is read-only input")),
            small_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .validate(|s, _| s.parse::<f32>().is_ok())
                    .placeholder("validate to limit float number.")
            }),
            prefix_input1,
            suffix_input1,
            both_input1,
            complete_input,
            complete_disabled_input,
            phone_input,
            mask_input2,
            currency_input,
            custom_input,
            custom_menu_input,
            color_input,
            metric_input,
            metric_list,
            input_text_centered,
            input_text_right,
            content_type_inputs,
            size: gpui_kit::component::Size::Medium,
            _subscriptions,
        }
    }

    fn new_content_type_input(
        window: &mut Window,
        cx: &mut Context<Self>,
        label: &'static str,
        content_type: InputContentType,
        placeholder: &'static str,
        default_value: &'static str,
        masked: bool,
    ) -> ContentTypeInput {
        let input = cx.new(|cx| {
            let state = InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(default_value);

            if masked { state.masked(true) } else { state }
        });

        ContentTypeInput {
            label,
            content_type,
            input,
            mask_toggle: masked,
        }
    }

    fn render_content_type_input(item: &ContentTypeInput) -> impl IntoElement {
        let input = Input::new(&item.input)
            .content_type(item.content_type)
            .flex_1();
        let input = if item.mask_toggle {
            input.mask_toggle()
        } else {
            input
        };

        h_flex()
            .w_full()
            .items_center()
            .gap_3()
            .child(
                Label::new(item.label)
                    .id(("content-type-label", item.input.entity_id()))
                    .w_48()
                    .flex_shrink_0()
                    .text_sm()
                    .whitespace_nowrap(),
            )
            .child(input)
    }

    fn on_input_event(
        &mut self,
        state: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let text = state.read(cx).value();
                if state == &self.input2 {
                    println!("Set disabled value: {}", text);
                    self.disabled_input.update(cx, |this, cx| {
                        this.set_value(text, window, cx);
                    })
                } else {
                    println!("Change: {}", text)
                }
            }
            InputEvent::PressEnter { secondary, shift } => {
                println!("PressEnter secondary: {}, shift: {}", secondary, shift)
            }
            InputEvent::Focus => println!("Focus"),
            InputEvent::Blur => println!("Blur"),
        };
    }
}

impl Render for InputStory {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("input-story")
            .size_full()
            .justify_start()
            .gap_3()
            .on_action(cx.listener(|this, action: &ChangeStorySize, _, cx| {
                this.size = action.0;
                cx.notify();
            }))
            .child(story_toolbar(self.size))
            .child(
                section("Default")
                    .description("Text, email, and clearable inputs.")
                    .w_128()
                    .child(
                        Input::new(&self.input1)
                            .with_size(self.size)
                            .cleanable(true),
                    )
                    .child(
                        Input::new(&self.input2)
                            .with_size(self.size)
                            .role(Role::EmailInput),
                    ),
            )
            .child(
                section("States")
                    .description("Disabled, read-only and revealable password inputs.")
                    .w_128()
                    .child(
                        Input::new(&self.disabled_input)
                            .with_size(self.size)
                            .disabled(true),
                    )
                    .child(
                        Input::new(&self.readonly_input)
                            .with_size(self.size)
                            .readonly(true),
                    )
                    .child(
                        Input::new(&self.mask_input)
                            .with_size(self.size)
                            .content_type(InputContentType::Password)
                            .mask_toggle()
                            .cleanable(true),
                    ),
            )
            .child(
                section("Content type")
                    .description("Content types adapt input behavior.")
                    .w_128()
                    .children(
                        self.content_type_inputs
                            .iter()
                            .map(Self::render_content_type_input),
                    ),
            )
            .child(
                section("Alignment")
                    .description("Align text to the center or end.")
                    .w_128()
                    .child(
                        h_flex()
                            .w_full()
                            .gap_4()
                            .flex_wrap()
                            .child(
                                Input::new(&self.input_text_centered)
                                    .with_size(self.size)
                                    .text_center()
                                    .flex_1(),
                            )
                            .child(
                                Input::new(&self.input_text_right)
                                    .with_size(self.size)
                                    .text_right()
                                    .flex_1(),
                            ),
                    ),
            )
            .child(
                section("Prefix and suffix")
                    .description("Add icons or actions inside the field.")
                    .w_128()
                    .child(
                        Input::new(&self.prefix_input1)
                            .with_size(self.size)
                            .cleanable(true)
                            .prefix(Icon::new(IconName::Search).small()),
                    )
                    .child(
                        Input::new(&self.both_input1)
                            .with_size(self.size)
                            .cleanable(true)
                            .prefix(div().child(Icon::new(IconName::Search).small()))
                            .suffix(Button::new("info").text().icon(IconName::Info).xsmall()),
                    )
                    .child(
                        Input::new(&self.suffix_input1)
                            .with_size(self.size)
                            .cleanable(true)
                            .suffix(Button::new("info").text().icon(IconName::Info).xsmall()),
                    ),
            )
            .child(
                section("Composed states")
                    .description("Composed inputs support disabled state.")
                    .w_128()
                    .child(
                        Input::new(&self.complete_input)
                            .with_size(self.size)
                            .cleanable(true)
                            .prefix(Icon::new(IconName::Search).small())
                            .suffix(
                                Button::new("complete-input-info")
                                    .text()
                                    .icon(IconName::Info)
                                    .xsmall(),
                            ),
                    )
                    .child(
                        Input::new(&self.complete_disabled_input)
                            .with_size(self.size)
                            .cleanable(true)
                            .disabled(true)
                            .prefix(Icon::new(IconName::Search).small())
                            .suffix(
                                Button::new("complete-disabled-input-info")
                                    .text()
                                    .icon(IconName::Info)
                                    .xsmall(),
                            ),
                    ),
            )
            .child(
                section("Currency")
                    .description("Format currency while retaining its value.")
                    .w_128()
                    .child(Input::new(&self.currency_input).with_size(self.size))
                    .child(
                        div().child(format!("Value: {:?}", self.currency_input.read(cx).value())),
                    ),
            )
            .child(
                section("Phone mask")
                    .description("Expose formatted and raw phone values.")
                    .w_128()
                    .child(Input::new(&self.phone_input).with_size(self.size))
                    .child(
                        v_flex()
                            .child(format!("Value: {:?}", self.phone_input.read(cx).value()))
                            .child(format!(
                                "Unmask Value: {:?}",
                                self.phone_input.read(cx).unmask_value()
                            )),
                    ),
            )
            .child(
                section("Mask pattern")
                    .description("Combine letter and number placeholders.")
                    .w_128()
                    .child(Input::new(&self.mask_input2).with_size(self.size))
                    .child(
                        v_flex()
                            .child(format!("Value: {:?}", self.mask_input2.read(cx).value()))
                            .child(format!(
                                "Unmask Value: {:?}",
                                self.mask_input2.read(cx).unmask_value()
                            )),
                    ),
            )
            .child(
                section("Validation")
                    .description("Validate values while the user types.")
                    .w_128()
                    .child(Input::new(&self.small_input).with_size(self.size)),
            )
            .child(
                section("Clear on Escape")
                    .description("Clear a value with its action or Escape.")
                    .w_128()
                    .child(
                        Input::new(&self.input_esc)
                            .with_size(self.size)
                            .cleanable(true),
                    ),
            )
            .child(
                section("Focused value")
                    .description("Read the value of the focused input.")
                    .w_128()
                    .whitespace_normal()
                    .overflow_hidden()
                    .child(div().child(format!(
                        "Value: {:?}",
                        window.focused_input(cx).map(|input| input.value(cx))
                    ))),
            )
            .child(
                section("Custom appearance")
                    .description("Remove the default field appearance.")
                    .w_128()
                    .child(
                        div()
                            .border_b_2()
                            .px_6()
                            .py_3()
                            .font_family(cx.theme().mono_font_family.clone())
                            .border_color(cx.theme().border)
                            .bg(cx.theme().secondary)
                            .text_color(cx.theme().secondary_foreground)
                            .w_full()
                            .child(
                                Input::new(&self.custom_input)
                                    .with_size(self.size)
                                    .appearance(false),
                            ),
                    ),
            )
            .child(
                section("Context menu")
                    .description("Add actions to the editing menu.")
                    .w_128()
                    .child(
                        Input::new(&self.custom_menu_input)
                            .with_size(self.size)
                            .context_menu(|menu, _, _| {
                                menu.menu("Custom Action", Box::new(input::SelectAll))
                                    .separator()
                                    .menu("Copy", Box::new(input::Copy))
                                    .menu("Paste", Box::new(input::Paste))
                            }),
                    ),
            )
            .child(
                section("Text color")
                    .description("Apply a semantic text color.")
                    .w_128()
                    .child(
                        Input::new(&self.color_input)
                            .with_size(self.size)
                            .text_color(cx.theme().info),
                    ),
            )
            .child(section("Atomic inline tokens")
                .description("References keep their identity through selection, deletion and undo. Copy returns the underlying text.")
                .w_full().child(self.tokens.clone()))
            .child(
                section("List")
                    .description(
                        "A list under the field helps type a value without limiting it: any \
                         text is accepted. The list searches as you type, here with a simulated \
                         remote search. Down and Up highlight a row, Enter accepts it, and \
                         Enter with none highlighted submits the text.",
                    )
                    .w_128()
                    .child(
                        Input::new(&self.metric_input)
                            .with_size(self.size)
                            .list(&self.metric_list),
                    ),
            )
            .child(
                section("Completion")
                    .description("The application owns the candidates, the menu and the keys it captures; type $ to complete a variable.")
                    .w_128()
                    .child(self.completion.clone()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{
        TestAppContext, VisualTestContext, WindowOptions,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    #[gpui_kit::test]
    async fn content_type_labels_are_accessible(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (handle, story) = cx
            .update(|cx| gpui_kit::open_window(WindowOptions::default(), cx, InputStory::view))
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(handle, cx);
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.render_frame(cx);
            let labels = window.find_all_by_role(Role::Label);
            for item in &story.read(cx).content_type_inputs {
                assert!(labels.iter().any(|label| label.value() == Some(item.label)));
            }
        });
    }
}
