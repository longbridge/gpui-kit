use gpui_kit::{Action, App, IntoElement, ParentElement, RenderOnce, Window, div};

#[derive(Action, Clone, PartialEq, Default, Debug)]
pub struct Explicit;

gpui_kit::actions!(fixture, [Generated]);

#[derive(IntoElement)]
pub struct Probe;

impl RenderOnce for Probe {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div().child("Kit-only facade")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AppContext as _, TestAppContext};

    #[gpui_kit::test]
    fn loads_actions_and_updates_entity(cx: &mut TestAppContext) {
        assert_eq!(<Explicit as Action>::name_for_type(), "Explicit");
        assert_eq!(<Generated as Action>::name_for_type(), "fixture::Generated");
        let counter = cx.new(|_| 1_u32);
        counter.update(cx, |counter, _| *counter += 1);
        assert_eq!(counter.read_with(cx, |counter, _| *counter), 2);
    }

    #[test]
    fn element_uses_kit_trait() {
        let _ = Probe.into_element();
    }
}
