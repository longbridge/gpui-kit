use gpui::{
    App, Div, Entity, EntityId, InteractiveElement as _, IntoElement, Pixels, ShapedLine,
    SharedString, Stateful, TextRun, TextStyle, View, ViewElement, Window, px,
};

use super::{
    EditorMode, InputBaseState, InputModeKind, element::LINE_NUMBER_RIGHT_MARGIN, state::by_key,
};

/// Supplies computed line-number geometry and glyphs for a single rendered frame.
///
/// The element owns this renderer, never the editing state: application styling
/// must not become retained Base data. Measurement runs before wrapping; shaping
/// runs only for visible buffer lines after wrapping and folding are resolved.
#[doc(hidden)]
pub trait EditorLineNumberRenderer: 'static {
    /// Returns the number lane width (excluding the gap) and resolved gap.
    /// A zero digit count requests only the gap when line numbers are hidden.
    fn measure_line_numbers(
        &self,
        digit_count: usize,
        body_style: &TextStyle,
        window: &Window,
    ) -> (Pixels, Pixels);

    /// Resolves a shared vertical offset from the configured fonts before shaping rows.
    /// Renderers using body typography need no vertical correction.
    fn resolve_line_number_baseline_offset(
        &self,
        _body_style: &TextStyle,
        _window: &Window,
    ) -> Pixels {
        px(0.)
    }

    /// Shapes one supported, one-based line number, without padding characters.
    fn shape_line_number(
        &self,
        number: usize,
        is_active: bool,
        body_style: &TextStyle,
        window: &Window,
        cx: &App,
    ) -> ShapedLine;
}

impl EditorLineNumberRenderer for () {
    fn measure_line_numbers(
        &self,
        digit_count: usize,
        body_style: &TextStyle,
        window: &Window,
    ) -> (Pixels, Pixels) {
        if digit_count == 0 {
            return (px(0.), LINE_NUMBER_RIGHT_MARGIN);
        }
        let font_size = body_style.font_size.to_pixels(window.rem_size());
        let font_id = window.text_system().resolve_font(&body_style.font());
        // Proportional digits can differ in width; every supported digit must fit.
        let width = "0123456789"
            .chars()
            .map(|digit| window.text_system().layout_width(font_id, font_size, digit))
            .fold(px(0.), Pixels::max)
            * digit_count;
        (width, LINE_NUMBER_RIGHT_MARGIN)
    }

    fn resolve_line_number_baseline_offset(&self, _: &TextStyle, _: &Window) -> Pixels {
        // The default renderer uses the body's own font and size.
        px(0.)
    }

    fn shape_line_number(
        &self,
        number: usize,
        _: bool,
        body_style: &TextStyle,
        window: &Window,
        _: &App,
    ) -> ShapedLine {
        let label: SharedString = number.to_string().into();
        // Right alignment uses the shaped advance, so padding characters would
        // change the label's measured width rather than provide layout spacing.
        let run = TextRun {
            len: label.len(),
            font: body_style.font(),
            color: body_style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window.text_system().shape_line(
            label,
            body_style.font_size.to_pixels(window.rem_size()),
            &[run],
            None,
        )
    }
}

/// State for source-code editing.
///
/// This is the shared editing engine in its code-editor kind. Languages, line
/// numbers, folding, indent guides, diagnostics, decorations, and the LSP
/// providers exist on this kind only, so an ordinary input or textarea never
/// exposes them.
pub type EditorState = InputBaseState<EditorMode>;

impl InputModeKind for EditorMode {
    const MULTI_LINE: bool = true;
    const CODE_EDITOR: bool = true;

    type Extras = super::EditorExtras;

    fn hover_definition_style(
        state: &InputBaseState<Self>,
        _cx: &App,
    ) -> Option<(std::ops::Range<usize>, gpui::HighlightStyle)> {
        state.hover_definition_style()
    }

    fn hover_definition_hitbox(
        state: &InputBaseState<Self>,
        window: &mut Window,
        _cx: &App,
    ) -> Option<gpui::Hitbox> {
        state.hover_definition_hitbox(window)
    }

    fn reset_language_features(state: &mut InputBaseState<Self>) {
        state.extras.lsp.reset();
    }

    fn reset_annotations(state: &mut InputBaseState<Self>) {
        state.extras.hover_popover = None;
        state.reset_signature_help();
        state.extras.snippets.clear();
        state.extras.decorations.clear();
        state.extras.range_decorations.clear();
        state.extras.gutter_decorations.clear();
        state.extras.overview_ruler_decorations.clear();
    }

    fn editing_syntax_context(state: &InputBaseState<Self>, offset: usize) -> super::SyntaxContext {
        state.syntax_context_at(offset)
    }

    fn adjust_annotations(
        state: &mut InputBaseState<Self>,
        range: &std::ops::Range<usize>,
        new_len: usize,
    ) {
        state.extras.decorations.adjust_for_edit(range, new_len);
        state
            .extras
            .range_decorations
            .adjust_for_edit(range, new_len);
        state
            .extras
            .gutter_decorations
            .adjust_for_edit(range, new_len);
        state
            .extras
            .overview_ruler_decorations
            .adjust_for_edit(range, new_len);
        state.extras.lsp.inlay_hints.adjust(range, new_len);
        state.adjust_snippets(&[(range.clone(), new_len)]);
    }

    fn adjust_annotations_batch(
        state: &mut InputBaseState<Self>,
        edits: &[(std::ops::Range<usize>, usize)],
    ) {
        state.extras.decorations.adjust_for_edits(edits);
        state.extras.range_decorations.adjust_for_edits(edits);
        state.extras.gutter_decorations.adjust_for_edits(edits);
        state
            .extras
            .overview_ruler_decorations
            .adjust_for_edits(edits);
        state.extras.lsp.inlay_hints.adjust_batch(edits);
        state.adjust_snippets(edits);
    }

    fn refresh_language_features(
        state: &mut InputBaseState<Self>,
        window: &mut Window,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) {
        let text = state.text().clone();
        state.extras.lsp.update(&text, window, cx);
        state.dismiss_rename(cx);
    }

    fn accept_completion_menu(
        state: &mut InputBaseState<Self>,
        window: &mut Window,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) -> bool {
        state.accept_completion_menu(window, cx)
    }

    fn accept_inline_completion(
        state: &mut InputBaseState<Self>,
        window: &mut Window,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) -> bool {
        state.accept_inline_completion(window, cx)
    }

    fn has_inline_completion(state: &InputBaseState<Self>) -> bool {
        state.has_inline_completion()
    }

    fn on_click(
        state: &mut InputBaseState<Self>,
        event: &gpui::MouseDownEvent,
        offset: usize,
        window: &mut Window,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) -> bool {
        state.handle_click_hover_definition(event, offset, window, cx)
    }

    fn clear_hover_state(
        state: &mut InputBaseState<Self>,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) {
        state.clear_hover_state(cx);
    }

    fn on_text_typed(
        state: &mut InputBaseState<Self>,
        range: &std::ops::Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) {
        state.handle_completion_trigger(range, text, window, cx);
        state.handle_signature_help_trigger(text, window, cx);
    }

    fn clear_inline_completion(
        state: &mut InputBaseState<Self>,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) {
        state.clear_inline_completion(cx);
    }

    fn hide_context_menu(
        state: &mut InputBaseState<Self>,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) {
        state.hide_context_menu(cx);
        // The popover belongs to the text and caret it was asked about, so the
        // edits, caret moves and blur that close the menus close it too.
        state.dismiss_hover_popover(cx);
        // A caret move that leaves the current tab stop ends its snippet.
        state.follow_snippets();
        // Signature help belongs to the call being typed instead: it asks the
        // provider again once the change is done, and closes when the answer
        // is empty or the editor lost focus.
        state.schedule_signature_help_refresh(cx);
        state.dismiss_rename(cx);
    }

    fn is_context_menu_open(state: &InputBaseState<Self>, cx: &App) -> bool {
        state.is_context_menu_open(cx)
    }

    fn handle_context_menu_action(
        state: &mut InputBaseState<Self>,
        action: Box<dyn gpui::Action>,
        window: &mut Window,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) -> bool {
        if state.handle_action_for_context_menu(action.boxed_clone(), window, cx) {
            return true;
        }
        // With no menu to take it, Up/Down and the signature navigation actions
        // switch overloads while the help offers more than one.
        if action.partial_eq(&super::MoveUp) || action.partial_eq(&super::SignatureHelpPrevious) {
            return state.signature_help_previous(cx);
        }
        if action.partial_eq(&super::MoveDown) || action.partial_eq(&super::SignatureHelpNext) {
            return state.signature_help_next(cx);
        }
        // With no menu or overloads to take it, Escape closes signature help,
        // or the message of a refused rename.
        action.partial_eq(&super::Escape)
            && (state.escape_signature_help(cx) || state.escape_rename(cx))
    }

    fn on_hover_definition(
        state: &mut InputBaseState<Self>,
        offset: usize,
        window: &mut Window,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) {
        state.handle_hover_definition(offset, window, cx);
    }

    fn on_mouse_move(
        state: &mut InputBaseState<Self>,
        offset: usize,
        event: &gpui::MouseMoveEvent,
        window: &mut Window,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) {
        state.handle_mouse_move(offset, event, window, cx);
    }

    fn drive_highlighter(
        highlighter: &std::rc::Rc<std::cell::RefCell<Option<Box<dyn super::InputHighlighter>>>>,
        edit: super::InputEdit,
        text: &ropey::Rope,
        folding: bool,
        window: &mut Window,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) {
        let mut highlighter = highlighter.borrow_mut();
        let Some(highlighter) = highlighter.as_mut() else {
            return;
        };
        highlighter.update(Some(edit), text, folding, window, cx);
    }

    fn drive_highlighter_batch(
        highlighter: &std::rc::Rc<std::cell::RefCell<Option<Box<dyn super::InputHighlighter>>>>,
        edits: &[(super::InputEdit, ropey::Rope)],
        folding: bool,
        window: &mut Window,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) {
        let mut highlighter = highlighter.borrow_mut();
        let Some(highlighter) = highlighter.as_mut() else {
            return;
        };
        highlighter.update_batch(edits, folding, window, cx);
    }

    fn register_actions(
        element: Stateful<Div>,
        entity: &Entity<InputBaseState<Self>>,
        window: &mut Window,
    ) -> Stateful<Div> {
        element
            .key_context("Input mode=editor")
            .on_action(window.listener_for(entity, InputBaseState::on_action_toggle_code_actions))
            .on_action(window.listener_for(entity, InputBaseState::on_action_toggle_comments))
            .on_action(window.listener_for(entity, InputBaseState::on_action_show_completions))
            .on_action(window.listener_for(entity, InputBaseState::on_action_show_hover))
            .on_action(window.listener_for(
                entity,
                by_key(InputBaseState::on_action_select_next_occurrence),
            ))
            .on_action(
                window.listener_for(entity, InputBaseState::on_action_select_all_occurrences),
            )
            .on_action(window.listener_for(entity, InputBaseState::on_action_show_signature_help))
            .on_action(window.listener_for(entity, InputBaseState::on_action_signature_help_next))
            .on_action(
                window.listener_for(entity, InputBaseState::on_action_signature_help_previous),
            )
            .on_action(window.listener_for(entity, InputBaseState::on_action_go_to_definition))
            .on_action(window.listener_for(entity, InputBaseState::on_action_move_line_up))
            .on_action(window.listener_for(entity, InputBaseState::on_action_move_line_down))
            .on_action(window.listener_for(entity, InputBaseState::on_action_copy_line_up))
            .on_action(window.listener_for(entity, InputBaseState::on_action_copy_line_down))
            .on_action(window.listener_for(entity, InputBaseState::on_action_delete_line))
            .on_action(window.listener_for(entity, InputBaseState::on_action_rename))
    }
}

impl crate::input::kind::sealed::Sealed for EditorMode {
    fn forget_selected_words(state: &mut InputBaseState<Self>) {
        state.extras.selected_words.clear();
    }

    fn inlay_hints(
        state: &InputBaseState<Self>,
    ) -> (
        &[super::lsp::Inlay],
        Option<std::rc::Rc<dyn super::lsp::InlayHintProvider>>,
    ) {
        let lsp = &state.extras.lsp;
        (&lsp.inlay_hints.inlays, lsp.inlay_color_provider())
    }

    fn sync_inlay_hint_widths(
        state: &mut InputBaseState<Self>,
        window: &mut Window,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) {
        state.sync_inlay_hint_widths(window, cx);
    }

    fn move_to_snippet_stop(
        state: &mut InputBaseState<Self>,
        forward: bool,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) -> bool {
        state.move_to_snippet_stop(forward, cx)
    }

    fn leave_snippets(
        state: &mut InputBaseState<Self>,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) -> bool {
        state.leave_snippets(cx)
    }

    fn is_in_repeated_stop(state: &mut InputBaseState<Self>) -> bool {
        state.is_in_repeated_stop()
    }

    fn repeat_snippet_stop(
        state: &mut InputBaseState<Self>,
        window: &mut Window,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) {
        state.repeat_snippet_stop(window, cx);
    }

    fn sync_document_highlights(
        state: &mut InputBaseState<Self>,
        window: &mut Window,
        cx: &mut gpui::Context<InputBaseState<Self>>,
    ) {
        state.sync_document_highlights(window, cx);
    }

    fn document_highlight_fills(
        state: &InputBaseState<Self>,
        spans: impl FnOnce() -> Vec<std::ops::Range<usize>>,
        window: &Window,
        cx: &App,
    ) -> Vec<(std::ops::Range<usize>, gpui::Hsla)> {
        state.document_highlight_fills(spans, window, cx)
    }
}

impl EditorState {
    /// The LSP providers and their cached results.
    ///
    /// This exists on the editor alone: an ordinary input or textarea has no
    /// language server, and no field to reach one through.
    pub fn lsp(&self) -> &super::Lsp {
        &self.extras.lsp
    }

    /// The LSP providers, mutably. Configure the providers through this.
    pub fn lsp_mut(&mut self) -> &mut super::Lsp {
        &mut self.extras.lsp
    }

    /// Syntax context at `offset`, or `Code` when the language has no provider.
    pub(crate) fn syntax_context_at(&self, offset: usize) -> super::SyntaxContext {
        self.mode.syntax_context_at(&self.text, offset)
    }
}

/// An unstyled source-code editor.
pub struct Editor<R = ()> {
    state: Entity<EditorState>,
    line_number_renderer: R,
}

impl Editor {
    pub fn new(state: &Entity<EditorState>) -> Self {
        Self {
            state: state.clone(),
            line_number_renderer: (),
        }
    }
}

impl<R: EditorLineNumberRenderer> Editor<R> {
    /// Supplies presentation for this element's frame without changing editor state.
    #[doc(hidden)]
    pub fn with_line_number_renderer<T: EditorLineNumberRenderer>(self, renderer: T) -> Editor<T> {
        Editor {
            state: self.state,
            line_number_renderer: renderer,
        }
    }
}

impl<R: EditorLineNumberRenderer> IntoElement for Editor<R> {
    type Element = ViewElement<Self>;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }
}

impl<R: EditorLineNumberRenderer> View for Editor<R> {
    fn entity_id(&self) -> Option<EntityId> {
        Some(self.state.entity_id())
    }

    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Preserve the entity's identity for invalidation and element-state scoping.
        self.state.update(cx, |state, cx| {
            state
                .render_with_line_numbers(self.line_number_renderer, window, cx)
                .into_any_element()
        })
    }
}

/// What a code editor exposes to the renderer. See [`crate::input::InputExtras`].
impl crate::input::InputExtras for super::EditorExtras {
    fn decoration_layers(&self) -> Vec<&[super::TextDecoration]> {
        self.decorations.iter().collect()
    }

    fn decorations_revision(&self) -> u64 {
        self.decorations.revision()
    }

    fn range_decorations(&self, ranges: &[std::ops::Range<usize>]) -> Vec<&super::RangeDecoration> {
        self.range_decorations.intersecting(ranges)
    }

    fn gutter_decorations_width(&self) -> Option<gpui::Pixels> {
        self.gutter_decorations
            .has_collections()
            .then_some(self.gutter_decorations_width)
    }

    fn gutter_decorations(&self, range: std::ops::Range<usize>) -> Vec<&super::GutterDecoration> {
        self.gutter_decorations.intersecting(&[range])
    }

    fn overview_ruler_decorations(&self) -> Vec<&super::OverviewRulerDecoration> {
        self.overview_ruler_decorations.iter().flatten().collect()
    }

    fn overview_ruler_revision(&self) -> u64 {
        self.overview_ruler_decorations.revision()
    }

    fn line_decorations(
        &self,
        rows: std::ops::Range<usize>,
        cx: &App,
    ) -> Vec<super::LineDecoration> {
        self.line_decorations.query(rows, cx)
    }

    fn has_line_decorations(&self) -> bool {
        self.line_decorations.has_any_provider()
    }

    fn has_gutter_icons(&self) -> bool {
        self.line_decorations.has_gutter_icons()
    }

    fn spacer_provider(&self) -> Option<std::rc::Rc<dyn super::SpacerProvider>> {
        self.spacer_provider.clone()
    }

    fn semantic_token_styles(
        &self,
        text: &ropey::Rope,
        range: &std::ops::Range<usize>,
        resolver: &dyn crate::input::HighlightStyleResolver,
    ) -> Vec<(std::ops::Range<usize>, gpui::HighlightStyle)> {
        self.lsp.semantic_tokens_for_range(text, range, resolver)
    }

    fn document_color_swatches(
        &self,
        text: &ropey::Rope,
        range: &std::ops::Range<usize>,
    ) -> Vec<(std::ops::Range<usize>, gpui::Hsla)> {
        self.lsp.document_colors_for_range(text, range)
    }

    fn hover_symbol_range(&self) -> Option<std::ops::Range<usize>> {
        self.hover_popover
            .as_ref()
            .map(|session| session.symbol_range.clone())
    }

    fn inline_completion_item(&self) -> Option<&lsp_types::InlineCompletionItem> {
        self.inline_completion.item.as_ref()
    }

    fn context_menu_capabilities(&self) -> (bool, bool) {
        (
            self.lsp.definition_provider.is_some(),
            !self.lsp.code_action_providers.is_empty(),
        )
    }
}
