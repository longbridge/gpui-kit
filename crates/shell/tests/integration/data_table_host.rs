#![cfg(feature = "components")]
#[cfg(feature = "gpui-fast")]
extern crate gpui_fast as gpui;

use crate::support;

#[path = "../../src/components/shell/data_table/mod.rs"]
mod data_table;

use gpui::{Entity, TestAppContext, VisualTestContext};
use std::{
    fs,
    ops::Deref,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT_APP: AtomicU64 = AtomicU64::new(0);
struct TempApp(PathBuf);
impl TempApp {
    fn new(source: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "gpui-shell-data-table-{}-{}",
            std::process::id(),
            NEXT_APP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("main.js"), source).unwrap();
        Self(path)
    }
}
impl Drop for TempApp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
struct Empty;
impl gpui::Render for Empty {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::div()
    }
}
fn mount(
    cx: &mut TestAppContext,
    source: &str,
) -> (VisualTestContext, Entity<gpui_shell::ScriptView>) {
    cx.update(|cx| {
        gpui_shell::components::init(cx);
    });
    let mut registry = gpui_shell::ComponentRegistry::new(
        gpui_shell::COMPONENT_REGISTRY_API_VERSION,
        gpui_shell::DEFAULT_COMPONENT_MODULE,
    )
    .unwrap();
    data_table::register(&mut registry).unwrap();
    let runtime =
        gpui_shell::ShellRuntime::new_isolated_with_components(registry.freeze().unwrap()).unwrap();
    let app = TempApp::new(source);
    let loaded = runtime.load_application(&app.0, "main.js").unwrap();
    let window = cx.add_window(|_, _| Empty);
    let mut context = VisualTestContext::from_window(*window.deref(), cx);
    let view = context
        .update(|window, cx| runtime.mount_application(&loaded, window, cx))
        .unwrap();
    (context, view)
}

#[gpui::test]
fn retained_data_table_renders_lazy_cells_from_plain_rows(cx: &mut TestAppContext) {
    data_table::test_probe::reset();
    let source = r#"
import { View, div } from "gpui-kit";
import { DataTableState, DataTable } from "gpui-component";
export default class App extends View { render() { return new DataTable(
  DataTableState(["name", "status"]),
  () => [{name: "Ada", status: "Ready"}, {name: "Lin", status: "Busy"}],
  (row, column) => div().child(row[column])
).stripe(true).bordered(false).row_selectable(true).cell_selectable(true); } }
"#;
    let (mut context, view) = mount(cx, source);
    context.draw(
        gpui::Point::default(),
        gpui::size(gpui::px(640.), gpui::px(360.)),
        {
            let view = view.clone();
            move |_, _| gpui::IntoElement::into_any_element(view)
        },
    );
    context.update(|_, cx| assert_eq!(view.read(cx).build_error(), None));
    assert!(data_table::test_probe::cell_builds() >= 4);
}

#[gpui::test]
fn data_table_rejects_non_array_snapshot_without_panicking(cx: &mut TestAppContext) {
    data_table::test_probe::reset();
    let (mut context, view) = mount(
        cx,
        r#"
import { View, div } from "gpui-kit"; import { DataTableState, DataTable } from "gpui-component";
export default class App extends View { render() { return new DataTable(DataTableState(["name"]), () => ({name:"Ada"}), () => div()); } }
"#,
    );
    context.draw(
        gpui::Point::default(),
        gpui::size(gpui::px(400.), gpui::px(300.)),
        {
            let view = view.clone();
            move |_, _| gpui::IntoElement::into_any_element(view)
        },
    );
    context.update(|_, cx| assert_eq!(view.read(cx).build_error(), None));
    assert_eq!(data_table::test_probe::cell_builds(), 0);
    assert_eq!(data_table::test_probe::errors(), 1);
}

struct ScriptRoot(Entity<gpui_shell::ScriptView>);
impl gpui::Render for ScriptRoot {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        self.0.clone()
    }
}

/// The state holds the widths and the order the user gives the columns, so
/// they outlast the next render, which binds the rows again.
#[gpui::test]
fn data_table_keeps_the_columns_as_the_user_arranged_them(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};

    let (mut context, view) = mount(
        cx,
        r#"
import { View, div } from "gpui-kit"; import { DataTableState, DataTable } from "gpui-component";
export default class App extends View { render() { return new DataTable(
  DataTableState(["name", "status", "owner"]),
  () => [{name: "Ada", status: "Ready", owner: "Lin"}],
  (row, column) => div().child(row[column])
).column_resizable(true).column_movable(true); } }
"#,
    );
    let draw = |context: &mut VisualTestContext| {
        view.update(context, |_, cx| cx.notify());
        context.run_until_parked();
        context.update(|window, cx| window.draw(cx).clear(cx));
    };
    let drag = |context: &mut VisualTestContext, from: f32, to: f32| {
        let at = |x| point(px(x), px(16.));
        context.simulate_mouse_down(at(from), MouseButton::Left, Modifiers::none());
        for x in [(from + to) / 2., to, to] {
            context.simulate_mouse_move(at(x), MouseButton::Left, Modifiers::none());
            draw(context);
        }
        context.simulate_mouse_up(at(to), MouseButton::Left, Modifiers::none());
        draw(context);
        draw(context);
    };
    // The name and the width of each column, from left to right.
    let columns = |context: &mut VisualTestContext| {
        let mut headers = context.update(|window, _| {
            gpui_base::test_support::snapshots(window)
                .into_iter()
                .filter(|element| element.role() == Some(gpui::Role::ColumnHeader))
                .collect::<Vec<_>>()
        });
        headers.sort_by_key(|header| header.bounds().left());
        headers
            .iter()
            .map(|header| {
                let name = header.label().unwrap().to_string();
                (name, f32::from(header.bounds().size.width))
            })
            .collect::<Vec<_>>()
    };
    let expected =
        |columns: [(&str, f32); 3]| columns.map(|(name, width)| (name.to_string(), width));

    context.update(|window, cx| window.replace_root(cx, |_, _| ScriptRoot(view.clone())));
    draw(&mut context);
    assert_eq!(
        columns(&mut context),
        expected([("name", 100.), ("status", 100.), ("owner", 100.)])
    );

    // The divider after the first column, 80px to the right.
    drag(&mut context, 100., 180.);
    assert_eq!(
        columns(&mut context),
        expected([("name", 180.), ("status", 100.), ("owner", 100.)])
    );

    // The last column, onto the left half of the first.
    drag(&mut context, 330., 40.);
    assert_eq!(
        columns(&mut context),
        expected([("owner", 100.), ("name", 180.), ("status", 100.)])
    );
}
