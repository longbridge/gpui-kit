//! An editable combobox must expose one control to assistive technology.

use gpui::{AppContext as _, Context, IntoElement, Render, Role, TestAppContext, Window};
use gpui_component::{
    combobox::{Combobox, ComboboxState},
    input::{Input, InputState},
    searchable_list::SearchableVec,
};

struct Harness {
    state: gpui::Entity<ComboboxState<SearchableVec<&'static str>>>,
    editor: gpui::Entity<InputState>,
    semantics_on_editor: bool,
}

impl Render for Harness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let editor = self.editor.clone();
        Combobox::new(&self.state)
            .semantics_on_editor(self.semantics_on_editor)
            .render_trigger(move |_, _, _| {
                Input::new(&editor)
                    .role(Role::EditableComboBox)
                    .into_any_element()
            })
    }
}

#[gpui::test]
fn an_editable_trigger_owns_the_combo_box_semantics_when_asked(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);

    let roles = |cx: &mut TestAppContext, semantics_on_editor: bool| {
        let (_, cx) = cx.add_window_view(|window, cx| {
            let state = cx
                .new(|cx| ComboboxState::new(SearchableVec::new(vec!["Rust"]), vec![], window, cx));
            let editor = cx.new(|cx| InputState::new(window, cx));
            Harness {
                state,
                editor,
                semantics_on_editor,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, _| {
            gpui_base::test_support::snapshots(window)
                .into_iter()
                .filter_map(|node| node.role())
                .collect::<Vec<_>>()
        })
    };

    let wrapper = roles(cx, false);
    assert!(wrapper.contains(&Role::ComboBox), "{wrapper:?}");
    assert_eq!(
        wrapper
            .iter()
            .filter(|role| **role == Role::EditableComboBox)
            .count(),
        1,
        "{wrapper:?}"
    );

    let editor = roles(cx, true);
    assert!(!editor.contains(&Role::ComboBox), "{editor:?}");
    assert_eq!(
        editor
            .iter()
            .filter(|role| **role == Role::EditableComboBox)
            .count(),
        1,
        "{editor:?}"
    );
}
