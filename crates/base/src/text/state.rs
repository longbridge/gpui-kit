use futures::Stream as _;
#[cfg(not(target_family = "wasm"))]
use std::time::Instant;
use std::{
    cell::Cell,
    collections::HashMap,
    ops::{Range, RangeInclusive},
    pin::Pin,
    rc::Rc,
    sync::{Arc, Mutex, OnceLock},
    task::Poll,
    time::Duration,
};
#[cfg(target_family = "wasm")]
use web_time::Instant;

use gpui::{
    App, AppContext as _, Bounds, Context, CursorStyle, EntityId, FocusHandle, IntoElement,
    KeyBinding, ListState, ParentElement as _, Pixels, Point, Render, SharedString, Styled as _,
    Task, Window, prelude::FluentBuilder as _, px,
};

use crate::{
    AutoScroll, ElementExt, TextSelection,
    async_util::{Receiver, Sender, unbounded},
    input::{self, SelectAll, a11y_text::A11yTextRuns},
    text::{
        CodeBlockActionsFn, CodeBlockHighlighterFn, LinkClickHandlerFn, LinkFn, MarkdownExtensions,
        RangeHighlight, RangeHighlightError, RenderedText, SourceHit, TableActionsFn,
        TaskToggleHandlerFn, TextViewStyle,
        document::{ParsedDocument, document_column},
        editor_host::CaretAffinity,
        format, hit_test,
        inline::InlineState,
        node::{DocumentRenderConfig, LinkMark, NodeContext},
        range_highlight::{
            LeafRemap, PendingReveal, RangeHighlightFrame, RenderedIndex, RevealRequest,
        },
        selection_adapter::{CopyProjection, OffscreenLayout, TextViewSelectionAdapter},
        stream_fade::{StreamFadeTracker, TextViewMotion},
        text_view::ImageSourceFn,
    },
    touch_selection::caret_line_box,
    v_flex,
};

const CONTEXT: &'static str = "TextView";
// Keep coalescing bounded so sustained streams still render intermediate updates.
const MAX_COALESCED_UPDATES_PER_PARSE: usize = 64;
// Preserve exact first-layout height for small documents while bounding the
// amount of source parsed synchronously on the UI thread.
const MAX_SYNC_FULL_REPLACE_BYTES: usize = 4 * 1024;
// Repaint a streamed fade at about 30 fps, not at the display refresh rate.
const STREAM_FADE_TICK: Duration = Duration::from_millis(33);

pub(crate) fn init(cx: &mut App) {
    // The system the app runs on, not the one it was built for: a WebAssembly
    // build is never macOS, but its visitor may be on one.
    let mac = cx.platform_info().is_mac();
    cx.bind_keys(
        [
            mac.then(|| KeyBinding::new("cmd-c", input::Copy, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-c", input::Copy, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-a", input::SelectAll, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-a", input::SelectAll, Some(CONTEXT))),
        ]
        .into_iter()
        .flatten(),
    );
}

/// The content format of the text view.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TextViewFormat {
    /// Markdown view
    Markdown,
    /// HTML view
    Html,
}

/// The format of the text returned by
/// [`TextViewState::selected_text`], which is also what copy writes to the
/// clipboard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SelectionFormat {
    /// The rendered text, without any markup.
    #[default]
    Plain,
    /// The source of the selection.
    ///
    /// Select-all returns the original source verbatim, a partial selection is
    /// reconstructed as Markdown from the parsed nodes (e.g. selecting inside
    /// a `**bold**` run yields `**bold**`).
    Source,
    /// The rendered text while the selection stays within one style, the
    /// source as soon as it takes in several.
    ///
    /// A style is everything the source would spell out around the selected
    /// text: the marks of an inline run (emphasis, code, a link's URL) and the
    /// block it sits in (a heading's `#`, a list marker, a code fence). So
    /// selecting inside a `**bold**` run, a link or a code block yields the
    /// text alone, also when the selection reaches exactly up to the run's
    /// boundaries, while a selection across that boundary, into a second
    /// block, or over an inline object copies like [`Self::Source`]. Two blocks
    /// count as two styles even when their marks match, since the source of
    /// either spells out where one ends. Select-all copies the source verbatim.
    SourceAcrossStyles,
}

/// One text element's laid-out vertical extent, reported by `Inline` during
/// prepaint so `TextView` can snap its `max_lines` clip to a whole-line
/// boundary.
#[derive(Clone, Copy)]
pub(super) struct LineSpan {
    pub(super) top: Pixels,
    pub(super) bottom: Pixels,
    pub(super) line_height: Pixels,
}

/// The state of a TextView.
pub struct TextViewState {
    entity_id: EntityId,
    pub(super) focus_handle: FocusHandle,
    pub(super) list_state: ListState,

    /// The bounds of the text view
    bounds: Bounds<Pixels>,

    pub(super) selectable: bool,
    /// Whether each paint records what hit testing reads.
    pub(super) hit_testable: bool,
    /// The cursor set on the [`super::TextView`] itself; when set, it replaces
    /// the I-beam over selectable text except mid-drag.
    pub(super) hover_cursor: Option<CursorStyle>,
    pub(super) selection_format: SelectionFormat,
    pub(super) scrollable: bool,
    pub(super) max_lines: Option<usize>,
    /// Line spans reported by `Inline` during prepaint (collected only while
    /// [`Self::max_lines`] is set); cleared by `TextView` at each frame start.
    pub(super) line_spans: Arc<Mutex<Vec<LineSpan>>>,
    /// The part of the window this view shows in, as of its last prepaint.
    pub(super) clip: Cell<Bounds<Pixels>>,
    /// Whether the document has the rows it takes to skip offscreen text,
    /// once a text of this prepaint asked.
    pub(super) has_skippable_rows: Cell<Option<bool>>,
    /// Whether the last painted frame clipped content due to `max_lines`.
    pub(super) clamped: bool,
    pub(super) text_view_style: Arc<TextViewStyle>,
    pub(super) code_block_actions: Option<std::sync::Arc<CodeBlockActionsFn>>,
    pub(super) code_block_highlighter: Option<std::sync::Arc<CodeBlockHighlighterFn>>,
    pub(super) table_actions: Option<std::sync::Arc<TableActionsFn>>,
    pub(super) image_source: Option<std::sync::Arc<ImageSourceFn>>,
    pub(super) link_click_handler: Option<std::sync::Arc<LinkClickHandlerFn>>,
    // Only views with a selection handler build reports.
    reports_selection: bool,
    /// A selection settled or was cleared since the last paint.
    pub(super) selection_report_pending: bool,
    /// Whether the last report was a selection, so clearing it is reported.
    reported_selection: bool,
    pub(super) link_hook: Option<std::sync::Arc<LinkFn>>,
    pub(super) link_tooltip: Option<std::sync::Arc<super::text_view::LinkTooltipFn>>,
    pub(super) hovered_link_tooltip: Option<(SharedString, gpui::AnyView)>,
    pub(super) link_hover: Option<std::sync::Arc<super::text_view::LinkHoverFn>>,
    /// The link under the pointer and the rendering it is in. Two renderings
    /// of one document share a paragraph's state, so its key alone does not
    /// tell them apart; their bounds do.
    pub(super) link_tooltip_target: Option<((usize, Bounds<gpui::Pixels>), SharedString)>,
    /// Whether the link under the pointer was painted under it this frame:
    /// a painted view that leaves it unset has lost the link, as when it
    /// scrolled out, and reports `None` to `link_hover`.
    pub(super) link_hover_painted: bool,
    /// Marks this frame's painting of the view, released in the first frame
    /// that does not paint it, as when it is removed or scrolled out.
    pub(super) link_hover_marker: Option<gpui::WeakEntity<super::text_view::LinkHoverMarker>>,
    /// Reports `None` to `link_hover` when the marker of the view the
    /// hovered link is in is released.
    pub(super) link_hover_watch: Option<gpui::Subscription>,
    pub(super) task_toggle_handler: Option<std::sync::Arc<TaskToggleHandlerFn>>,
    pub(super) markdown_extensions: Arc<MarkdownExtensions>,

    pub(super) is_selecting: bool,
    /// Logical ranges retained across compatible resource or presentation reflow.
    pub(super) preserve_inline_selection: bool,
    multi_click_selection: Option<TextViewMultiClickSelection>,
    selected_text_override: Option<String>,
    select_all: bool,
    /// The last text runs built for the accessibility tree, with the
    /// (revision, select-all, scale) they were built for.
    a11y_text_runs: Option<((usize, bool, f32), Rc<A11yTextRuns>)>,
    pub(super) auto_scroll: AutoScroll,
    pub(super) selection_adapter: TextViewSelectionAdapter,

    pub(super) parsed_content: ParsedContent,
    pub(super) stream_fade: StreamFadeTracker,
    fade_tick: Option<Task<()>>,
    /// Content format (markdown / html), used for bounded synchronous parsing
    /// of small full-replace updates.
    format: TextViewFormat,
    text: String,
    /// The text a `TextView` element last handed over, to recognize the same
    /// string next frame without comparing its bytes.
    element_text: Option<SharedString>,
    revision: usize,
    /// The revision of the update `parsed_content` was committed from.
    committed_revision: usize,
    /// The revision of the last update that replaced the text rather than
    /// appending to it.
    full_update_revision: usize,
    /// The rendered text of `parsed_content`, built when first read.
    rendered_index: Arc<OnceLock<RenderedIndex>>,
    range_highlights: Option<Arc<RangeHighlightFrame>>,
    pub(super) pending_reveal: Option<PendingReveal>,
    pub(super) selection_revision: usize,
    compatible_layout_update: bool,
    layout_text_style: Option<(gpui::TextStyle, Pixels)>,
    parsed_error: Option<SharedString>,
    tx: Sender<UpdateOptions>,
    _parse_task: Task<()>,
    _receive_task: Task<()>,
}

impl TextViewState {
    /// Create a Markdown TextViewState.
    pub fn markdown(text: &str, cx: &mut Context<Self>) -> Self {
        Self::new(TextViewFormat::Markdown, text, cx)
    }

    /// Create a HTML TextViewState.
    pub fn html(text: &str, cx: &mut Context<Self>) -> Self {
        Self::new(TextViewFormat::Html, text, cx)
    }

    /// Create a new TextViewState.
    fn new(format: TextViewFormat, text: &str, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let selection_adapter = TextViewSelectionAdapter::new(cx.entity().downgrade(), cx);
        let (tx, _parse_task, _receive_task) = Self::spawn_parser(format, cx);

        let mut this = Self {
            entity_id: cx.entity_id(),
            focus_handle,
            bounds: Bounds::default(),
            multi_click_selection: None,
            selected_text_override: None,
            select_all: false,
            a11y_text_runs: None,
            selectable: false,
            hit_testable: false,
            hover_cursor: None,
            selection_format: SelectionFormat::default(),
            scrollable: false,
            max_lines: None,
            line_spans: Arc::default(),
            clip: Cell::default(),
            has_skippable_rows: Cell::default(),
            clamped: false,
            // Measure all blocks (not just visible ones) so the scrollbar
            // thumb size stays stable. Without this, off-screen blocks count
            // as zero height until scrolled into view, which makes the
            // scrollbar jitter as more blocks get measured during scrolling.
            list_state: ListState::new(0, gpui::ListAlignment::Top, px(1000.)).measure_all(),
            text_view_style: Arc::default(),
            code_block_actions: None,
            code_block_highlighter: None,
            table_actions: None,
            link_click_handler: None,
            reports_selection: false,
            selection_report_pending: false,
            reported_selection: false,
            link_hook: None,
            link_tooltip: None,
            hovered_link_tooltip: None,
            link_hover: None,
            link_tooltip_target: None,
            link_hover_painted: false,
            link_hover_marker: None,
            link_hover_watch: None,
            task_toggle_handler: None,
            image_source: None,
            markdown_extensions: Arc::default(),
            is_selecting: false,
            preserve_inline_selection: false,
            auto_scroll: AutoScroll::default(),
            selection_adapter,
            parsed_content: ParsedContent::default(),
            stream_fade: StreamFadeTracker::default(),
            fade_tick: None,
            format,
            parsed_error: None,
            text: text.to_string(),
            element_text: None,
            revision: 0,
            committed_revision: 0,
            full_update_revision: 0,
            rendered_index: Arc::default(),
            range_highlights: None,
            pending_reveal: None,
            selection_revision: 0,
            compatible_layout_update: false,
            layout_text_style: None,
            tx,
            _parse_task,
            _receive_task,
        };
        this.increment_update(text, false, cx);
        this
    }

    /// Spawns the background parser and the task that commits its results.
    fn spawn_parser(
        format: TextViewFormat,
        cx: &mut Context<Self>,
    ) -> (Sender<UpdateOptions>, Task<()>, Task<()>) {
        let (tx, rx) = unbounded::<UpdateOptions>();
        let (tx_result, rx_result) = unbounded::<ParsedUpdate>();
        let receive_task = cx.spawn({
            async move |weak_self, cx| {
                while let Ok(parsed_update) = rx_result.recv().await {
                    // A result that commits nothing — the background parser
                    // acknowledging a synchronous parse — leaves the state
                    // alone: updating it would tell GPUI Fast's retained
                    // views that read it that it changed.
                    let Ok(commits) =
                        weak_self.read_with(cx, |state, _| state.commits(&parsed_update))
                    else {
                        break;
                    };
                    if !commits {
                        continue;
                    }
                    _ = weak_self.update(cx, |state, cx| {
                        state.commit_parsed_update(parsed_update, cx);
                    });
                }
            }
        });
        let parse_task = cx.background_spawn(UpdateFuture::new(format, rx, tx_result));
        (tx, parse_task, receive_task)
    }

    /// The current format and source, for synchronous measurement.
    pub(super) fn measurement_source(&self) -> (TextViewFormat, SharedString) {
        (self.format, SharedString::from(self.text.as_str()))
    }

    /// Installs `content` for a full replacement of the document.
    fn install_replaced_document(&mut self, content: ParsedContent, cx: &mut Context<Self>) {
        // Old blocks may still be shared with retained text or parser state.
        self.parsed_content.document.clear_selection();
        self.reconcile_range_highlights(&content.document, self.revision, false);
        self.stream_fade.record(
            &self.parsed_content.document,
            &content.document,
            Instant::now(),
        );
        self.parsed_content = content;
        self.parsed_error = None;
        self.invalidate_measured_heights();
        if !self.is_selecting {
            self.reset_selection_and_adapter(cx);
        }
    }

    /// Get the text content.
    pub(crate) fn source(&self) -> SharedString {
        self.parsed_content.document.source.clone()
    }

    /// Set whether the text is selectable, default false.
    pub fn selectable(mut self, selectable: bool) -> Self {
        self.selectable = selectable;
        self
    }

    /// Set whether the text is selectable, default false.
    pub fn set_selectable(&mut self, selectable: bool, cx: &mut Context<Self>) {
        self.selectable = selectable;
        cx.notify();
    }

    /// Set whether the view keeps where it painted its text, which
    /// [`Self::source_offset_for_point`] and [`Self::bounds_for_source_offset`]
    /// read, default false.
    ///
    /// It keeps the text a selection is drawn over, so it is kept even when
    /// the view is not [selectable](super::TextView::selectable), for an
    /// application that draws a selection of its own. A view that is not
    /// hit-testable keeps nothing for it.
    pub fn hit_testable(mut self, hit_testable: bool) -> Self {
        self.hit_testable = hit_testable;
        self
    }

    /// Set whether the view keeps where it painted its text; see
    /// [`Self::hit_testable`]. Takes effect from the next paint.
    pub fn set_hit_testable(&mut self, hit_testable: bool, cx: &mut Context<Self>) {
        if self.hit_testable != hit_testable {
            self.hit_testable = hit_testable;
            cx.notify();
        }
    }

    /// Set the [`SelectionFormat`], default is [`SelectionFormat::Plain`].
    pub fn selection_format(mut self, selection_format: SelectionFormat) -> Self {
        self.selection_format = selection_format;
        self
    }

    /// Set the [`SelectionFormat`], default is [`SelectionFormat::Plain`].
    pub fn set_selection_format(
        &mut self,
        selection_format: SelectionFormat,
        cx: &mut Context<Self>,
    ) {
        self.selection_format = selection_format;
        cx.notify();
    }

    /// Set whether the text view scrolls internally, default false.
    pub fn scrollable(mut self, scrollable: bool) -> Self {
        self.scrollable = scrollable;
        self
    }

    /// Set whether the text view scrolls internally, default false.
    pub fn set_scrollable(&mut self, scrollable: bool, cx: &mut Context<Self>) {
        if !scrollable {
            self.reset_selection_and_adapter(cx);
        }
        self.scrollable = scrollable;
        cx.notify();
    }

    /// Whether the last painted frame clipped content because of
    /// [`TextView::max_lines`](crate::text::TextView::max_lines).
    pub fn is_clamped(&self) -> bool {
        self.clamped
    }

    /// Set the text content.
    ///
    /// Markdown that extends the current non-empty text is appended like
    /// [`Self::push_str`], keeping the selection; any other text replaces it.
    /// With a streamed fade-in enabled, extended text fades in; a replacement
    /// shows at once.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.text.as_str() == text {
            return;
        }
        // HTML blocks carry no spans, so an append would parse the delta as a
        // standalone document. After a failed parse the background parser's
        // document lacks that text, so only a full parse resynchronizes it.
        if self.format == TextViewFormat::Markdown
            && self.parsed_error.is_none()
            && !self.text.is_empty()
            && let Some(delta) = text.strip_prefix(self.text.as_str())
        {
            self.push_str(delta, cx);
            return;
        }
        self.stream_fade.note_replace();

        self.text.clear();
        self.text.push_str(text);
        self.parsed_error = None;
        self.increment_update(text, false, cx);
    }

    /// [`Self::set_text`] for the text a `TextView` element hands over every
    /// frame: the string it handed over last time (the same allocation, not
    /// merely equal bytes) is recognized without a comparison, as long as the
    /// state still holds a text of its length.
    pub(super) fn set_element_text(&mut self, text: &SharedString, cx: &mut Context<Self>) {
        let same_string = self.element_text.as_ref().is_some_and(|current| {
            current.as_ptr() == text.as_ptr() && current.len() == text.len()
        });
        if same_string && self.text.len() == text.len() {
            return;
        }
        self.element_text = Some(text.clone());
        self.set_text(text, cx);
    }

    /// Append partial text content to the existing text.
    pub fn push_str(&mut self, new_text: &str, cx: &mut Context<Self>) {
        if new_text.is_empty() {
            return;
        }
        self.stream_fade.note_extend(self.text.len());
        self.text.push_str(new_text);
        self.increment_update(new_text, true, cx);
    }

    /// Set the motion policy; see [`TextViewMotion`].
    pub fn motion(mut self, motion: TextViewMotion) -> Self {
        self.set_motion(motion);
        self
    }

    /// Set the motion policy; see [`TextViewMotion`].
    pub fn set_motion(&mut self, motion: TextViewMotion) {
        self.stream_fade.set_motion(motion);
    }

    pub(crate) fn set_markdown_extensions(
        &mut self,
        markdown_extensions: Arc<MarkdownExtensions>,
        cx: &mut Context<Self>,
    ) {
        if self.markdown_extensions.revision() == markdown_extensions.revision() {
            return;
        }

        let parser_configuration_changed = !self
            .markdown_extensions
            .has_same_parser_configuration(&markdown_extensions);
        self.markdown_extensions = markdown_extensions;
        if parser_configuration_changed && self.format == TextViewFormat::Markdown {
            let text = self.text.clone();
            self.increment_update(&text, false, cx);
        }
    }

    /// Return the selected text, in the view's [`SelectionFormat`].
    pub fn selected_text(&self) -> String {
        self.selected_text_in(None)
    }

    /// Return the original Markdown source byte range corresponding to the
    /// rendered selection.
    ///
    /// The range addresses the source passed to this Markdown TextView. It is
    /// derived from parser positions retained by the rendered inline nodes, so
    /// identical rendered text maps to the occurrence that was actually
    /// selected. The result is one contiguous source range, so it includes any
    /// Markdown delimiters between the selected rendered endpoints. HTML views
    /// and selections without an exact source mapping return `None`. Select-all
    /// in a Markdown view returns the full source range.
    pub fn selected_source_range(&self) -> Option<Range<usize>> {
        if self.format != TextViewFormat::Markdown {
            return None;
        }
        if self.select_all {
            return Some(0..self.source().len());
        }
        self.parsed_content.document.selected_source_range()
    }

    /// The format to copy in, which is [`SelectionFormat::Plain`] whenever the
    /// requested one cannot be produced.
    ///
    /// Only a Markdown view can return source. Reconstructing HTML would mean
    /// spelling every attribute back out — a mark's color, an image's
    /// dimensions, a cell's alignment — with a new way to lose one at each
    /// step, and html5ever records no source offsets to fall back on (it
    /// reports only line numbers), so there is no original text to copy from
    /// either.
    fn effective_format(&self) -> SelectionFormat {
        match self.format {
            TextViewFormat::Markdown => self.selection_format,
            TextViewFormat::Html => SelectionFormat::Plain,
        }
    }

    /// A pending full replacement leaves the previous document on screen, but
    /// that document must no longer supply clipboard content.
    pub(super) fn has_current_copy_document(&self) -> bool {
        self.committed_revision >= self.full_update_revision
    }

    /// Return the selected text, with `blocks` bounding which top-level blocks
    /// the selection covers.
    ///
    /// The range comes from the selection endpoints, which know their block
    /// even after it scrolls out of view; see
    /// [`ParsedDocument::selected_text`](crate::text::document::ParsedDocument).
    pub(super) fn selected_text_in(&self, blocks: Option<RangeInclusive<usize>>) -> String {
        let format = self.effective_format();

        if self.select_all {
            if format != SelectionFormat::Plain {
                return self.source().to_string();
            }

            return self.parsed_content.document.text();
        }

        // A multi-click stores the plain text it selected, which is a shortcut
        // past the block walk. Source mode cannot take it: the word it stored
        // has lost its markup. The click also set the inline selection it came
        // from, so the walk reconstructs the same range with the markup intact.
        if format == SelectionFormat::Plain
            && let Some(text) = &self.selected_text_override
        {
            return text.clone();
        }

        self.parsed_content.document.selected_text(format, blocks)
    }

    /// Force a full re-measure of the block list after the document has been
    /// replaced.
    ///
    /// `Document::render_root` only calls `ListState::reset` when the block
    /// *count* changes, and the full-measure pass enabled by `measure_all` is
    /// a one-shot latch that only `reset`, `remeasure_items`, or a width
    /// change re-arms. Replacing a document with one that happens to have the
    /// same number of blocks therefore leaves every cached height belonging to
    /// the *previous* document. The list summary height stays wrong, and since
    /// the wheel clamps against that summary, the blocks past the false bottom
    /// can never scroll into view to be re-measured -- the clamp seals itself.
    ///
    /// `remeasure_items` re-arms the latch and marks the items unmeasured
    /// while keeping their old sizes as hints, so the scrollbar does not
    /// collapse in the frame before the next layout measures the real heights.
    fn invalidate_measured_heights(&self) {
        let count = self.list_state.item_count();
        if count > 0 {
            self.list_state.remeasure_items(0..count);
        }
    }

    /// Remeasure inline resources after their prepared content or metrics change.
    ///
    /// Call from the resource owner's completion handler, through a weak entity
    /// when the task can outlive this view. This does not reparse the document.
    /// Existing logical selection is retained until the next selection gesture.
    pub fn invalidate_inline_layout(&mut self, cx: &mut Context<Self>) {
        self.preserve_selection_for_reflow();
        cx.notify();
    }

    pub(super) fn preserve_selection_for_reflow(&mut self) {
        self.preserve_inline_selection = true;
        self.compatible_layout_update = true;
        self.invalidate_measured_heights();
    }

    fn increment_update(&mut self, text: &str, append: bool, cx: &mut Context<Self>) {
        self.revision += 1;
        if !append {
            self.full_update_revision = self.revision;
            self.selection_revision = self.selection_revision.wrapping_add(1);
            // Old native layouts must not project a still-active gesture back
            // into replaced content, including while a large parse is pending.
            self.selection_adapter.clear_copy_projections(cx);
            self.parsed_content.document.clear_selection();
        }
        let parse_synchronously = !append && text.len() <= MAX_SYNC_FULL_REPLACE_BYTES;
        let update_options = UpdateOptions {
            revision: self.revision,
            append,
            mode: if append {
                ParseMode::Compatible
            } else if parse_synchronously {
                ParseMode::BaselineAck
            } else {
                ParseMode::Replace
            },
            pending_text: text.to_string(),
            markdown_extensions: self.markdown_extensions.clone(),
        };

        // Keep small full replacements synchronous so their first layout has
        // the exact content height. Larger replacements use the existing
        // background parser, bounding synchronous parser input on the UI thread.
        if parse_synchronously {
            match parse_content(self.format, ParsedContent::default(), &update_options) {
                Ok(content) => self.install_replaced_document(content, cx),
                Err(err) => {
                    self.stream_fade.discard_pending();
                    self.parsed_error = Some(err);
                }
            }
            // Keep the background parser's accumulated document in sync so a
            // later append extends this baseline instead of parsing the delta
            // as a standalone document.
            _ = self.tx.try_send(update_options);
            cx.notify();
            return;
        }

        _ = self.tx.try_send(update_options);
    }

    /// Whether [`Self::commit_parsed_update`] commits `parsed_update`: it is
    /// not older than what is committed or than the last replacement, nor
    /// the background parser acknowledging a synchronous parse.
    fn commits(&self, parsed_update: &ParsedUpdate) -> bool {
        if parsed_update.revision < self.full_update_revision
            || parsed_update.revision <= self.committed_revision
        {
            return false;
        }
        debug_assert!(!parsed_update.baseline_ack || parsed_update.full_parse);
        !parsed_update.baseline_ack
    }

    /// Commit a result of the background parser.
    ///
    /// A stream that appends faster than a parse completes has always moved
    /// past the revision the result was parsed from, so only discarding
    /// results of an older revision would show nothing until the stream
    /// stops. A result parsed since the text was last replaced is a prefix of
    /// the current text and is committed; one from before that replacement,
    /// or older than what is already committed, is discarded.
    fn commit_parsed_update(&mut self, parsed_update: ParsedUpdate, cx: &mut Context<Self>) {
        if !self.commits(&parsed_update) {
            return;
        }

        match parsed_update.result {
            Ok(content) => {
                let append = parsed_update.selection_compatible && !parsed_update.full_parse;
                if (append || parsed_update.whole_append)
                    && self.full_update_revision <= self.committed_revision
                {
                    self.splice_appended_blocks(&content.document);
                }
                self.reconcile_range_highlights(&content.document, parsed_update.revision, append);
                self.stream_fade.record(
                    &self.parsed_content.document,
                    &content.document,
                    Instant::now(),
                );
                // This result may cover only part of the queued appends.
                // Keep the uncommitted tail pending from this document's end,
                // rather than consuming its fade with the earlier chunk.
                if parsed_update.revision < self.revision {
                    self.stream_fade.note_extend(content.document.source.len());
                }
                self.parsed_content = content;
                self.parsed_error = None;
                self.compatible_layout_update = parsed_update.selection_compatible;
                if parsed_update.full_parse {
                    self.invalidate_measured_heights();
                }
            }
            Err(err) => {
                self.stream_fade.discard_pending();
                self.parsed_error = Some(err);
            }
        }
        // Don't interrupt an active drag-selection; the stored
        // positions remain valid for append-only updates and will
        // self-correct on the next mouse-move event.
        if !parsed_update.selection_compatible && !self.is_selecting {
            self.reset_selection_and_adapter(cx);
        }
        cx.notify();
    }

    /// The text this view renders, which [`RangeHighlight`] ranges index.
    ///
    /// This is the string plain copy produces, as of the last parse that
    /// landed; text set since then is not in it until its parse lands.
    pub fn rendered_text(&self) -> RenderedText {
        RenderedText::new(
            self.entity_id,
            self.committed_revision,
            self.parsed_content.document.clone(),
            self.rendered_index.clone(),
        )
    }

    /// The rendered text as AccessKit text runs, so a screen reader can read the body.
    ///
    /// The runs follow [`Self::rendered_text`], which tracks the document as its parses land,
    /// so text set or streamed in reaches the tree with the frame that shows it. A select-all
    /// is reported as the selection; any other selection is not mapped yet, so the view
    /// reports none rather than a wrong one.
    ///
    /// The runs are kept until the text, the select-all or the scale changes, so a long
    /// document is not split into characters again on every frame.
    pub(super) fn accessibility_text_runs(&mut self, scale: f32) -> Option<Rc<A11yTextRuns>> {
        let key = (self.committed_revision, self.select_all, scale);
        if let Some((cached, runs)) = &self.a11y_text_runs
            && *cached == key
        {
            return Some(runs.clone());
        }
        let text = self.rendered_text();
        let text = text.as_str();
        let selection = self.select_all.then_some((0, text.len()));
        let runs = Rc::new(A11yTextRuns::capture(text, selection, scale, |_| None)?);
        self.a11y_text_runs = Some((key, runs.clone()));
        Some(runs)
    }

    /// Replace the range highlights, whose ranges index the current rendered text.
    ///
    /// Compute ranges from the current [`Self::rendered_text`] and set them in
    /// the same update. Search the new text again after its content changes.
    /// Ranges of the Markdown source, such as [`Self::selected_source_range`]
    /// returns, convert with [`RenderedText::range_for_source`].
    /// A range crossing blocks paints in both, skipping their separator.
    /// Text outside every block (separators, custom blocks, HTML blocks, and
    /// inline objects) is left unpainted. Any invalid range rejects the set.
    ///
    /// Highlights follow unchanged text through updates. Text appended while
    /// streaming keeps earlier highlights; after a table edit, cells in and
    /// after the edited row lose theirs because cells are known by position.
    /// Text backgrounds such as `<mark>` paint over a highlight; inline code
    /// backgrounds paint under it.
    pub fn set_range_highlights(
        &mut self,
        highlights: impl IntoIterator<Item = RangeHighlight>,
        cx: &mut Context<Self>,
    ) -> Result<(), RangeHighlightError> {
        if self.format != TextViewFormat::Markdown {
            return Err(RangeHighlightError::Unsupported);
        }
        let text = self.rendered_text();
        self.range_highlights = RangeHighlightFrame::new(&text, highlights)?.map(Arc::new);
        cx.notify();
        Ok(())
    }

    /// Scroll the line `range` starts on into view, `range` indexing the
    /// current rendered text, as with [`Self::set_range_highlights`].
    ///
    /// A [`Self::scrollable`] view scrolls itself. Otherwise the nearest
    /// enclosing `gpui::list` scrolls, as long as the row holding the view is
    /// laid out, so scroll to that row first when it may be off screen. Any
    /// other scroll container scrolls through
    /// [`TextView::on_reveal`](crate::text::TextView::on_reveal). An empty
    /// range reveals the line of its position; a range in text that belongs
    /// to no block's text, such as a custom block's, scrolls its whole block
    /// into a scrollable view.
    ///
    /// Only the latest reveal is carried out. It follows the content as
    /// [range highlights](Self::set_range_highlights) do, and it is dropped
    /// when its text changes, when the view clamps its lines, or when it
    /// cannot be shown within a second, so it never scrolls long after it
    /// was asked for. A whole block taller than the view, scrolled to from
    /// below, shows its end.
    ///
    /// Revealing is best effort: `Ok(())` means the range is valid for the
    /// current text and the request was taken, not that the view has
    /// scrolled. A dropped request is not reported.
    pub fn reveal_range(
        &mut self,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Result<(), RangeHighlightError> {
        if self.format != TextViewFormat::Markdown {
            return Err(RangeHighlightError::Unsupported);
        }
        let text = self.rendered_text();
        if text.is_empty() && range == (0..0) {
            // Nothing to reveal in an empty view.
            self.pending_reveal = None;
            return Ok(());
        }
        let now = cx.background_executor().now();
        self.pending_reveal = Some(
            PendingReveal::new(&text, &range, now).ok_or(RangeHighlightError::InvalidRange(0))?,
        );
        cx.notify();
        Ok(())
    }

    /// Scrolls to the target of a footnote link of this view, as a browser
    /// follows a link to a fragment of its page: the footnote a reference
    /// links to, or the reference a `↩` links back to. Returns whether `url`
    /// is such a link, which then opens nothing else.
    pub(crate) fn reveal_link_target(&mut self, url: &str, cx: &mut Context<Self>) -> bool {
        let Some(source) = self.parsed_content.document.footnote_target(url) else {
            return false;
        };
        let Some(range) = self.rendered_text().range_for_source(source) else {
            return false;
        };
        self.reveal_range(range.start..range.start, cx).is_ok()
    }

    /// The position in the Markdown source under `point`, a point in window
    /// coordinates, as the view last painted.
    ///
    /// The hit is the caret position nearest the point, with the side of it
    /// the point is on: past the end of a line it is the end of that line,
    /// and between blocks it is in the nearest one. Over an object drawn
    /// whole (an image, a custom inline node such as math, or a custom block
    /// such as a diagram), it also gives the object's source, which a
    /// selection takes as one unit. The offset indexes the source of
    /// [`Self::rendered_text`].
    ///
    /// It reads where the last paint put the text and lays out nothing, so it
    /// is `None` until the view has painted as [`Self::hit_testable`], after
    /// the view leaves the window or was not painted, as a row of a
    /// virtualized list that scrolled away, and until new content is painted.
    /// It is also `None` for a point outside the part of the view that
    /// showed, and for an HTML view, which records no source positions.
    pub fn source_offset_for_point(&self, point: Point<Pixels>) -> Option<SourceHit> {
        if !self.hit_testable || self.format != TextViewFormat::Markdown {
            return None;
        }
        let text = self.rendered_text();
        self.selection_adapter
            .with_hit_test_frame(self.committed_revision, |frame, hit_test| {
                hit_test::source_hit(frame, hit_test, text.index(), point)
            })
    }

    /// Where a caret at `offset` of the Markdown source showed in the last
    /// paint, in window coordinates: a zero-width box as tall as its row, or
    /// as the object it is at the edge of.
    ///
    /// `affinity` chooses between the two places one offset can name: at a
    /// soft wrap, the end of the upper row ([`CaretAffinity::Upstream`]) or
    /// the start of the lower one ([`CaretAffinity::Downstream`]); in source
    /// that renders nothing, such as emphasis delimiters, a link destination
    /// or the blank line between blocks, after the text rendered before it
    /// or before the text rendered after it. A [`SourceHit`]'s offset and
    /// affinity place the caret where it was hit.
    ///
    /// `None` when `offset` is past the end of the source of
    /// [`Self::rendered_text`] or not on a character boundary, when the text
    /// at it was not painted, and in the cases
    /// [`Self::source_offset_for_point`] lists.
    pub fn bounds_for_source_offset(
        &self,
        offset: usize,
        affinity: CaretAffinity,
    ) -> Option<Bounds<Pixels>> {
        if !self.hit_testable || self.format != TextViewFormat::Markdown {
            return None;
        }
        let text = self.rendered_text();
        self.selection_adapter
            .with_hit_test_frame(self.committed_revision, |frame, hit_test| {
                hit_test::caret_bounds(frame, hit_test, &text, offset, affinity)
            })
    }

    /// The revision of the document the view shows.
    pub(super) fn committed_revision(&self) -> usize {
        self.committed_revision
    }

    /// Whether the text was replaced and the background parse of the new text
    /// has not landed yet: the view still lays out the previous document (an
    /// empty one for a new state), so its height is not final.
    ///
    /// Only large full replacements are parsed in the background; small ones
    /// and appends are parsed at once and never count. It is set as soon as
    /// [`Self::set_text`] returns, so a host can check it in the same frame.
    /// A failed parse does not count either: the view then shows the error,
    /// and its height is final.
    pub fn is_parsing(&self) -> bool {
        self.committed_revision < self.full_update_revision && self.parsed_error.is_none()
    }

    /// Remove all range highlights.
    pub fn clear_range_highlights(&mut self, cx: &mut Context<Self>) {
        if self.range_highlights.take().is_some() {
            cx.notify();
        }
    }

    /// Carry the range highlights over to `new`, the document the update of
    /// `revision` parsed, before it replaces the current one.
    ///
    /// `append` is whether that update parsed only appended text onto the
    /// document before it. Only when no update has replaced the text since
    /// the current document was committed was that document the current one,
    /// so only then do the blocks before its last stay unchanged.
    fn reconcile_range_highlights(&mut self, new: &ParsedDocument, revision: usize, append: bool) {
        let tail_only = append && self.full_update_revision <= self.committed_revision;
        self.committed_revision = revision;
        self.rendered_index = Arc::default();
        if self.range_highlights.is_some() || self.pending_reveal.is_some() {
            let remap = LeafRemap::new(&self.parsed_content.document, new, tail_only);
            self.range_highlights = self
                .range_highlights
                .take()
                .and_then(|highlights| highlights.remap(&remap))
                .map(Arc::new);
            self.pending_reveal = self
                .pending_reveal
                .take()
                .and_then(|reveal| reveal.remap(&remap));
        }
    }

    /// Tell the scrollable list which blocks an append replaced, before `new`,
    /// the appended document, replaces the current one.
    ///
    /// An append parses only the current document's last block again, so the
    /// blocks before it keep their spans and their measured heights. Without
    /// this, `render_root` resets the list whenever the block count changes,
    /// which scrolled a streaming view back to the top and measured every
    /// block again on each new block. The count changes at the end: it
    /// grows by the blocks the new text adds, or shrinks when the last block
    /// goes, as a paragraph that becomes a footnote definition moves into
    /// the footnotes at the end. An unchanged count needs no splice.
    fn splice_appended_blocks(&self, new: &ParsedDocument) {
        let old = &self.parsed_content.document.blocks;
        let (old_count, new_count) = (old.len(), new.blocks.len());
        if old_count == 0
            || new_count == 0
            || new_count == old_count
            || self.list_state.item_count() != old_count
        {
            return;
        }

        // The last block kept is always measured again: it was parsed again,
        // and it may no longer be the last one.
        let kept = old_count.min(new_count);
        let unchanged = old
            .iter()
            .zip(new.blocks.iter())
            .take(kept - 1)
            .take_while(|(old_block, new_block)| {
                old_block
                    .span()
                    .is_some_and(|span| new_block.span() == Some(span))
            })
            .count();
        // Keeps the replaced blocks' heights as hints and the scroll offset
        // inside them, and has the next layout measure only the blocks that
        // are not measured.
        self.list_state.remeasure_items(unchanged..kept);
        self.list_state.splice(kept..old_count, new_count - kept);
    }

    /// Save bounds and unselect if bounds changed.
    pub(super) fn update_bounds(&mut self, bounds: Bounds<Pixels>, _cx: &mut App) {
        self.bounds = bounds;
    }

    /// The index of the top-level block at `content_y`, in this view's content
    /// coordinates (the same space the base selection endpoint stores its point in).
    ///
    /// Only laid-out blocks can be located, which is enough for a selection
    /// endpoint: the user can only put one where they can see it. Returns
    /// `None` for a view that is not virtualized, where every block paints and
    /// the range is not needed.
    pub(super) fn block_ix_at(&self, content_y: Pixels) -> Option<usize> {
        if !self.scrollable {
            return None;
        }

        let origin = self.bounds.origin.y + self.scroll_offset().y;
        let count = self.list_state.item_count();
        let mut ix = self.list_state.logical_scroll_top().item_ix;
        while ix < count {
            let bounds = self.list_state.bounds_for_item(ix)?;
            if content_y < bounds.bottom() - origin {
                return Some(ix);
            }
            ix += 1;
        }

        count.checked_sub(1)
    }

    #[doc(hidden)]
    pub fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    #[doc(hidden)]
    pub fn list_state(&self) -> &ListState {
        &self.list_state
    }

    #[doc(hidden)]
    pub fn is_selecting(&self) -> bool {
        self.is_selecting
    }

    #[doc(hidden)]
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// Only skip offscreen text that cannot contribute to the selection.
    /// A drag may start or end in whitespace. Keep the whole flow at either
    /// end and let the same text runs as on screen decide what is selected.
    pub(super) fn can_skip_offscreen_text(
        &self,
        bounds: Bounds<Pixels>,
        line_height: Pixels,
        cx: &App,
    ) -> bool {
        // Not the content mask of the text itself: a list item and a table
        // cell clip their text, which leaves an empty mask at its own place
        // and does not say how far out of view it is.
        let clip = self.clip.get();
        if bounds.bottom() >= clip.top() - line_height
            && bounds.top() <= clip.bottom() + line_height
        {
            return false;
        }
        if self.scrollable
            || self.hit_testable
            || self.max_lines.is_some()
            || self.pending_reveal.is_some()
            || self.has_view_selection()
            || self.preserve_inline_selection
        {
            return false;
        }
        let has_rows = self.has_skippable_rows.get().unwrap_or_else(|| {
            let has_rows = self.parsed_content.document.has_rows(32);
            self.has_skippable_rows.set(Some(has_rows));
            has_rows
        });
        if !has_rows {
            return false;
        }
        if let Some((a, b)) = self.selection_points(cx) {
            return bounds.bottom() < a.y.min(b.y) || bounds.top() > a.y.max(b.y);
        }
        !self.selection_adapter.has_selection_snapshot(cx)
    }

    /// Keeps the source of text that was not painted, for a drag that crosses
    /// all of it and copies before the next paint.
    pub(super) fn register_offscreen_text(
        &self,
        source: &Arc<Mutex<InlineState>>,
        bounds: Bounds<Pixels>,
        cx: &App,
    ) {
        if self.selectable {
            self.selection_adapter.register_copy_projection(
                CopyProjection::OffscreenText {
                    source: Arc::downgrade(source),
                    bounds,
                },
                cx,
            );
        }
    }

    /// Keeps how text that was not painted is laid out, for Select All in the
    /// menu of a touch selection to find where the view's text starts and ends.
    pub(super) fn register_offscreen_layout(&self, layout: OffscreenLayout) {
        if self.selectable {
            self.selection_adapter.register_offscreen_layout(layout);
        }
    }

    /// Whether this view has a view-local selection (select-all, multi-click, or override),
    /// independent of the window-level selection.
    pub(super) fn has_view_selection(&self) -> bool {
        self.select_all
            || self.multi_click_selection.is_some()
            || self.selected_text_override.is_some()
    }

    pub(super) fn stop_auto_scroll(&mut self) {
        self.auto_scroll.stop();
    }

    pub(super) fn reset_selection(&mut self) {
        // A programmatic reset clears any selection the handler saw.
        if self.reported_selection {
            self.mark_selection_for_report();
        }
        self.preserve_inline_selection = false;
        self.multi_click_selection = None;
        self.selected_text_override = None;
        self.select_all = false;
        self.is_selecting = false;
        self.auto_scroll.stop();
        // Clear the inline selection state synchronously, so offscreen
        // (virtualized) views that won't repaint don't leak stale selection
        // text into a new cross-view copy.
        self.parsed_content.document.clear_selection();
    }

    fn reset_selection_and_adapter(&mut self, cx: &mut App) {
        self.reset_selection();
        self.selection_adapter.set_local_selection(false, cx);
    }

    /// Clear the current text selection.
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.reset_selection_and_adapter(cx);
        cx.notify();
    }

    pub(super) fn scroll_offset(&self) -> Point<Pixels> {
        if self.scrollable {
            self.list_state.scroll_px_offset_for_scrollbar()
        } else {
            Point::default()
        }
    }

    /// Select all rendered text in this view.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.multi_click_selection = None;
        self.selected_text_override = None;
        self.select_all = true;
        self.is_selecting = false;
        // Select-all settles at once.
        self.mark_selection_for_report();
        self.auto_scroll.stop();
        self.selection_adapter.set_local_selection(true, cx);
        cx.notify();
    }

    /// Selects what a multi-click at `pos` selected, from the caret `start`
    /// to the caret `end` in window coordinates. A drag from the click
    /// extends it by the same unit.
    pub(crate) fn set_multi_click_selection(
        &mut self,
        pos: Point<Pixels>,
        kind: TextViewMultiClickKind,
        selected_text: String,
        (start, end): (Bounds<Pixels>, Bounds<Pixels>),
        cx: &mut App,
    ) {
        self.preserve_inline_selection = false;
        let scroll_offset = self.scroll_offset();
        let pos = pos - self.bounds.origin - scroll_offset;
        self.multi_click_selection = Some(TextViewMultiClickSelection {
            pos,
            kind,
            line_bounds: None,
        });
        self.selected_text_override = Some(selected_text);
        self.select_all = false;
        self.is_selecting = false;
        // Report the word or paragraph once it has painted.
        self.mark_selection_for_report();
        self.auto_scroll.stop();
        self.selection_adapter.set_local_selection(true, cx);
        let click_count = match kind {
            TextViewMultiClickKind::Word => 2,
            TextViewMultiClickKind::Paragraph | TextViewMultiClickKind::Line => 3,
        };
        self.selection_adapter
            .hold_multi_click(start, end, click_count, cx);
    }

    /// Hands a multi-click selection over to the window selection, which a
    /// drag from the click has taken beyond what the click selected.
    pub(super) fn end_multi_click_selection(&mut self, cx: &mut App) {
        if self.multi_click_selection.take().is_some() {
            self.selected_text_override = None;
            self.selection_adapter.set_local_selection(false, cx);
        }
    }

    /// Selects every inline in `rows.bounds`, as a triple click on a
    /// paragraph laid out as an inline flow does: from the start of its first
    /// row to the end of its last row.
    pub(crate) fn set_multi_click_line(&mut self, rows: ParagraphRows, cx: &mut App) {
        let bounds = rows.bounds;
        self.set_multi_click_selection(
            bounds.center(),
            TextViewMultiClickKind::Line,
            String::new(),
            (
                caret_line_box(bounds.origin, rows.first_row_height),
                caret_line_box(
                    gpui::point(bounds.right(), bounds.bottom() - rows.last_row_height),
                    rows.last_row_height,
                ),
            ),
            cx,
        );
        self.selected_text_override = None;
        let offset = self.bounds.origin + self.scroll_offset();
        if let Some(selection) = self.multi_click_selection.as_mut() {
            selection.line_bounds = Some(Bounds::new(bounds.origin - offset, bounds.size));
        }
    }

    pub(super) fn set_auto_scroll(&mut self, delta: Option<Pixels>, cx: &mut Context<Self>) {
        self.auto_scroll.set(delta, cx, |delta, state, cx| {
            state.list_state.scroll_by(delta);
            cx.notify();
        });
    }

    /// Return the window selection (anchor, cursor) in window coordinates if
    /// this view participates in it.
    ///
    /// Single-view fast path: when both endpoints are anchored inside one
    /// TextView, only that view participates (identical to the previous
    /// per-view behavior).
    pub(crate) fn selection_points(&self, cx: &App) -> Option<(Point<Pixels>, Point<Pixels>)> {
        if !self.selectable {
            return None;
        }
        self.selection_adapter.selection_points(cx)
    }

    /// [`Self::selection_points`] for the text that paints now: a drag that
    /// started in a table cell selects only in that cell. Call it only while
    /// painting, so the cell the text is in is known.
    pub(crate) fn painted_selection_points(
        &self,
        cx: &App,
    ) -> Option<(Point<Pixels>, Point<Pixels>)> {
        if !self.selectable {
            return None;
        }
        self.selection_adapter.painted_selection_points(cx)
    }

    pub(crate) fn has_selection(&self, cx: &App) -> bool {
        self.has_view_selection() || self.selection_points(cx).is_some()
    }

    pub(super) fn on_action_select_all(
        &mut self,
        _: &SelectAll,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.selectable {
            cx.propagate();
            return;
        }

        self.select_all(cx);
    }

    /// Forgets the link under the pointer, which is no longer painted under
    /// it, and reports `None` to `link_hover` after this paint.
    pub(super) fn report_link_hover_gone(
        &mut self,
        window: gpui::AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        if self.link_tooltip_target.take().is_none() {
            return;
        }
        self.link_hover_painted = false;
        if let Some(hover) = self.link_hover.clone() {
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| hover(None, window, cx));
            });
        }
    }

    pub(crate) fn is_selectable(&self) -> bool {
        self.selectable
    }

    /// Whether selectable text should show the I-beam now: always, unless the
    /// [`super::TextView`] sets its own cursor, then only mid-drag.
    pub(crate) fn shows_text_cursor(&self) -> bool {
        self.hover_cursor.is_none() || self.is_selecting
    }

    /// Whether the [`super::TextView`] asked for the text cursor
    /// (`cursor_text`): it shows over its text, as a browser shows it, even
    /// when the view is not selectable on its own.
    pub(crate) fn text_cursor_requested(&self) -> bool {
        self.hover_cursor == Some(gpui::CursorStyle::IBeam)
    }

    pub(crate) fn is_all_selected(&self) -> bool {
        self.select_all
    }

    // Attach or detach selection reporting with the handler.
    pub(super) fn set_selection_reporting(&mut self, enabled: bool) {
        let attached = enabled && !self.reports_selection;
        self.reports_selection = enabled;
        if attached {
            // Report a selection made before the handler was attached.
            self.mark_selection_for_report();
        } else if !enabled {
            self.selection_report_pending = false;
            self.reported_selection = false;
        }
    }

    // Queue a report for this view's next paint.
    pub(super) fn mark_selection_for_report(&mut self) {
        self.selection_report_pending = self.reports_selection;
    }

    /// The settled selection to report, once painting has resolved it
    /// (a double or triple click is only turned into a range while its text
    /// paints). `None` when there is nothing new to report, `Some(None)` when
    /// a reported selection was cleared.
    pub(super) fn take_selection_report(
        &mut self,
        cx: &App,
    ) -> Option<Option<super::text_view::TextViewSelection>> {
        if !std::mem::take(&mut self.selection_report_pending) {
            return None;
        }
        let selection = if self.selectable && !self.is_selecting {
            let copied = self.selection_adapter.selected_text(self, cx);
            let text = copied.trim();
            (!text.is_empty()).then(|| super::text_view::TextViewSelection {
                text: text.to_owned(),
                // A large replacement can still be parsing while the old
                // document is visible. Its offsets belong to the old source.
                source_range: if self.committed_revision >= self.full_update_revision {
                    self.selected_source_range()
                } else {
                    None
                },
                position: if self.select_all {
                    None
                } else {
                    self.selection_points(cx)
                        .map(|(_, cursor)| cursor)
                        .or_else(|| self.multi_click_selection().map(|click| click.pos))
                },
            })
        } else {
            None
        };
        if selection.is_none() && !self.reported_selection {
            return None;
        }
        self.reported_selection = selection.is_some();
        Some(selection)
    }

    pub(crate) fn multi_click_selection(&self) -> Option<TextViewMultiClickSelection> {
        let scroll_offset = self.scroll_offset();
        self.multi_click_selection.map(|selection| {
            let pos = selection.pos + scroll_offset + self.bounds.origin;
            let line_bounds = selection.line_bounds.map(|bounds| {
                Bounds::new(
                    bounds.origin + scroll_offset + self.bounds.origin,
                    bounds.size,
                )
            });
            TextViewMultiClickSelection {
                pos,
                line_bounds,
                ..selection
            }
        })
    }
}

/// The rows a triple click selects as one paragraph: their union, and the
/// heights of the first and last rows for the selection's carets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ParagraphRows {
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) first_row_height: Pixels,
    pub(crate) last_row_height: Pixels,
}

impl ParagraphRows {
    /// One row on its own.
    pub(crate) fn single(bounds: Bounds<Pixels>) -> Self {
        Self {
            bounds,
            first_row_height: bounds.size.height,
            last_row_height: bounds.size.height,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TextViewMultiClickSelection {
    pub(crate) pos: Point<Pixels>,
    pub(crate) kind: TextViewMultiClickKind,
    pub(crate) line_bounds: Option<Bounds<Pixels>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextViewMultiClickKind {
    Word,
    Paragraph,
    Line,
}

impl TextViewState {
    /// Starts a frame of the pending reveal: the line to hand to rendering,
    /// and the block a scrollable view has to scroll to first, because it is
    /// off screen or the reveal is of a whole block.
    fn reveal_frame(
        &mut self,
        now: Instant,
        window: &mut Window,
    ) -> (Option<RevealRequest>, Option<usize>) {
        if self.max_lines.is_some()
            || self
                .pending_reveal
                .as_ref()
                .is_some_and(|reveal| reveal.is_expired(now))
        {
            self.pending_reveal = None;
        }
        let Some(pending) = &self.pending_reveal else {
            return (None, None);
        };

        let block_ix = pending.block_ix(&self.parsed_content.document);
        let block_off_screen = |ix: usize| {
            let viewport = self.list_state.viewport_bounds();
            self.list_state.bounds_for_item(ix).is_none_or(|item| {
                item.bottom() <= viewport.top() || item.top() >= viewport.bottom()
            })
        };
        let reveal_block = block_ix.filter(|ix| {
            self.scrollable
                && (pending.is_block() || !pending.was_laid_out())
                && block_off_screen(*ix)
        });
        let request = pending.request();
        if pending.is_block() {
            // A block has no line to wait for.
            self.pending_reveal = None;
        } else {
            window.request_animation_frame();
        }
        (request, reveal_block)
    }
}

impl Render for TextViewState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let typography = (window.text_style(), window.rem_size());
        let body_font_size = typography.0.font_size.to_pixels(typography.1);
        if self
            .layout_text_style
            .as_ref()
            .is_some_and(|previous| previous != &typography)
        {
            // ListState invalidates its cached rows for width changes, but does
            // not know that an inherited font or rem change affects offscreen
            // inline metrics. Retain logical selections just as for resources.
            self.preserve_selection_for_reflow();
        }
        self.layout_text_style = Some(typography);
        let state = cx.entity();
        let stream_fade = self.stream_fade.frame(Instant::now(), cx.reduce_motion());
        if stream_fade.is_some() && self.fade_tick.is_none() {
            self.fade_tick = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(STREAM_FADE_TICK).await;
                _ = this.update(cx, |state, cx| {
                    state.fade_tick = None;
                    cx.notify();
                });
            }));
        }
        let (reveal, reveal_block) = self.reveal_frame(cx.background_executor().now(), window);
        // Built every frame, so everything in it is shared, not copied.
        let mut node_cx = DocumentRenderConfig {
            style: self.text_view_style.clone(),
            code_block_actions: self.code_block_actions.clone(),
            code_block_highlighter: self.code_block_highlighter.clone(),
            table_actions: self.table_actions.clone(),
            image_source: self.image_source.clone(),
        }
        .to_node_context(self.markdown_extensions.clone());
        node_cx.link_refs = self.parsed_content.link_refs.clone();
        node_cx.link_click_handler = self.link_click_handler.clone();
        node_cx.link_hook = self.link_hook.clone();
        node_cx.task_toggle_handler = self.task_toggle_handler.clone();
        node_cx.stream_fade = stream_fade;
        node_cx.range_highlights = self.range_highlights.clone();
        node_cx.reveal = reveal;
        node_cx.body_font_size = body_font_size;

        let content = document_column()
            // Clamped content must keep its natural height: stretching it to
            // the capped box would hide the overflow the clamp has to measure.
            .when(self.max_lines.is_none(), |this| this.h_full())
            .map(|this| match &self.parsed_error {
                None => this.child(self.parsed_content.document.render_root(
                    if self.scrollable {
                        Some(self.list_state.clone())
                    } else {
                        None
                    },
                    &node_cx,
                    window,
                    cx,
                )),
                Some(err) => this.child(
                    v_flex()
                        .gap_1()
                        .child("Failed to parse content")
                        .child(err.to_string()),
                ),
            })
            .on_prepaint(move |bounds, window, cx| {
                let (
                    size_changed,
                    selection_involves_view,
                    has_selection_snapshot,
                    is_selecting,
                    compatible_layout_update,
                    preserve_width_selection,
                ) = {
                    let state = state.read(cx);
                    let has_selection_snapshot = state.selection_adapter.has_selection_snapshot(cx);
                    let preserve_width_selection = !state.is_selecting
                        && state.bounds().size.width != bounds.size.width
                        && (has_selection_snapshot || state.has_view_selection());
                    (
                        state.bounds().size != bounds.size,
                        state.selection_adapter.is_part_of_window_selection(cx),
                        has_selection_snapshot,
                        state.is_selecting,
                        // A measurement prepaint must not consume compatibility
                        // before the same entity's visible column prepaints.
                        state.compatible_layout_update
                            || preserve_width_selection
                            || state.preserve_inline_selection,
                        preserve_width_selection,
                    )
                };
                let mut revision_changed = false;
                state.update(cx, |state, cx| {
                    revision_changed = state
                        .selection_adapter
                        .update_layout_revision(state.selection_revision, state.is_selecting);
                    if preserve_width_selection {
                        // ListState already remeasures width changes. Arm logical
                        // retention before inline paint without invalidating rows again.
                        state.preserve_inline_selection = true;
                    }
                    state.update_bounds(bounds, cx);
                    state.compatible_layout_update = false;
                });
                if !is_selecting
                    && ((size_changed && selection_involves_view && !compatible_layout_update)
                        || (revision_changed && has_selection_snapshot))
                {
                    TextSelection::clear(window, cx);
                }
            });
        // After `render_root`, which resets the list when the block count
        // changed other than by an append, and with it the scroll position.
        if let Some(block_ix) = reveal_block {
            self.list_state.scroll_to_reveal_item(block_ix);
        }
        content
    }
}

#[derive(Clone, PartialEq, Default)]
pub(crate) struct ParsedContent {
    pub(crate) document: ParsedDocument,
    /// The document's link definitions by identifier, which its reference
    /// links resolve through; `None` when it defines none.
    pub(crate) link_refs: Option<Arc<HashMap<SharedString, LinkMark>>>,
}

impl ParsedContent {
    /// Whether a change can affect blocks before the tail. Keep the
    /// whole-document reconciliation path even when an independent
    /// paragraph can be parsed on its own.
    fn parses_whole(&self) -> bool {
        self.document.parses_whole() || self.link_refs.is_some()
    }

    // A reference anywhere in the last paragraph needs the earlier
    // definitions even when the new chunk just finishes its label. Without
    // an opening bracket neither a reference nor a definition can start.
    fn independent_link_tail(&self, options: &UpdateOptions) -> bool {
        use super::node::BlockNode;

        if self.document.parses_whole() || options.markdown_extensions.revision() != 0 {
            return false;
        }
        let [.., previous, last @ BlockNode::Paragraph(_)] = self.document.blocks.as_slice() else {
            return false;
        };
        if !matches!(
            previous,
            BlockNode::Paragraph(_) | BlockNode::Definition { .. }
        ) {
            return false;
        }
        let Some(span) = last.span() else {
            return false;
        };
        // Only restart at a top-level blank line. An HTML div may carry
        // alignment from a previous block into this paragraph.
        let Some((prefix, tail)) = self.document.source.split_at_checked(span.start) else {
            return false;
        };
        (prefix.ends_with("\n\n") || prefix.ends_with("\r\n\r\n"))
            && !prefix.contains('<')
            && !tail.contains(['[', '<'])
            && !options.pending_text.contains(['[', '<'])
    }
}

struct UpdateFuture {
    format: TextViewFormat,
    content: ParsedContent,
    rx: Pin<Box<Receiver<UpdateOptions>>>,
    tx_result: Sender<ParsedUpdate>,
}

impl UpdateFuture {
    fn new(
        format: TextViewFormat,
        rx: Receiver<UpdateOptions>,
        tx_result: Sender<ParsedUpdate>,
    ) -> Self {
        Self {
            format,
            content: Default::default(),
            rx: Box::pin(rx),
            tx_result,
        }
    }
}

impl Future for UpdateFuture {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Self::Output> {
        loop {
            match self.rx.as_mut().poll_next(cx) {
                Poll::Ready(Some(mut options)) => {
                    let hit_coalesce_budget =
                        merge_pending_options(&mut options, self.rx.as_ref().get_ref());

                    let extends_whole = self.content.parses_whole();
                    let res = parse_content(self.format, self.content.clone(), &options);
                    if let Ok(content) = &res {
                        self.content = content.clone();
                    }
                    _ = self
                        .tx_result
                        .try_send(ParsedUpdate::new(&options, extends_whole, res));
                    if hit_coalesce_budget {
                        cx.waker().wake_by_ref();
                        return Poll::Pending;
                    }
                    continue;
                }
                Poll::Ready(None) => return Poll::Ready(()),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

#[derive(Clone)]
struct UpdateOptions {
    revision: usize,
    pending_text: String,
    append: bool,
    mode: ParseMode,
    markdown_extensions: Arc<MarkdownExtensions>,
}

impl UpdateOptions {
    fn merge(&mut self, next: UpdateOptions) {
        if next.append {
            self.pending_text.push_str(&next.pending_text);
            self.revision = next.revision;
            if self.mode != ParseMode::Replace {
                self.mode = ParseMode::Compatible;
            }
        } else {
            *self = next;
        }
    }
}

struct ParsedUpdate {
    revision: usize,
    full_parse: bool,
    /// Whether the text was only appended to, but parsed whole: see
    /// [`ParsedContent::parses_whole`]. Such an update is a full parse whose
    /// blocks before the appended text are where they were.
    whole_append: bool,
    selection_compatible: bool,
    baseline_ack: bool,
    result: Result<ParsedContent, SharedString>,
}

impl ParsedUpdate {
    /// The update `result` makes, the parse of `options`. `extends_whole` is
    /// whether the content before it had to be parsed whole.
    fn new(
        options: &UpdateOptions,
        extends_whole: bool,
        result: Result<ParsedContent, SharedString>,
    ) -> Self {
        let whole_append =
            options.append && (extends_whole || result.as_ref().is_ok_and(|c| c.parses_whole()));
        Self {
            revision: options.revision,
            full_parse: !options.append || whole_append,
            whole_append,
            selection_compatible: options.mode == ParseMode::Compatible,
            baseline_ack: options.mode == ParseMode::BaselineAck,
            result,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParseMode {
    BaselineAck,
    Replace,
    Compatible,
}

fn merge_pending_options(options: &mut UpdateOptions, rx: &Receiver<UpdateOptions>) -> bool {
    let mut update_count = 1;

    while update_count < MAX_COALESCED_UPDATES_PER_PARSE {
        match rx.try_recv() {
            Ok(next_options) => {
                options.merge(next_options);
                update_count += 1;
            }
            Err(_) => return false,
        }
    }

    true
}

/// Parses a document on the calling thread for layout measurement.
///
/// The returned content keeps link definitions, footnotes and custom node
/// payloads, unlike the public block-only `parse_markdown` helper.
pub(super) fn parse_content_synchronously(
    format: TextViewFormat,
    source: &str,
    markdown_extensions: Arc<MarkdownExtensions>,
) -> Result<ParsedContent, SharedString> {
    parse_content(
        format,
        ParsedContent::default(),
        &UpdateOptions {
            revision: 0,
            pending_text: source.to_string(),
            append: false,
            mode: ParseMode::Replace,
            markdown_extensions,
        },
    )
}

fn parse_content(
    format: TextViewFormat,
    mut content: ParsedContent,
    options: &UpdateOptions,
) -> Result<ParsedContent, SharedString> {
    let mut node_cx = NodeContext {
        markdown_extensions: options.markdown_extensions.clone(),
        ..NodeContext::default()
    };

    if options.append && content.parses_whole() && !content.independent_link_tail(options) {
        return parse_whole_append(content, options);
    }

    // Re-parse the last block together with the appended text, so a block the
    // new text continues (an unclosed list, a fenced code block) is not split
    // in two. A block without a span cannot be located in `source` — the HTML
    // parser never records spans — so it is left in place and only the
    // appended text is parsed, positioned at the end of the current source.
    let last_span = options
        .append
        .then(|| {
            content
                .document
                .blocks
                .last()
                .and_then(|block| block.span())
        })
        .flatten();

    let mut source = String::new();
    if let Some(span) = last_span {
        node_cx.offset = span.start;
        source.push_str(&content.document.source[span.start..]);
        source.push_str(&options.pending_text);
    } else {
        if options.append {
            node_cx.offset = content.document.source.len();
        }
        source.push_str(&options.pending_text);
    }

    let new_document = match format {
        TextViewFormat::Markdown => format::markdown::parse(&source, &mut node_cx),
        TextViewFormat::Html => format::html::parse(&source, &mut node_cx),
    }?;

    if options.append {
        // The appended text defines a footnote or a link, whose references
        // may come before it.
        if new_document.parses_whole() || node_cx.link_refs.is_some() {
            return parse_whole_append(content, options);
        }
        let blocks = Arc::make_mut(&mut content.document.blocks);
        let mut tail = Arc::unwrap_or_clone(new_document.blocks);
        // Keep the same layout and selection as a full append when
        // only a blank line was added after the last paragraph.
        if last_span.is_some()
            && let Some(old) = blocks.pop()
            && content.link_refs.is_some()
            && tail.first() == Some(&old)
        {
            tail[0] = old;
        }
        blocks.extend(tail);
        content.document.source =
            format!("{}{}", content.document.source, options.pending_text).into();
    } else {
        content.document = new_document;
        content.link_refs = node_cx.link_refs;
    }

    Ok(content)
}

/// Parses the Markdown of `content` together with the text `options` appends,
/// for a source that has to be parsed whole (see
/// [`ParsedContent::parses_whole`]).
///
/// Each block that comes out as it was, but for the addresses its reference
/// links take from their definitions, is kept, with its selection and the
/// layout drawn for it, as an append keeps the blocks it does not parse
/// again.
fn parse_whole_append(
    mut content: ParsedContent,
    options: &UpdateOptions,
) -> Result<ParsedContent, SharedString> {
    let mut node_cx = NodeContext {
        markdown_extensions: options.markdown_extensions.clone(),
        ..NodeContext::default()
    };
    let source = format!("{}{}", content.document.source, options.pending_text);
    let mut document = format::markdown::parse(&source, &mut node_cx)?;
    for (block, old) in Arc::make_mut(&mut document.blocks)
        .iter_mut()
        .zip(content.document.blocks.iter())
    {
        if block == old {
            *block = old.clone();
        } else if block.span() == old.span() {
            // A definition still arriving gives the links to it another
            // address on each update, and nothing else.
            let mut kept = old.clone();
            if kept.take_reference_links(block) && kept == *block {
                *block = kept;
            }
        }
    }
    content.document = document;
    // The whole source was parsed, so these are all the document's definitions.
    content.link_refs = node_cx.link_refs;
    Ok(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{
        MarkdownNode, node,
        node::{BlockNode, Span},
    };
    use gpui::{Entity, TestAppContext};

    /// A view reading a text view state, inside a view notified on every
    /// frame, counting its renders.
    #[cfg(feature = "gpui-fast")]
    mod parse_ack {
        use std::{cell::Cell, rc::Rc};

        use gpui::{
            AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render,
            TestAppContext, Window, div,
        };

        use super::super::TextViewState;

        struct Reader {
            state: Entity<TextViewState>,
            renders: Rc<Cell<usize>>,
        }

        impl Render for Reader {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                div().child(self.state.read(cx).text.clone())
            }
        }

        struct Holder {
            reader: Entity<Reader>,
        }

        impl Render for Holder {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().child(self.reader.clone())
            }
        }

        /// The background parser acknowledging a text parsed as it was set
        /// commits nothing, and leaves the state alone: a view that read it,
        /// in a view notified for something else, is not built again.
        #[gpui::test]
        fn acknowledging_a_parse_leaves_its_readers_retained(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let renders = Rc::new(Cell::new(0));
            let (holder, cx) = cx.add_window_view(|_, cx| Holder {
                reader: cx.new(|cx| Reader {
                    state: cx.new(|cx| TextViewState::markdown("Some **text**.", cx)),
                    renders: renders.clone(),
                }),
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let before = renders.get();
            cx.run_until_parked();
            holder.update(cx, |_, cx| cx.notify());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(renders.get(), before, "the reader rendered again");
        }
    }

    mod stream_fade {
        use std::{cell::Cell, ops::Range, rc::Rc, time::Duration};

        use gpui::{Entity, TestAppContext};

        use super::super::*;
        use crate::{motion::Easing, text::stream_fade::TextLeafKey};

        /// Long enough that a debug test cannot outrun the fade before it
        /// samples the first frame.
        const FADE: Duration = Duration::from_secs(10);

        fn fading_state(markdown: &str, cx: &mut TestAppContext) -> Entity<TextViewState> {
            cx.update(crate::init);
            let state = cx.update(|cx| {
                cx.new(|cx| {
                    TextViewState::markdown(markdown, cx).motion(
                        TextViewMotion::default()
                            .with_stream_fade(FADE)
                            .with_stream_fade_easing(Easing::Linear),
                    )
                })
            });
            cx.run_until_parked();
            state
        }

        /// The fade ranges of `key` sampled right now, or `None` when the
        /// state has nothing fading.
        fn fades(
            state: &Entity<TextViewState>,
            key: TextLeafKey,
            cx: &mut TestAppContext,
        ) -> Option<Vec<Range<usize>>> {
            state.update(cx, |state, _| {
                let frame = state.stream_fade.frame(Instant::now(), false)?;
                let fades = frame.fades(key)?;
                assert!(
                    fades.iter().all(|(_, fade_out)| *fade_out > 0.9),
                    "a fade sampled right after it starts is still transparent: {fades:?}"
                );
                Some(fades.iter().map(|(range, _)| range.clone()).collect())
            })
        }

        #[gpui::test]
        fn push_str_fades_only_the_appended_text(cx: &mut TestAppContext) {
            let state = fading_state("hello", cx);
            state.update(cx, |state, cx| state.push_str(" world", cx));
            cx.run_until_parked();

            assert_eq!(fades(&state, TextLeafKey::block(0), cx), Some(vec![5..11]));

            state.update(cx, |state, _| {
                let later = Instant::now() + FADE + Duration::from_secs(1);
                assert!(state.stream_fade.frame(later, false).is_none());
                assert!(state.stream_fade.frame(Instant::now(), false).is_none());
            });
        }

        #[gpui::test]
        fn overtaken_parse_preserves_the_remaining_chunks_fade(cx: &mut TestAppContext) {
            let state = fading_state("hello", cx);
            let parsed = super::push_and_parse(&state, " one", cx);
            state.update(cx, |state, cx| {
                state.push_str(" two", cx);
                state.commit_parsed_update(parsed, cx);
            });
            assert_eq!(fades(&state, TextLeafKey::block(0), cx), Some(vec![5..9]));

            cx.run_until_parked();
            assert_eq!(
                fades(&state, TextLeafKey::block(0), cx),
                Some(vec![5..9, 9..13])
            );
        }

        #[gpui::test]
        fn overtaken_parse_preserves_a_remaining_blocks_fade(cx: &mut TestAppContext) {
            let state = fading_state("hello", cx);
            let parsed = super::push_and_parse(&state, " one", cx);
            state.update(cx, |state, cx| {
                state.push_str("\n\nsecond", cx);
                state.commit_parsed_update(parsed, cx);
            });
            assert_eq!(fades(&state, TextLeafKey::block(0), cx), Some(vec![5..9]));

            // A third chunk arrives while the second is still uncommitted.
            state.update(cx, |state, cx| state.push_str(" third", cx));
            cx.run_until_parked();
            let ranges = fades(&state, TextLeafKey::block(11), cx).expect("new paragraph fades");
            assert_eq!(
                ranges.into_iter().flatten().collect::<Vec<_>>(),
                (0..12).collect::<Vec<_>>()
            );
        }

        #[gpui::test]
        fn set_text_extending_the_text_fades_like_push_str(cx: &mut TestAppContext) {
            let state = fading_state("hello", cx);
            state.update(cx, |state, cx| state.set_text("hello world", cx));
            cx.run_until_parked();

            assert_eq!(fades(&state, TextLeafKey::block(0), cx), Some(vec![5..11]));
        }

        #[gpui::test]
        fn set_text_replacing_the_text_shows_it_at_once(cx: &mut TestAppContext) {
            let state = fading_state("hello", cx);
            state.update(cx, |state, cx| state.push_str(" world", cx));
            cx.run_until_parked();
            assert!(fades(&state, TextLeafKey::block(0), cx).is_some());

            state.update(cx, |state, cx| state.set_text("other", cx));
            cx.run_until_parked();

            assert_eq!(fades(&state, TextLeafKey::block(0), cx), None);
        }

        #[gpui::test]
        fn completed_markup_refades_from_the_divergence(cx: &mut TestAppContext) {
            // The paragraph renders `text` (trailing space trimmed), then
            // `text **bo` literally.
            let state = fading_state("text ", cx);
            state.update(cx, |state, cx| state.push_str("**bo", cx));
            cx.run_until_parked();
            assert_eq!(fades(&state, TextLeafKey::block(0), cx), Some(vec![4..9]));

            // `text **bold**` renders `text bold`: the space keeps its fade,
            // the glyphs from byte 5 on changed and fade again as one run.
            state.update(cx, |state, cx| state.push_str("ld**", cx));
            cx.run_until_parked();
            assert_eq!(
                fades(&state, TextLeafKey::block(0), cx),
                Some(vec![4..5, 5..9])
            );
        }

        #[gpui::test]
        fn without_stagger_an_update_fades_as_one_chunk(cx: &mut TestAppContext) {
            let state = fading_state("hello", cx);
            state.update(cx, |state, cx| state.push_str(" one two three", cx));
            cx.run_until_parked();

            assert_eq!(fades(&state, TextLeafKey::block(0), cx), Some(vec![5..19]));
        }

        #[gpui::test]
        fn words_of_one_update_start_one_after_another(cx: &mut TestAppContext) {
            let stagger = Duration::from_millis(100);
            let state = fading_state("hello", cx);
            state.update(cx, |state, _| {
                state.set_motion(
                    TextViewMotion::default()
                        .with_stream_fade(FADE)
                        .with_stream_fade_stagger(stagger)
                        .with_stream_fade_easing(Easing::Linear),
                )
            });
            state.update(cx, |state, cx| state.push_str(" one two three", cx));
            cx.run_until_parked();

            state.update(cx, |state, _| {
                let frame = state
                    .stream_fade
                    .frame(Instant::now() + stagger * 3, false)
                    .expect("words still fading");
                let fades = frame.fades(TextLeafKey::block(0)).expect("paragraph fades");
                let ranges: Vec<_> = fades.iter().map(|(range, _)| range.clone()).collect();
                assert_eq!(ranges, vec![5..10, 10..14, 14..19]);
                // A later word has faded less, so it is still more transparent.
                assert!(
                    fades[0].1 < fades[1].1 && fades[1].1 < fades[2].1,
                    "{fades:?}"
                );
            });
        }

        #[gpui::test]
        fn large_update_compresses_stagger_instead_of_fading_as_one_chunk(cx: &mut TestAppContext) {
            let stagger = Duration::from_secs(4);
            let state = fading_state("hello", cx);
            state.update(cx, |state, _| {
                state.set_motion(
                    TextViewMotion::default()
                        .with_stream_fade(FADE)
                        .with_stream_fade_stagger(stagger)
                        .with_stream_fade_easing(Easing::Linear),
                )
            });
            // 3 gaps * 4 s = 12 s span > 10 s fade, so the stagger compresses to 10 s / 3.
            state.update(cx, |state, cx| state.push_str(" one two three four", cx));
            cx.run_until_parked();

            state.update(cx, |state, _| {
                let frame = state
                    .stream_fade
                    .frame(Instant::now() + FADE - Duration::from_secs(1), false)
                    .expect("words still fading");
                let fades = frame.fades(TextLeafKey::block(0)).expect("paragraph fades");
                let ranges: Vec<_> = fades.iter().map(|(range, _)| range.clone()).collect();
                assert_eq!(ranges, vec![5..10, 10..14, 14..20, 20..24]);
                assert!(
                    fades[0].1 < fades[1].1 && fades[1].1 < fades[2].1 && fades[2].1 < fades[3].1,
                    "{fades:?}"
                );
                // The last word starts within one fade, so the whole burst finishes within 2 * FADE.
                let done = Instant::now() + FADE * 2 + Duration::from_secs(1);
                assert!(state.stream_fade.frame(done, false).is_none());
            });
        }

        #[gpui::test]
        fn a_new_paragraph_fades_as_a_whole(cx: &mut TestAppContext) {
            let state = fading_state("first", cx);
            state.update(cx, |state, cx| state.push_str("\n\nsecond", cx));
            cx.run_until_parked();

            assert_eq!(fades(&state, TextLeafKey::block(0), cx), None);
            assert_eq!(fades(&state, TextLeafKey::block(7), cx), Some(vec![0..6]));
        }

        #[gpui::test]
        fn code_block_text_fades_by_block(cx: &mut TestAppContext) {
            let state = fading_state("```rs\nlet", cx);
            state.update(cx, |state, cx| state.push_str(" x", cx));
            cx.run_until_parked();

            assert_eq!(fades(&state, TextLeafKey::block(0), cx), Some(vec![3..5]));
        }

        #[gpui::test]
        fn table_cells_fade_by_ordinal(cx: &mut TestAppContext) {
            let state = fading_state("| a | b |\n|---|---|\n| c | d", cx);
            state.update(cx, |state, cx| state.push_str("e |", cx));
            cx.run_until_parked();

            assert_eq!(fades(&state, TextLeafKey::table_cell(0, 2), cx), None);
            assert_eq!(
                fades(&state, TextLeafKey::table_cell(0, 3), cx),
                Some(vec![1..2])
            );
        }

        #[gpui::test]
        fn zero_duration_records_nothing(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("hello", cx)));
            cx.run_until_parked();
            state.update(cx, |state, cx| state.push_str(" world", cx));
            cx.run_until_parked();

            state.update(cx, |state, _| {
                assert!(state.stream_fade.frame(Instant::now(), false).is_none());
            });
        }

        #[gpui::test]
        fn reduced_motion_drops_the_fade(cx: &mut TestAppContext) {
            let state = fading_state("hello", cx);
            state.update(cx, |state, cx| state.push_str(" world", cx));
            cx.run_until_parked();

            state.update(cx, |state, _| {
                assert!(state.stream_fade.frame(Instant::now(), true).is_none());
                assert!(state.stream_fade.frame(Instant::now(), false).is_none());
            });
        }

        #[gpui::test]
        fn a_fade_repaints_on_a_timer_until_nothing_fades(cx: &mut TestAppContext) {
            struct FadeRoot(Entity<TextViewState>);
            impl Render for FadeRoot {
                fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                    crate::text::TextView::new(&self.0)
                }
            }

            let state = fading_state("hello", cx);
            let (_, cx) = cx.add_window_view(|_, _| FadeRoot(state.clone()));
            let notifies = Rc::new(Cell::new(0));
            let _subscription = cx.update(|_, cx| {
                let notifies = notifies.clone();
                cx.observe(&state, move |_, _| notifies.set(notifies.get() + 1))
            });

            state.update(cx, |state, cx| state.push_str(" world", cx));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let before = notifies.get();

            cx.executor().advance_clock(STREAM_FADE_TICK / 2);
            cx.run_until_parked();
            assert_eq!(notifies.get(), before);

            // Each tick repaints once, and that frame schedules the next tick.
            for tick in 1..=3 {
                cx.executor().advance_clock(STREAM_FADE_TICK);
                cx.run_until_parked();
                assert_eq!(notifies.get(), before + tick);
            }

            // Replacing the text drops the fade, so the ticks stop.
            state.update(cx, |state, cx| state.set_text("other", cx));
            cx.run_until_parked();
            cx.executor().advance_clock(STREAM_FADE_TICK);
            cx.run_until_parked();
            let after = notifies.get();
            cx.executor().advance_clock(STREAM_FADE_TICK * 10);
            cx.run_until_parked();
            assert_eq!(notifies.get(), after);
            assert!(state.read_with(cx, |state, _| state.fade_tick.is_none()));
        }
    }

    #[gpui::test]
    fn small_full_replace_parses_before_background_executor_runs(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let markdown = "# ready";
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown(markdown, cx)));

        state.read_with(cx, |state, _| {
            assert_eq!(state.source().as_str(), markdown);
            assert_eq!(state.parsed_content.document.blocks.len(), 1);
        });
    }

    #[gpui::test]
    fn large_markdown_and_html_full_replacements_wait_for_background_executor(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::init);
        let markdown = "# x\n\n".repeat(MAX_SYNC_FULL_REPLACE_BYTES / 5 + 1);
        let html = format!("<p>{}</p>", "x".repeat(MAX_SYNC_FULL_REPLACE_BYTES + 1));
        assert!(markdown.len() > MAX_SYNC_FULL_REPLACE_BYTES);
        assert!(html.len() > MAX_SYNC_FULL_REPLACE_BYTES);

        let (markdown_state, html_state) = cx.update(|cx| {
            (
                cx.new(|cx| TextViewState::markdown(&markdown, cx)),
                cx.new(|cx| TextViewState::html(&html, cx)),
            )
        });

        markdown_state.read_with(cx, |state, _| {
            assert!(state.is_parsing());
            assert_eq!(state.text.as_str(), markdown.as_str());
            assert!(state.source().as_str().is_empty());
            assert!(state.parsed_content.document.blocks.is_empty());
        });
        html_state.read_with(cx, |state, _| {
            assert_eq!(state.text.as_str(), html.as_str());
            assert!(state.source().as_str().is_empty());
            assert!(state.parsed_content.document.blocks.is_empty());
        });

        cx.run_until_parked();

        markdown_state.read_with(cx, |state, _| {
            assert!(!state.is_parsing());
            assert_eq!(state.source().as_str(), markdown.as_str());
            assert!(!state.parsed_content.document.blocks.is_empty());
        });
        html_state.read_with(cx, |state, _| {
            assert_eq!(state.source().as_str(), html.as_str());
            assert!(!state.parsed_content.document.blocks.is_empty());
        });
    }

    /// `is_parsing` is set only while a large replacement's background parse
    /// is pending.
    #[gpui::test]
    fn is_parsing_covers_only_pending_large_replacements(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("# small", cx)));
        state.read_with(cx, |state, _| assert!(!state.is_parsing()));
        state.update(cx, |state, cx| state.push_str("\n\nmore", cx));
        state.read_with(cx, |state, _| assert!(!state.is_parsing()));
        let large = "# x\n\n".repeat(MAX_SYNC_FULL_REPLACE_BYTES / 5 + 1);
        state.update(cx, |state, cx| state.set_text(&large, cx));
        state.read_with(cx, |state, _| assert!(state.is_parsing()));
        cx.run_until_parked();
        state.read_with(cx, |state, _| assert!(!state.is_parsing()));
    }

    #[gpui::test]
    fn inline_source_ranges_follow_streamed_tail_reparsing(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("中文 $a$\n\n尾 $x", cx)));
        state.update(cx, |state, cx| {
            let extensions = MarkdownExtensions::default().plugin(
                crate::text::markdown_ext::TestInlinePlugin::new("test").parse_with(|node, _| {
                    let markdown::mdast::Node::InlineMath(math) = node else {
                        return None;
                    };
                    Some(super::super::MarkdownNode::new("formula", ()).text(math.value.clone()))
                }),
            );
            state.set_markdown_extensions(Arc::new(extensions), cx);
        });
        cx.run_until_parked();
        state.update(cx, |state, cx| state.push_str("^2$ 后", cx));
        cx.run_until_parked();
        state.read_with(cx, |state, _| {
            let source = "中文 $a$\n\n尾 $x^2$ 后";
            assert_eq!(state.source().as_str(), source);
            let objects: Vec<_> = state
                .parsed_content
                .document
                .blocks
                .iter()
                .flat_map(|block| {
                    let super::super::node::BlockNode::Paragraph(paragraph) = block else {
                        panic!()
                    };
                    paragraph
                        .children
                        .iter()
                        .filter_map(|node| node.custom.as_ref())
                })
                .collect();
            assert_eq!(objects.len(), 2);
            for (object, markdown) in objects.iter().zip(["$a$", "$x^2$"]) {
                let start = source.find(markdown).unwrap();
                assert_eq!(object.source_range(), Some(start..start + markdown.len()));
                assert_eq!(object.as_markdown(), markdown);
            }
        });
    }

    #[gpui::test]
    fn async_full_replace_then_push_str_preserves_complete_source(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("old", cx)));
        cx.run_until_parked();

        let replacement = "x".repeat(MAX_SYNC_FULL_REPLACE_BYTES + 1);
        let expected = format!("{replacement} tail");
        state.update(cx, |state, cx| {
            state.set_text(&replacement, cx);
            state.push_str(" tail", cx);
        });
        cx.run_until_parked();

        state.read_with(cx, |state, _| {
            assert_eq!(state.text.as_str(), expected.as_str());
            assert_eq!(state.source().as_str(), expected.as_str());
        });
    }

    /// Push `chunk` and parse it the way the background parser would, without
    /// running the parser, returning the update it would send.
    fn push_and_parse(
        state: &Entity<TextViewState>,
        chunk: &str,
        cx: &mut TestAppContext,
    ) -> ParsedUpdate {
        let (revision, baseline) = state.update(cx, |state, cx| {
            state.push_str(chunk, cx);
            (state.revision, state.parsed_content.clone())
        });
        let options = UpdateOptions {
            revision,
            pending_text: chunk.to_string(),
            append: true,
            mode: ParseMode::Compatible,
            markdown_extensions: Arc::default(),
        };
        let extends_whole = baseline.parses_whole();
        let result = parse_content(TextViewFormat::Markdown, baseline, &options);
        ParsedUpdate::new(&options, extends_whole, result)
    }

    #[gpui::test]
    fn stream_commits_a_parse_that_a_newer_chunk_overtook(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("# Answer\n\n", cx)));
        cx.run_until_parked();

        // Chunks arriving faster than they parse always push the next chunk
        // before the previous parse lands.
        let parsed = push_and_parse(&state, "Streaming", cx);
        state.update(cx, |state, cx| {
            state.push_str(" tokens", cx);
            state.commit_parsed_update(parsed, cx);
            assert_eq!(state.source().as_str(), "# Answer\n\nStreaming");
        });

        cx.run_until_parked();
        state.read_with(cx, |state, _| {
            assert_eq!(state.source().as_str(), "# Answer\n\nStreaming tokens");
        });
    }

    #[gpui::test]
    fn a_parse_from_before_a_replacement_is_discarded(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("old", cx)));
        cx.run_until_parked();

        let parsed = push_and_parse(&state, " text", cx);
        // Large enough to parse in the background, so the replacement is not
        // committed yet when the older parse lands.
        let replacement = "x".repeat(MAX_SYNC_FULL_REPLACE_BYTES + 1);
        state.update(cx, |state, cx| {
            state.set_text(&replacement, cx);
            state.commit_parsed_update(parsed, cx);
            assert_eq!(state.source().as_str(), "old");
        });

        cx.run_until_parked();
        state.read_with(cx, |state, _| {
            assert_eq!(state.source().as_str(), replacement.as_str());
        });
    }

    #[gpui::test]
    fn html_push_str_keeps_earlier_blocks(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::html("<p>first</p>", cx)));
        cx.run_until_parked();

        state.update(cx, |state, cx| {
            state.push_str("<p>second</p>", cx);
        });
        cx.run_until_parked();

        state.read_with(cx, |state, _| {
            assert_eq!(state.source().as_str(), "<p>first</p><p>second</p>");
            let text = state
                .parsed_content
                .document
                .blocks
                .iter()
                .map(|block| block.text())
                .collect::<String>();
            assert!(text.contains("first"), "lost the first block: {text:?}");
            assert!(text.contains("second"), "lost the appended block: {text:?}");
        });
    }

    #[gpui::test]
    fn element_text_of_the_same_string_is_not_compared_again(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("", cx)));
        let revision = |cx: &mut TestAppContext| state.read_with(cx, |state, _| state.revision);
        let text = SharedString::from("hello");

        state.update(cx, |state, cx| state.set_element_text(&text, cx));
        let parsed = revision(cx);
        assert!(parsed > 0);

        // The same allocation again, and equal bytes in another allocation,
        // both leave the parsed text alone.
        state.update(cx, |state, cx| state.set_element_text(&text, cx));
        assert_eq!(revision(cx), parsed);
        let equal = SharedString::from("hello".to_string());
        state.update(cx, |state, cx| state.set_element_text(&equal, cx));
        assert_eq!(revision(cx), parsed);

        // Once the state's text moved on, the element's string is set again.
        state.update(cx, |state, cx| {
            state.push_str(" world", cx);
            state.set_element_text(&equal, cx);
        });
        state.read_with(cx, |state, _| assert_eq!(state.text.as_str(), "hello"));
    }

    #[gpui::test]
    fn set_text_then_push_str_appends_to_replaced_content(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("old", cx)));
        cx.run_until_parked();

        state.update(cx, |state, cx| {
            state.set_text("", cx);
            state.push_str("new", cx);
            state.push_str(" text", cx);
        });
        cx.run_until_parked();

        state.read_with(cx, |state, _| {
            assert_eq!(state.text.as_str(), "new text");
            assert_eq!(state.source().as_str(), "new text");
        });

        state.update(cx, |state, cx| {
            state.set_text("", cx);
        });
        cx.run_until_parked();

        state.read_with(cx, |state, _| {
            assert_eq!(state.text.as_str(), "");
            assert_eq!(state.source().as_str(), "");
        });
    }

    #[gpui::test]
    fn full_parse_coalesced_with_append_preserves_new_select_all(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("old", cx)));
        cx.run_until_parked();

        state.update(cx, |state, cx| {
            state.set_text("new", cx);
            state.push_str(" text", cx);
            state.select_all(cx);
        });
        cx.run_until_parked();

        state.read_with(cx, |state, _| {
            assert!(state.select_all);
            assert_eq!(state.selected_text().trim(), "new text");
        });
    }

    fn parsed_blocks(
        state: &Entity<TextViewState>,
        cx: &mut TestAppContext,
    ) -> Vec<(String, Option<Span>)> {
        state.read_with(cx, |state, _| {
            state
                .parsed_content
                .document
                .blocks
                .iter()
                .map(|block| (block.text(), block.span()))
                .collect()
        })
    }

    #[gpui::test]
    fn set_text_extending_markdown_appends_and_keeps_selection(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("hello", cx)));
        cx.run_until_parked();
        let revisions =
            |state: &TextViewState| (state.selection_revision, state.full_update_revision);
        let initial = state.read_with(cx, |state, _| revisions(state));

        state.update(cx, |state, cx| state.set_text("hello world", cx));
        cx.run_until_parked();
        state.read_with(cx, |state, _| {
            assert_eq!(state.source().as_str(), "hello world");
            assert_eq!(revisions(state), initial);
        });

        state.update(cx, |state, cx| state.set_text("hello", cx));
        cx.run_until_parked();
        state.read_with(cx, |state, _| {
            assert_eq!(state.source().as_str(), "hello");
            assert_ne!(state.selection_revision, initial.0);
            assert_ne!(state.full_update_revision, initial.1);
        });
    }

    #[gpui::test]
    fn set_text_streaming_markdown_matches_a_full_parse(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let streamed = cx.update(|cx| cx.new(|cx| TextViewState::markdown("# Title", cx)));
        cx.run_until_parked();

        // Chunks continue a heading, a paragraph, an inline code span, a list
        // and a fenced code block, and the text grows past the synchronous
        // parse limit.
        let filler = "word ".repeat(MAX_SYNC_FULL_REPLACE_BYTES / 5 + 1);
        let chunks = [
            "\n\nfirst para",
            "graph with `co",
            "de`\n\n- one\n",
            "- two\n\n```rust\nfn main() {",
            "}\n```\n\n",
            filler.as_str(),
            "\n\nlast",
        ];
        let full_update_revision = streamed.read_with(cx, |state, _| state.full_update_revision);
        let mut text = "# Title".to_string();
        for chunk in chunks {
            text.push_str(chunk);
            streamed.update(cx, |state, cx| state.set_text(&text, cx));
            cx.run_until_parked();
        }
        assert_eq!(
            streamed.read_with(cx, |state, _| state.full_update_revision),
            full_update_revision
        );

        let parsed = cx.update(|cx| cx.new(|cx| TextViewState::markdown(&text, cx)));
        cx.run_until_parked();

        assert_eq!(
            streamed.read_with(cx, |state, _| state.source()),
            parsed.read_with(cx, |state, _| state.source())
        );
        assert_eq!(parsed_blocks(&streamed, cx), parsed_blocks(&parsed, cx));
    }

    #[gpui::test]
    fn streaming_footnotes_matches_a_full_parse(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let streamed = cx.update(|cx| cx.new(|cx| TextViewState::markdown("Intro", cx)));
        cx.run_until_parked();

        // References stream in before their footnotes, and chunks split a
        // reference and a definition.
        let chunks = [
            " with a note[^a",
            "] and another[^b].\n\nA paragraph",
            ".\n\n[^",
            "a]: The first",
            " note.\n\n[^b]: The second note.\n\n",
            "After the notes[^a].",
        ];
        let full_update_revision = streamed.read_with(cx, |state, _| state.full_update_revision);
        let mut text = "Intro".to_string();
        for chunk in chunks {
            text.push_str(chunk);
            streamed.update(cx, |state, cx| state.set_text(&text, cx));
            cx.run_until_parked();
        }
        assert_eq!(
            streamed.read_with(cx, |state, _| state.full_update_revision),
            full_update_revision,
            "every chunk was an append"
        );

        let parsed = cx.update(|cx| cx.new(|cx| TextViewState::markdown(&text, cx)));
        cx.run_until_parked();
        assert_eq!(parsed_blocks(&streamed, cx), parsed_blocks(&parsed, cx));
        assert_eq!(
            streamed.read_with(cx, |state, _| state
                .parsed_content
                .document
                .footnotes
                .clone()),
            parsed.read_with(cx, |state, _| state
                .parsed_content
                .document
                .footnotes
                .clone())
        );
        assert_eq!(
            streamed.read_with(cx, |state, _| state.rendered_text().as_str().to_string()),
            "Intro with a note1 and another2.\nA paragraph.\nAfter the notes1.\n\
             The first note. ↩ ↩2\nThe second note. ↩\n"
        );
    }

    #[test]
    fn append_after_a_definition_matches_a_full_parse_at_each_split() {
        let parse = |text: &str| {
            parse_content_synchronously(TextViewFormat::Markdown, text, Arc::default()).unwrap()
        };
        for (prefix, chunk, independent) in [
            ("[d]: /a\n\nFirst\n\n第二段", " 字 **bold**.\n\nNext", true),
            ("[d]: /a\n\nText", "\n\nNext **paragraph**\n\nMore", true),
            ("[d]: /a\n\nText", "\n---\n\nBody", true),
            ("[d]: /a\n\nText", "\n\n~~~rs\nlet x = 0;\n~~~", true),
            ("[d]: /a\n\nText", " | B\n---|---\nx|y", true),
            ("[d]: /a\n\n- item\n\nText", " after list", false),
            ("[^f]: note\n\nText", " in a document with footnotes", false),
            ("[d]: /a\r\n\r\nText", " with `code`", true),
            ("[d]: /a\n\nText", "  \n\nmore", true),
            ("[d]: /a\n\nSee [the", " docs][d]", false),
            ("[d]: /a\n\nText", " and ![x][d]", false),
            ("[d]: /a\n\n[d]: /b\n\nText", "\n\nRead [d].", false),
            ("[a]: /x\n\nSee [b].\n\nTail", "\n\n[b]: /y", false),
            ("[d]: /a\n\nText", "\n\n[^f]: note\n\n[^f]", false),
            ("[d]: /a\n\n<div align=\"right\">\n\nText", " more", false),
        ] {
            let old = parse(prefix);
            let mut successive = old.clone();
            let mut previous = 0;
            for end in chunk
                .char_indices()
                .map(|(i, _)| i)
                .skip(1)
                .chain([chunk.len()])
            {
                let options = UpdateOptions {
                    revision: 1,
                    pending_text: chunk[..end].into(),
                    append: true,
                    mode: ParseMode::Compatible,
                    markdown_extensions: Arc::default(),
                };
                if end == chunk.len() {
                    assert_eq!(
                        old.independent_link_tail(&options),
                        independent,
                        "{prefix:?}"
                    );
                }
                let appended =
                    parse_content(TextViewFormat::Markdown, old.clone(), &options).unwrap();
                let full = parse(&format!("{}{}", prefix, &chunk[..end]));
                assert!(appended == full, "{prefix:?} + {:?}", &chunk[..end]);
                let step = UpdateOptions {
                    pending_text: chunk[previous..end].into(),
                    ..options
                };
                successive = parse_content(TextViewFormat::Markdown, successive, &step).unwrap();
                assert!(
                    successive == full,
                    "streaming {prefix:?} + {:?}",
                    &chunk[..end]
                );
                previous = end;
            }
        }
    }

    #[gpui::test]
    fn streaming_link_definitions_matches_a_full_parse(cx: &mut TestAppContext) {
        cx.update(crate::init);

        for (first, chunks) in [
            // The definition comes after the reference, split in its URL.
            (
                "See [the docs][d].\n\nMore",
                &[" text.\n\n", "[d]: https://exa", "mple.com/guide"][..],
            ),
            // The definition comes before the reference.
            (
                "[d]: https://example.com/guide\n\nText",
                &[" first.\n\nSee [the", " docs][d]."][..],
            ),
            // What looked like a definition turns out to be a paragraph.
            (
                "See [the docs][d].\n\n[d]: https://example.com",
                &[" is where", " they are."][..],
            ),
        ] {
            let streamed = cx.update(|cx| cx.new(|cx| TextViewState::markdown(first, cx)));
            cx.run_until_parked();
            let mut text = first.to_string();
            for chunk in chunks {
                text.push_str(chunk);
                streamed.update(cx, |state, cx| state.push_str(chunk, cx));
                cx.run_until_parked();
            }

            let parsed = cx.update(|cx| cx.new(|cx| TextViewState::markdown(&text, cx)));
            cx.run_until_parked();
            assert_eq!(
                parsed_blocks(&streamed, cx),
                parsed_blocks(&parsed, cx),
                "{text}"
            );
            let link_refs = |state: &Entity<TextViewState>, cx: &mut TestAppContext| {
                state.read_with(cx, |state, _| state.parsed_content.link_refs.clone())
            };
            assert!(
                link_refs(&streamed, cx) == link_refs(&parsed, cx),
                "{text}: the definitions differ"
            );
        }
    }

    #[gpui::test]
    fn a_copied_reference_link_has_the_address_it_points_to(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let source =
            "See [the docs][Guide] or [this].\n\n[this]: /here 'Here'\n[guide]: https://exa";
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown(source, cx)));
        cx.run_until_parked();
        let copied = |cx: &mut TestAppContext| {
            state.read_with(cx, |state, _| {
                state.parsed_content.document.blocks[0].to_markdown()
            })
        };
        assert_eq!(
            copied(cx),
            "See [the docs](https://exa) or [this](/here \"Here\")."
        );

        // The rest of the definition arrives after the link was parsed.
        state.update(cx, |state, cx| state.push_str("mple.com", cx));
        cx.run_until_parked();
        assert_eq!(
            copied(cx),
            "See [the docs](https://example.com) or [this](/here \"Here\")."
        );
    }

    /// A definition arrives over several updates, each of which gives every
    /// link to it another address. What is drawn stays the same, so the
    /// blocks keep what was laid out for them.
    #[gpui::test]
    fn an_arriving_definition_keeps_the_blocks_that_refer_to_it(cx: &mut TestAppContext) {
        use crate::text::inline::InlineState;

        cx.update(crate::init);
        let source = "\
# A [heading][g]

See [the docs][g] and [![alt](a.png)][g].

> - in a [list][g]

| a |
|---|
| [cell][g] |

<div align=center>

A [centered][g] one.

</div>

[g]: https://e";
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown(source, cx)));
        cx.run_until_parked();
        let states = |cx: &mut TestAppContext| {
            fn collect(block: &BlockNode, states: &mut Vec<Arc<Mutex<InlineState>>>) {
                match block {
                    BlockNode::Paragraph(paragraph)
                    | BlockNode::Heading {
                        children: paragraph,
                        ..
                    } => states.push(paragraph.state.clone()),
                    BlockNode::Root { children, .. }
                    | BlockNode::Blockquote { children, .. }
                    | BlockNode::List { children, .. }
                    | BlockNode::ListItem { children, .. } => {
                        children.iter().for_each(|child| collect(child, states))
                    }
                    BlockNode::Table(table) => states.extend(
                        (table.children.iter().flat_map(|row| &row.children))
                            .map(|cell| cell.children.state.clone()),
                    ),
                    _ => {}
                }
            }
            state.read_with(cx, |state, _| {
                let mut states = Vec::new();
                for block in state.parsed_content.document.blocks.iter() {
                    collect(block, &mut states);
                }
                states
            })
        };

        let table_actions = |cx: &mut TestAppContext| {
            state.read_with(cx, |state, _| {
                let table = |block: &BlockNode| match block {
                    BlockNode::Table(table) => Some(table.cached_table_data().markdown.clone()),
                    _ => None,
                };
                (state.parsed_content.document.blocks.iter())
                    .find_map(table)
                    .unwrap()
            })
        };

        // The first append follows a synchronous parse, whose blocks the
        // background parser never had.
        state.update(cx, |state, cx| state.push_str("xam", cx));
        cx.run_until_parked();
        let before = states(cx);
        assert_eq!(before.len(), 6);
        assert!(table_actions(cx).contains("(https://exam)"));
        for chunk in ["ple", ".com", " 'Title'"] {
            state.update(cx, |state, cx| state.push_str(chunk, cx));
            cx.run_until_parked();
        }

        let after = states(cx);
        assert_eq!(after.len(), before.len());
        assert!(before.iter().zip(&after).all(|(a, b)| Arc::ptr_eq(a, b)));
        assert!(table_actions(cx).contains("(https://example.com \"Title\")"));
        assert_eq!(
            state.read_with(cx, |state, _| state.parsed_content.document.to_markdown()),
            {
                let whole = format!("{source}xample.com 'Title'");
                let whole = cx.update(|cx| cx.new(|cx| TextViewState::markdown(&whole, cx)));
                cx.run_until_parked();
                whole.read_with(cx, |whole, _| whole.parsed_content.document.to_markdown())
            }
        );

        // Text that makes the definition a paragraph again takes the links back.
        state.update(cx, |state, cx| state.push_str(" more", cx));
        cx.run_until_parked();
        assert!(!Arc::ptr_eq(&before[0], &states(cx)[0]));
    }

    #[gpui::test]
    fn an_append_to_footnotes_keeps_the_blocks_it_left_unchanged(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| {
            cx.new(|cx| TextViewState::markdown("First[^n].\n\nSecond.\n\n[^n]: Note.", cx))
        });
        cx.run_until_parked();
        let first_state = |cx: &mut TestAppContext| {
            state.read_with(cx, |state, _| {
                match &state.parsed_content.document.blocks[0] {
                    BlockNode::Paragraph(paragraph) => paragraph.state.clone(),
                    block => panic!("expected a paragraph, got {block:#?}"),
                }
            })
        };

        // The first append follows a synchronous parse, whose blocks the
        // background parser never had, so only the second shows the kept
        // ones.
        state.update(cx, |state, cx| state.push_str("\n\nThird", cx));
        cx.run_until_parked();
        let before = first_state(cx);
        state.update(cx, |state, cx| state.push_str("[^n].", cx));
        cx.run_until_parked();

        assert!(Arc::ptr_eq(&before, &first_state(cx)));
        assert_eq!(
            state.read_with(cx, |state, _| state.rendered_text().as_str().to_string()),
            "First1.\nSecond.\nThird1.\nNote. ↩ ↩2\n"
        );
    }

    #[gpui::test]
    fn set_text_extending_html_parses_it_again(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let streamed = cx.update(|cx| cx.new(|cx| TextViewState::html("<ul><li>a</li>", cx)));
        cx.run_until_parked();

        let text = "<ul><li>a</li><li>b</li></ul>";
        streamed.update(cx, |state, cx| state.set_text(text, cx));
        cx.run_until_parked();
        assert_ne!(
            streamed.read_with(cx, |state, _| state.full_update_revision),
            0
        );

        let parsed = cx.update(|cx| cx.new(|cx| TextViewState::html(text, cx)));
        cx.run_until_parked();
        assert_eq!(parsed_blocks(&streamed, cx), parsed_blocks(&parsed, cx));
    }

    #[gpui::test]
    fn set_text_extending_after_a_parse_error_parses_it_again(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("hello", cx)));
        cx.run_until_parked();

        let full_update_revision = state.read_with(cx, |state, _| state.full_update_revision);

        state.update(cx, |state, cx| {
            state.parsed_error = Some("failed".into());
            state.set_text("hello world", cx);
        });
        cx.run_until_parked();

        state.read_with(cx, |state, _| {
            assert!(state.parsed_error.is_none());
            assert_ne!(state.full_update_revision, full_update_revision);
            assert_eq!(state.source().as_str(), "hello world");
        });
    }

    #[test]
    fn update_options_merge_keeps_latest_full_text() {
        let mut options = UpdateOptions {
            revision: 1,
            pending_text: "old".to_string(),
            append: true,
            mode: ParseMode::Compatible,
            markdown_extensions: Arc::default(),
        };

        options.merge(UpdateOptions {
            revision: 2,
            pending_text: "new".to_string(),
            append: false,
            mode: ParseMode::BaselineAck,
            markdown_extensions: Arc::default(),
        });
        options.merge(UpdateOptions {
            revision: 3,
            pending_text: " text".to_string(),
            append: true,
            mode: ParseMode::Compatible,
            markdown_extensions: Arc::default(),
        });

        assert_eq!(options.revision, 3);
        assert_eq!(options.pending_text, "new text");
        assert!(!options.append);
    }

    #[test]
    fn append_merged_into_async_replace_remains_a_replacement() {
        let mut options = UpdateOptions {
            revision: 1,
            pending_text: "new".to_string(),
            append: false,
            mode: ParseMode::Replace,
            markdown_extensions: Arc::default(),
        };

        options.merge(UpdateOptions {
            revision: 2,
            pending_text: " text".to_string(),
            append: true,
            mode: ParseMode::Compatible,
            markdown_extensions: Arc::default(),
        });

        assert_eq!(options.revision, 2);
        assert_eq!(options.pending_text, "new text");
        assert!(!options.append);
        assert_eq!(options.mode, ParseMode::Replace);
    }

    #[test]
    fn update_future_yields_before_coalescing_all_queued_updates() {
        let (tx, rx) = unbounded::<UpdateOptions>();
        let (tx_result, rx_result) = unbounded::<ParsedUpdate>();
        let total_updates = 128;

        for revision in 1..=total_updates {
            tx.try_send(UpdateOptions {
                revision,
                pending_text: format!("{revision}\n"),
                append: revision != 1,
                mode: if revision == 1 {
                    ParseMode::BaselineAck
                } else {
                    ParseMode::Compatible
                },
                markdown_extensions: Arc::default(),
            })
            .unwrap();
        }

        let mut future = Box::pin(UpdateFuture::new(TextViewFormat::Markdown, rx, tx_result));
        let waker = futures::task::noop_waker();
        let mut task_cx = std::task::Context::from_waker(&waker);

        assert!(matches!(
            std::future::Future::poll(future.as_mut(), &mut task_cx),
            Poll::Pending
        ));
        let parsed_update = rx_result.try_recv().expect("parse result");

        assert!(
            parsed_update.revision < total_updates,
            "single poll coalesced every queued update through revision {}",
            parsed_update.revision
        );

        assert!(matches!(
            std::future::Future::poll(future.as_mut(), &mut task_cx),
            Poll::Pending
        ));
        let parsed_update = rx_result.try_recv().expect("next parse result");
        assert_eq!(parsed_update.revision, total_updates);
    }

    #[gpui::test]
    fn select_all_returns_rendered_text(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("**quick** value", cx)));
        cx.run_until_parked();

        state.update(cx, |state, cx| {
            state.select_all(cx);
        });

        state.read_with(cx, |state, _| {
            assert!(state.has_view_selection());
            assert_eq!(state.selected_text().trim(), "quick value");
        });

        state.update(cx, |state, cx| {
            state.clear_selection(cx);
        });

        state.read_with(cx, |state, _| {
            assert!(!state.has_view_selection());
            assert_eq!(state.selected_text(), "");
        });
    }

    /// A screen reader reads the rendered body, not the Markdown source, and
    /// reads text set or streamed in once its parse lands.
    #[gpui::test]
    fn accessibility_text_follows_the_rendered_text(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("Hello **world**", cx)));
        cx.run_until_parked();
        let runs = |state: &Entity<TextViewState>, cx: &mut TestAppContext| {
            state.update(cx, |state, _| state.accessibility_text_runs(1.).unwrap())
        };

        let first = runs(&state, cx);
        assert_eq!(first.text().trim_end(), "Hello world");
        assert_eq!(first.selection(), None);
        // An unchanged document reuses its runs.
        assert!(Rc::ptr_eq(&first, &runs(&state, cx)));

        state.update(cx, |state, cx| state.push_str("\n\n- item", cx));
        cx.run_until_parked();
        assert_eq!(runs(&state, cx).text().trim_end(), "Hello world\nitem");

        state.update(cx, |state, cx| state.set_text("Other", cx));
        cx.run_until_parked();
        assert_eq!(runs(&state, cx).text().trim_end(), "Other");

        state.update(cx, |state, cx| state.select_all(cx));
        let selected = runs(&state, cx);
        assert_eq!(
            selected.selection(),
            Some((0, selected.text().chars().count()))
        );
    }

    #[gpui::test]
    fn select_all_in_source_format_returns_source(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let markdown = "**quick** value";
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown(markdown, cx)));
        cx.run_until_parked();

        state.update(cx, |state, cx| state.select_all(cx));

        // The default (plain) mode strips the markup.
        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_text().trim(), "quick value");
        });

        state.update(cx, |state, cx| {
            state.set_selection_format(SelectionFormat::Source, cx)
        });

        // Source mode yields the whole source verbatim.
        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_text().trim(), markdown);
        });
    }

    #[gpui::test]
    fn selected_source_range_returns_full_markdown_source_for_select_all(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let markdown = "**quick** value";
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown(markdown, cx)));
        cx.run_until_parked();

        state.update(cx, |state, cx| state.select_all(cx));

        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_source_range(), Some(0..markdown.len()));
        });
    }

    #[gpui::test]
    fn selected_source_range_returns_none_for_html(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::html("<b>quick</b>", cx)));
        cx.run_until_parked();

        state.update(cx, |state, cx| state.select_all(cx));

        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_source_range(), None);
        });
    }

    #[test]
    fn selected_source_range_keeps_global_offsets_after_incremental_tail_parse() {
        let options = UpdateOptions {
            revision: 1,
            pending_text: "first\n\nsecond".to_string(),
            append: false,
            mode: ParseMode::Replace,
            markdown_extensions: Arc::default(),
        };
        let content = parse_content(TextViewFormat::Markdown, ParsedContent::default(), &options)
            .expect("initial parse");
        let content = parse_content(
            TextViewFormat::Markdown,
            content,
            &UpdateOptions {
                revision: 2,
                pending_text: "\n\n**écho**".to_string(),
                append: true,
                mode: ParseMode::Compatible,
                markdown_extensions: Arc::default(),
            },
        )
        .expect("incremental parse");
        let BlockNode::Paragraph(paragraph) = &content.document.blocks[2] else {
            panic!("expected appended paragraph");
        };
        let mut state = paragraph.state.lock().unwrap();
        state.set_text(paragraph.text().into());
        state.selection = Some((0.."écho".len()).into());
        drop(state);

        assert_eq!(content.document.selected_source_range(), Some(17..22));
    }

    #[test]
    fn streamed_ordered_list_continuation_preserves_start() {
        let initial = parse_content(
            TextViewFormat::Markdown,
            ParsedContent::default(),
            &UpdateOptions {
                revision: 1,
                pending_text: "3. three".to_string(),
                append: false,
                mode: ParseMode::Replace,
                markdown_extensions: Arc::default(),
            },
        )
        .expect("initial list parse");
        let continued = parse_content(
            TextViewFormat::Markdown,
            initial,
            &UpdateOptions {
                revision: 2,
                pending_text: "\n4. four".to_string(),
                append: true,
                mode: ParseMode::Compatible,
                markdown_extensions: Arc::default(),
            },
        )
        .expect("streamed list continuation parse");

        let BlockNode::List {
            start, children, ..
        } = &continued.document.blocks[0]
        else {
            panic!("expected streamed ordered list");
        };
        assert_eq!(*start, Some(3));
        assert_eq!(children.len(), 2);
    }

    #[gpui::test]
    fn parser_revision_reparses_same_name_inline_configuration(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("@member", cx)));
        for (revision, label) in [(1, "Alice"), (2, "Bob")] {
            let extensions = MarkdownExtensions::default()
                .parser_revision(revision)
                .plugin(
                    crate::text::markdown_ext::TestInlinePlugin::new("test").parse_with(
                        move |node, _| {
                            matches!(node, markdown::mdast::Node::Text(_))
                                .then(|| MarkdownNode::new("mention", label).text(label))
                        },
                    ),
                );
            state.update(cx, |state, cx| {
                state.set_markdown_extensions(Arc::new(extensions), cx)
            });
            cx.run_until_parked();
            state.read_with(cx, |state, _| {
                let node::BlockNode::Paragraph(paragraph) =
                    &state.parsed_content.document.blocks[0]
                else {
                    panic!()
                };
                assert_eq!(
                    paragraph.children[0].custom.as_ref().unwrap().as_text(),
                    label
                );
            });
        }
    }

    /// Link definitions travel with the parsed content so the render context
    /// resolves reference links, and appends keep the ones already parsed.
    #[gpui::test]
    fn parsed_content_keeps_link_definitions(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("see [a][first]", cx)));
        cx.run_until_parked();
        state.read_with(cx, |state, _| {
            assert!(
                state.parsed_content.link_refs.is_none(),
                "no definition was written yet"
            );
        });

        state.update(cx, |state, cx| {
            state.push_str("\n\n[first]: https://first.example", cx)
        });
        cx.run_until_parked();
        let url = |state: &TextViewState, identifier: &str| {
            state
                .parsed_content
                .link_refs
                .as_ref()?
                .get(identifier)
                .map(|link| link.url.to_string())
        };
        state.read_with(cx, |state, _| {
            assert_eq!(
                url(state, "first"),
                Some("https://first.example".to_string())
            );
        });

        state.update(cx, |state, cx| {
            state.push_str("\n\n[second]: https://second.example", cx)
        });
        cx.run_until_parked();
        state.read_with(cx, |state, _| {
            assert_eq!(
                url(state, "first"),
                Some("https://first.example".to_string()),
                "an append kept the definitions parsed before it"
            );
            assert_eq!(
                url(state, "second"),
                Some("https://second.example".to_string())
            );
        });

        state.update(cx, |state, cx| {
            state.push_str("\n\n[first]: https://redefined.example", cx)
        });
        cx.run_until_parked();
        state.read_with(cx, |state, _| {
            assert_eq!(
                url(state, "first"),
                Some("https://first.example".to_string()),
                "a later definition did not replace the first"
            );
        });
    }

    #[gpui::test]
    fn set_markdown_extensions_reparses_existing_text(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("$TSLA.US", cx)));
        cx.run_until_parked();

        let extensions = MarkdownExtensions::default().block_parser(|node, cx| {
            let markdown::mdast::Node::Paragraph(paragraph) = node else {
                return None;
            };
            let [markdown::mdast::Node::Text(text)] = paragraph.children.as_slice() else {
                return None;
            };
            let symbol = text.value.strip_prefix('$')?.to_string();
            let node_text = format!("${symbol}");

            Some(
                MarkdownNode::new("ticker", symbol)
                    .text(node_text)
                    .markdown(cx.node_source(node).unwrap_or_default()),
            )
        });

        state.update(cx, |state, cx| {
            state.set_markdown_extensions(Arc::new(extensions), cx);
        });
        cx.run_until_parked();

        state.read_with(cx, |state, _| {
            let node::BlockNode::Custom { node, .. } = &state.parsed_content.document.blocks[0]
            else {
                panic!("expected custom markdown node");
            };
            assert_eq!(node.name(), "ticker");
            assert_eq!(node.data::<String>().map(String::as_str), Some("TSLA.US"));
        });
    }

    mod range_highlights {
        use std::ops::Range;

        use gpui::{Entity, TestAppContext};

        use super::super::*;
        use crate::text::stream_fade::TextLeafKey;

        fn state(markdown: &str, cx: &mut TestAppContext) -> Entity<TextViewState> {
            cx.update(crate::init);
            let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown(markdown, cx)));
            cx.run_until_parked();
            state
        }

        fn highlight(range: Range<usize>) -> RangeHighlight {
            RangeHighlight::new(range, gpui::hsla(0.15, 1., 0.5, 0.4))
        }

        /// Highlights `ranges` of the current rendered text.
        fn set(
            state: &Entity<TextViewState>,
            ranges: impl IntoIterator<Item = Range<usize>>,
            cx: &mut TestAppContext,
        ) -> Result<(), RangeHighlightError> {
            state.update(cx, |state, cx| {
                state.set_range_highlights(ranges.into_iter().map(highlight), cx)
            })
        }

        /// The ranges leaf `key` paints, in its own byte space.
        fn painted(
            state: &Entity<TextViewState>,
            key: TextLeafKey,
            cx: &mut TestAppContext,
        ) -> Vec<Range<usize>> {
            state.read_with(cx, |state, _| {
                state.range_highlights.as_ref().map_or(Vec::new(), |frame| {
                    frame
                        .backgrounds(key)
                        .iter()
                        .map(|(range, _)| range.clone())
                        .collect()
                })
            })
        }

        fn has_highlights(state: &Entity<TextViewState>, cx: &mut TestAppContext) -> bool {
            state.read_with(cx, |state, _| state.range_highlights.is_some())
        }

        #[gpui::test]
        fn rendered_text_is_the_plain_copy_text(cx: &mut TestAppContext) {
            let state = state(
                "# Title\n\nhello **world** \\*\n\n- item\n\n| a | b |\n|---|---|\n| c | d |\n\n```\nlet x\n```",
                cx,
            );
            state.read_with(cx, |state, _| {
                assert_eq!(
                    state.rendered_text().as_str(),
                    "Title\nhello world *\nitem\na b\nc d\n\nlet x\n"
                );
            });
        }

        #[gpui::test]
        fn a_match_across_marks_paints_in_its_paragraph(cx: &mut TestAppContext) {
            let state = state("hello **world**", cx);
            set(&state, [0.."hello world".len()], cx).unwrap();
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..11]);
        }

        #[gpui::test]
        fn repeated_text_maps_to_the_occurrence_addressed(cx: &mut TestAppContext) {
            let state = state("foo\n\nfoo", cx);
            let second = state.read_with(cx, |state, _| {
                state.rendered_text().as_str().rfind("foo").unwrap()
            });
            set(&state, [second..second + 3], cx).unwrap();
            assert!(painted(&state, TextLeafKey::block(0), cx).is_empty());
            assert_eq!(painted(&state, TextLeafKey::block(5), cx), [0..3]);
        }

        #[gpui::test]
        fn a_range_across_blocks_skips_the_separator(cx: &mut TestAppContext) {
            let state = state("ab\n\ncd", cx);
            // "ab\ncd\n": 1..4 is "b\nc".
            set(&state, [1..4], cx).unwrap();
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [1..2]);
            assert_eq!(painted(&state, TextLeafKey::block(4), cx), [0..1]);
        }

        #[gpui::test]
        fn table_cells_and_code_blocks_are_leaves(cx: &mut TestAppContext) {
            let state = state("| a | b |\n|---|---|\n| c | d |\n\n```\nlet x\n```", cx);
            // "a b\nc d\n\nlet x\n"
            set(&state, [0..3, 6..7, 9..12], cx).unwrap();
            assert_eq!(painted(&state, TextLeafKey::table_cell(0, 0), cx), [0..1]);
            assert_eq!(painted(&state, TextLeafKey::table_cell(0, 1), cx), [0..1]);
            assert_eq!(painted(&state, TextLeafKey::table_cell(0, 3), cx), [0..1]);
            let code_start = "| a | b |\n|---|---|\n| c | d |\n\n".len();
            assert_eq!(painted(&state, TextLeafKey::block(code_start), cx), [0..3]);
        }

        #[gpui::test]
        fn invalid_ranges_reject_the_whole_set(cx: &mut TestAppContext) {
            let state = state("中文\n\nab", cx);
            // "中文\nab\n"
            set(&state, [0.."中".len()], cx).unwrap();
            let invalid = [Range { start: 6, end: 3 }, 0..1, 0..100];
            for range in invalid {
                assert_eq!(
                    set(&state, [0..3, range.clone()], cx),
                    Err(RangeHighlightError::InvalidRange(1)),
                    "{range:?}"
                );
            }
            // The rejected sets left the earlier highlight in place.
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..3]);
        }

        #[gpui::test]
        fn text_outside_every_block_is_left_unpainted(cx: &mut TestAppContext) {
            let source = "foo one\n\n<div>foo two</div>\n\n| foo | x |\n|---|---|\n\nfoo three";
            let state = state(source, cx);
            let text = state.read_with(cx, |state, _| state.rendered_text().as_str().to_string());
            // Every "foo" and " ", an empty range, and the separator after the
            // first block: the HTML block's text and the separators are not
            // any block's text, so they paint nothing, but nothing fails.
            let ranges = text
                .match_indices("foo")
                .chain(text.match_indices(' '))
                .map(|(start, found)| start..start + found.len())
                .chain([3..3, 7..8])
                .collect::<Vec<_>>();
            set(&state, ranges, cx).unwrap();
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..3, 3..4]);
            let table = source.find("| foo").unwrap();
            assert_eq!(
                painted(&state, TextLeafKey::table_cell(table, 0), cx),
                [0..3]
            );
            let last = source.find("foo three").unwrap();
            assert_eq!(painted(&state, TextLeafKey::block(last), cx), [0..3, 3..4]);
        }

        #[gpui::test]
        fn a_later_highlight_paints_over_an_earlier_one(cx: &mut TestAppContext) {
            let state = state("abcdef", cx);
            set(&state, [0..6, 2..3], cx).unwrap();
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..6, 2..3]);
        }

        #[gpui::test]
        fn html_text_is_unsupported(cx: &mut TestAppContext) {
            let html = cx.update(|cx| cx.new(|cx| TextViewState::html("<p>one</p>", cx)));
            cx.run_until_parked();
            html.update(cx, |html, cx| {
                assert_eq!(
                    html.set_range_highlights([highlight(0..3)], cx),
                    Err(RangeHighlightError::Unsupported)
                );
            });
        }

        #[gpui::test]
        fn inline_objects_are_skipped(cx: &mut TestAppContext) {
            let state = state("x $a$ y", cx);
            state.update(cx, |state, cx| {
                let extensions = MarkdownExtensions::default().plugin(
                    crate::text::markdown_ext::TestInlinePlugin::new("test").parse_with(
                        |node, _| {
                            let markdown::mdast::Node::InlineMath(math) = node else {
                                return None;
                            };
                            Some(
                                crate::text::MarkdownNode::new("formula", ())
                                    .text(math.value.clone()),
                            )
                        },
                    ),
                );
                state.set_markdown_extensions(Arc::new(extensions), cx);
            });
            cx.run_until_parked();
            // "x a y\n", where "a" is the formula.
            set(&state, [2..3], cx).unwrap();
            assert!(painted(&state, TextLeafKey::block(0), cx).is_empty());
            set(&state, [0..5], cx).unwrap();
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..2, 3..5]);
        }

        #[gpui::test]
        fn push_str_keeps_earlier_blocks_and_clips_the_changed_tail(cx: &mut TestAppContext) {
            let state = state("first\n\na **b", cx);
            // "first\na **b\n"
            set(&state, [0..5, 6..11], cx).unwrap();

            // Closing the emphasis renders the tail as "a bc".
            state.update(cx, |state, cx| state.push_str("c**", cx));
            cx.run_until_parked();

            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..5]);
            assert_eq!(painted(&state, TextLeafKey::block(7), cx), [0..2]);
        }

        #[gpui::test]
        fn push_str_keeps_a_block_whose_text_is_unchanged(cx: &mut TestAppContext) {
            let state = state("first\n\nsecond", cx);
            set(&state, [6..12], cx).unwrap();
            // A setext underline turns the paragraph into a heading at the
            // same source start, rendering the same text.
            state.update(cx, |state, cx| state.push_str("\n===", cx));
            cx.run_until_parked();
            assert_eq!(painted(&state, TextLeafKey::block(7), cx), [0..6]);
        }

        #[gpui::test]
        fn push_str_drops_highlights_of_a_leaf_that_is_gone(cx: &mut TestAppContext) {
            let state = state("first\n\n| a |", cx);
            set(&state, [0..5, 6..11], cx).unwrap();
            // A delimiter row turns the paragraph into a table, whose text
            // lives in cells instead.
            state.update(cx, |state, cx| state.push_str("\n|---|", cx));
            cx.run_until_parked();
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..5]);
            assert!(painted(&state, TextLeafKey::block(7), cx).is_empty());
            assert!(painted(&state, TextLeafKey::table_cell(7, 0), cx).is_empty());
        }

        #[gpui::test]
        fn replacing_text_drops_highlights_only_where_it_changed(cx: &mut TestAppContext) {
            let state = state("first\n\nsecond", cx);
            set(&state, [0..5, 6..12], cx).unwrap();
            state.update(cx, |state, cx| state.set_text("first\n\nchanged", cx));
            cx.run_until_parked();
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..5]);
            assert!(painted(&state, TextLeafKey::block(7), cx).is_empty());

            let large = "x".repeat(MAX_SYNC_FULL_REPLACE_BYTES + 1);
            state.update(cx, |state, cx| state.set_text(&large, cx));
            cx.run_until_parked();
            assert!(!has_highlights(&state, cx));
        }

        #[gpui::test]
        fn a_highlight_follows_its_block_past_an_earlier_edit(cx: &mut TestAppContext) {
            let state = state("foo\n\nbar\n\nbar", cx);
            // "foo\nbar\nbar\n": the first "bar", in the block at source 5.
            set(&state, [4..7], cx).unwrap();
            // Deleting "foo" moves that "bar" to 0, and the second one to 5.
            state.update(cx, |state, cx| state.set_text("bar\n\nbar", cx));
            cx.run_until_parked();
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..3]);
            assert!(painted(&state, TextLeafKey::block(5), cx).is_empty());

            let state = self::state("ERROR a\n\nERROR b\n\nERROR c", cx);
            set(&state, [8..15], cx).unwrap();
            state.update(cx, |state, cx| state.set_text("ERROR b\n\nERROR c", cx));
            cx.run_until_parked();
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..7]);
            assert!(painted(&state, TextLeafKey::block(9), cx).is_empty());
        }

        #[gpui::test]
        fn appending_a_copy_of_the_last_block_keeps_the_highlight_on_it(cx: &mut TestAppContext) {
            let state = state("a\n\nfoo", cx);
            // "a\nfoo\n"
            set(&state, [2..5], cx).unwrap();
            state.update(cx, |state, cx| state.set_text("a\n\nfoo\n\nfoo", cx));
            cx.run_until_parked();
            assert_eq!(painted(&state, TextLeafKey::block(3), cx), [0..3]);
            assert!(painted(&state, TextLeafKey::block(8), cx).is_empty());
        }

        #[gpui::test]
        fn deleting_a_table_row_drops_highlights_in_the_rows_it_moves(cx: &mut TestAppContext) {
            let table = "| a | b |\n|---|---|\n| x | 1 |\n| x | 2 |";
            let without_middle_row = "| a | b |\n|---|---|\n| x | 2 |";
            // "a b\nx 1\nx 2\n\n": the last row's cells, then the middle
            // row's "x".
            for ranges in [vec![8..9, 10..11], vec![4..5]] {
                let state = state(table, cx);
                set(&state, [0..1].into_iter().chain(ranges), cx).unwrap();
                state.update(cx, |state, cx| state.set_text(without_middle_row, cx));
                cx.run_until_parked();
                assert_eq!(painted(&state, TextLeafKey::table_cell(0, 0), cx), [0..1]);
                for cell in 1..4 {
                    assert!(
                        painted(&state, TextLeafKey::table_cell(0, cell), cx).is_empty(),
                        "cell {cell}"
                    );
                }
            }
        }

        #[gpui::test]
        fn streaming_table_rows_keeps_the_highlights_of_earlier_rows(cx: &mut TestAppContext) {
            let state = state("| a | b |\n|---|---|\n| x | 1 |", cx);
            // "a b\nx 1\n\n"
            set(&state, [0..1, 4..5], cx).unwrap();
            state.update(cx, |state, cx| {
                state.set_text("| a | b |\n|---|---|\n| x | 1 |\n| y | 2 |", cx)
            });
            cx.run_until_parked();
            assert_eq!(painted(&state, TextLeafKey::table_cell(0, 0), cx), [0..1]);
            assert_eq!(painted(&state, TextLeafKey::table_cell(0, 2), cx), [0..1]);
        }

        #[gpui::test]
        fn an_edit_in_an_earlier_block_keeps_later_highlights(cx: &mut TestAppContext) {
            let state = state("one\n\ntwo", cx);
            set(&state, [0..3, 4..7], cx).unwrap();
            state.update(cx, |state, cx| state.set_text("one!\n\ntwo", cx));
            cx.run_until_parked();
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..3]);
            assert_eq!(painted(&state, TextLeafKey::block(6), cx), [0..3]);
        }

        #[gpui::test]
        fn an_append_after_a_full_update_compares_every_block(cx: &mut TestAppContext) {
            let state = state("first\n\nsecond", cx);
            set(&state, [0..5], cx).unwrap();
            // An append result whose baseline was a full update that has not
            // been committed: its earlier blocks are not the current ones.
            let options = UpdateOptions {
                revision: 0,
                pending_text: "FIRST\n\nsecond".to_string(),
                append: false,
                mode: ParseMode::Replace,
                markdown_extensions: Arc::default(),
            };
            let new = parse_content(TextViewFormat::Markdown, ParsedContent::default(), &options)
                .unwrap()
                .document;
            state.update(cx, |state, _| {
                state.full_update_revision = state.committed_revision + 1;
                let revision = state.committed_revision + 2;
                state.reconcile_range_highlights(&new, revision, true);
            });
            assert!(!has_highlights(&state, cx));
        }

        #[gpui::test]
        fn streaming_through_set_text_keeps_highlights(cx: &mut TestAppContext) {
            let state = state("first\n\nsec", cx);
            // "first\nsec\n"
            set(&state, [0..5, 6..9], cx).unwrap();
            state.update(cx, |state, cx| state.set_text("first\n\nsecond", cx));
            cx.run_until_parked();
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..5]);
            assert_eq!(painted(&state, TextLeafKey::block(7), cx), [0..3]);
        }

        #[gpui::test]
        fn a_full_parse_merged_with_an_append_compares_every_block(cx: &mut TestAppContext) {
            let state = state("", cx);
            // The small text is committed at once, and its background parse
            // merges with the append into one full parse, in which the
            // definition turns the earlier `[foo]` into the link text `foo`.
            state.update(cx, |state, cx| {
                state.set_text("[foo] and some text\n\nmore", cx);
                let text = state.rendered_text();
                let some = text.as_str().find("some").unwrap();
                state
                    .set_range_highlights([highlight(some..some + 4)], cx)
                    .unwrap();
                state.push_str("\n\n[foo]: https://example.com", cx);
            });
            cx.run_until_parked();
            state.read_with(cx, |state, _| {
                assert!(state.rendered_text().as_str().starts_with("foo and some"));
            });
            assert!(painted(&state, TextLeafKey::block(0), cx).is_empty());
        }

        #[gpui::test]
        fn a_full_update_before_an_append_drops_replaced_highlights(cx: &mut TestAppContext) {
            let state = state("first", cx);
            set(&state, [0..5], cx).unwrap();
            let large = "x".repeat(MAX_SYNC_FULL_REPLACE_BYTES + 1);
            state.update(cx, |state, cx| {
                state.set_text(&large, cx);
                state.push_str(" tail", cx);
            });
            cx.run_until_parked();
            assert!(!has_highlights(&state, cx));
        }

        #[gpui::test]
        fn reparsing_unchanged_text_keeps_highlights(cx: &mut TestAppContext) {
            let state = state("first", cx);
            set(&state, [0..5], cx).unwrap();
            state.update(cx, |state, cx| {
                state.set_markdown_extensions(
                    Arc::new(MarkdownExtensions::default().parser_revision(1)),
                    cx,
                )
            });
            cx.run_until_parked();
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..5]);
        }

        pub(super) struct Root {
            pub(super) state: Entity<TextViewState>,
        }

        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                gpui::div()
                    .w(px(120.))
                    .child(crate::text::TextView::new(&self.state).selectable(true))
            }
        }

        #[gpui::test]
        fn highlights_paint_across_inline_code_tables_and_code_blocks(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let markdown = "wrapping text with `inline code` and a [link](https://x.y) \
                            that wraps\n\n| a | b |\n|---|---|\n| c | d |\n\n```\nlet x = 1;\n```";
            let (root, cx) = cx.add_window_view(|_, cx| Root {
                state: cx.new(|cx| TextViewState::markdown(markdown, cx)),
            });
            cx.run_until_parked();
            let state = root.read_with(cx, |root, _| root.state.clone());
            let text = state.read_with(cx, |state, _| state.rendered_text().as_str().to_string());
            let code = text.find("code").unwrap();
            let len = text.len();
            // Part of the inline code, every character, and the whole text.
            let ranges = [code..code + 2]
                .into_iter()
                .chain(text.char_indices().map(|(ix, c)| ix..ix + c.len_utf8()))
                .chain([0..len])
                .filter(|range| !text[range.clone()].trim().is_empty());
            state.update(cx, |state, cx| {
                state
                    .set_range_highlights(ranges.map(highlight), cx)
                    .unwrap();
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(
                painted(&state, TextLeafKey::block(0), cx)[0],
                code..code + 2
            );
        }

        /// The ranges of the current rendered text converted from `sources`.
        fn converted(
            state: &Entity<TextViewState>,
            sources: impl IntoIterator<Item = Range<usize>>,
            cx: &mut TestAppContext,
        ) -> Vec<Option<Range<usize>>> {
            state.read_with(cx, |state, _| {
                let text = state.rendered_text();
                sources
                    .into_iter()
                    .map(|source| text.range_for_source(source))
                    .collect()
            })
        }

        fn find(haystack: &str, needle: &str) -> Range<usize> {
            let start = haystack.find(needle).unwrap();
            start..start + needle.len()
        }

        #[gpui::test]
        fn source_ranges_highlight_the_text_rendered_from_them(cx: &mut TestAppContext) {
            let markdown =
                "In Rust, we use `u128` to handle **larger** numbers\n\n| a | **b** |\n|---|---|";
            let state = state(markdown, cx);
            state.update(cx, |state, cx| {
                let text = state.rendered_text();
                assert_eq!(text.source(), markdown);
                let highlights = ["`u128` to handle **larger**", "**b**"]
                    .into_iter()
                    .map(|needle| text.range_for_source(find(markdown, needle)).unwrap())
                    .map(highlight)
                    .collect::<Vec<_>>();
                state.set_range_highlights(highlights, cx).unwrap();
            });
            let rendered = "In Rust, we use u128 to handle larger numbers";
            assert_eq!(
                painted(&state, TextLeafKey::block(0), cx),
                [find(rendered, "u128 to handle larger")]
            );
            let table = markdown.find("| a").unwrap();
            assert_eq!(
                painted(&state, TextLeafKey::table_cell(table, 1), cx),
                [0..1]
            );
        }

        #[gpui::test]
        fn select_all_converts_to_every_rendered_character(cx: &mut TestAppContext) {
            let markdown = "# Title\n\nhello **world**\n\n- item";
            let state = state(markdown, cx);
            state.update(cx, |state, cx| state.select_all(cx));
            state.read_with(cx, |state, _| {
                let text = state.rendered_text();
                assert_eq!(text.as_str(), "Title\nhello world\nitem\n");
                let source = state.selected_source_range().unwrap();
                // All but the separator after the last block.
                assert_eq!(text.range_for_source(source), Some(0..text.len() - 1));
            });
        }

        #[gpui::test]
        fn a_snapshot_converts_against_its_own_source(cx: &mut TestAppContext) {
            let state = state("first", cx);
            let before = state.read_with(cx, |state, _| state.rendered_text());
            state.update(cx, |state, cx| state.push_str("\n\nsecond **part**", cx));
            let source = "first\n\nsecond **part**";
            let second = find(source, "second **part**");

            // The append is parsed in the background, so until it lands the
            // view renders the source it had.
            state.read_with(cx, |state, _| {
                let text = state.rendered_text();
                assert_eq!(text, before);
                assert_eq!(text.source(), "first");
                assert_eq!(text.range_for_source(second.clone()), None);
            });
            cx.run_until_parked();

            assert_eq!(
                converted(&state, [second.clone(), 0..5], cx),
                [Some(6..17), Some(0..5)]
            );
            state.read_with(cx, |state, _| {
                let text = state.rendered_text();
                assert_ne!(text, before);
                assert_eq!(text.source(), source);
                assert_eq!(&text.as_str()[6..17], "second part");
            });
            // An earlier snapshot keeps converting against its own source.
            assert_eq!(before.source(), "first");
            assert_eq!(before.range_for_source(0..5), Some(0..5));
            assert_eq!(before.range_for_source(second), None);
        }

        #[gpui::test]
        fn appended_blocks_convert_at_their_place_in_the_whole_source(cx: &mut TestAppContext) {
            let state = state("first\n\nsecond", cx);
            // The tail parse reparses from the last block, whose positions
            // must still count from the start of the whole source.
            state.update(cx, |state, cx| state.push_str(" more\n\n**écho** end", cx));
            cx.run_until_parked();
            let source = "first\n\nsecond more\n\n**écho** end";
            let converted = converted(
                &state,
                [
                    find(source, "second more"),
                    find(source, "**écho**"),
                    find(source, "end"),
                ],
                cx,
            );
            state.read_with(cx, |state, _| {
                let text = state.rendered_text();
                assert_eq!(text.source(), source);
                let texts = converted
                    .into_iter()
                    .map(|range| &text.as_str()[range.unwrap()])
                    .collect::<Vec<_>>();
                assert_eq!(texts, ["second more", "écho", "end"]);
            });
        }

        #[gpui::test]
        fn a_background_parse_converts_once_it_lands(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let markdown = format!(
                "{}\n\n**tail**",
                "word ".repeat(MAX_SYNC_FULL_REPLACE_BYTES / 4)
            );
            let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown(&markdown, cx)));
            let tail = find(&markdown, "**tail**");
            state.read_with(cx, |state, _| {
                let text = state.rendered_text();
                assert!(text.source().is_empty());
                assert!(text.is_empty());
                assert_eq!(text.range_for_source(tail.clone()), None);
            });
            cx.run_until_parked();
            state.read_with(cx, |state, _| {
                let text = state.rendered_text();
                assert_eq!(text.source(), markdown);
                let range = text.range_for_source(tail).unwrap();
                assert_eq!(&text.as_str()[range], "tail");
            });
        }

        #[gpui::test]
        fn inline_objects_convert_whole_and_stay_unpainted(cx: &mut TestAppContext) {
            let markdown = "x $ab$ y";
            let state = state(markdown, cx);
            state.update(cx, |state, cx| {
                let extensions = MarkdownExtensions::default().plugin(
                    crate::text::markdown_ext::TestInlinePlugin::new("test").parse_with(
                        |node, _| {
                            let markdown::mdast::Node::InlineMath(math) = node else {
                                return None;
                            };
                            Some(
                                crate::text::MarkdownNode::new("formula", ())
                                    .text(math.value.clone()),
                            )
                        },
                    ),
                );
                state.set_markdown_extensions(Arc::new(extensions), cx);
            });
            cx.run_until_parked();
            // "x ab y\n", where "ab" is the formula.
            let formula = find(markdown, "$ab$");
            assert_eq!(
                converted(
                    &state,
                    [
                        formula.clone(),
                        formula.start + 1..formula.start + 2,
                        0..markdown.len(),
                        find(markdown, "ab$ y"),
                    ],
                    cx
                ),
                [Some(2..4), Some(2..4), Some(0..6), Some(2..6)]
            );
            let ranges = converted(&state, [formula, 0..markdown.len()], cx);
            set(&state, [ranges[0].clone().unwrap()], cx).unwrap();
            assert!(painted(&state, TextLeafKey::block(0), cx).is_empty());
            set(&state, [ranges[1].clone().unwrap()], cx).unwrap();
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [0..2, 4..6]);
        }

        #[gpui::test]
        fn a_dragged_selection_highlights_through_its_source_range(cx: &mut TestAppContext) {
            struct SelectionRoot {
                state: Entity<TextViewState>,
            }

            impl Render for SelectionRoot {
                fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                    gpui::div()
                        .w(px(160.))
                        .child(crate::TextSelectionLayer)
                        .child(crate::text::TextView::new(&self.state))
                }
            }

            cx.update(crate::init);
            let markdown = "hello **world** and `code` &amp; more";
            let (root, cx) = cx.add_window_view(|_, cx| SelectionRoot {
                state: cx.new(|cx| TextViewState::markdown(markdown, cx)),
            });
            cx.run_until_parked();
            let state = root.read_with(cx, |root, _| root.state.clone());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let bounds = state.read_with(cx, |state, _| state.bounds());
            assert!(bounds.size.height > px(30.), "the text wraps, {bounds:?}");
            let start = bounds.origin + gpui::point(px(2.), px(4.));
            let end = bounds.bottom_right() - gpui::point(px(2.), px(4.));
            cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.simulate_mouse_move(end, gpui::MouseButton::Left, gpui::Modifiers::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));

            let range = state.update(cx, |state, cx| {
                let selected = state.selected_text();
                let source = state
                    .selected_source_range()
                    .expect("selection maps to source");
                let text = state.rendered_text();
                let range = text.range_for_source(source).expect("source renders text");
                assert!(selected.contains("code &"), "selected {selected:?}");
                assert_eq!(
                    &text.as_str()[range.clone()],
                    selected.trim_end_matches('\n')
                );
                state.clear_selection(cx);
                state
                    .set_range_highlights([highlight(range.clone())], cx)
                    .unwrap();
                range
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(painted(&state, TextLeafKey::block(0), cx), [range]);
        }

        #[gpui::test]
        fn html_views_convert_no_source(cx: &mut TestAppContext) {
            let html = cx.update(|cx| cx.new(|cx| TextViewState::html("<p>one</p>", cx)));
            cx.run_until_parked();
            html.read_with(cx, |html, _| {
                let text = html.rendered_text();
                assert_eq!(text.source(), "<p>one</p>");
                assert_eq!(text.range_for_source(0..10), None);
                assert_eq!(text.range_for_source(3..6), None);
            });
        }

        #[gpui::test]
        fn clear_range_highlights_removes_them(cx: &mut TestAppContext) {
            let state = state("first", cx);
            set(&state, [0..5], cx).unwrap();
            state.update(cx, |state, cx| state.clear_range_highlights(cx));
            assert!(!has_highlights(&state, cx));
        }
    }

    mod reveal_range {
        use gpui::{
            Entity, InteractiveElement as _, ListAlignment, ListState, ScrollHandle,
            StatefulInteractiveElement as _, TestAppContext, VisualTestContext, div, list,
        };

        use super::super::*;
        use crate::text::TextView;

        /// Where the view sits in a 200 × 100 window.
        #[derive(Clone)]
        enum Container {
            /// A scrollable view.
            Scrollable,
            /// A fit-content view, second row of an application list.
            List(ListState),
            /// A fit-content view in a scrolling `div`, which follows reveals
            /// through `on_reveal`.
            Div(ScrollHandle),
            /// A fit-content view clamped to two lines, second row of a list.
            Clamped(ListState),
            /// A fit-content view in nothing that scrolls.
            Fixed,
        }

        struct Root {
            state: Entity<TextViewState>,
            container: Container,
        }

        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let state = self.state.clone();
                let frame = div().w(px(200.)).h(px(100.));
                let row = |list_state: &ListState, clamp: bool| {
                    let state = state.clone();
                    list(list_state.clone(), move |ix, _, _| match ix {
                        0 => div().h(px(40.)).into_any_element(),
                        _ => TextView::new(&state)
                            .when(clamp, |view| view.max_lines(2))
                            .into_any_element(),
                    })
                    .size_full()
                };
                match &self.container {
                    Container::Scrollable => frame
                        .child(TextView::new(&state).scrollable(true))
                        .into_any_element(),
                    Container::List(list_state) => {
                        frame.child(row(list_state, false)).into_any_element()
                    }
                    Container::Clamped(list_state) => {
                        frame.child(row(list_state, true)).into_any_element()
                    }
                    Container::Div(handle) => {
                        let scroll = handle.clone();
                        frame
                            .child(crate::TextSelectionLayer)
                            .child(
                                div()
                                    .id("scroll")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(handle)
                                    .child(TextView::new(&state).on_reveal(move |line, _, _| {
                                        let viewport = scroll.bounds();
                                        let mut offset = scroll.offset();
                                        if line.bottom() > viewport.bottom() {
                                            offset.y -= line.bottom() - viewport.bottom();
                                        } else if line.top() < viewport.top() {
                                            offset.y += viewport.top() - line.top();
                                        }
                                        scroll.set_offset(offset);
                                    })),
                            )
                            .into_any_element()
                    }
                    Container::Fixed => frame.child(TextView::new(&state)).into_any_element(),
                }
            }
        }

        fn window<'a>(
            markdown: &str,
            container: Container,
            cx: &'a mut TestAppContext,
        ) -> (Entity<TextViewState>, &'a mut VisualTestContext) {
            cx.update(crate::init);
            let (root, cx) = cx.add_window_view(|_, cx| Root {
                state: cx.new(|cx| TextViewState::markdown(markdown, cx)),
                container,
            });
            cx.run_until_parked();
            draw(cx);
            let state = root.read_with(cx, |root, _| root.state.clone());
            (state, cx)
        }

        fn draw(cx: &mut VisualTestContext) {
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }

        /// Asks to reveal the first occurrence of `needle`, then runs `then`
        /// before anything is drawn.
        fn request(
            state: &Entity<TextViewState>,
            needle: &str,
            cx: &mut VisualTestContext,
            then: impl FnOnce(&mut TextViewState, &mut Context<TextViewState>),
        ) {
            state.update(cx, |state, cx| {
                let text = state.rendered_text();
                let start = text.as_str().find(needle).unwrap();
                state.reveal_range(start..start + needle.len(), cx).unwrap();
                then(state, cx);
            });
        }

        /// Reveals the first occurrence of `needle` and draws a few frames.
        fn reveal(state: &Entity<TextViewState>, needle: &str, cx: &mut VisualTestContext) {
            request(state, needle, cx, |_, _| {});
            for _ in 0..3 {
                draw(cx);
            }
        }

        fn is_pending(state: &Entity<TextViewState>, cx: &mut VisualTestContext) -> bool {
            state.read_with(cx, |state, _| state.pending_reveal.is_some())
        }

        fn scroll_top(
            state: &Entity<TextViewState>,
            cx: &mut VisualTestContext,
        ) -> gpui::ListOffset {
            state.read_with(cx, |state, _| state.list_state.logical_scroll_top())
        }

        fn paragraphs(count: usize) -> String {
            (0..count)
                .map(|ix| format!("paragraph {ix}"))
                .collect::<Vec<_>>()
                .join("\n\n")
        }

        fn words(count: usize) -> String {
            (0..count)
                .map(|ix| format!("w{ix}"))
                .collect::<Vec<_>>()
                .join(" ")
        }

        #[gpui::test]
        fn a_scrollable_view_scrolls_to_an_offscreen_block(cx: &mut TestAppContext) {
            let (state, cx) = window(&paragraphs(200), Container::Scrollable, cx);
            reveal(&state, "paragraph 150", cx);
            assert!(!is_pending(&state, cx));
            let top = scroll_top(&state, cx);
            assert!((140..=150).contains(&top.item_ix), "{top:?}");

            reveal(&state, "paragraph 3", cx);
            assert!(!is_pending(&state, cx));
            assert!(scroll_top(&state, cx).item_ix <= 3);
        }

        #[gpui::test]
        fn an_append_adding_blocks_keeps_the_scroll_position(cx: &mut TestAppContext) {
            let (state, cx) = window(&paragraphs(200), Container::Scrollable, cx);
            reveal(&state, "paragraph 100", cx);
            let top = scroll_top(&state, cx);
            assert!(top.item_ix > 0, "{top:?}");

            state.update(cx, |state, cx| state.push_str("\n\nparagraph 200", cx));
            cx.run_until_parked();
            draw(cx);

            state.read_with(cx, |state, _| {
                assert_eq!(state.list_state.item_count(), 201);
            });
            assert_unmoved(&state, top, cx);
        }

        #[gpui::test]
        fn an_append_to_footnotes_keeps_the_scroll_position(cx: &mut TestAppContext) {
            let text = format!("{}\n\nnoted[^a] and[^b]\n\n[^a]: First.", paragraphs(200));
            let (state, cx) = window(&text, Container::Scrollable, cx);
            reveal(&state, "paragraph 100", cx);
            let top = scroll_top(&state, cx);
            assert!(top.item_ix > 0, "{top:?}");

            // A paragraph is added before the footnotes, then turns into a
            // footnote, which moves into them.
            for (chunk, count) in [("\n\n[^", 203), ("b]: Second.", 202)] {
                state.update(cx, |state, cx| state.push_str(chunk, cx));
                cx.run_until_parked();
                draw(cx);
                state.read_with(cx, |state, _| {
                    assert_eq!(state.list_state.item_count(), count);
                });
                assert_unmoved(&state, top, cx);
            }
        }

        #[gpui::test]
        fn a_footnote_link_reveals_its_footnote_and_the_back_link_its_reference(
            cx: &mut TestAppContext,
        ) {
            // The reference is not on the first line: a raised number there
            // pokes above the top of the view, so it never shows whole.
            let text = format!(
                "Intro.\n\nNoted[^n].\n\n{}\n\n[^n]: The note.",
                paragraphs(200)
            );
            let (state, cx) = window(&text, Container::Scrollable, cx);
            let follow = |url: &str, cx: &mut VisualTestContext| {
                let followed = state.update(cx, |state, cx| state.reveal_link_target(url, cx));
                for _ in 0..3 {
                    draw(cx);
                }
                followed
            };

            assert!(follow("#fn-1", cx));
            assert!(!is_pending(&state, cx));
            let top = scroll_top(&state, cx);
            assert!(top.item_ix > 190, "{top:?}");

            assert!(follow("#fnref-1", cx));
            assert!(!is_pending(&state, cx));
            let top = scroll_top(&state, cx);
            assert!(top.item_ix <= 1, "{top:?}");

            assert!(!follow("#fn-2", cx));
            assert!(!follow("#elsewhere", cx));
            assert!(!follow("https://example.com", cx));
        }

        #[gpui::test]
        fn clicking_a_footnote_reference_opens_no_url(cx: &mut TestAppContext) {
            let text = format!("[^n] noted.\n\n{}\n\n[^n]: The note.", paragraphs(200));
            let (state, cx) = window(&text, Container::Scrollable, cx);

            // The raised `1` at the start of the first line.
            cx.simulate_click(gpui::point(px(3.), px(6.)), gpui::Modifiers::default());
            for _ in 0..3 {
                draw(cx);
            }

            assert_eq!(cx.opened_url(), None);
            let top = scroll_top(&state, cx);
            assert!(top.item_ix > 190, "{top:?}");
        }

        #[gpui::test]
        fn a_scrollable_view_scrolls_to_a_line_inside_a_long_paragraph(cx: &mut TestAppContext) {
            let (state, cx) = window(&words(400), Container::Scrollable, cx);
            reveal(&state, "w390", cx);
            assert!(!is_pending(&state, cx));
            let top = scroll_top(&state, cx);
            assert_eq!(top.item_ix, 0);
            assert!(top.offset_in_item > px(100.), "{top:?}");
        }

        #[gpui::test]
        fn revealing_a_visible_line_does_not_scroll(cx: &mut TestAppContext) {
            let (state, cx) = window(&words(400), Container::Scrollable, cx);
            reveal(&state, "w200", cx);
            let top = scroll_top(&state, cx);
            assert!(top.offset_in_item > px(0.), "{top:?}");
            for word in ["w199", "w198", "w197", "w196"] {
                reveal(&state, word, cx);
                assert!(!is_pending(&state, cx));
                let now = scroll_top(&state, cx);
                assert_eq!(
                    (now.item_ix, now.offset_in_item),
                    (top.item_ix, top.offset_in_item),
                    "{word}"
                );
            }
        }

        #[gpui::test]
        fn an_enclosing_list_scrolls_to_a_line_of_a_fit_content_view(cx: &mut TestAppContext) {
            let outer = ListState::new(2, ListAlignment::Top, px(1000.));
            let (state, cx) = window(&words(400), Container::List(outer.clone()), cx);
            reveal(&state, "w390", cx);
            assert!(!is_pending(&state, cx));
            let top = outer.logical_scroll_top();
            assert_eq!(top.item_ix, 1, "{top:?}");
            assert!(top.offset_in_item > px(100.), "{top:?}");
        }

        fn drag_reply(
            state: &Entity<TextViewState>,
            start: gpui::Point<Pixels>,
            end: gpui::Point<Pixels>,
            cx: &mut VisualTestContext,
        ) -> (String, Option<Range<usize>>) {
            use gpui::{Modifiers, MouseButton};
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
            draw(cx);
            cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
            draw(cx);
            cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
            draw(cx);
            let copied = cx.update(|window, cx| crate::TextSelection::selected_text(window, cx));
            state.read_with(cx, |state, _| {
                assert_eq!(state.selected_text(), copied);
                (copied, state.selected_source_range())
            })
        }

        #[gpui::test]
        fn a_clipped_reply_drag_from_blank_space_skips_the_first_paragraph(
            cx: &mut TestAppContext,
        ) {
            let source = (0..32)
                .map(|i| format!("row{i} end"))
                .collect::<Vec<_>>()
                .join("\n\n");
            let (state, cx) = window(&source, Container::Div(ScrollHandle::new()), cx);
            let (rows, end) = state.read_with(cx, |state, _| {
                let adapter = &state.selection_adapter;
                (adapter.text_bounds(), adapter.text_position("row2 end", 4))
            });
            let after = gpui::point(px(160.), rows[0].center().y);
            let between = gpui::point(px(5.), (rows[0].bottom() + rows[1].top()) / 2.);
            for start in [after, between] {
                let (copied, range) = drag_reply(&state, start, end, cx);
                assert_eq!(copied.trim(), "row1 end\nrow2");
                assert_eq!(&source[range.unwrap()], "row1 end\n\nrow2");
            }
        }

        #[gpui::test]
        fn a_clipped_reply_drag_from_a_table_cell_stays_in_it(cx: &mut TestAppContext) {
            let source = "| Title |\n| --- |\n| Cell |\n\n".to_owned() + &"later\n\n".repeat(40);
            let (state, cx) = window(&source, Container::Div(ScrollHandle::new()), cx);
            let start = state.read_with(cx, |state, _| {
                state.selection_adapter.text_position("Cell", 0)
            });
            let (copied, range) = drag_reply(&state, start, gpui::point(px(120.), px(98.)), cx);
            assert_eq!(copied.trim(), "Cell");
            assert_eq!(&source[range.unwrap()], "Cell");
        }

        #[gpui::test]
        fn a_clipped_reply_keeps_every_link_in_tab_order(cx: &mut TestAppContext) {
            let source = (0..40)
                .map(|i| format!("`row` [link{i}](https://example.org/{i})"))
                .collect::<Vec<_>>()
                .join("\n\n");
            let scroll = ScrollHandle::new();
            let (state, cx) = window(&source, Container::Div(scroll.clone()), cx);
            let mut links = Vec::new();
            for i in 0..40 {
                let link = cx.update(|window, cx| {
                    window.focus_next(cx);
                    window.focused(cx).unwrap()
                });
                draw(cx);
                if i == 0 {
                    scroll.set_offset(gpui::point(px(0.), -scroll.max_offset().y));
                    cx.update(|window, _| window.refresh());
                    draw(cx);
                }
                cx.update(|window, cx| {
                    assert!(link.is_focused(window));
                    assert!(state.read(cx).focus_handle.contains_focused(window, cx));
                });
                assert!(!links.contains(&link), "Tab wrapped after {i} links");
                links.push(link);
            }
            for link in links.iter().rev().skip(1) {
                cx.update(|window, cx| window.focus_prev(cx));
                draw(cx);
                cx.update(|window, _| assert!(link.is_focused(window)));
            }
        }

        #[gpui::test]
        fn a_clipped_reply_keeps_caret_bounds_beyond_the_viewport(cx: &mut TestAppContext) {
            let source = (0..60)
                .map(|i| format!("row{i} `c{i}` end"))
                .collect::<Vec<_>>()
                .join("\n\n");
            let handle = ScrollHandle::new();
            let (state, cx) = window(&source, Container::Div(handle.clone()), cx);
            state.update(cx, |state, cx| state.set_hit_testable(true, cx));
            draw(cx);

            let caret = |row: &str, cx: &mut VisualTestContext| {
                let offset = source.find(row).unwrap() + 1;
                state.read_with(cx, |state, _| {
                    state
                        .bounds_for_source_offset(offset, CaretAffinity::Downstream)
                        .unwrap_or_else(|| panic!("no caret for {row}"))
                })
            };
            let viewport = handle.bounds();
            assert!(caret("c59", cx).top() > viewport.bottom());
            handle.set_offset(gpui::point(px(0.), -handle.max_offset().y));
            cx.update(|window, _| window.refresh());
            draw(cx);
            assert!(caret("row0", cx).bottom() < viewport.top());
            assert!(caret("c59", cx).top() < viewport.bottom());
        }

        #[gpui::test]
        fn a_clipped_reply_copies_before_the_next_paint(cx: &mut TestAppContext) {
            use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, PlatformInput, point};
            let source = (0..60)
                .map(|i| format!("row{i} `c{i}` end"))
                .collect::<Vec<_>>()
                .join("\n\n");
            let handle = ScrollHandle::new();
            let (state, cx) = window(&source, Container::Div(handle.clone()), cx);
            let start = state.read_with(cx, |s, _| s.selection_adapter.text_position("row0 ", 1));
            let end = point(
                start.x,
                handle.max_offset().y + handle.bounds().bottom() + px(20.),
            );
            let immediate = cx.update(|window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        position: start,
                        button: MouseButton::Left,
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: end,
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }),
                    cx,
                );
                crate::TextSelection::selected_text(window, cx)
            });
            draw(cx);
            let painted = cx.update(|window, cx| crate::TextSelection::selected_text(window, cx));
            assert!(painted.contains("row59"), "{painted:?}");
            assert_eq!(immediate, painted);
        }

        #[gpui::test]
        fn a_clipped_reply_copies_across_offscreen_flows(cx: &mut TestAppContext) {
            use gpui::{Modifiers, MouseButton, point};
            let source = (0..80)
                .map(|i| format!("row{i} end`x`"))
                .collect::<Vec<_>>()
                .join("\n\n");
            let handle = ScrollHandle::new();
            let (state, cx) = window(&source, Container::Div(handle.clone()), cx);
            let painted = |cx: &mut VisualTestContext| {
                state.read_with(cx, |state, _| state.selection_adapter.text_bounds())
            };
            let rows = painted(cx);
            assert!(state.read_with(cx, |s, _| s.selection_adapter.text_run_count() < 20));
            let first = rows.first().unwrap();
            let start = state.read_with(cx, |state, _| {
                state.selection_adapter.text_position("row0 end", 2)
            });
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
            draw(cx);
            cx.simulate_mouse_move(first.center(), MouseButton::Left, Modifiers::default());
            draw(cx);
            handle.set_offset(point(px(0.), -handle.max_offset().y));
            cx.update(|window, _| window.refresh());
            draw(cx);
            let end = state.read_with(cx, |state, _| {
                state.selection_adapter.text_position("row79 end", 5)
            });
            let (immediate, immediate_range) = cx.update(|window, cx| {
                window.dispatch_event(
                    gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position: end,
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }),
                    cx,
                );
                (
                    crate::TextSelection::selected_text(window, cx),
                    state.read(cx).selected_source_range(),
                )
            });
            draw(cx);
            let copy = cx.update(|window, cx| crate::TextSelection::selected_text(window, cx));
            assert_eq!(immediate, copy);
            assert_eq!(
                immediate_range,
                state.read_with(cx, |s, _| s.selected_source_range())
            );
            assert!(copy.contains("row40 end"), "{copy:?}");
            assert!(
                copy.trim().starts_with("w0 end") && copy.trim().ends_with("row79"),
                "{copy:?}"
            );
            let range = state.read_with(cx, |state, _| state.selected_source_range().unwrap());
            assert_eq!(&source[range], &source[2..source.len() - 7]);

            // Drag back, leaving the old endpoint below the viewport.
            handle.set_offset(point(px(0.), -handle.max_offset().y / 2.));
            cx.update(|window, _| window.refresh());
            draw(cx);
            let back =
                state.read_with(cx, |s, _| s.selection_adapter.text_position("row40 end", 5));
            cx.simulate_mouse_move(back, MouseButton::Left, Modifiers::default());
            draw(cx);
            cx.simulate_mouse_up(back, MouseButton::Left, Modifiers::default());
            draw(cx);
            let copy = cx.update(|window, cx| crate::TextSelection::selected_text(window, cx));
            assert!(copy.trim().ends_with("row40"), "{copy:?}");
            state.read_with(cx, |s, _| {
                assert_eq!(s.selected_text().trim(), copy.trim());
                assert_eq!(
                    s.selected_source_range(),
                    Some(2..source.find("row40 end").unwrap() + 5)
                );
            });

            state.update(cx, |state, cx| state.select_all(cx));
            draw(cx);
            let all = cx.update(|window, cx| crate::TextSelection::selected_text(window, cx));
            assert!(
                all.contains("row0 end") && all.contains("row40 end") && all.contains("row79 end"),
                "{all:?}"
            );
        }

        /// One block of `rows` rows, in each shape a block has rows in, with
        /// and without inline code.
        fn one_block(rows: usize) -> Vec<String> {
            let lines = |line: &dyn Fn(usize) -> String| (0..rows).map(line).collect::<String>();
            vec![
                lines(&|i| format!("- row{i} end\n")),
                lines(&|i| format!("- row{i} `c{i}` end\n")),
                lines(&|i| match i % 4 {
                    0 => format!("1. row{i} end\n"),
                    _ => format!("   - row{i} `c{i}` end\n"),
                }),
                lines(&|i| format!("> - row{i} end\n")),
                "| A | B |\n| --- | --- |\n".to_owned()
                    + &lines(&|i| format!("| row{i} | `c{i}` end |\n")),
            ]
        }

        #[gpui::test]
        fn a_clipped_block_skips_the_text_of_its_offscreen_rows(cx: &mut TestAppContext) {
            for (long, short) in one_block(40).into_iter().zip(one_block(8)) {
                let handle = ScrollHandle::new();
                let (state, cx) = window(&long, Container::Div(handle.clone()), cx);
                let runs = |cx: &mut VisualTestContext| {
                    state.read_with(cx, |s, _| s.selection_adapter.text_run_count())
                };
                assert!(runs(cx) < 20, "{} runs of {long}", runs(cx));
                // The rows scrolled into view show, and only those.
                handle.set_offset(gpui::point(px(0.), -handle.max_offset().y));
                cx.update(|window, _| window.refresh());
                draw(cx);
                assert!(runs(cx) < 20, "{} runs of {long}", runs(cx));
                state.read_with(cx, |s, _| {
                    let rows = s.selection_adapter.text_bounds();
                    let (first, last) = (rows[0], rows[rows.len() - 1]);
                    assert!(first.top() < px(20.) && last.bottom() > px(70.), "{rows:?}");
                });
                cx.simulate_accessibility_activation();
                draw(cx);
                assert!(runs(cx) >= 40, "{} runs of {long}", runs(cx));

                let (state, cx) = window(&short, Container::Div(ScrollHandle::new()), cx);
                let runs = state.read_with(cx, |s, _| s.selection_adapter.text_run_count());
                assert!(runs >= 8, "{runs} runs of {short}");
            }
        }

        #[gpui::test]
        fn a_clipped_block_copies_its_offscreen_rows(cx: &mut TestAppContext) {
            use gpui::{Modifiers, MouseButton, MouseMoveEvent, PlatformInput, point};
            for block in one_block(40) {
                // A drag from a cell would stay in it.
                let source = format!("Title\n\n{block}");
                let handle = ScrollHandle::new();
                let (state, cx) = window(&source, Container::Div(handle.clone()), cx);
                let start =
                    state.read_with(cx, |s, _| s.selection_adapter.text_position("Title", 1));
                let end = point(px(150.), handle.max_offset().y + handle.bounds().bottom());
                cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
                let immediate = cx.update(|window, cx| {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: end,
                            pressed_button: Some(MouseButton::Left),
                            ..Default::default()
                        }),
                        cx,
                    );
                    crate::TextSelection::selected_text(window, cx)
                });
                draw(cx);
                let copied =
                    cx.update(|window, cx| crate::TextSelection::selected_text(window, cx));
                assert_eq!(immediate, copied);
                assert!(copied.starts_with("itle"), "{copied:?}");
                for i in 0..40 {
                    assert!(copied.contains(&format!("row{i}")), "row{i} of {copied:?}");
                }

                // Back to the title: nothing of the rows stays selected.
                cx.simulate_mouse_move(
                    start + point(px(15.), px(0.)),
                    MouseButton::Left,
                    Modifiers::default(),
                );
                draw(cx);
                let copied =
                    cx.update(|window, cx| crate::TextSelection::selected_text(window, cx));
                assert!(!copied.contains("row"), "{copied:?}");
            }
        }

        #[gpui::test]
        fn a_touch_select_all_takes_in_offscreen_text(cx: &mut TestAppContext) {
            let paragraphs: String = (0..40).map(|i| format!("row{i} `c{i}` end\n\n")).collect();
            let mut sources = one_block(40);
            let rows: String = (0..40)
                .map(|i| format!("| row{i} | `c{i}` end |\n"))
                .collect();
            sources.push(format!("| `A` | B |\n| :-: | --: |\n{rows}"));
            // An image alone is no text to select to.
            sources.push(format!("![](a.png)\n\n{paragraphs}![](a.png)"));
            // Links paint out of view too, also in a flow that is not painted.
            let link = "a [link](https://example.com) `b` end\n\n";
            sources.push(format!("{link}{paragraphs}{link}"));
            sources.push(paragraphs);
            for source in sources {
                let handle = ScrollHandle::new();
                let (state, cx) = window(&source, Container::Div(handle.clone()), cx);
                let runs = |cx: &mut VisualTestContext| {
                    state.read_with(cx, |s, _| s.selection_adapter.text_run_count())
                };
                let scroll_to = |part: f32, cx: &mut VisualTestContext| {
                    handle.set_offset(gpui::point(px(0.), -handle.max_offset().y * part));
                    cx.update(|window, _| window.refresh());
                    draw(cx);
                };
                let select_all = |cx: &mut VisualTestContext| {
                    let immediate = cx.update(|window, cx| {
                        crate::TextSelection::select_all(window, cx);
                        crate::TextSelection::selected_text(window, cx)
                    });
                    draw(cx);
                    let copied =
                        cx.update(|window, cx| crate::TextSelection::selected_text(window, cx));
                    assert_eq!(immediate, copied);
                    state.update(cx, |state, cx| state.select_all(cx));
                    let all = state.read_with(cx, |state, _| state.selected_text());
                    assert_eq!(copied.trim(), all.trim());
                };
                let long_press = |cx: &mut VisualTestContext| {
                    let word = state.read_with(cx, |s, _| {
                        let rows = s.selection_adapter.text_bounds();
                        *rows.iter().find(|row| row.top() > px(20.)).unwrap()
                    });
                    for phase in [gpui::TouchPhase::Started, gpui::TouchPhase::Ended] {
                        cx.simulate_event(gpui::LongPressEvent {
                            phase,
                            start_position: word.center(),
                            position: word.center(),
                        });
                        draw(cx);
                    }
                    cx.update(|window, cx| {
                        assert!(crate::TextSelection::touch_selection(window, cx).is_some());
                    });
                };

                // Only what shows paints, with one end in view or none.
                for part in [0., 1., 0.5] {
                    scroll_to(part, cx);
                    long_press(cx);
                    assert!(runs(cx) < 20, "{} runs of {source}", runs(cx));
                    select_all(cx);
                    state.update(cx, |state, cx| state.clear_selection(cx));
                    draw(cx);
                }

                // The text grows, and ends with what came last.
                long_press(cx);
                state.update(cx, |state, cx| {
                    state.push_str("\n\nrow40 `c` end\n\nrow41 `c` end", cx)
                });
                cx.run_until_parked();
                assert!(runs(cx) < 20, "{} runs of {source}", runs(cx));
                select_all(cx);

                // What comes after Select All is not selected.
                state.update(cx, |state, cx| state.clear_selection(cx));
                draw(cx);
                long_press(cx);
                cx.update(|window, cx| crate::TextSelection::select_all(window, cx));
                draw(cx);
                state.update(cx, |state, cx| state.push_str("\n\nrow42 `c` end", cx));
                cx.run_until_parked();
                let copied =
                    cx.update(|window, cx| crate::TextSelection::selected_text(window, cx));
                assert!(
                    copied.contains("row41") && !copied.contains("row42"),
                    "{copied:?}"
                );
            }
        }

        #[gpui::test]
        fn a_clipped_reply_keeps_the_full_path_for_short_text_and_accessibility(
            cx: &mut TestAppContext,
        ) {
            let row = "word `code`\n\n";
            let (state, cx) = window(&row.repeat(31), Container::Div(ScrollHandle::new()), cx);
            let runs = |cx: &mut VisualTestContext| {
                state.read_with(cx, |s, _| s.selection_adapter.text_run_count())
            };
            let short = runs(cx);
            assert!(short >= 31);
            state.update(cx, |s, cx| s.set_text(&row.repeat(32), cx));
            cx.run_until_parked();
            draw(cx);
            assert!(runs(cx) < short);
            cx.simulate_accessibility_activation();
            draw(cx);
            assert!(runs(cx) > short);
        }

        #[gpui::test]
        fn a_clipped_reply_reveals_an_offscreen_block_and_reflows(cx: &mut TestAppContext) {
            let source = (0..80)
                .map(|i| format!("row{i} and `code`"))
                .collect::<Vec<_>>()
                .join("\n\n");
            let handle = ScrollHandle::new();
            let (state, cx) = window(&source, Container::Div(handle.clone()), cx);
            let before = handle.max_offset().y;
            assert!(before > px(1000.));
            reveal(&state, "row75", cx);
            assert!(!is_pending(&state, cx));
            assert!(handle.offset().y < -before / 2.);
            assert_eq!(handle.max_offset().y, before);
            state.update(cx, |state, cx| {
                state.push_str("\n\nNew tail with `code`", cx)
            });
            cx.run_until_parked();
            draw(cx);
            assert!(handle.max_offset().y > before);
            let longer = handle.max_offset().y;
            cx.update(|window, _| {
                window.set_rem_size(window.rem_size() * 1.5);
                window.refresh();
            });
            draw(cx);
            assert!(handle.max_offset().y > longer);
        }

        #[gpui::test]
        fn a_clipped_reply_tracks_width_theme_and_a_late_image(cx: &mut TestAppContext) {
            struct Reply {
                state: Entity<TextViewState>,
                scroll: ScrollHandle,
                width: Pixels,
                gap: gpui::Rems,
                image: u32,
                clamp: bool,
            }
            impl Render for Reply {
                fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                    div()
                        .id("reply")
                        .w(self.width)
                        .h(px(120.))
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .child(
                            TextView::new(&self.state)
                                .style(TextViewStyle::default().with_paragraph_gap(self.gap))
                                .image_source(crate::test_support::sized_image_source(
                                    32, self.image,
                                ))
                                .when(self.clamp, |view| view.max_lines(2)),
                        )
                }
            }
            cx.update(crate::init);
            let body = "A line with enough words to wrap when the window narrows.\n\n".repeat(60)
                + "![last](test://last)";
            let scroll = ScrollHandle::new();
            let (root, cx) = cx.add_window_view(|_, cx| Reply {
                state: cx.new(|cx| TextViewState::markdown(&body, cx)),
                scroll: scroll.clone(),
                width: px(350.),
                gap: gpui::rems(0.5),
                image: 32,
                clamp: false,
            });
            cx.run_until_parked();
            draw(cx);
            let original = scroll.max_offset().y;
            root.update(cx, |root, cx| {
                root.width = px(140.);
                cx.notify();
            });
            draw(cx);
            let narrow = scroll.max_offset().y;
            assert!(narrow > original);
            root.update(cx, |root, cx| {
                root.gap = gpui::rems(1.5);
                cx.notify();
            });
            draw(cx);
            let spaced = scroll.max_offset().y;
            assert!(spaced > narrow);
            root.update(cx, |root, cx| {
                root.image = 128;
                root.state
                    .update(cx, |state, cx| state.invalidate_inline_layout(cx));
                cx.notify();
            });
            draw(cx);
            let loaded = scroll.max_offset().y;
            assert!(loaded > spaced, "{loaded:?} vs {spaced:?}");
            scroll.set_offset(gpui::point(px(0.), -loaded));
            cx.update(|window, _| window.refresh());
            draw(cx);
            assert_eq!(scroll.max_offset().y, loaded);
            let far = Bounds::new(
                gpui::point(px(0.), px(10_000.)),
                gpui::size(px(140.), px(20.)),
            );
            let skips = |cx: &mut VisualTestContext| {
                root.read_with(cx, |root, cx| {
                    let state = root.state.read(cx);
                    state.can_skip_offscreen_text(far, px(20.), cx)
                })
            };
            // The image reflowed the reply, which holds on to its selection.
            root.update(cx, |root, cx| {
                root.state.update(cx, |state, cx| state.clear_selection(cx));
            });
            assert!(skips(cx));
            root.update(cx, |root, cx| {
                root.clamp = true;
                cx.notify();
            });
            draw(cx);
            assert!(!skips(cx));
        }

        #[gpui::test]
        fn on_reveal_scrolls_a_container_that_ignores_scroll_requests(cx: &mut TestAppContext) {
            let handle = ScrollHandle::new();
            let (state, cx) = window(&words(400), Container::Div(handle.clone()), cx);
            reveal(&state, "w390", cx);
            assert!(!is_pending(&state, cx));
            assert!(handle.offset().y < px(-100.), "{:?}", handle.offset());
        }

        #[gpui::test]
        fn a_reveal_that_cannot_be_shown_gives_up(cx: &mut TestAppContext) {
            let (state, cx) = window(&words(4000), Container::Fixed, cx);
            reveal(&state, "w3990", cx);
            assert!(is_pending(&state, cx));
            for _ in 0..10 {
                draw(cx);
            }
            assert!(!is_pending(&state, cx));
        }

        #[gpui::test]
        fn a_reveal_not_carried_out_in_time_is_dropped(cx: &mut TestAppContext) {
            let (state, cx) = window(&paragraphs(200), Container::Scrollable, cx);
            request(&state, "paragraph 150", cx, |_, cx| {
                cx.background_executor()
                    .advance_clock(std::time::Duration::from_secs(2))
            });
            draw(cx);
            assert!(!is_pending(&state, cx));
            assert_eq!(scroll_top(&state, cx).item_ix, 0);
        }

        #[gpui::test]
        fn an_empty_range_reveals_its_line(cx: &mut TestAppContext) {
            let (state, cx) = window(&words(400), Container::Scrollable, cx);
            reveal(&state, "w390", cx);
            let top = scroll_top(&state, cx);
            // A position on a visible line leaves the view where it is.
            state.update(cx, |state, cx| {
                let text = state.rendered_text();
                let start = text.as_str().find("w391").unwrap();
                state.reveal_range(start..start, cx).unwrap();
            });
            for _ in 0..3 {
                draw(cx);
            }
            assert!(!is_pending(&state, cx));
            let now = scroll_top(&state, cx);
            assert_eq!(
                (now.item_ix, now.offset_in_item),
                (top.item_ix, top.offset_in_item)
            );
        }

        #[gpui::test]
        fn a_position_after_the_last_character_reveals_its_line(cx: &mut TestAppContext) {
            let (state, cx) = window(&words(400), Container::Scrollable, cx);
            reveal(&state, "w399", cx);
            let top = scroll_top(&state, cx);
            assert!(top.offset_in_item > px(1000.), "{top:?}");
            // The end of the text, on the visible last line.
            state.update(cx, |state, cx| {
                let text = state.rendered_text();
                let end = text.as_str().find("w399").unwrap() + "w399".len();
                state.reveal_range(end..end, cx).unwrap();
            });
            for _ in 0..3 {
                draw(cx);
            }
            assert!(!is_pending(&state, cx));
            let now = scroll_top(&state, cx);
            assert_eq!(
                (now.item_ix, now.offset_in_item),
                (top.item_ix, top.offset_in_item)
            );
        }

        /// Reveals `range` of the current text and draws a few frames.
        fn reveal_at(
            state: &Entity<TextViewState>,
            range: impl FnOnce(&str) -> std::ops::Range<usize>,
            cx: &mut VisualTestContext,
        ) {
            state.update(cx, |state, cx| {
                let text = state.rendered_text();
                let range = range(text.as_str());
                state.reveal_range(range, cx).unwrap();
            });
            for _ in 0..3 {
                draw(cx);
            }
        }

        fn assert_unmoved(
            state: &Entity<TextViewState>,
            top: gpui::ListOffset,
            cx: &mut VisualTestContext,
        ) {
            assert!(!is_pending(state, cx));
            let now = scroll_top(state, cx);
            assert_eq!(
                (now.item_ix, now.offset_in_item),
                (top.item_ix, top.offset_in_item)
            );
        }

        #[gpui::test]
        fn the_end_of_the_text_and_its_separators_reveal_the_last_line(cx: &mut TestAppContext) {
            let (state, cx) = window(&words(400), Container::Scrollable, cx);
            reveal(&state, "w399", cx);
            let top = scroll_top(&state, cx);
            assert!(top.offset_in_item > px(1000.), "{top:?}");
            // The end of the text, after the separator that ends the block.
            reveal_at(&state, |text| text.len()..text.len(), cx);
            assert_unmoved(&state, top, cx);
            // Only that separator.
            reveal_at(&state, |text| text.len() - 1..text.len(), cx);
            assert_unmoved(&state, top, cx);

            let code = (0..200)
                .map(|ix| format!("line {ix}"))
                .collect::<Vec<_>>()
                .join("\n");
            state.update(cx, |state, cx| {
                state.set_text(&format!("```\n{code}\n```"), cx)
            });
            cx.run_until_parked();
            reveal(&state, "line 199", cx);
            let top = scroll_top(&state, cx);
            assert!(top.offset_in_item > px(1000.), "{top:?}");
            reveal_at(&state, |text| text.len()..text.len(), cx);
            assert_unmoved(&state, top, cx);
        }

        #[gpui::test]
        fn the_end_of_a_block_above_reveals_its_last_line(cx: &mut TestAppContext) {
            let second = (0..400)
                .map(|ix| format!("v{ix}"))
                .collect::<Vec<_>>()
                .join(" ");
            let markdown = format!("{}\n\n{second}", words(400));
            let (state, cx) = window(&markdown, Container::Scrollable, cx);
            reveal(&state, "v399", cx);
            assert_eq!(scroll_top(&state, cx).item_ix, 1);
            // The end of the first paragraph, on the separator after it.
            reveal_at(
                &state,
                |text| {
                    let end = text.find("w399").unwrap() + "w399".len();
                    end..end
                },
                cx,
            );
            assert!(!is_pending(&state, cx));
            let top = scroll_top(&state, cx);
            assert_eq!(top.item_ix, 0, "{top:?}");
            assert!(top.offset_in_item > px(1000.), "{top:?}");
        }

        #[gpui::test]
        fn an_empty_view_has_nothing_to_reveal(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("", cx)));
            cx.run_until_parked();
            state.update(cx, |state, cx| {
                assert_eq!(state.reveal_range(0..0, cx), Ok(()));
                assert!(state.pending_reveal.is_none());
            });
        }

        #[gpui::test]
        fn revealing_a_visible_block_does_not_scroll(cx: &mut TestAppContext) {
            let markdown = format!("{}\n\n<div>html</div>\n\n{}", words(400), words(400));
            let (state, cx) = window(&markdown, Container::Scrollable, cx);
            reveal(&state, "html", cx);
            // Still in view a little further down.
            state.update(cx, |state, _| state.list_state.scroll_by(px(30.)));
            draw(cx);
            let top = scroll_top(&state, cx);
            reveal(&state, "html", cx);
            assert_unmoved(&state, top, cx);
        }

        #[gpui::test]
        fn a_line_of_an_inline_flow_counts_as_shown_once_scrolled_to(cx: &mut TestAppContext) {
            // Inline code every tenth word, so the rows are taller than the
            // body line and land between pixels.
            let markdown = (0..400)
                .map(|ix| {
                    if ix % 10 == 0 {
                        format!("`c{ix}`")
                    } else {
                        format!("w{ix}")
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
            let (state, cx) = window(&markdown, Container::Scrollable, cx);
            reveal(&state, "c390", cx);
            assert!(!is_pending(&state, cx));
            assert!(scroll_top(&state, cx).offset_in_item > px(1000.));
        }

        #[gpui::test]
        fn a_range_starting_on_a_line_break_reveals_the_next_line(cx: &mut TestAppContext) {
            let code = (0..200)
                .map(|ix| format!("line {ix}"))
                .collect::<Vec<_>>()
                .join("\n");
            let (state, cx) = window(&format!("```\n{code}\n```"), Container::Scrollable, cx);
            reveal(&state, "\nline 190", cx);
            assert!(!is_pending(&state, cx));
            let top = scroll_top(&state, cx);
            assert!(top.offset_in_item > px(1000.), "{top:?}");
        }

        #[gpui::test]
        fn a_range_starting_on_a_line_break_in_an_inline_flow_reveals_the_next_line(
            cx: &mut TestAppContext,
        ) {
            // Inline code lays the paragraph out as an inline flow.
            let lines = (0..200)
                .map(|ix| format!("line {ix} `code`"))
                .collect::<Vec<_>>()
                .join("\\\n");
            let (state, cx) = window(&lines, Container::Scrollable, cx);
            reveal(&state, "\nline 190", cx);
            assert!(!is_pending(&state, cx));
            let top = scroll_top(&state, cx);
            assert!(top.offset_in_item > px(1000.), "{top:?}");
        }

        #[gpui::test]
        fn a_reveal_is_dropped_when_its_text_before_it_changes(cx: &mut TestAppContext) {
            let (state, cx) = window(&paragraphs(200), Container::Scrollable, cx);
            let target = "first words then the target";
            let markdown = format!("{target}\n\n{}", paragraphs(200));
            state.update(cx, |state, cx| state.set_text(&markdown, cx));
            cx.run_until_parked();

            // Appending to its paragraph keeps it.
            request(&state, "target", cx, |state, cx| {
                state.set_text(&markdown.replacen("target", "target and more", 1), cx);
                assert!(state.pending_reveal.is_some());
            });
            // An edit before it in its paragraph drops it.
            request(&state, "target", cx, |state, cx| {
                state.set_text(&markdown.replacen("words", "WORDS", 1), cx);
                assert!(state.pending_reveal.is_none());
            });
        }

        #[gpui::test]
        fn a_clamped_view_does_not_reveal(cx: &mut TestAppContext) {
            let outer = ListState::new(2, ListAlignment::Top, px(1000.));
            let (state, cx) = window(&words(400), Container::Clamped(outer.clone()), cx);
            reveal(&state, "w390", cx);
            assert!(!is_pending(&state, cx));
            assert_eq!(outer.logical_scroll_top().item_ix, 0);
        }

        #[gpui::test]
        fn text_outside_every_block_reveals_its_block(cx: &mut TestAppContext) {
            let markdown = format!("{}\n\n<div>html text</div>", paragraphs(100));
            let (state, cx) = window(&markdown, Container::Scrollable, cx);
            reveal(&state, "html text", cx);
            assert!(!is_pending(&state, cx));
            assert!(
                scroll_top(&state, cx).item_ix >= 90,
                "{:?}",
                scroll_top(&state, cx)
            );
        }

        #[gpui::test]
        fn a_reveal_follows_its_text_past_an_edit_before_it(cx: &mut TestAppContext) {
            let (state, cx) = window(&paragraphs(200), Container::Scrollable, cx);
            // An inserted paragraph moves the target down one block.
            request(&state, "paragraph 150", cx, |state, cx| {
                state.set_text(&format!("inserted\n\n{}", paragraphs(200)), cx);
                assert!(state.pending_reveal.is_some());
            });
            for _ in 0..3 {
                draw(cx);
            }
            assert!(!is_pending(&state, cx));
            let top = scroll_top(&state, cx);
            assert!((141..=151).contains(&top.item_ix), "{top:?}");

            // A reveal whose text changed is dropped.
            request(&state, "paragraph 150", cx, |state, cx| {
                state.set_text(&paragraphs(200).replace("paragraph 150", "changed"), cx);
                assert!(state.pending_reveal.is_none());
            });
        }

        #[gpui::test]
        fn malformed_ranges_and_html_views_are_rejected(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let state = cx.update(|cx| cx.new(|cx| TextViewState::markdown("first\n\nsecond", cx)));
            cx.run_until_parked();
            state.update(cx, |state, cx| {
                assert_eq!(
                    state.reveal_range(std::ops::Range { start: 5, end: 3 }, cx),
                    Err(RangeHighlightError::InvalidRange(0))
                );
                assert_eq!(
                    state.reveal_range(0..100, cx),
                    Err(RangeHighlightError::InvalidRange(0))
                );
                state.reveal_range(0..5, cx).unwrap();
            });

            let html = cx.update(|cx| cx.new(|cx| TextViewState::html("<p>one</p>", cx)));
            cx.run_until_parked();
            html.update(cx, |html, cx| {
                assert_eq!(
                    html.reveal_range(0..3, cx),
                    Err(RangeHighlightError::Unsupported)
                );
            });
        }
    }
}
