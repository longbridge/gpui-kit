use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Entity, EntityId, Global, IntoElement, SharedString, Subscription, Window,
};
use ropey::Rope;

use super::{
    InputBaseState, InputModeKind,
    popovers::{
        CodeActionMenu, CompletionMenu, DiagnosticPopover, HoverPopover, RenamePopover,
        SignatureHelpPopover,
    },
    search::SearchPanel,
};
use gpui_base::input::CompletionHighlighter;

struct InputOverlayRegistry<M: OverlayMode> {
    hosts: HashMap<EntityId, InputOverlayHost<M>>,
    /// The replacement of each input whose host is gone, for its next search
    /// panel, with the subscription that drops it with the input.
    replacements: HashMap<EntityId, (SharedString, Subscription)>,
}

impl<M: OverlayMode> InputOverlayRegistry<M> {
    /// Drops the host of an input that shows no overlay.
    fn dismiss(id: EntityId, cx: &mut App) {
        if !cx.has_global::<Self>() {
            return;
        }
        let Some(host) = cx.global_mut::<Self>().hosts.remove(&id) else {
            return;
        };
        let replacement = host.search.read(cx).replacement(cx);
        if !replacement.is_empty() {
            cx.global_mut::<Self>()
                .replacements
                .insert(id, (replacement, host.released));
        }
    }

    /// The replacement kept by [`Self::dismiss`], empty when there is none.
    fn take_replacement(id: EntityId, cx: &mut App) -> SharedString {
        if !cx.has_global::<Self>() {
            return SharedString::default();
        }
        let kept = cx.global_mut::<Self>().replacements.remove(&id);
        kept.map(|(replacement, _)| replacement).unwrap_or_default()
    }

    /// Drops everything kept for an input that was released.
    fn release(id: EntityId, cx: &mut App) {
        if cx.has_global::<Self>() {
            let registry = cx.global_mut::<Self>();
            registry.hosts.remove(&id);
            registry.replacements.remove(&id);
        }
    }
}

impl<M: OverlayMode> Default for InputOverlayRegistry<M> {
    fn default() -> Self {
        Self {
            hosts: HashMap::default(),
            replacements: HashMap::default(),
        }
    }
}

impl<M: OverlayMode> Global for InputOverlayRegistry<M> {}

struct InputOverlayHost<M: OverlayMode> {
    _dismissed: Subscription,
    released: Subscription,
    search: Entity<SearchPanel<M>>,
    search_signature: SearchSignature,
    /// The language-feature popovers. Only a code editor has them.
    lsp: Option<LspOverlays>,
}

/// Identifies one version of the search session, as the search panel shows it.
///
/// Everything the panel renders from is here, so an unchanged frame compares
/// equal and rebuilds nothing. `activation_revision` is what separates "the
/// session is open" from "the user just asked for search again": re-invoking an
/// open session leaves every other field alone, and without the revision the
/// second request would compare equal and be dropped.
#[derive(PartialEq, Eq, Default)]
struct SearchSignature {
    open: bool,
    replace_mode: bool,
    query: String,
    anchor_offset: Option<usize>,
    activation_revision: u64,
}

/// Identifies one version of an overlay's content.
///
/// Sync runs on every frame, so the check for "did this change" must not touch
/// the content itself: the completion list can hold hundreds of items, each
/// with its own documentation. The engine bumps a revision when it swaps the
/// content, and the popovers are keyed by cheap identity instead — a revision,
/// an `Rc` pointer, or a range.
#[derive(PartialEq, Eq, Default)]
struct OverlaySignature {
    open: bool,
    revision: u64,
}

/// The popovers driven by language features: completion, code actions, hover,
/// signature help and diagnostics. They belong to a code editor, so they are
/// built and synced by [`OverlayMode`], where the state's kind is concrete.
pub(crate) struct LspOverlays {
    completion: Entity<CompletionMenu>,
    code_actions: Entity<CodeActionMenu>,
    hover: Option<Entity<HoverPopover>>,
    signature_help: Option<Entity<SignatureHelpPopover>>,
    diagnostic: Option<Entity<DiagnosticPopover>>,
    completion_signature: OverlaySignature,
    code_action_signature: OverlaySignature,
    hover_signature: Option<std::ops::Range<usize>>,
    diagnostic_signature: Option<std::rc::Rc<gpui_base::input::DiagnosticEntry>>,
    /// Highlighter last copied onto the completion menu.
    ///
    /// Compared by `Rc` identity, so swapping the host's closure repaints an
    /// open menu without rebuilding its items.
    completion_highlight: Option<Rc<CompletionHighlighter>>,
}

/// What the state read out of the engine for one sync pass.
///
/// Deliberately free of content: only what is needed to decide whether a
/// popover is shown and whether it changed. The content is read from the state
/// again, on the frames where it actually did.
pub(crate) struct LspSnapshot {
    completion: OverlaySignature,
    completion_start: Option<usize>,
    code_action: OverlaySignature,
    hover: Option<std::ops::Range<usize>>,
    signature_help: Option<Rc<lsp_types::SignatureHelp>>,
    rename: bool,
    diagnostic: Option<std::rc::Rc<gpui_base::input::DiagnosticEntry>>,
    cursor: usize,
}

impl LspSnapshot {
    fn has_overlay(&self) -> bool {
        self.completion.open
            || self.code_action.open
            || self.hover.is_some()
            || self.signature_help.is_some()
            || self.rename
            || self.diagnostic.is_some()
    }
}

/// What the UI layer needs from each kind of input.
///
/// The UI layer is generic over the mode, so it cannot name the editor's state
/// type. This trait is the seam: the code-editor implementation is the only one
/// that builds language-feature popovers, and inside it the state is an
/// `Entity<EditorState>`, which those popovers take.
///
/// Entirely internal: nothing public is generic over the mode any more.
pub(crate) trait OverlayMode: InputModeKind + Sized {
    /// Reads the language-feature state this mode shows, if any.
    fn lsp_snapshot(_state: &InputBaseState<Self>, _cx: &App) -> Option<LspSnapshot> {
        None
    }

    /// Installs the routing that lets an open menu consume actions first.
    fn install_action_handler(_state: &Entity<InputBaseState<Self>>, _cx: &mut App) {}

    fn build_lsp(
        _state: &Entity<InputBaseState<Self>>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<LspOverlays> {
        None
    }

    /// Syncs the language-feature popovers and returns the visible elements.
    fn sync_lsp(
        _lsp: &mut LspOverlays,
        _state: &Entity<InputBaseState<Self>>,
        _snapshot: &LspSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Vec<AnyElement> {
        Vec::new()
    }
}

impl OverlayMode for crate::input::InputMode {}
impl OverlayMode for crate::input::TextareaMode {}

impl OverlayMode for crate::input::EditorMode {
    fn install_action_handler(state: &Entity<InputBaseState<Self>>, cx: &mut App) {
        let id = state.entity_id();
        state.update(cx, move |state, _| {
            state.set_overlay_action_handler(move |kind, action, window, cx| {
                let menus = cx
                    .try_global::<InputOverlayRegistry<Self>>()
                    .and_then(|registry| registry.hosts.get(&id))
                    .and_then(|host| host.lsp.as_ref())
                    .map(|lsp| (lsp.completion.clone(), lsp.code_actions.clone()));
                let Some((completion, code_actions)) = menus else {
                    return false;
                };
                match kind {
                    gpui_base::input::InputOverlayKind::Completion => {
                        completion.update(cx, |menu, cx| menu.handle_action(action, window, cx))
                    }
                    gpui_base::input::InputOverlayKind::CodeAction => {
                        code_actions.update(cx, |menu, cx| menu.handle_action(action, window, cx))
                    }
                }
            });
        });
    }

    fn lsp_snapshot(state: &InputBaseState<Self>, _cx: &App) -> Option<LspSnapshot> {
        let completion = state.completion_menu_state();
        let code_actions = state.code_action_menu_state();
        Some(LspSnapshot {
            completion: OverlaySignature {
                open: completion.open,
                revision: completion.revision(),
            },
            completion_start: completion.trigger_start_offset,
            code_action: OverlaySignature {
                open: code_actions.open,
                revision: code_actions.revision(),
            },
            hover: state
                .hover_popover()
                .map(|popover| popover.symbol_range.clone()),
            signature_help: state.signature_help(),
            rename: state.rename_session().is_some(),
            diagnostic: state.diagnostic_popover(),
            cursor: state.cursor(),
        })
    }

    fn build_lsp(
        state: &Entity<InputBaseState<Self>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<LspOverlays> {
        Some(LspOverlays {
            completion: CompletionMenu::new(state.clone(), window, cx),
            code_actions: CodeActionMenu::new(state.clone(), window, cx),
            hover: None,
            signature_help: None,
            diagnostic: None,
            completion_signature: OverlaySignature::default(),
            code_action_signature: OverlaySignature::default(),
            hover_signature: None,
            diagnostic_signature: None,
            completion_highlight: None,
        })
    }

    fn sync_lsp(
        lsp: &mut LspOverlays,
        state: &Entity<InputBaseState<Self>>,
        snapshot: &LspSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let cursor = snapshot.cursor;

        let highlight = state.read(cx).lsp().completion_highlighter().clone();
        if lsp
            .completion_highlight
            .as_ref()
            .is_none_or(|current| !Rc::ptr_eq(current, &highlight))
        {
            lsp.completion_highlight = Some(highlight.clone());
            lsp.completion
                .update(cx, |menu, cx| menu.set_highlight(highlight, cx));
        }

        if snapshot.completion != lsp.completion_signature {
            lsp.completion_signature = OverlaySignature {
                open: snapshot.completion.open,
                revision: snapshot.completion.revision,
            };
            let open = snapshot.completion.open;
            let start = snapshot.completion_start;
            // Read the items only now, on a frame where they changed.
            let (query, items) = {
                let menu = state.read(cx).completion_menu_state();
                (menu.query.clone(), menu.items.clone())
            };
            lsp.completion.update(cx, |menu, cx| {
                if open {
                    menu.update_query(start.unwrap_or(cursor), query);
                    menu.show(cursor, items, window, cx);
                } else {
                    menu.hide(cx);
                }
            });
        }

        if snapshot.code_action != lsp.code_action_signature {
            lsp.code_action_signature = OverlaySignature {
                open: snapshot.code_action.open,
                revision: snapshot.code_action.revision,
            };
            let open = snapshot.code_action.open;
            let items = state.read(cx).code_action_menu_state().items.clone();
            lsp.code_actions.update(cx, |menu, cx| {
                if open {
                    menu.show(cursor, items, window, cx);
                } else {
                    menu.hide(cx);
                }
            });
        }

        // A hover popover is anchored to one symbol, so a new range means new
        // content and the same range means the same content.
        if snapshot.hover != lsp.hover_signature {
            lsp.hover_signature = snapshot.hover.clone();
            let popover = state
                .read(cx)
                .hover_popover()
                .map(|popover| (popover.symbol_range.clone(), popover.hover.clone()));
            lsp.hover = popover.map(|(symbol_range, hover)| {
                HoverPopover::new(state.clone(), symbol_range, &hover, cx)
            });
        }

        // Each signature help answer is a new `Rc`, so pointer identity tells
        // a new answer from the one on screen.
        let signature_help_changed = match (&snapshot.signature_help, &lsp.signature_help) {
            (Some(new), Some(old)) => !Rc::ptr_eq(new, &old.read(cx).help),
            (None, None) => false,
            _ => true,
        };
        if signature_help_changed {
            lsp.signature_help = snapshot
                .signature_help
                .clone()
                .map(|help| SignatureHelpPopover::new(state, help, cx));
        }

        // The engine hands out the diagnostic behind an `Rc`, so pointer
        // identity already answers "is this the same entry".
        let diagnostic_changed = match (&snapshot.diagnostic, &lsp.diagnostic_signature) {
            (Some(new), Some(old)) => !std::rc::Rc::ptr_eq(new, old),
            (None, None) => false,
            _ => true,
        };
        if diagnostic_changed {
            lsp.diagnostic_signature = snapshot.diagnostic.clone();
            lsp.diagnostic = snapshot
                .diagnostic
                .as_deref()
                .map(|entry| DiagnosticPopover::new(entry, state.clone(), cx));
        }

        let mut floating = Vec::with_capacity(6);
        // Signature help goes first, so a completion menu over it stays on top.
        if let Some(signature_help) = lsp.signature_help.as_ref() {
            floating.push(signature_help.clone().into_any_element());
        }
        if snapshot.completion.open {
            floating.push(lsp.completion.clone().into_any_element());
        }
        if snapshot.code_action.open {
            floating.push(lsp.code_actions.clone().into_any_element());
        }
        if let Some(hover) = lsp.hover.as_ref() {
            floating.push(hover.clone().into_any_element());
        }
        if let Some(diagnostic) = lsp.diagnostic.as_ref() {
            floating.push(diagnostic.clone().into_any_element());
        }
        if snapshot.rename {
            floating.push(RenamePopover::new(state.clone()).into_any_element());
        }
        floating
    }
}

#[derive(Default)]
pub(super) struct InputOverlays {
    pub search: Option<AnyElement>,
    pub floating: Vec<AnyElement>,
}

impl InputOverlays {
    #[cfg(test)]
    fn len(&self) -> usize {
        usize::from(self.search.is_some()) + self.floating.len()
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.search.is_none() && self.floating.is_empty()
    }
}

impl<M: OverlayMode> InputOverlayHost<M> {
    fn is_needed(state: &InputBaseState<M>, cx: &App) -> bool {
        state.search_session().open
            || M::lsp_snapshot(state, cx).is_some_and(|lsp| lsp.has_overlay())
    }

    fn new(state: Entity<InputBaseState<M>>, window: &mut Window, cx: &mut App) -> Self {
        let id = state.entity_id();
        let replacement = InputOverlayRegistry::<M>::take_replacement(id, cx);
        let dismissed = cx.observe(&state, move |state, cx| {
            if !Self::is_needed(state.read(cx), cx) {
                InputOverlayRegistry::<M>::dismiss(id, cx);
            }
        });
        let released = cx.observe_release(&state, move |_, cx| {
            InputOverlayRegistry::<M>::release(id, cx);
        });
        Self {
            _dismissed: dismissed,
            released,
            search: SearchPanel::new(state.clone(), replacement, window, cx),
            search_signature: SearchSignature::default(),
            lsp: M::build_lsp(&state, window, cx),
        }
    }

    fn sync(
        &mut self,
        state: &Entity<InputBaseState<M>>,
        window: &mut Window,
        cx: &mut App,
    ) -> InputOverlays {
        let snapshot = M::lsp_snapshot(state.read(cx), cx);
        let (search_open, replace_mode, activation_revision, search_session) = {
            let state = state.read(cx);
            let search = state.search_session();
            (
                search.open,
                search.replace_mode,
                state.search_activation_revision(),
                search.clone(),
            )
        };

        let panel_replace_mode = self.search.read(cx).replace_mode();
        self.search
            .update(cx, |panel, _| panel.sync_session(&search_session));

        let search_signature = SearchSignature {
            open: search_open,
            replace_mode,
            query: search_session.query.clone(),
            anchor_offset: search_session.anchor_offset,
            activation_revision,
        };
        if search_signature != self.search_signature {
            // The panel writes query and replacement-mode changes back into the
            // session. Re-showing it for that echo would select the query or steal
            // focus from replacement, so preserve changes the panel already holds.
            // External mode changes still move focus out of a hidden replace field.
            //
            // `anchor_offset` stays out of this comparison. A changed query records
            // the viewport there in the same write the panel just made, and treating
            // that as a new session selects the field, so the next character
            // replaces the one just typed.
            let was = &self.search_signature;
            let was_open = was.open;
            let query_echo = search_open
                && was.open
                && (was.replace_mode == search_signature.replace_mode
                    || panel_replace_mode == search_signature.replace_mode)
                && was.activation_revision == search_signature.activation_revision
                && self.search.read(cx).query(cx) == search_session.query;
            self.search_signature = search_signature;
            if !query_echo {
                self.search.update(cx, |panel, cx| {
                    if search_open {
                        let selected = Rope::from(search_session.query.clone());
                        let visible = search_session.anchor_offset.map(|offset| offset..offset);
                        panel.show_with_focus(
                            &selected,
                            replace_mode,
                            visible,
                            !cfg!(test),
                            window,
                            cx,
                        );
                    } else if was_open {
                        // A new host, made for another overlay, has no panel to
                        // hide. Hiding focuses the editor, which ends a rename.
                        panel.hide_with_focus(!cfg!(test), window, cx);
                    }
                });
            }
        }

        let floating = match (self.lsp.as_mut(), snapshot.as_ref()) {
            (Some(lsp), Some(snapshot)) => M::sync_lsp(lsp, state, snapshot, window, cx),
            _ => Vec::new(),
        };
        let search = search_open.then(|| self.search.clone().into_any_element());
        InputOverlays { search, floating }
    }
}

pub(super) fn render_overlays<M: OverlayMode>(
    state: &Entity<InputBaseState<M>>,
    window: &mut Window,
    cx: &mut App,
) -> InputOverlays {
    M::install_action_handler(state, cx);
    if !InputOverlayHost::<M>::is_needed(state.read(cx), cx) {
        InputOverlayRegistry::<M>::dismiss(state.entity_id(), cx);
        return InputOverlays::default();
    }

    if !cx.has_global::<InputOverlayRegistry<M>>() {
        cx.set_global(InputOverlayRegistry::<M>::default());
    }

    let id = state.entity_id();
    let mut host = cx
        .global_mut::<InputOverlayRegistry<M>>()
        .hosts
        .remove(&id)
        .unwrap_or_else(|| InputOverlayHost::new(state.clone(), window, cx));
    let overlays = host.sync(state, window, cx);
    cx.global_mut::<InputOverlayRegistry<M>>()
        .hosts
        .insert(id, host);
    overlays
}

/// The search panel of this input, while it is open in replace mode.
pub(super) fn replace_panel<M: OverlayMode>(
    state: &Entity<InputBaseState<M>>,
    cx: &App,
) -> Option<Entity<SearchPanel<M>>> {
    let session = state.read(cx).search_session();
    if !session.open || !session.replace_mode {
        return None;
    }
    let registry = cx.try_global::<InputOverlayRegistry<M>>()?;
    let host = registry.hosts.get(&state.entity_id())?;
    Some(host.search.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, ParentElement, Render, Styled, div};
    use gpui_base::input::CodeActionItem;
    use gpui_base::input::DiagnosticEntry;
    use lsp_types::{CodeAction, CompletionItem, Hover, HoverContents, MarkedString};

    struct OverlayProbe {
        state: Entity<crate::input::EditorState>,
    }

    impl Render for OverlayProbe {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div()
        }
    }

    /// Asking for search again, while it is already open, must re-select the query.
    ///
    /// Re-invoking search leaves every other part of the session identical, so a
    /// sync keyed only on that state reads it as an unchanged frame and drops the
    /// request: the field keeps whatever caret the user left in it and the
    /// shortcut looks dead. `activation_revision` is what carries the second
    /// request through, and the echo guard below it is what must survive that.
    #[gpui::test]
    fn reopening_search_reselects_the_query(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (probe, cx) = cx.add_window_view(|window, cx| OverlayProbe {
            state: cx.new(|cx| crate::input::EditorState::new(window, cx).searchable(true)),
        });
        let state = probe.read_with(cx, |probe, _| probe.state.clone());

        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.set_value("foo bar foo", window, cx);
                state.set_selected_range(0..3, cx);
                state.open_search(false, cx);
            });

            let mut host = InputOverlayHost::new(state.clone(), window, cx);
            host.sync(&state, window, cx);

            let search_input = host.search.read(cx).search_input().clone();
            assert_eq!(search_input.read(cx).value(), "foo");
            assert_eq!(
                search_input.read(cx).selected_range(),
                0..3,
                "opening search selects the query it seeded the field with"
            );

            // The user drops the caret into the field. An untouched frame must
            // leave it there — this is the echo guard, and a fix that reshows the
            // panel on every frame would fail here instead of silently annoying.
            search_input.update(cx, |input, cx| input.unselect(window, cx));
            host.sync(&state, window, cx);
            assert!(
                search_input.read(cx).selected_range().is_empty(),
                "an unchanged frame must not touch the field"
            );

            // The shortcut again, with the session already open and nothing else
            // about it moved.
            state.update(cx, |state, cx| state.open_search(false, cx));
            host.sync(&state, window, cx);
            assert_eq!(
                search_input.read(cx).selected_range(),
                0..3,
                "re-invoking search must select the query again"
            );

            // A query cleared from code clears the field, which must not put the
            // old one back.
            state.update(cx, |state, cx| state.set_search_query("", true, cx));
            host.sync(&state, window, cx);
            assert_eq!(search_input.read(cx).value(), "");
            assert_eq!(state.read(cx).search_session().query, "");
        });
    }

    /// Reopening search must preserve navigation already owned by Base.
    ///
    /// Closing and reopening Find keeps the previous occurrence in browsers.
    /// Neither Base reopening the session nor the styled panel echoing its
    /// retained query may reset the current match to zero.
    #[gpui::test]
    fn reopening_search_panel_preserves_the_previous_match(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (probe, cx) = cx.add_window_view(|window, cx| OverlayProbe {
            state: cx.new(|cx| crate::input::EditorState::new(window, cx).searchable(true)),
        });
        let state = probe.read_with(cx, |probe, _| probe.state.clone());

        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.set_value("foo bar foo baz foo", window, cx);
                state.open_search(false, cx);
                state.set_search_query("foo", true, cx);
                assert_eq!(state.next_search_match(cx), Some(8..11));
                assert_eq!(state.search_session().matcher.current_match_index(), 1);
                state.close_search(cx);
                state.open_search(false, cx);
                assert_eq!(state.search_session().matcher.current_match_index(), 1);
            });

            let mut host = InputOverlayHost::new(state.clone(), window, cx);
            host.sync(&state, window, cx);

            state.read_with(cx, |state, _| {
                assert_eq!(state.search_session().matcher.current_match_index(), 1);
                assert_eq!(state.search_session().matcher.label(), "2/3");
            });

            state.update(cx, |state, cx| {
                assert_eq!(state.next_search_match(cx), Some(16..19));
            });
        });
    }

    #[gpui::test]
    fn reopening_replace_keeps_the_replacement(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (probe, cx) = cx.add_window_view(|window, cx| OverlayProbe {
            state: cx.new(|cx| crate::input::EditorState::new(window, cx).searchable(true)),
        });
        let state = probe.read_with(cx, |probe, _| probe.state.clone());
        let open = |window: &mut Window, cx: &mut App| {
            state.update(cx, |state, cx| state.open_search(true, cx));
            render_overlays(&state, window, cx);
            replace_panel(&state, cx).unwrap()
        };

        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.set_value("apple and apple", window, cx);
                state.set_selected_range(0..5, cx);
            });
            let panel = open(window, cx);
            let field = panel.read(cx).replace_input().clone();
            field.update(cx, |field, cx| field.insert("pear", window, cx));
        });
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.close_search(cx));
            render_overlays(&state, window, cx);
        });
        cx.update(|window, cx| {
            let panel = open(window, cx);
            panel.update(cx, |panel, cx| panel.replace_all(window, cx));
            assert_eq!(state.read(cx).value().as_ref(), "pear and pear");
        });
    }

    /// The replacement is kept per input, only while the input lives, and an
    /// emptied field stays empty.
    #[gpui::test]
    fn the_kept_replacement_belongs_to_its_input(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|window, cx| OverlayProbe {
            state: cx.new(|cx| crate::input::EditorState::new(window, cx).searchable(true)),
        });
        let editor = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                cx.new(|cx| crate::input::EditorState::new(window, cx).searchable(true))
            })
        };
        let toggle = |state: &Entity<crate::input::EditorState>,
                      text: Option<&'static str>,
                      cx: &mut gpui::VisualTestContext| {
            let shown = cx.update(|window, cx| {
                state.update(cx, |state, cx| state.open_search(true, cx));
                render_overlays(state, window, cx);
                let field = replace_panel(state, cx)
                    .unwrap()
                    .read(cx)
                    .replace_input()
                    .clone();
                let shown = field.read(cx).value();
                if let Some(text) = text {
                    field.update(cx, |field, cx| field.set_value(text, window, cx));
                }
                shown
            });
            cx.update(|_, cx| state.update(cx, |state, cx| state.close_search(cx)));
            cx.run_until_parked();
            shown
        };
        let kept = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let registry = cx.global::<InputOverlayRegistry<crate::input::EditorMode>>();
                (registry.hosts.len(), registry.replacements.len())
            })
        };

        let (a, b) = (editor(cx), editor(cx));
        assert_eq!(toggle(&a, Some("pear"), cx), "");
        assert_eq!(toggle(&b, None, cx), "");
        assert_eq!(kept(cx), (0, 1));
        cx.update(|window, cx| {
            a.update(cx, |state, cx| state.set_value("new text", window, cx));
        });
        assert_eq!(toggle(&a, None, cx), "pear");
        assert_eq!(toggle(&a, Some(""), cx), "pear");
        assert_eq!(kept(cx), (0, 0));
        assert_eq!(toggle(&a, Some("plum"), cx), "");
        assert_eq!(kept(cx), (0, 1));
        drop(a);
        cx.update(|_, _| {});
        cx.run_until_parked();
        assert_eq!(kept(cx), (0, 0));
    }

    /// A frame that changed nothing must not rebuild the popovers.
    ///
    /// Sync runs every frame, so the change check has to be cheap and stable.
    /// It is keyed on a revision the engine bumps when it swaps the content;
    /// forgetting to bump, or comparing the content itself again, both show up
    /// here.
    #[gpui::test]
    fn unchanged_content_keeps_the_overlay_signature(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (probe, cx) = cx.add_window_view(|window, cx| OverlayProbe {
            state: cx.new(|cx| crate::input::EditorState::new(window, cx).language("sql")),
        });
        let state = probe.read_with(cx, |probe, _| probe.state.clone());

        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.present_completion_items(
                    0,
                    "f",
                    vec![CompletionItem {
                        label: "foo".into(),
                        ..Default::default()
                    }],
                    cx,
                );
            });

            let mut host = InputOverlayHost::new(state.clone(), window, cx);
            host.sync(&state, window, cx);
            let after_first = host.lsp.as_ref().unwrap().completion_signature.revision;

            // A second pass over untouched content.
            host.sync(&state, window, cx);
            assert_eq!(
                host.lsp.as_ref().unwrap().completion_signature.revision,
                after_first,
                "an unchanged frame must not bump the signature"
            );

            // Swapping the items must be noticed.
            state.update(cx, |state, cx| {
                state.present_completion_items(
                    0,
                    "f",
                    vec![CompletionItem {
                        label: "bar".into(),
                        ..Default::default()
                    }],
                    cx,
                );
            });
            host.sync(&state, window, cx);
            assert_ne!(
                host.lsp.as_ref().unwrap().completion_signature.revision,
                after_first,
                "new items must be noticed"
            );
        });
    }

    #[gpui::test]
    fn dropping_the_editor_overlay_host_releases_its_menus(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let window = cx.add_empty_window();
        let editor =
            window.update(|window, cx| cx.new(|cx| crate::input::EditorState::new(window, cx)));
        let (completion, code_actions) = window.update(|window, cx| {
            let host = InputOverlayHost::new(editor.clone(), window, cx);
            let menus = host.lsp.as_ref().unwrap();
            (menus.completion.downgrade(), menus.code_actions.downgrade())
        });

        cx.run_until_parked();
        assert!(completion.upgrade().is_none());
        assert!(code_actions.upgrade().is_none());
    }

    #[gpui::test]
    fn editor_overlays_unregister_without_another_render(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let window = cx.add_empty_window();
        let editor =
            window.update(|window, cx| cx.new(|cx| crate::input::EditorState::new(window, cx)));
        let id = editor.entity_id();
        let registered = move |_: &mut Window, cx: &mut App| {
            cx.global::<InputOverlayRegistry<crate::input::EditorMode>>()
                .hosts
                .contains_key(&id)
        };
        let show = |window: &mut Window, cx: &mut App| {
            editor.update(cx, |state, cx| {
                state.present_completion_items(0, "", vec![CompletionItem::default()], cx);
            });
            assert_eq!(render_overlays(&editor, window, cx).len(), 1);
        };

        window.update(show);
        assert!(window.update(registered));
        window.update(|_, cx| editor.update(cx, |state, cx| state.dismiss_completion_overlay(cx)));
        assert!(!window.update(registered));

        window.update(show);
        assert!(window.update(registered));
        window.update(|_, _| drop(editor));
        assert!(!window.update(registered));
    }

    #[gpui::test]
    fn facade_materializes_all_base_overlay_sessions(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (probe, cx) = cx.add_window_view(|window, cx| OverlayProbe {
            state: cx.new(|cx| {
                crate::input::EditorState::new(window, cx)
                    .language("sql")
                    .searchable(true)
                    .replaceable(true)
            }),
        });
        let state = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            assert!(render_overlays(&state, window, cx).is_empty());
            assert!(state.read(cx).has_overlay_action_handler());
            state.update(cx, |state, cx| {
                state.set_value("foo bar foo", window, cx);
                state.set_selected_range(4..7, cx);
                state.open_search(true, cx);
                assert_eq!(state.search_session().query, "bar");
                assert!(state.search_session().replace_mode);
                state.present_completion_items(
                    0,
                    "f",
                    vec![CompletionItem {
                        label: "foo".into(),
                        ..Default::default()
                    }],
                    cx,
                );
                state.present_code_actions(
                    vec![CodeActionItem {
                        provider_id: SharedString::from("test"),
                        action: CodeAction {
                            title: "Fix".into(),
                            ..Default::default()
                        },
                    }],
                    cx,
                );
                state.present_hover(
                    0..1,
                    Hover {
                        contents: HoverContents::Scalar(MarkedString::String("docs".into())),
                        range: None,
                    },
                    cx,
                );
                state.present_diagnostic(DiagnosticEntry::default(), cx);
            });

            let mut host = InputOverlayHost::new(state.clone(), window, cx);
            let overlays = host.sync(&state, window, cx);
            assert!(overlays.search.is_some());
            assert_eq!(overlays.floating.len(), 4);
            assert_eq!(overlays.len(), 5);
            assert_eq!(render_overlays(&state, window, cx).len(), 5);
            assert!(
                cx.global::<InputOverlayRegistry<crate::input::EditorMode>>()
                    .hosts
                    .contains_key(&state.entity_id())
            );

            state.update(cx, |state, cx| {
                assert!(state.route_overlay_action(Box::new(super::super::Escape), window, cx));
                assert!(!state.completion_menu_state().open);
                state.dismiss_code_action_overlay(cx);
                state.close_search(cx);
                state.clear_hover_state(cx);
                state.clear_diagnostic_popover(cx);
            });
            assert!(host.sync(&state, window, cx).is_empty());
            assert!(render_overlays(&state, window, cx).is_empty());
            assert!(
                !cx.global::<InputOverlayRegistry<crate::input::EditorMode>>()
                    .hosts
                    .contains_key(&state.entity_id())
            );
        });

        let dropped_owner = cx.update(|window, cx| {
            let ephemeral = cx.new(|cx| {
                crate::input::EditorState::new(window, cx)
                    .language("sql")
                    .searchable(true)
            });
            ephemeral.update(cx, |state, cx| state.open_search(false, cx));
            assert_eq!(render_overlays(&ephemeral, window, cx).len(), 1);
            ephemeral.update(cx, |state, cx| state.close_search(cx));
            assert!(render_overlays(&ephemeral, window, cx).is_empty());
            assert!(
                !cx.global::<InputOverlayRegistry<crate::input::EditorMode>>()
                    .hosts
                    .contains_key(&ephemeral.entity_id())
            );
            let owner = ephemeral.downgrade();
            drop(ephemeral);
            owner
        });
        cx.run_until_parked();
        assert!(dropped_owner.upgrade().is_none());
    }

    /// Typing a query must keep every character, including the first.
    ///
    /// Opening search anchors nothing when the query did not change. The first
    /// character anchors the matcher to the viewport, and that anchor change
    /// used to look like a new search session: the next frame selected the
    /// field, so the following character replaced the one just typed.
    ///
    /// Each character is its own update, with a frame after the query write,
    /// the same split as a real keystroke. One update that types the whole
    /// word hides the bug, because the anchor is set and cleared again before
    /// the overlay looks.
    #[gpui::test]
    fn typing_a_search_query_keeps_the_first_character(cx: &mut gpui::TestAppContext) {
        use crate::input::Editor;
        use gpui::{Bounds, WindowBounds, WindowOptions, px, size};

        struct SearchProbe {
            state: Entity<crate::input::EditorState>,
        }

        impl Render for SearchProbe {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .child(Editor::new(&self.state).size_full())
            }
        }

        cx.update(crate::init);
        let editor_slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let window = cx.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Default::default(),
                        size: size(px(800.), px(480.)),
                    })),
                    ..Default::default()
                },
                {
                    let editor_slot = editor_slot.clone();
                    move |window, cx| {
                        let state = cx.new(|cx| {
                            crate::input::EditorState::new(window, cx)
                                .default_value("{\"host\": \"a.test\"}")
                        });
                        *editor_slot.borrow_mut() = Some(state.clone());
                        let probe = cx.new(|_| SearchProbe { state });
                        cx.new(|cx| crate::Root::new(probe, window, cx))
                    }
                },
            )
        });
        let window = cx.foreground_executor().block_test(window).unwrap();
        let editor = editor_slot.take();
        let state = editor.unwrap();
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.update(|_window, cx| {
            state.update(cx, |state, cx| state.open_search(false, cx));
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let search_input = cx.update(|_, cx| {
            cx.global::<InputOverlayRegistry<crate::input::EditorMode>>()
                .hosts
                .get(&state.entity_id())
                .expect("open search registers an overlay host")
                .search
                .clone()
        });
        let search_input = search_input.read_with(&cx, |panel, _| panel.search_input().clone());
        cx.update(|window, cx| {
            search_input.update(cx, |input, cx| input.focus(window, cx));
        });

        let mut expected = String::new();
        for ch in ['h', 'o', 's', 't'] {
            cx.update(|window, cx| {
                let text = ch.to_string();
                let mut key = gpui::Keystroke::parse_with_os(&text, cx.platform_info().os)
                    .expect("a letter is a keystroke");
                key.key_char = Some(text.into());
                window.dispatch_keystroke(key, cx);
            });
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
            expected.push(ch);
            search_input.read_with(&cx, |input, _| {
                assert_eq!(
                    input.value().to_string(),
                    expected,
                    "the search field must keep every character typed so far"
                );
            });
        }
        state.read_with(&cx, |state, _| {
            assert_eq!(state.search_session().query, "host");
        });
    }

    /// A completion that replaces a closed menu must insert over its own word.
    ///
    /// The keystroke that closes the old menu also starts the next request, and
    /// a fast provider answers before the overlay observes the closed frame.
    /// The menu then keeps the first word's trigger offset, so accepting the
    /// new item replaces from the old word and deletes the text between them.
    #[gpui::test]
    fn a_reopened_completion_inserts_over_the_new_trigger(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (probe, cx) = cx.add_window_view(|window, cx| OverlayProbe {
            state: cx.new(|cx| crate::input::EditorState::new(window, cx).language("sql")),
        });
        let state = probe.read_with(cx, |probe, _| probe.state.clone());

        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.set_value("foo bar", window, cx);
                state.set_selected_range(3..3, cx);
                state.present_completion_items(
                    0,
                    "foo",
                    vec![CompletionItem {
                        label: "first".into(),
                        ..Default::default()
                    }],
                    cx,
                );
            });
            assert_eq!(render_overlays(&state, window, cx).len(), 1);

            // The old menu closes and the answer for the second word arrives in
            // the same update, so the overlay never sees the closed frame.
            state.update(cx, |state, cx| {
                state.set_selected_range(7..7, cx);
                state.dismiss_completion_overlay(cx);
                state.present_completion_items(
                    4,
                    "bar",
                    vec![CompletionItem {
                        label: "second".into(),
                        ..Default::default()
                    }],
                    cx,
                );
            });
            assert_eq!(render_overlays(&state, window, cx).len(), 1);

            state.update(cx, |state, cx| {
                assert!(state.route_overlay_action(
                    Box::new(super::super::Enter {
                        secondary: false,
                        shift: false,
                    }),
                    window,
                    cx,
                ));
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(state.read(cx).value().as_ref(), "foo second");
        });
    }

    /// `ReplaceNext` and `ReplaceAll` replace with the replace field's text
    /// while the panel is in replace mode, and propagate otherwise.
    #[gpui::test]
    fn replace_actions_use_the_replace_field(cx: &mut gpui::TestAppContext) {
        use crate::input::{Editor, ReplaceAll, ReplaceNext};

        struct EditorProbe(Entity<crate::input::EditorState>);
        impl Render for EditorProbe {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                Editor::new(&self.0)
            }
        }

        cx.update(crate::init);
        let editor_slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), {
                let editor_slot = editor_slot.clone();
                move |window, cx| {
                    let state =
                        cx.new(|cx| crate::input::EditorState::new(window, cx).searchable(true));
                    *editor_slot.borrow_mut() = Some(state.clone());
                    let probe = cx.new(|_| EditorProbe(state));
                    cx.new(|cx| crate::Root::new(probe, window, cx))
                }
            })
        });
        let window = cx.foreground_executor().block_test(window).unwrap();
        let editor = editor_slot.take();
        let state = editor.unwrap();
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        // Searches "foo" with the panel in `replace_mode`, or closed, and
        // dispatches `action` from the editor body.
        let mut run = |replace_mode: Option<bool>, action: Box<dyn gpui::Action>| {
            cx.update(|window, cx| {
                state.update(cx, |state, cx| {
                    state.set_value("foo bar foo", window, cx);
                    state.set_selected_range(0..3, cx);
                    state.focus(window, cx);
                    match replace_mode {
                        Some(replace_mode) => state.open_search(replace_mode, cx),
                        None => state.close_search(cx),
                    }
                });
                window.draw(cx).clear(cx);
                let panel = cx
                    .try_global::<InputOverlayRegistry<crate::input::EditorMode>>()
                    .and_then(|registry| registry.hosts.get(&state.entity_id()))
                    .map(|host| host.search.clone());
                if let Some(panel) = panel {
                    let field = panel.read(cx).replace_input().clone();
                    field.update(cx, |field, cx| field.set_value("baz", window, cx));
                }
                window.dispatch_action(action, cx);
            });
            // The action runs once that update returns.
            state.read_with(&cx, |state, _| state.value().to_string())
        };

        assert_eq!(run(Some(false), Box::new(ReplaceNext)), "foo bar foo");
        assert_eq!(run(None, Box::new(ReplaceNext)), "foo bar foo");
        assert_eq!(run(Some(true), Box::new(ReplaceNext)), "baz bar foo");
        assert_eq!(run(Some(true), Box::new(ReplaceAll)), "baz bar baz");
    }
}
