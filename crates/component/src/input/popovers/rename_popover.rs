use gpui::{
    App, Entity, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _,
    RenderOnce, SharedString, Styled as _, Window, deferred, div, prelude::FluentBuilder as _,
    rems,
};
use gpui_base::{TestSupportExt as _, TestTextExt as _, input::RenameError};
use rust_i18n::t;

use crate::{
    ActiveTheme as _, Sizable as _,
    beyond_window::ExtendBeyondWindow as _,
    input::{
        EditorState, Enter, Escape, Input,
        popovers::{CaretAnchoredPopup, editor_popover, is_text_visible},
    },
    live_region::LiveRegion,
    v_flex,
};

/// The field with the new name of a symbol, under the symbol, or why the
/// symbol cannot be renamed.
#[derive(IntoElement)]
pub(crate) struct RenamePopover {
    editor: Entity<EditorState>,
}

impl RenamePopover {
    pub(crate) fn new(editor: Entity<EditorState>) -> Self {
        Self { editor }
    }
}

impl RenderOnce for RenamePopover {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let session = self.editor.read(cx).rename_session();
        let symbol = session.map_or(0..0, |session| session.symbol_range());
        let symbol_start = symbol.start;
        let input = session.and_then(|session| session.input().cloned());
        let error: Option<SharedString> =
            session
                .and_then(|session| session.error())
                .map(|error| match error {
                    RenameError::Refused => t!("Rename.Refused").into(),
                    RenameError::Unchanged => t!("Rename.Unchanged").into(),
                    RenameError::Provider(message) => message.clone(),
                });
        let editor = self.editor.clone();

        deferred(
            CaretAnchoredPopup::new(self.editor.downgrade(), move |_, window, cx| {
                let editor = editor.clone();
                // The field is drawn at the caret. It would keep the keyboard
                // where nobody sees it, or beside another symbol. It can also
                // lose the focus without a blur while its window is inactive.
                let state = editor.read(cx);
                // The caret of a line that a fold hides is drawn at the fold.
                let caret_row = state.cursor_position().line as usize;
                let caret_in_view = !state.display_map().is_buffer_line_hidden(caret_row)
                    && state.prepaint_caret_geometry().is_some_and(|geometry| {
                        let mut caret = geometry.cursor_bounds().center();
                        caret.y += geometry.scroll_offset().y;
                        is_text_visible(state, geometry, caret)
                    });
                let lost_focus = window.is_window_active()
                    && (input.as_ref())
                        .is_some_and(|input| !input.focus_handle(cx).is_focused(window));
                let on_symbol = (symbol.start..=symbol.end).contains(&state.cursor());
                if !caret_in_view || !on_symbol || lost_focus {
                    let editor = editor.clone();
                    cx.defer(move |cx| editor.update(cx, |editor, cx| editor.close_rename(cx)));
                }
                // A flex root measures to its contents; a block root would
                // stretch across the viewport.
                div()
                    .flex()
                    .child(
                        editor_popover("rename-popover", cx).test_support().child(
                            v_flex()
                                .gap_1()
                                .when_some(input.as_ref(), |this, input| {
                                    this.w(rems(16.))
                                        // The field reports both keys and then lets
                                        // them through, to a dialog around the
                                        // editor for one.
                                        .on_action(|_: &Enter, _, _| {})
                                        .on_action(move |_: &Escape, _, cx| {
                                            editor.update(cx, |editor, cx| editor.close_rename(cx));
                                        })
                                        .child(
                                            Input::new(input)
                                                .small()
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .aria_label(t!("Rename.New name")),
                                        )
                                })
                                .when_some(error.clone(), |this, error| {
                                    this.child(
                                        div()
                                            .max_w(rems(16.))
                                            .px_1()
                                            .when(input.is_some(), |this| {
                                                this.text_color(cx.theme().danger)
                                            })
                                            // Recorded where it is drawn, so a test
                                            // that reads it fails when it is not.
                                            .child(
                                                LiveRegion::for_content(
                                                    "rename-error".into(),
                                                    error.clone(),
                                                    div().child(error.clone().test_text(error)),
                                                )
                                                .assertive(),
                                            ),
                                    )
                                }),
                        ),
                    )
                    .into_any_element()
            })
            .align_to(symbol_start),
        )
        .with_priority(gpui_base::layer_priority(gpui_base::POPUP_PRIORITY))
        .extend_beyond_window(cx)
    }
}
