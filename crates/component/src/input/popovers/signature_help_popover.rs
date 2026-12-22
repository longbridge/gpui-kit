//! Signature help: the active signature of the call being typed, above the
//! caret, with its active parameter highlighted.

use std::{ops::Range, rc::Rc};

use gpui::{
    App, AppContext as _, Context, Empty, Entity, Focusable as _, FontWeight, HighlightStyle,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    StyledText, WeakEntity, Window, deferred, div, prelude::FluentBuilder as _, rems,
};
use lsp_types::{
    Documentation, ParameterInformation, ParameterLabel, SignatureHelp, SignatureInformation,
};
use rust_i18n::t;

use gpui_base::TestSupportExt as _;

use crate::{
    ActiveTheme as _, IconName, Sizable as _,
    beyond_window::ExtendBeyondWindow as _,
    button::{Button, ButtonVariants as _},
    input::{
        EditorState, SelectNextSignatureHelp, SelectPreviousSignatureHelp,
        popovers::{CaretAnchoredPopup, editor_popover, render_markdown},
    },
    scroll::ScrollableElement as _,
};

pub(crate) struct SignatureHelpPopover {
    editor: WeakEntity<EditorState>,
    /// The answer shown, compared by pointer to tell a new answer apart.
    pub(crate) help: Rc<SignatureHelp>,
}

impl SignatureHelpPopover {
    pub(crate) fn new(
        editor: &Entity<EditorState>,
        help: Rc<SignatureHelp>,
        cx: &mut App,
    ) -> Entity<Self> {
        let editor = editor.downgrade();
        cx.new(|_| Self { editor, help })
    }
}

impl Render for SignatureHelpPopover {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(signature) = active_signature(&self.help) else {
            return Empty.into_any_element();
        };
        let signature_count = self.help.signatures.len();
        let signature_index = active_signature_index(&self.help).unwrap_or(0);
        let previous_editor = self.editor.clone();
        let next_editor = self.editor.clone();
        let parameter = active_parameter(&self.help, signature);
        let label = SharedString::from(signature.label.clone());
        let highlight = parameter.and_then(|ix| parameter_label_range(signature, ix));
        // The parameter being typed is described first, then the call.
        let documentation: Vec<SharedString> = parameter
            .and_then(|ix| signature.parameters.as_ref()?.get(ix))
            .and_then(|parameter: &ParameterInformation| parameter.documentation.as_ref())
            .into_iter()
            .chain(signature.documentation.as_ref())
            .map(documentation_text)
            .filter(|text| !text.trim().is_empty())
            .map(SharedString::from)
            .collect();

        // The anchor is resolved in the popup's deferred prepaint from the
        // input's current-frame geometry; the content below is built there.
        deferred(
            CaretAnchoredPopup::new(self.editor.clone(), move |_, window, cx| {
                let highlights = highlight
                    .clone()
                    .map(|range| {
                        (
                            range,
                            HighlightStyle {
                                color: Some(cx.theme().blue),
                                font_weight: Some(FontWeight::SEMIBOLD),
                                ..Default::default()
                            },
                        )
                    })
                    .into_iter()
                    .collect::<Vec<_>>();

                // A flex root measures to its contents; a block root would
                // stretch across the viewport.
                div()
                    .flex()
                    .child(
                        editor_popover("signature-help-popover", cx)
                            .test_support()
                            .text_sm()
                            .px_2()
                            .py_1()
                            .max_w(rems(32.))
                            .child(
                                div()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .child(
                                        StyledText::new(label.clone()).with_highlights(highlights),
                                    ),
                            )
                            .when(signature_count > 1, |this| {
                                let previous_editor = previous_editor.clone();
                                let next_editor = next_editor.clone();
                                this.child(
                                    div()
                                        .id("signature-help-navigation")
                                        .mt_1()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        // The buttons act on the editor without taking
                                        // focus from the call being typed.
                                        .capture_any_mouse_down(|_, window, _| {
                                            window.prevent_default();
                                        })
                                        .child(
                                            Button::new("signature-help-previous")
                                                .ghost()
                                                .xsmall()
                                                .tab_stop(false)
                                                .icon(IconName::ChevronUp)
                                                .accessibility_label(
                                                    t!("SignatureHelp.Previous").to_string(),
                                                )
                                                .on_click(move |_, window, cx| {
                                                    dispatch_signature_help_action(
                                                        &previous_editor,
                                                        &SelectPreviousSignatureHelp,
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(format!(
                                                    "{}/{}",
                                                    signature_index + 1,
                                                    signature_count
                                                )),
                                        )
                                        .child(
                                            Button::new("signature-help-next")
                                                .ghost()
                                                .xsmall()
                                                .tab_stop(false)
                                                .icon(IconName::ChevronDown)
                                                .accessibility_label(
                                                    t!("SignatureHelp.Next").to_string(),
                                                )
                                                .on_click(move |_, window, cx| {
                                                    dispatch_signature_help_action(
                                                        &next_editor,
                                                        &SelectNextSignatureHelp,
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                        ),
                                )
                            })
                            .when(!documentation.is_empty(), |this| {
                                this.child(
                                    div()
                                        .id("signature-help-documentation")
                                        .mt_1()
                                        .max_h(rems(12.))
                                        .children(documentation.iter().enumerate().map(
                                            |(ix, text)| {
                                                render_markdown(
                                                    ("signature-help-documentation", ix),
                                                    text.clone(),
                                                    window,
                                                    cx,
                                                )
                                            },
                                        ))
                                        .overflow_y_scrollbar(),
                                )
                            }),
                    )
                    .into_any_element()
            })
            .above(),
        )
        .with_priority(gpui_base::layer_priority(gpui_base::POPUP_PRIORITY))
        .extend_beyond_window(cx)
        .into_any_element()
    }
}

/// Runs a signature navigation action on the editor that owns the help, so
/// the popover buttons share the keyboard actions and do not need a public
/// index setter on the editor state.
fn dispatch_signature_help_action(
    editor: &WeakEntity<EditorState>,
    action: &dyn gpui::Action,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(editor) = editor.upgrade() else {
        return;
    };
    let focus_handle = editor.read(cx).focus_handle(cx);
    focus_handle.dispatch_action(action, window, cx);
}

/// The selected signature index, falling back to the first signature when the
/// index is missing or out of range, as the protocol says.
fn active_signature_index(help: &SignatureHelp) -> Option<usize> {
    let requested = help.active_signature.unwrap_or(0) as usize;
    if requested < help.signatures.len() {
        Some(requested)
    } else if help.signatures.is_empty() {
        None
    } else {
        Some(0)
    }
}

/// The signature to show: the answer's active one, or its first when the
/// index is missing or out of range, as the protocol says.
fn active_signature(help: &SignatureHelp) -> Option<&SignatureInformation> {
    let ix = active_signature_index(help)?;
    help.signatures.get(ix)
}

/// The index of the parameter being typed.
///
/// The signature's own index comes before the answer's, and a missing one
/// means the first parameter, as the protocol says. An index past the last
/// parameter, which servers send for an extra argument, highlights nothing,
/// as in VS Code and Zed.
fn active_parameter(help: &SignatureHelp, signature: &SignatureInformation) -> Option<usize> {
    let ix = signature
        .active_parameter
        .or(help.active_parameter)
        .unwrap_or(0) as usize;
    let count = signature.parameters.as_ref().map_or(0, Vec::len);
    (ix < count).then_some(ix)
}

/// The byte range of parameter `ix` in the signature's label.
///
/// Offsets are UTF-16, as the protocol defines them. A simple label is looked
/// for as a whole word, inside the parentheses and after the parameters before
/// it, so a parameter that shares a name with the function or with an earlier
/// parameter's type is still found in its own place.
fn parameter_label_range(signature: &SignatureInformation, ix: usize) -> Option<Range<usize>> {
    let label = signature.label.as_str();
    let parameters = signature.parameters.as_deref()?;
    let mut from = label.find('(').map_or(0, |open| open + 1);
    let mut found = None;
    for parameter in parameters.get(..=ix)? {
        let range = match &parameter.label {
            ParameterLabel::LabelOffsets([start, end]) => {
                utf16_to_byte(label, *start as usize)?..utf16_to_byte(label, *end as usize)?
            }
            ParameterLabel::Simple(text) => find_word(label, text, from)?,
        };
        from = range.end.max(from);
        found = Some(range);
    }
    found.filter(|range| range.start < range.end)
}

/// The first occurrence of `word` in `text` at or after the byte `from` that
/// is not part of a longer identifier.
fn find_word(text: &str, word: &str, from: usize) -> Option<Range<usize>> {
    if word.is_empty() {
        return None;
    }
    let is_word_char = |ch: char| ch.is_alphanumeric() || ch == '_';
    let starts_word = word.chars().next().is_some_and(is_word_char);
    let ends_word = word.chars().next_back().is_some_and(is_word_char);
    text.get(from..)?
        .match_indices(word)
        .map(|(ix, _)| from + ix..from + ix + word.len())
        .find(|range| {
            let before = text[..range.start].chars().next_back();
            let after = text[range.end..].chars().next();
            !(starts_word && before.is_some_and(is_word_char))
                && !(ends_word && after.is_some_and(is_word_char))
        })
}

/// The byte offset of the UTF-16 `offset` in `text`, when it falls on a
/// character boundary inside the text.
fn utf16_to_byte(text: &str, offset: usize) -> Option<usize> {
    let mut utf16 = 0;
    for (ix, ch) in text.char_indices() {
        if utf16 == offset {
            return Some(ix);
        }
        if utf16 > offset {
            return None;
        }
        utf16 += ch.len_utf16();
    }
    (utf16 == offset).then_some(text.len())
}

fn documentation_text(documentation: &Documentation) -> String {
    match documentation {
        Documentation::String(text) => text.clone(),
        Documentation::MarkupContent(markup) => markup.value.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signature(label: &str, parameters: Vec<ParameterLabel>) -> SignatureInformation {
        SignatureInformation {
            label: label.into(),
            documentation: None,
            parameters: Some(
                parameters
                    .into_iter()
                    .map(|label| ParameterInformation {
                        label,
                        documentation: None,
                    })
                    .collect(),
            ),
            active_parameter: None,
        }
    }

    fn simple(labels: &[&str]) -> Vec<ParameterLabel> {
        labels
            .iter()
            .map(|label| ParameterLabel::Simple((*label).into()))
            .collect()
    }

    fn highlighted(signature: &SignatureInformation, ix: usize) -> Option<&str> {
        parameter_label_range(signature, ix).map(|range| &signature.label[range])
    }

    #[test]
    fn simple_labels_are_found_in_their_own_place() {
        let draw = signature("draw(x: i32, y: i32)", simple(&["x: i32", "y: i32"]));
        assert_eq!(parameter_label_range(&draw, 0), Some(5..11));
        assert_eq!(parameter_label_range(&draw, 1), Some(13..19));
        assert_eq!(parameter_label_range(&draw, 2), None);

        // `max` is the function's name and `a` is in `max`; both parameters
        // are found inside the parentheses, the second after the first.
        let max = signature("max(max, a, a)", simple(&["max", "a", "a"]));
        assert_eq!(parameter_label_range(&max, 0), Some(4..7));
        assert_eq!(parameter_label_range(&max, 1), Some(9..10));
        assert_eq!(parameter_label_range(&max, 2), Some(12..13));

        // A parameter named like part of another word is matched whole.
        let fill = signature("fill(id: Id, i: usize)", simple(&["i"]));
        assert_eq!(highlighted(&fill, 0), Some("i"));
        assert_eq!(parameter_label_range(&fill, 0), Some(13..14));

        let missing = signature("f(a)", simple(&["b"]));
        assert_eq!(parameter_label_range(&missing, 0), None);
    }

    #[test]
    fn label_offsets_are_utf16() {
        // `é` is one UTF-16 unit and two bytes; `𝑥` is two units and four bytes.
        let label = "café(𝑥: f64, y: f64)";
        let offsets = signature(
            label,
            vec![
                ParameterLabel::LabelOffsets([5, 12]),
                ParameterLabel::LabelOffsets([14, 20]),
            ],
        );
        assert_eq!(highlighted(&offsets, 0), Some("𝑥: f64"));
        assert_eq!(highlighted(&offsets, 1), Some("y: f64"));

        // Offsets inside a surrogate pair or past the label highlight nothing.
        let broken = signature(label, vec![ParameterLabel::LabelOffsets([6, 9])]);
        assert_eq!(parameter_label_range(&broken, 0), None);
        let past = signature(label, vec![ParameterLabel::LabelOffsets([14, 99])]);
        assert_eq!(parameter_label_range(&past, 0), None);
    }

    #[test]
    fn the_active_signature_and_parameter_follow_the_protocol() {
        let one = signature("f(a)", simple(&["a"]));
        let mut two = signature("f(a, b)", simple(&["a", "b"]));
        two.active_parameter = Some(1);
        let mut help = SignatureHelp {
            signatures: vec![one, two],
            active_signature: None,
            active_parameter: None,
        };

        // A missing index is the first signature and its first parameter.
        let shown = active_signature(&help).unwrap();
        assert_eq!(shown.label, "f(a)");
        assert_eq!(active_parameter(&help, shown), Some(0));

        // An index out of range falls back to the first signature.
        help.active_signature = Some(7);
        assert_eq!(active_signature(&help).unwrap().label, "f(a)");

        // The signature's own active parameter wins over the answer's.
        help.active_signature = Some(1);
        help.active_parameter = Some(0);
        let shown = active_signature(&help).unwrap();
        assert_eq!(active_parameter(&help, shown), Some(1));

        // An extra argument past the last parameter highlights nothing.
        help.active_signature = Some(0);
        help.active_parameter = Some(1);
        let shown = active_signature(&help).unwrap();
        assert_eq!(active_parameter(&help, shown), None);
    }
}
