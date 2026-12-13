use gpui::{IntoElement, RenderOnce};
use gpui_component_macros::icon_named;

type SharedString = String;

trait IconNamed {
    fn path(self) -> SharedString;
}

icon_named!(TestIcon, "tests/icons", []);

#[test]
fn numeric_asset_names_are_supported() {
    assert_eq!(TestIcon::Icon24Hour.path(), "icons/24-hour.svg");
}

impl RenderOnce for TestIcon {
    fn render(self, _: &mut gpui::Window, _: &mut gpui::App) -> impl IntoElement {
        gpui::div()
    }
}
