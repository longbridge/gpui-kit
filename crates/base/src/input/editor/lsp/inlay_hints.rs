use std::{
    collections::HashMap,
    ops::Range,
    rc::{Rc, Weak},
};

use anyhow::Result;
use gpui::{App, Context, Font, Hsla, Pixels, SharedString, Task, Window};
use lsp_types::{InlayHint, InlayHintKind, InlayHintLabel};
use ropey::Rope;
use std::time::Duration;

use crate::input::{EditorMode, InputBaseState, Lsp, RopeExt};

/// A provider of inlay hints: short labels, such as an inferred type or a
/// parameter name, drawn between the characters of the text without being
/// part of it.
///
/// This is the editor counterpart of the LSP `textDocument/inlayHint`
/// request. Like the other providers on [`Lsp`](crate::input::Lsp), it is
/// fetched asynchronously when the document changes and its result is
/// cached. Hints are read-only: the caret steps over them, and selecting or
/// copying text leaves them out. Edits move a hint along with the text around
/// it, and an edit that replaces the text on both sides of it removes it until
/// the provider answers again.
///
/// A hint is drawn in the muted foreground color unless
/// [`inlay_hint_color`](Self::inlay_hint_color) gives another one, with a space
/// for `padding_left` and `padding_right`; label parts are joined. Tooltips,
/// commands, text edits and `inlayHint/resolve` are not supported.
///
/// The caret at a hint's position is drawn on the side where typing would
/// insert text: after a [`PARAMETER`](InlayHintKind::PARAMETER) hint, which
/// names the argument after it, and before any other hint, such as a type
/// after a variable name.
pub trait InlayHintProvider {
    /// Fetches inlay hints for the specified byte range.
    ///
    /// textDocument/inlayHint
    ///
    /// <https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_inlayHint>
    fn inlay_hints(
        &self,
        text: &Rope,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<InlayHint>>>;

    /// Returns the color to draw `hint` in, or `None` for the muted foreground color.
    ///
    /// Called once or more in a frame for every hint of the lines in view, also
    /// for those out of view to the side, so keep it cheap: search no list in it.
    /// A redraw is enough to change a color, such as one read from the theme in
    /// `cx`; [`EditorState::refresh`](crate::input::EditorState::refresh) asks for
    /// new hints.
    ///
    /// `hint` comes from this provider's own last answer, as it was then: its
    /// `position` does not follow later edits. Its `data` can hold what the
    /// provider needs to tell its hints apart. The color is of the whole label,
    /// also of one in parts.
    fn inlay_hint_color(&self, _hint: &InlayHint, _cx: &App) -> Option<Hsla> {
        None
    }
}

/// An inlay hint placed at a byte offset of the text.
///
/// Declared `pub` for the editor's render hook to return it, as `Sealed` is for
/// its bound; the module is private, so it is not part of the public API.
#[derive(Clone, Debug)]
pub struct Inlay {
    pub(crate) offset: usize,
    pub(crate) label: SharedString,
    /// Whether the caret at `offset`, and text typed there, goes before the
    /// hint rather than after it.
    pub(crate) caret_before: bool,
    /// The provider's hint, to ask it for the color.
    pub(crate) hint: InlayHint,
}

/// Two inlays with the same offset, label and caret side are equal, whatever their color.
impl PartialEq for Inlay {
    fn eq(&self, other: &Self) -> bool {
        self.offset == other.offset
            && self.label == other.label
            && self.caret_before == other.caret_before
    }
}

/// The inlay hints of the text, and what soft wrap was last told about them.
#[derive(Default)]
pub(crate) struct InlayHints {
    /// The provider that answered with `inlays`, which may no longer be the configured one.
    provider: Option<Weak<dyn InlayHintProvider>>,
    /// Sorted by offset. At one offset, the hints the caret is drawn after come first, so the
    /// caret sits between them and the rest; otherwise they keep the provider's order.
    pub(crate) inlays: Vec<Inlay>,
    /// Bumped whenever the room `inlays` take changes.
    version: usize,
    /// The version, soft wrap setting and font of the widths last given to soft wrap.
    synced: Option<(usize, bool, Font, Pixels)>,
    /// The width of each label in `synced`'s font.
    widths: HashMap<SharedString, Pixels>,
}

impl InlayHints {
    fn set(&mut self, inlays: Vec<Inlay>) {
        if self.inlays != inlays {
            self.version += 1;
        }
        self.inlays = inlays;
    }

    /// Move the hints over an edit of `range` into `new_len` bytes.
    pub(crate) fn adjust(&mut self, range: &Range<usize>, new_len: usize) {
        if self.inlays.is_empty() {
            return;
        }
        self.inlays.retain_mut(|inlay| {
            if range.start < inlay.offset && inlay.offset < range.end {
                return false;
            }
            if inlay.offset >= range.end && (inlay.offset > range.start || inlay.caret_before) {
                inlay.offset = inlay.offset - range.len() + new_len;
            }
            true
        });
        // Deleting the text between two hints brings them to one offset.
        self.inlays
            .sort_by_key(|inlay| (inlay.offset, inlay.caret_before));
        self.version += 1;
    }

    /// Move the hints over a sorted, disjoint batch of `(pre_edit_range, inserted_len)` edits.
    pub(crate) fn adjust_batch(&mut self, edits: &[(Range<usize>, usize)]) {
        if self.inlays.is_empty() || edits.is_empty() {
            return;
        }
        if edits.len() == 1 {
            self.adjust(&edits[0].0, edits[0].1);
            return;
        }
        let prefix = crate::input::decorations::prefix_deltas(edits);
        self.inlays.retain_mut(|inlay| {
            let mut ix = edits.partition_point(|(r, _)| {
                r.end < inlay.offset || (!r.is_empty() && r.end == inlay.offset)
            });
            if inlay.caret_before {
                while ix < edits.len()
                    && edits[ix].0.is_empty()
                    && edits[ix].0.start == inlay.offset
                {
                    ix += 1;
                }
            }
            if let Some((r, _)) = edits.get(ix)
                && r.start < inlay.offset
                && inlay.offset < r.end
            {
                return false;
            }
            inlay.offset = inlay.offset.saturating_add_signed(prefix[ix]);
            true
        });
        // Deleting the text between two hints brings them to one offset.
        self.inlays
            .sort_by_key(|inlay| (inlay.offset, inlay.caret_before));
        self.version += 1;
    }

    pub(crate) fn clear(&mut self) {
        self.provider = None;
        if !self.inlays.is_empty() {
            self.set(Vec::new());
        }
    }
}

fn inlays_from_response(text: &Rope, hints: Vec<InlayHint>) -> Vec<Inlay> {
    let mut inlays: Vec<Inlay> = hints
        .into_iter()
        .map(|hint| {
            let mut label = String::new();
            if hint.padding_left == Some(true) {
                label.push(' ');
            }
            match &hint.label {
                InlayHintLabel::String(value) => label.push_str(value),
                InlayHintLabel::LabelParts(parts) => {
                    for part in parts {
                        label.push_str(&part.value);
                    }
                }
            }
            if hint.padding_right == Some(true) {
                label.push(' ');
            }
            Inlay {
                offset: text.position_to_offset(&hint.position),
                // A label is drawn as a single line.
                label: label.replace(['\n', '\r'], " ").into(),
                caret_before: hint.kind != Some(InlayHintKind::PARAMETER),
                hint,
            }
        })
        .collect();
    inlays.sort_by_key(|inlay| (inlay.offset, inlay.caret_before));
    inlays
}

impl Lsp {
    /// The provider to ask for the colors of the hints: the configured one, if they are its own
    /// answer. The hints of one that was replaced or removed go back to the default color.
    pub(crate) fn inlay_color_provider(&self) -> Option<Rc<dyn InlayHintProvider>> {
        let answered = self.inlay_hints.provider.as_ref()?.upgrade()?;
        let provider = self.inlay_hint_provider.as_ref()?;
        Rc::ptr_eq(provider, &answered).then_some(answered)
    }

    pub(crate) fn update_inlay_hints(
        &mut self,
        text: &Rope,
        window: &mut Window,
        cx: &mut Context<InputBaseState<EditorMode>>,
    ) {
        let Some(provider) = self.inlay_hint_provider.as_ref() else {
            self._inlay_hint_task = Task::ready(());
            return;
        };

        let provider = provider.clone();
        let text = text.clone();
        // Fetch the whole document, as `update_semantic_tokens` does, so a
        // scroll never needs a refetch.
        let range = 0..text.len();
        let input_state = cx.entity();

        // debounce timer 100ms
        self._inlay_hint_task = cx.spawn_in(window, async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;

            let task_result = cx
                .update(|window, cx| provider.inlay_hints(&text, range, window, cx))
                .ok();

            if let Some(task) = task_result {
                if let Ok(hints) = task.await {
                    let inlays = inlays_from_response(&text, hints);
                    let _ = input_state.update(cx, |input_state, cx| {
                        // Even the same labels in the same places can have other colors.
                        let hints = &mut input_state.extras.lsp.inlay_hints;
                        hints.provider = Some(Rc::downgrade(&provider));
                        hints.set(inlays);
                        cx.notify();
                    });
                }
            }
        });
    }
}

impl InputBaseState<EditorMode> {
    /// Give soft wrap the width of each inlay hint, so that a row wraps where
    /// its hints are drawn. Worked out again only when the hints, the font or
    /// the soft wrap setting changed.
    pub(crate) fn sync_inlay_hint_widths(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let hints = &mut self.extras.lsp.inlay_hints;
        let key = (hints.version, self.soft_wrap, style.font(), font_size);
        if hints.synced.as_ref() == Some(&key) {
            return;
        }
        if hints
            .synced
            .as_ref()
            .is_none_or(|(_, _, font, size)| (font, *size) != (&key.2, key.3))
        {
            hints.widths.clear();
        }
        hints.synced = Some(key);

        // Without soft wrap, the widths change no row.
        let metrics: Rc<[(Range<usize>, Pixels)]> = if self.soft_wrap {
            let mut widths = HashMap::new();
            let metrics = hints
                .inlays
                .iter()
                .map(|inlay| {
                    let width = *widths.entry(inlay.label.clone()).or_insert_with(|| {
                        hints.widths.get(&inlay.label).copied().unwrap_or_else(|| {
                            window
                                .text_system()
                                .shape_line(
                                    inlay.label.clone(),
                                    font_size,
                                    &[style.to_run(inlay.label.len())],
                                    None,
                                )
                                .width
                        })
                    });
                    (inlay.offset..inlay.offset, width)
                })
                .collect();
            hints.widths = widths;
            metrics
        } else {
            Rc::from([])
        };
        self.display_map.set_inline_metrics(metrics, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::{InlayHintLabelPart, Position};

    fn hint(line: u32, character: u32, label: &str, kind: Option<InlayHintKind>) -> InlayHint {
        InlayHint {
            position: Position::new(line, character),
            label: InlayHintLabel::String(label.into()),
            kind,
            text_edits: None,
            tooltip: None,
            padding_left: None,
            padding_right: None,
            data: None,
        }
    }

    fn inlay(offset: usize, label: &str, caret_before: bool) -> Inlay {
        Inlay {
            offset,
            label: label.to_string().into(),
            caret_before,
            hint: hint(0, 0, label, None),
        }
    }

    #[test]
    fn test_inlays_from_response() {
        let text = Rope::from("let x = 1;\ndraw(10, 20)");
        let mut padded = hint(1, 5, "x:", Some(InlayHintKind::PARAMETER));
        padded.padding_right = Some(true);
        let mut parts = hint(0, 5, "", Some(InlayHintKind::TYPE));
        parts.label = InlayHintLabel::LabelParts(
            [": ", "i32"]
                .into_iter()
                .map(|value| InlayHintLabelPart {
                    value: value.into(),
                    ..Default::default()
                })
                .collect(),
        );

        assert_eq!(
            inlays_from_response(
                &text,
                vec![
                    padded,
                    hint(1, 9, "y:", Some(InlayHintKind::PARAMETER)),
                    parts,
                    hint(0, 5, "line\nbreak", None),
                    hint(0, 5, "p:", Some(InlayHintKind::PARAMETER)),
                ],
            ),
            vec![
                inlay(5, "p:", false),
                inlay(5, ": i32", true),
                inlay(5, "line break", true),
                inlay(16, "x: ", false),
                inlay(20, "y:", false),
            ]
        );
    }

    #[test]
    fn test_adjust_moves_hints_with_their_side() {
        let mut hints = InlayHints::default();
        hints.set(vec![inlay(5, ": i32", true), inlay(16, "x:", false)]);

        // Typing at a hint's offset goes on the side its caret is drawn.
        hints.adjust(&(5..5), 1);
        hints.adjust(&(17..17), 1);
        assert_eq!(
            hints.inlays,
            vec![inlay(6, ": i32", true), inlay(17, "x:", false)]
        );

        // Replacing text that ends at a hint moves it to the end of the new text,
        // and replacing text that starts at a hint leaves it in place.
        hints.adjust(&(2..6), 2);
        hints.adjust(&(17..19), 0);
        assert_eq!(
            hints.inlays,
            vec![inlay(4, ": i32", true), inlay(15, "x:", false)]
        );

        // A hint inside the replaced text goes away with it.
        hints.adjust(&(3..5), 0);
        assert_eq!(hints.inlays, vec![inlay(13, "x:", false)]);
    }

    #[test]
    fn test_only_a_change_of_room_changes_the_version() {
        let mut hints = InlayHints::default();
        hints.set(vec![inlay(5, "42", true)]);
        let version = hints.version;

        let mut same_room = inlay(5, "42", true);
        same_room.hint.data = Some(true.into());
        hints.set(vec![same_room]);
        assert_eq!(hints.version, version);
        assert_eq!(hints.inlays[0].hint.data, Some(true.into()));

        hints.set(vec![inlay(5, "420", true)]);
        assert_ne!(hints.version, version);
    }

    #[test]
    fn test_adjust_keeps_hints_sorted() {
        let mut hints = InlayHints::default();
        hints.set(vec![inlay(3, ": i32", true), inlay(5, "x:", false)]);
        hints.adjust(&(3..5), 0);
        assert_eq!(
            hints.inlays,
            vec![inlay(3, "x:", false), inlay(3, ": i32", true)]
        );
    }
}
