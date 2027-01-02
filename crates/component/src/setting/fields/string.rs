use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Entity, IntoElement, SharedString, StyleRefinement, Styled,
    Window, prelude::FluentBuilder as _,
};

use crate::{
    AxisExt as _, Sizable, StyledExt,
    input::{Input, InputEvent, InputState},
    setting::{
        AnySettingField, RenderOptions,
        fields::{SettingFieldRender, get_value, set_value},
    },
};

pub(crate) struct StringField<T> {
    /// The setting's title, the input's accessible name.
    title: SharedString,
    _marker: std::marker::PhantomData<T>,
}

impl<T> StringField<T> {
    pub(crate) fn new(title: SharedString) -> Self {
        Self {
            title,
            _marker: std::marker::PhantomData,
        }
    }
}

struct State {
    input: Entity<InputState>,
    /// Writes the setting shown in the last render: the state is kept by
    /// position, where another setting may take its place.
    set_value: Rc<dyn Fn(SharedString, &mut App)>,
    _subscription: gpui::Subscription,
}

impl<T> SettingFieldRender for StringField<T>
where
    T: Into<SharedString> + From<SharedString> + Clone + 'static,
{
    fn render(
        &self,
        field: Rc<dyn AnySettingField>,
        options: &RenderOptions,
        style: &StyleRefinement,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let value = get_value::<T>(&field, cx);
        let value: SharedString = value.into();
        let set_value = set_value::<T>(&field, cx);
        let set_value: Rc<dyn Fn(SharedString, &mut App)> =
            Rc::new(move |value, cx| set_value(value.into(), cx));

        let state_entity = window.use_keyed_state(
            SharedString::from(format!(
                "string-state-{}-{}-{}",
                options.page_ix(),
                options.group_ix(),
                options.item_ix()
            )),
            cx,
            {
                let value = value.clone();
                let set_value = set_value.clone();
                |window, cx| {
                    let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
                    let _subscription = cx.subscribe(&input, {
                        move |state: &mut State, input, event: &InputEvent, cx| match event {
                            InputEvent::Change => {
                                let value = input.read(cx).value();
                                let set_value = state.set_value.clone();
                                set_value(value, cx);
                            }
                            _ => {}
                        }
                    });

                    State {
                        input,
                        set_value,
                        _subscription,
                    }
                }
            },
        );

        // Sync the displayed value when the underlying setting changed externally.
        // Text an input method is still composing is in the field, but reaches the
        // setting only when it is committed.
        state_entity.update(cx, |state, cx| {
            state.set_value = set_value;
            let input = state.input.read(cx);
            if input.value() != value && !input.is_composing() {
                state.input.update(cx, |input, cx| {
                    input.set_value(value.clone(), window, cx);
                });
            }
        });

        let state = state_entity.read(cx);

        Input::new(&state.input)
            .aria_label(self.title.clone())
            .disabled(options.is_disabled())
            .with_size(options.size())
            .map(|this| {
                if options.layout().is_horizontal() {
                    this.w_64()
                } else {
                    this.w_full()
                }
            })
            .refine_style(style)
            .into_any_element()
    }
}
