use gpui_kit::component::{
    input::{Input, InputState},
    property_grid::PropertyGrid,
    switch::Switch,
    v_flex,
};
use gpui_kit::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    Styled, Window, div, rems,
};

pub struct PropertyGridStory {
    focus_handle: FocusHandle,
    name: Entity<InputState>,
    visible: bool,
}

impl PropertyGridStory {
    pub(crate) fn view(window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self {
            focus_handle: cx.focus_handle(),
            name: cx.new(|cx| InputState::new(window, cx).default_value("Background")),
            visible: true,
        })
    }
}

impl super::Story for PropertyGridStory {
    fn title() -> &'static str {
        "PropertyGrid"
    }

    fn description() -> &'static str {
        "Inspect a layer with editable and read-only properties in the same panel."
    }

    fn new_view(window: &mut Window, cx: &mut App) -> Entity<impl Render> {
        Self::view(window, cx)
    }
}

impl Focusable for PropertyGridStory {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PropertyGridStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().size_full().min_h_0().items_center().p_4().child(
            PropertyGrid::new("layer-properties")
                .max_w(rems(26.))
                .max_h_full()
                .section("Layer")
                .property("Name", Input::new(&self.name).aria_label("Name"))
                .property(
                    "Visible",
                    Switch::new("layer-visible")
                        .accessibility_label("Visible")
                        .checked(self.visible)
                        .on_change(cx.listener(|this, visible, _, cx| {
                            this.visible = *visible;
                            cx.notify();
                        })),
                )
                .section("Geometry")
                .property("Dimensions", div().child("1920 × 1080")),
        )
    }
}
