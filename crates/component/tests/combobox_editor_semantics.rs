//! An editable combobox must expose one control to assistive technology.

use gpui::{AppContext as _, Context, IntoElement, Render, Role, TestAppContext, Window};
use gpui_component::{
    combobox::{Combobox, ComboboxState},
    input::{Input, InputState},
    searchable_list::SearchableVec,
};

struct Harness {
    state: gpui::Entity<ComboboxState<SearchableVec<&'static str>>>,
    editor: Option<gpui::Entity<InputState>>,
}

impl Render for Harness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let editor = self.editor.clone();
        Combobox::new(&self.state).when_some_editor(editor)
    }
}

trait WhenSomeEditor {
    fn when_some_editor(self, editor: Option<gpui::Entity<InputState>>) -> Self;
}

impl WhenSomeEditor for Combobox<SearchableVec<&'static str>> {
    fn when_some_editor(self, editor: Option<gpui::Entity<InputState>>) -> Self {
        match editor {
            Some(editor) => {
                self.render_trigger(move |_, _, _| Input::new(&editor).into_any_element())
            }
            None => self,
        }
    }
}

fn roles_and_expanded(cx: &mut gpui::VisualTestContext) -> Vec<(Role, Option<bool>)> {
    // The root follows the editor's claim on the next frame.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.update(|window, _| {
        gpui_base::test_support::snapshots(window)
            .into_iter()
            .filter_map(|node| node.role().map(|role| (role, node.expanded())))
            .filter(|(role, _)| matches!(role, Role::ComboBox | Role::EditableComboBox))
            .collect()
    })
}

#[gpui::test]
fn an_editable_trigger_owns_the_combo_box_semantics(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);

    let (view, cx) = cx.add_window_view(|window, cx| {
        let state =
            cx.new(|cx| ComboboxState::new(SearchableVec::new(vec!["Rust"]), vec![], window, cx));
        let editor = Some(cx.new(|cx| InputState::new(window, cx)));
        Harness { state, editor }
    });

    assert_eq!(
        roles_and_expanded(cx),
        vec![(Role::EditableComboBox, Some(false))],
        "one editable combo box, reporting the closed popup"
    );

    let state = view.read_with(cx, |harness, _| harness.state.clone());
    cx.update(|window, cx| state.update(cx, |state, cx| state.focus(window, cx)));
    cx.simulate_keystrokes("down");
    let open = roles_and_expanded(cx);
    assert!(
        open.contains(&(Role::EditableComboBox, Some(true))),
        "the editor reports the open popup: {open:?}"
    );
    assert!(
        !open.iter().any(|(role, _)| *role == Role::ComboBox),
        "{open:?}"
    );
}

#[gpui::test]
fn a_select_only_trigger_keeps_the_root_combo_box(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);

    let (_, cx) = cx.add_window_view(|window, cx| {
        let state =
            cx.new(|cx| ComboboxState::new(SearchableVec::new(vec!["Rust"]), vec![], window, cx));
        Harness {
            state,
            editor: None,
        }
    });

    assert_eq!(roles_and_expanded(cx), vec![(Role::ComboBox, Some(false))]);
}
