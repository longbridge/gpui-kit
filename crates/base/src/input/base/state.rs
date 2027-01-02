//! A text input field that allows the user to enter text.
//!
//! Based on the `Input` example from the `gpui` crate.
//! https://github.com/zed-industries/zed/blob/main/crates/gpui/examples/input.rs
use gpui::TextAlign;
use gpui::{
    Action, App, AppContext, Bounds, ClipboardItem, Context, Edges, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, Hsla, InteractiveElement as _, IntoElement, KeyBinding,
    KeyContext, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _,
    Pixels, Point, Render, ScrollEvent, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, UTF16Selection, WeakFocusHandle,
    Window, actions, div, point, prelude::FluentBuilder as _, px,
};
use gpui::{Autocapitalize, TextInputAction, TextInputConfiguration};
use ropey::{Rope, RopeSlice};
use serde::Deserialize;
use std::borrow::Cow;
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;
use sum_tree::Bias;

use super::{
    DiagnosticSet, DisplayMap, FoldPlaceholderRenderer, GutterColumn, InputContextMenuCapabilities,
    InputEditorStyle, InputHighlighterFactory, MASK_CHAR, MaskPattern, NativeMenu, NumberStep,
    WrappingIndent,
    blink_cursor::BlinkCursor,
    change::Change,
    cursor::{CursorSelection, Selections},
    element::{
        EditorScrollbar, EditorScrollbarSnapshot, LongestLineKey, OverviewRulerRows, TextElement,
        clamp_horizontal_scroll_offset, line_number_digits_width, line_number_len,
    },
    kind::InputModeKind,
    mask_pattern::normalize_number_input,
    mode::LayoutMode,
    selection::SelectionUnit,
    undo_manager::{EditIntent, UndoManager},
};
use crate::ScrollbarPlacement;
use crate::Side;
use crate::actions::{SelectDown, SelectLeft, SelectRight, SelectUp};
use crate::event::observe_window_frame;
use crate::input::blink_cursor::CURSOR_WIDTH;
use crate::input::movement::MoveDirection;
use crate::input::rope_ext::{
    next_grapheme_boundary, next_word_end, previous_grapheme_boundary, previous_word_start,
};
use crate::input::{
    EditorLineNumberRenderer, InputEdit, InputExtras as _, Position, RopeExt as _,
    element::RIGHT_MARGIN,
    layout::{InputHit, InputHitArea, LastLayout},
};
use crate::overscroll::Overscroll;
use crate::{AutoScroll, StepAction, TestSupportExt as _};

pub(super) const EDITOR_ELEMENT_ID: &str = "input-state";

/// Vertical clearance to retain when revealing a text position.
pub(crate) enum ScrollPadding {
    Minimal,
    SurroundingLines,
}

#[derive(Action, Clone, PartialEq, Eq, Deserialize)]
#[action(namespace = input, no_json)]
pub struct Enter {
    /// Is confirm with secondary.
    pub secondary: bool,
    /// Whether the Shift modifier was held when Enter was pressed.
    pub shift: bool,
}

impl Enter {
    /// Returns true if `action` is a primary `Enter` action (`secondary: false`),
    /// regardless of whether Shift was held.
    pub fn is_primary(action: &dyn Action) -> bool {
        action.partial_eq(&Enter {
            secondary: false,
            shift: false,
        }) || action.partial_eq(&Enter {
            secondary: false,
            shift: true,
        })
    }
}

actions!(
    input,
    [
        ActivateToken,
        Backspace,
        Delete,
        DeleteToBeginningOfLine,
        DeleteToEndOfLine,
        DeleteToPreviousWordStart,
        DeleteToNextWordEnd,
        DeleteLine,
        Indent,
        Outdent,
        IndentInline,
        OutdentInline,
        ToggleComments,
        MoveUp,
        MoveDown,
        MoveLeft,
        MoveRight,
        MoveHome,
        MoveEnd,
        MovePageUp,
        MovePageDown,
        MoveLineUp,
        MoveLineDown,
        CopyLineUp,
        CopyLineDown,
        AddCursorAbove,
        AddCursorBelow,
        SelectNextOccurrence,
        SelectAllOccurrences,
        SelectAll,
        SelectToStartOfLine,
        SelectToEndOfLine,
        SelectToStart,
        SelectToEnd,
        SelectToPreviousWordStart,
        SelectToNextWordEnd,
        ShowCharacterPalette,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        MoveToStartOfLine,
        MoveToEndOfLine,
        MoveToStart,
        MoveToEnd,
        MoveToPreviousWord,
        MoveToNextWord,
        Escape,
        ToggleCodeActions,
        ShowCompletions,
        ShowHover,
        ShowSignatureHelp,
        SignatureHelpPrevious,
        SignatureHelpNext,
        Search,
        Replace,
        GoToDefinition,
        /// Opens a field to rename the symbol at the caret of an editor.
        Rename,
    ]
);

/// An event emitted by an input.
///
/// Subscribe to [`InputEditsEvent`] for the immutable edits associated with a
/// change. `Change` itself remains available for consumers that only need a
/// notification.
#[derive(Clone)]
pub enum InputEvent {
    Change,
    PressEnter { secondary: bool, shift: bool },
    Focus,
    Blur,
}

/// An immutable batch of text edits emitted for one input change.
///
/// Each entry contains the edit and the document immediately after it, in
/// application order. Unlike reading the input state in a `Change` subscriber,
/// this snapshot remains associated with its event when updates are queued.
#[derive(Clone)]
pub struct InputEditsEvent {
    edits: Vec<(InputEdit, Rope)>,
}

impl InputEditsEvent {
    /// The edits and the text after each edit, in application order.
    pub fn edits(&self) -> &[(InputEdit, Rope)] {
        &self.edits
    }
}

pub(super) const CONTEXT: &str = "Input";

pub(crate) fn init(cx: &mut App) {
    // The system the app runs on, not the one it was built for: a WebAssembly
    // build is never macOS, but its visitor may be on one.
    let os = cx.platform_info().os;
    let mac = os == gpui::OperatingSystem::Mac;
    let linux = os == gpui::OperatingSystem::Linux;
    let windows = os == gpui::OperatingSystem::Windows;
    cx.bind_keys(
        [
            Some(KeyBinding::new("backspace", Backspace, Some(CONTEXT))),
            Some(KeyBinding::new("shift-backspace", Backspace, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("ctrl-h", Backspace, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("ctrl-backspace", Backspace, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("ctrl-d", Delete, Some(CONTEXT))),
            Some(KeyBinding::new("delete", Delete, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("shift-delete", Delete, Some(CONTEXT))),
            // Windows/Linux convention: Shift+Delete cuts the selection.
            (!mac).then(|| KeyBinding::new("shift-delete", Cut, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-backspace", DeleteToBeginningOfLine, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("ctrl-k", DeleteToEndOfLine, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-delete", DeleteToEndOfLine, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("alt-backspace", DeleteToPreviousWordStart, Some(CONTEXT))),
            (!mac).then(|| {
                KeyBinding::new("ctrl-backspace", DeleteToPreviousWordStart, Some(CONTEXT))
            }),
            mac.then(|| KeyBinding::new("alt-delete", DeleteToNextWordEnd, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-delete", DeleteToNextWordEnd, Some(CONTEXT))),
            Some(KeyBinding::new(
                "enter",
                Enter {
                    secondary: false,
                    shift: false,
                },
                Some(CONTEXT),
            )),
            Some(KeyBinding::new(
                "shift-enter",
                Enter {
                    secondary: false,
                    shift: true,
                },
                Some(CONTEXT),
            )),
            Some(KeyBinding::new(
                if mac { "cmd-enter" } else { "ctrl-enter" },
                Enter {
                    secondary: true,
                    shift: false,
                },
                Some(CONTEXT),
            )),
            Some(KeyBinding::new("escape", Escape, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("ctrl-p", MoveUp, Some(CONTEXT))),
            Some(KeyBinding::new("up", MoveUp, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("ctrl-n", MoveDown, Some(CONTEXT))),
            Some(KeyBinding::new("down", MoveDown, Some(CONTEXT))),
            Some(KeyBinding::new(
                "alt-up",
                SignatureHelpPrevious,
                Some(CONTEXT),
            )),
            Some(KeyBinding::new(
                "alt-down",
                SignatureHelpNext,
                Some(CONTEXT),
            )),
            mac.then(|| KeyBinding::new("ctrl-b", MoveLeft, Some(CONTEXT))),
            Some(KeyBinding::new("left", MoveLeft, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("ctrl-f", MoveRight, Some(CONTEXT))),
            Some(KeyBinding::new("right", MoveRight, Some(CONTEXT))),
            Some(KeyBinding::new("pageup", MovePageUp, Some(CONTEXT))),
            Some(KeyBinding::new("pagedown", MovePageDown, Some(CONTEXT))),
            Some(KeyBinding::new("tab", IndentInline, Some(CONTEXT))),
            Some(KeyBinding::new("shift-tab", OutdentInline, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-]", Indent, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-]", Indent, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-[", Outdent, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-[", Outdent, Some(CONTEXT))),
            Some(KeyBinding::new("shift-left", SelectLeft, Some(CONTEXT))),
            Some(KeyBinding::new("shift-right", SelectRight, Some(CONTEXT))),
            Some(KeyBinding::new("shift-up", SelectUp, Some(CONTEXT))),
            Some(KeyBinding::new("shift-down", SelectDown, Some(CONTEXT))),
            (!mac && !linux).then(|| KeyBinding::new("shift-alt-left", SelectLeft, Some(CONTEXT))),
            (!mac && !linux)
                .then(|| KeyBinding::new("shift-alt-right", SelectRight, Some(CONTEXT))),
            // Avoid Ctrl+Alt+arrows on Linux, where desktops may reserve them.
            mac.then(|| KeyBinding::new("cmd-alt-up", AddCursorAbove, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-alt-down", AddCursorBelow, Some(CONTEXT))),
            windows.then(|| KeyBinding::new("ctrl-alt-up", AddCursorAbove, Some(CONTEXT))),
            (!mac && !windows)
                .then(|| KeyBinding::new("shift-alt-up", AddCursorAbove, Some(CONTEXT))),
            windows.then(|| KeyBinding::new("ctrl-alt-down", AddCursorBelow, Some(CONTEXT))),
            (!mac && !windows)
                .then(|| KeyBinding::new("shift-alt-down", AddCursorBelow, Some(CONTEXT))),
            Some(KeyBinding::new("home", MoveHome, Some(CONTEXT))),
            Some(KeyBinding::new("end", MoveEnd, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-home", MoveToStart, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-end", MoveToEnd, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-shift-home", SelectToStart, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-shift-end", SelectToEnd, Some(CONTEXT))),
            Some(KeyBinding::new(
                "shift-home",
                SelectToStartOfLine,
                Some(CONTEXT),
            )),
            Some(KeyBinding::new(
                "shift-end",
                SelectToEndOfLine,
                Some(CONTEXT),
            )),
            mac.then(|| KeyBinding::new("ctrl-shift-a", SelectToStartOfLine, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("ctrl-shift-e", SelectToEndOfLine, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("shift-cmd-left", SelectToStartOfLine, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("shift-cmd-right", SelectToEndOfLine, Some(CONTEXT))),
            (mac || linux).then(|| {
                KeyBinding::new("alt-shift-left", SelectToPreviousWordStart, Some(CONTEXT))
            }),
            (!mac).then(|| {
                KeyBinding::new("ctrl-shift-left", SelectToPreviousWordStart, Some(CONTEXT))
            }),
            (mac || linux)
                .then(|| KeyBinding::new("alt-shift-right", SelectToNextWordEnd, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-shift-right", SelectToNextWordEnd, Some(CONTEXT))),
            (mac && !cfg!(target_family = "wasm"))
                .then(|| KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-a", SelectAll, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-a", SelectAll, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-c", Copy, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-c", Copy, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-x", Cut, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-x", Cut, Some(CONTEXT))),
            // Unbound in a browser, Cmd+V reaches the page as a `paste` event, which
            // needs no clipboard permission and works without `https`.
            (mac && !cfg!(target_family = "wasm"))
                .then(|| KeyBinding::new("cmd-v", Paste, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-v", Paste, Some(CONTEXT))),
            // Windows/Linux convention: Ctrl+Insert copies, Shift+Insert pastes.
            (!mac).then(|| KeyBinding::new("ctrl-insert", Copy, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("shift-insert", Paste, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("ctrl-a", MoveHome, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-left", MoveHome, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("ctrl-e", MoveEnd, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-right", MoveEnd, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-z", Undo, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-shift-z", Redo, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-up", MoveToStart, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-down", MoveToEnd, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("alt-left", MoveToPreviousWord, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("alt-right", MoveToNextWord, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-left", MoveToPreviousWord, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-right", MoveToNextWord, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-shift-up", SelectToStart, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-shift-down", SelectToEnd, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-z", Undo, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-y", Redo, Some(CONTEXT))),
            // GTK, and most editors on Windows and Linux, redo with Ctrl+Shift+Z.
            (!mac).then(|| KeyBinding::new("ctrl-shift-z", Redo, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-.", ToggleCodeActions, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-.", ToggleCodeActions, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-f", Search, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-f", Search, Some(CONTEXT))),
            mac.then(|| KeyBinding::new("cmd-shift-f", Replace, Some(CONTEXT))),
            (!mac).then(|| KeyBinding::new("ctrl-h", Replace, Some(CONTEXT))),
        ]
        .into_iter()
        .flatten(),
    );
}

/// A mouse position resolved for a columnar (block) selection.
///
/// A position past the end of a short row has no glyph to land on, so `offset` clips to
/// that row's end and `columns_past_line_end` keeps what the clip dropped. Together they
/// say which column the pointer really reached, which is what a block spanning rows of
/// different lengths has to be measured in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ColumnarPoint {
    offset: usize,
    columns_past_line_end: usize,
}

impl ColumnarPoint {
    pub(super) fn new(offset: usize, columns_past_line_end: usize) -> Self {
        Self {
            offset,
            columns_past_line_end,
        }
    }
}

/// The document and selections a paste was asked to replace, taken when the
/// `Paste` action ran so a clipboard read that resolves later can tell
/// whether it still applies. See [`InputBaseState::paste_target`].
#[derive(Debug, PartialEq)]
struct PasteTarget {
    document_revision: u64,
    selections: Vec<CursorSelection>,
}

/// Caret positioning geometry from the input's latest prepaint.
///
/// Stashed during prepaint so caret-anchored popups can position themselves
/// from the current frame's geometry in their deferred prepaint.
#[derive(Clone, Copy, Debug)]
#[doc(hidden)]
pub struct PrepaintCaretGeometry {
    cursor_bounds: Bounds<Pixels>,
    line_height: Pixels,
    input_bounds: Bounds<Pixels>,
    scroll_offset: Point<Pixels>,
    pub(super) scroll_y_f64: f64,
    /// A resize owns visibility while its requested repaint settles.
    pub(super) resize_reveal_owned: bool,
}

impl PrepaintCaretGeometry {
    pub(super) fn new(
        cursor_bounds: Bounds<Pixels>,
        line_height: Pixels,
        input_bounds: Bounds<Pixels>,
        scroll_offset: Point<Pixels>,
    ) -> Self {
        Self {
            cursor_bounds,
            line_height,
            input_bounds,
            scroll_offset,
            scroll_y_f64: f64::from(f32::from(scroll_offset.y)),
            resize_reveal_owned: false,
        }
    }

    /// The active caret's bounds from the fresh prepaint layout.
    pub fn cursor_bounds(&self) -> Bounds<Pixels> {
        self.cursor_bounds
    }

    /// Line height from the fresh prepaint layout.
    pub fn line_height(&self) -> Pixels {
        self.line_height
    }

    /// The input container bounds from the fresh prepaint.
    pub fn input_bounds(&self) -> Bounds<Pixels> {
        self.input_bounds
    }

    /// The scroll offset that will be in effect after paint, clamped like
    /// `InputBaseState::update_scroll_offset` clamps it.
    pub fn scroll_offset(&self) -> Point<Pixels> {
        self.scroll_offset
    }
}

/// The shared text-editing engine behind [`crate::input::InputState`],
/// [`crate::input::TextareaState`] and [`crate::input::EditorState`].
///
/// `M` is the mode marker: it carries no data and only decides which methods
/// exist, so an ordinary input cannot reach the editor's language features.
///
/// The three states are type aliases of this one, which is why this name is
/// public: an alias is only as usable as the type behind it, so hiding this
/// would leave `InputState` unable to do anything. Prefer naming the aliases
/// — write `InputState`, not `InputBaseState<InputMode>`.
pub struct InputBaseState<M: InputModeKind> {
    /// State only this mode needs. See [`InputModeKind::Extras`].
    pub(crate) extras: M::Extras,
    pub(super) focus_handle: FocusHandle,
    selection_focus: Option<WeakFocusHandle>,
    pub(super) mode: LayoutMode,
    pub(super) text: Rope,
    pub(super) display_map: DisplayMap,
    /// The display rows version the spacer provider was last asked at, `None`
    /// when it must be asked again.
    pub(super) spacers_asked: Option<usize>,
    pub(super) undo_manager: UndoManager,
    pub(super) inline_tokens: Option<Box<super::inline_tokens::InlineTokenStore>>,
    pub(super) pending_token: Option<super::InlineToken>,
    pub(super) replaying_history: bool,
    pub(super) validated_token_edit: bool,
    pub(super) document_revision: u64,
    /// The document and decorations revisions, and whether masked, that soft wrap's font
    /// spans were last worked out from. See `sync_font_spans`.
    pub(super) font_spans_key: Option<(u64, u64, bool)>,
    pub(super) token_presentation: super::InlineTokenPresentation,
    pub(super) token_layout_cache: Option<Box<super::token_presentation::TokenLayoutCache>>,
    /// Real per-frame bounds of the placed token elements, keyed by token
    /// start offset; used for hover payloads and stale-hover reconciliation.
    pub(super) token_bounds: std::collections::HashMap<usize, Bounds<Pixels>>,
    /// The currently hovered token: its entered span, last measured bounds,
    /// and UTF-16 range as of entry. Retained so hover exit can still be
    /// delivered when the token is removed, replaced, scrolled out, or
    /// disabled.
    pub(super) hovered_token: Option<super::token_presentation::HoverSnapshot>,
    pub(super) pending_token_hover_exits: Vec<super::token_presentation::HoverSnapshot>,
    /// The start offset of a pressed token, with the document revision and
    /// pointer position at the press.
    pub(super) pressed_token: Option<(usize, u64, Point<Pixels>)>,
    pub(super) search_session: super::SearchSession,
    /// Advances every time search is explicitly invoked. See
    /// [`InputBaseState::search_activation_revision`].
    pub(super) search_activation_revision: u64,
    pub(super) searchable: bool,
    pub(super) replaceable: bool,
    pub(super) soft_wrap: bool,
    pub(super) wrapping_indent: WrappingIndent,
    /// When false, Tab inserts a literal tab instead of indenting.
    pub(super) indent_with_tab: bool,
    /// When false, Tab and Shift-Tab propagate for focus navigation instead of editing.
    pub(super) accepts_tab: bool,
    pub(super) scroll_beyond_last_line: Option<usize>,
    pub(super) cursor_surrounding_lines: Option<usize>,
    pub(super) blink_cursor: Entity<BlinkCursor>,
    pub(super) loading: bool,
    /// The cursors and selections.
    ///
    /// Always contains at least one selection where index 0 is the active cursor.
    pub(super) selections: Selections,
    /// The word or line a double or triple click selected, while a drag from it lasts.
    pub(super) selected_unit: Option<SelectionUnit>,
    /// The marked range is the temporary insert text on IME typing.
    pub(super) ime_marked_range: Option<CursorSelection>,
    /// Text before an unannounced IME composition, until the next change.
    ime_original_text: Option<Rope>,
    pub(super) last_layout: Option<LastLayout>,
    /// Fresh caret geometry stashed during prepaint for caret-anchored popups.
    ///
    /// Popups are positioned in their deferred prepaint, which runs after the
    /// input's prepaint but before its paint.
    pub(crate) prepaint_caret_geometry: Option<PrepaintCaretGeometry>,
    pub(super) last_cursor: Option<usize>,
    /// Where the platform was last told the caret is, for its IME panel.
    pub(super) ime_anchor: Option<(Point<Pixels>, Option<Bounds<Pixels>>)>,
    /// The input container bounds
    pub(super) input_bounds: Bounds<Pixels>,
    /// The text bounds
    pub(super) last_bounds: Option<Bounds<Pixels>>,
    /// The fully visible part of the window this input last asked its scroll
    /// containers to reveal it in, while focused. `None` while unfocused.
    pub(super) revealed_viewport: Option<Bounds<Pixels>>,
    /// The gutter bounds, `None` without a gutter.
    pub(super) last_gutter_bounds: Option<Bounds<Pixels>>,
    pub(super) last_selected_range: Option<CursorSelection>,
    /// The current edit batch, copied into an event when a change is emitted.
    pub(super) last_input_edits: Vec<(InputEdit, Rope)>,
    pub(super) selecting: bool,
    /// Anchor point of an in-progress columnar (block) selection.
    pub(super) column_select_start: Option<ColumnarPoint>,
    /// The selection a long press made, with its handles and edit menu.
    pub(super) touch_selection: super::touch::TouchSelection,
    pub(crate) disabled: bool,
    pub(crate) readonly: bool,
    pub(crate) text_align: TextAlign,
    pub(super) masked: bool,
    pub(super) clean_on_escape: bool,
    pub(super) submit_on_enter: bool,
    /// Overrides for [`Self::text_input_configuration`].
    pub(super) input_action: Option<TextInputAction>,
    pub(super) autocorrect: Option<bool>,
    pub(super) autocapitalize: Option<Autocapitalize>,
    pub(super) show_whitespaces: bool,
    /// This flag tells the renderer to prefer the end of the current visual line.
    pub(crate) cursor_line_end_affinity: bool,
    pub(super) pattern: Option<regex::Regex>,
    pub(super) validate: Option<Box<dyn Fn(&str, &mut App) -> bool + 'static>>,
    /// The step strategy for [`super::NumberInput`] to increment/decrement.
    /// See [`Self::step`] and [`Self::step_by`].
    pub(crate) number_step: Option<NumberStep>,
    /// The minimum value for [`super::NumberInput`]. See [`Self::min`].
    pub(crate) number_min: Option<f64>,
    /// The maximum value for [`super::NumberInput`]. See [`Self::max`].
    pub(crate) number_max: Option<f64>,
    pub(crate) scroll_handle: ScrollHandle,
    /// Whether the text stretches past its ends, see [`Self::scroll_bounce`].
    scroll_bounce: bool,
    /// The text's stretch past an end, while it lasts.
    pub(super) overscroll: Overscroll,
    /// The wheel gesture the text keeps while it bounces.
    wheel_hold: crate::scroll_bounce::WheelHold,
    /// Whether the text took the current wheel event, decided in the
    /// capture phase where the scroll areas around it are known.
    pub(super) wheel_taken: Option<bool>,
    /// A pending physical start transferred with this dispatch's claim.
    pub(super) wheel_start: bool,
    /// The deferred scroll offset to apply on next layout.
    pub(crate) deferred_scroll_offset: Option<Point<Pixels>>,
    /// Authoritative `f64` vertical scroll offset (`<= 0.0`) to preserve precision past `2^24` px.
    pub(crate) scroll_y_f64: f64,
    pub(crate) deferred_scroll_y_f64: Option<f64>,
    pub(crate) last_synced_handle_y: Cell<Pixels>,
    /// Authoritative `f64` scrollable height in pixels.
    pub(crate) scroll_height_f64: f64,
    /// The size of the scrollable content.
    pub(crate) scroll_size: gpui::Size<Pixels>,
    pub(super) editor_scrollbar_snapshot: Cell<Option<EditorScrollbarSnapshot>>,
    /// Overview ruler marks in display rows, kept between frames.
    pub(super) overview_ruler_rows: std::cell::RefCell<OverviewRulerRows>,
    pub(super) scrollbar_placement: ScrollbarPlacement,
    pub(super) gutter_side: Side,
    pub(super) gutter_order: [GutterColumn; 4],
    /// The widest measured unwrapped line width and what it was measured for.
    pub(super) longest_line_width: Cell<Option<(LongestLineKey, Pixels)>>,
    /// Cell geometry of long visible lines, shaped one window at a time.
    pub(super) long_lines: std::cell::RefCell<super::long_lines::LongLineCache>,
    pub(super) editor_paddings: Edges<Pixels>,
    /// The style this state paints with: what was projected onto it, with
    /// every colour left unset resolved from the palette that is current. It
    /// is rebuilt at the top of every render, which is what keeps it current
    /// when the palette changes after the state was built.
    pub(super) editor_style: InputEditorStyle,
    /// What a consumer projected, kept verbatim so that resolution never
    /// consumes its own output: resolving in place would fill the unset
    /// colours once and then never see them as unset again, which is the same
    /// freeze in a different place.
    projected_editor_style: InputEditorStyle,
    pub(super) fold_placeholder_renderer: Option<FoldPlaceholderRenderer>,
    pub(super) fold_background: Option<Hsla>,
    pub(super) accessibility: Option<InputAccessibility>,
    /// The multi-line text runs of the last frame, reused while their lines are unchanged.
    pub(super) a11y_text_cache: Option<super::a11y_text::A11yTextCache>,
    pub(super) a11y_folds: Option<Box<super::a11y_text::A11yFolds>>,
    /// The text runs each render gave to an assistive client.
    #[cfg(test)]
    pub(super) a11y_given_runs:
        std::cell::RefCell<Vec<Rc<Cell<Option<super::a11y_text::GivenRuns>>>>>,
    /// What paints in place of Base's editor scrollbar, when a consumer
    /// supplies its own.
    pub(super) scrollbar_renderer: Option<crate::input::EditorScrollbarRenderer>,

    /// The mask pattern for formatting the input text
    pub(crate) mask_pattern: MaskPattern,
    /// Whether the `mask_pattern` was explicitly set (via [`Self::mask_pattern`]
    /// or [`Self::set_mask_pattern`]), to let [`super::NumberInput`] only apply
    /// its default mask when the user has not made an explicit choice.
    pub(super) mask_pattern_set: bool,
    pub(super) placeholder: SharedString,

    /// Diagnostic currently requested by pointer hover; applications render it.
    pub(super) diagnostic_popover: Option<Rc<crate::input::DiagnosticEntry>>,

    /// What checks the spelling, when something does.
    pub(super) spelling: Option<super::spelling::Spelling>,

    context_menu_handler: Option<
        Rc<dyn Fn(NativeMenu, InputContextMenuCapabilities, Point<Pixels>, &mut Window, &mut App)>,
    >,
    pending_context_menu: Option<(Point<Pixels>, usize, Option<InputHit>)>,
    context_menu_offset: Option<usize>,
    context_menu_hit: Option<InputHit>,

    /// Whether the context menu that shows on right-click is enabled.
    ///
    pub(super) enable_context_menu: bool,

    /// A flag to indicate if we are currently inserting a completion item.
    pub(super) completion_inserting: bool,
    pub(super) overlay_action_handler: Option<
        Rc<
            dyn Fn(
                super::InputOverlayKind,
                Box<dyn Action>,
                &mut Window,
                &mut Context<InputBaseState<M>>,
            ) -> bool,
        >,
    >,

    /// A flag to indicate if we have a pending update to the text.
    ///
    /// If true, will call some update (for example LSP, Syntax Highlight) before render.
    _pending_update: bool,
    /// A flag to indicate if we should ignore the next completion event.
    pub(super) silent_replace_text: bool,
    /// A flag to indicate if we should emit InputEvents.
    pub(super) emit_events: bool,

    _subscriptions: Vec<Subscription>,

    pub(super) auto_scroll: AutoScroll,
}

/// Accessibility presentation for the editor's existing keyboard-focus boundary.
///
/// Frames and their addon controls keep their own identities. This projection
/// does not create a focus handle or register another text Tab stop. The engine
/// supplies the live value and guards accessibility actions against its current
/// disabled, read-only and masked state.
#[derive(Clone, Debug)]
pub struct InputAccessibility {
    role: Option<gpui::Role>,
    label: Option<SharedString>,
    placeholder: Option<SharedString>,
    accessibility_id: Option<SharedString>,
    expanded: Option<bool>,
    value_exposed: bool,
}

impl InputAccessibility {
    pub fn new(role: Option<gpui::Role>) -> Self {
        Self {
            role,
            label: None,
            placeholder: None,
            accessibility_id: None,
            expanded: None,
            value_exposed: true,
        }
    }

    pub fn with_label(mut self, label: Option<SharedString>) -> Self {
        self.label = label;
        self
    }

    pub fn with_placeholder(mut self, placeholder: Option<SharedString>) -> Self {
        self.placeholder = placeholder;
        self
    }

    pub fn with_accessibility_id(mut self, id: Option<SharedString>) -> Self {
        self.accessibility_id = id;
        self
    }

    /// Whether the popup this editor controls is open, as for an editor with
    /// the combo box role. `None` exposes no expanded state.
    pub fn with_expanded(mut self, expanded: Option<bool>) -> Self {
        self.expanded = expanded;
        self
    }

    /// Suppress values for secret content even when the mask is revealed.
    pub fn with_value_exposed(mut self, exposed: bool) -> Self {
        self.value_exposed = exposed;
        self
    }

    pub fn role(&self) -> Option<gpui::Role> {
        self.role
    }

    pub fn label(&self) -> Option<&SharedString> {
        self.label.as_ref()
    }

    pub fn placeholder(&self) -> Option<&SharedString> {
        self.placeholder.as_ref()
    }

    pub fn accessibility_id(&self) -> Option<&SharedString> {
        self.accessibility_id.as_ref()
    }

    pub fn expanded(&self) -> Option<bool> {
        self.expanded
    }

    pub fn value_exposed(&self) -> bool {
        self.value_exposed
    }
}

/// Read-only styling data exposed to presentation facades.
///
/// The fields are private and read through the methods below, so that a new
/// one can be added without breaking the facades.
#[derive(Clone)]
pub struct InputPresentation {
    focus_handle: FocusHandle,
    disabled: bool,
    readonly: bool,
    loading: bool,
    masked: bool,
    multi_line: bool,
    code_editor: bool,
    gutter_side: Side,
    text_align: TextAlign,
    placeholder: SharedString,
    mask_placeholder: Option<String>,
}

impl InputPresentation {
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    pub fn is_readonly(&self) -> bool {
        self.readonly
    }

    /// Returns true if the user is allowed to change the text.
    ///
    /// See also: [`InputBaseState::is_editable`].
    pub fn is_editable(&self) -> bool {
        !self.disabled && !self.readonly
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn is_masked(&self) -> bool {
        self.masked
    }

    pub fn is_multi_line(&self) -> bool {
        self.multi_line
    }

    pub fn is_code_editor(&self) -> bool {
        self.code_editor
    }

    pub fn gutter_side(&self) -> Side {
        self.gutter_side
    }

    pub fn text_align(&self) -> TextAlign {
        self.text_align
    }

    pub fn placeholder(&self) -> &SharedString {
        &self.placeholder
    }

    /// The placeholder derived from the mask pattern, e.g.: `(___) ___-____`.
    pub fn mask_placeholder(&self) -> Option<&str> {
        self.mask_placeholder.as_deref()
    }
}

impl<M: InputModeKind> EventEmitter<InputEvent> for InputBaseState<M> {}
impl<M: InputModeKind> EventEmitter<InputEditsEvent> for InputBaseState<M> {}

impl<M: InputModeKind> InputBaseState<M> {
    #[doc(hidden)]
    pub fn cursor_layout(&self) -> Option<(Bounds<Pixels>, Pixels)> {
        let layout = self.last_layout.as_ref()?;
        let mut bounds = layout.cursor_bounds?;
        bounds.origin.y -= self.scroll_handle.offset().y;
        Some((bounds, layout.line_height))
    }

    /// Caret geometry from the latest prepaint, for caret-anchored popups.
    ///
    /// Popups positioned in their deferred prepaint read this to anchor to
    /// the current frame's caret instead of the previous frame's paint.
    #[doc(hidden)]
    pub fn prepaint_caret_geometry(&self) -> Option<PrepaintCaretGeometry> {
        self.prepaint_caret_geometry
    }

    pub fn input_bounds(&self) -> Bounds<Pixels> {
        self.input_bounds
    }

    pub fn text_bounds(&self) -> Option<Bounds<Pixels>> {
        self.last_bounds
    }

    /// The width the gutter reserved for line numbers in the last layout.
    ///
    /// Zero when line numbers are off or before the first frame is laid out.
    /// Overlays that align to the text (page guides, column rulers) can add it
    /// to `text_bounds().origin.x` instead of guessing the gutter.
    pub fn line_number_width(&self) -> Pixels {
        self.last_layout
            .as_ref()
            .map_or(px(0.), |layout| layout.line_number_width)
    }

    /// The cached display map for querying wrapped rows and display positions.
    ///
    /// Reading this does not prepare text or force layout. Before the first
    /// layout, [`DisplayMap::wrap_row_count`] can be zero; prepared empty text
    /// has one row. The count describes content, independent of minimum rows,
    /// auto-grow limits and viewport height.
    ///
    /// Text edits use the cached wrapping parameters. Layout refreshes the
    /// cache after width or font changes; consume that count on a subsequent
    /// render, or use [`Self::prewrap`] to prepare it before the first layout.
    ///
    /// After a wrap width or font change, layout wraps the lines on screen at once and
    /// the others over the next frames. Until a line is wrapped, its rows are
    /// an estimate, so the counts can change on the frames that follow, each
    /// time with a new [`DisplayMap::version`]. An auto-grow input wraps every
    /// line at once.
    ///
    /// The map covers the whole buffer, including lines outside the viewport,
    /// and the state owns all updates. Use [`DisplayMap::version`] to
    /// invalidate cached mappings after edits, rewrapping, or folding changes.
    ///
    /// Display coordinates describe text after wrapping and folding, with the
    /// spacer rows between lines. They do not include inline completion ghost
    /// lines; use [`Self::row_bounds`] for the actual painted geometry of a
    /// visible buffer line.
    pub fn display_map(&self) -> &DisplayMap {
        &self.display_map
    }

    /// Wrap the text for `font`, `font_size` and `width` before the first
    /// layout, so that [`DisplayMap::wrap_row_count`] is known on the first frame.
    ///
    /// Call it after setting the value and the wrapping indent. `width` is the
    /// width of the input's text area: its width less its padding, and less
    /// the line-number gutter for an editor with line numbers. It wraps as
    /// layout does, a little short of that width and with the state's wrapping
    /// indent. Once the input has been laid out this does nothing, and layout
    /// keeps the wrap up to date. The font and font size must match the input's
    /// actual text style.
    pub fn prewrap(
        &mut self,
        font: gpui::Font,
        font_size: Pixels,
        width: Pixels,
        cx: &mut Context<Self>,
    ) {
        if self.last_layout.is_some() {
            return;
        }
        let wrap_width = (width - RIGHT_MARGIN).max(px(1.));
        self.display_map.set_font(font, font_size, cx);
        self.display_map
            .set_tab_size(self.mode.tab_size().tab_size, cx);
        self.display_map
            .on_layout_changed(self.soft_wrap.then_some(wrap_width), cx);
        self.display_map
            .set_wrapping_indent(self.wrapping_indent, cx);
        self.sync_font_spans(cx);
        self.display_map.ensure_text_prepared(&self.text, cx);
    }

    pub fn diagnostic_popover(&self) -> Option<Rc<crate::input::DiagnosticEntry>> {
        self.diagnostic_popover.clone()
    }

    pub fn presentation(&self) -> InputPresentation {
        InputPresentation {
            focus_handle: self.focus_handle.clone(),
            disabled: self.disabled,
            readonly: self.readonly,
            loading: self.loading,
            masked: self.masked,
            multi_line: self.is_multi_line(),
            code_editor: self.is_code_editor(),
            gutter_side: self.gutter_side,
            text_align: self.text_align,
            placeholder: self.placeholder.clone(),
            mask_placeholder: self.mask_pattern.placeholder(),
        }
    }

    /// Whether this input spans more than one line.
    ///
    /// Answered by the mode marker, which is fixed when the state is built.
    /// [`LayoutMode`] holds the row counts and growth policy, not the kind.
    #[inline]
    /// Whether this input paints scrollbars.
    ///
    /// Only a multi-line input can scroll: a single-line input keeps its
    /// caret in view by moving its own offset, and never has a viewport a
    /// user could drag. Adding the editor scrollbar to every input put a
    /// thumb inside every text field, which is a control the field does not
    /// have.
    pub(crate) fn shows_scrollbar(&self) -> bool {
        self.is_multi_line()
    }

    pub fn is_multi_line(&self) -> bool {
        M::MULTI_LINE
    }

    /// Whether this input is a single-line text field. See [`Self::is_multi_line`].
    #[inline]
    pub fn is_single_line(&self) -> bool {
        !M::MULTI_LINE
    }

    /// The key context of this input. `readonly` leaves Enter and Space to
    /// whatever an input that cannot be edited is the trigger of.
    ///
    /// Built from its entries, as this runs every frame and parsing the same
    /// text would copy each of them.
    fn key_context(&self) -> KeyContext {
        let mut context = KeyContext::default();
        context.add(CONTEXT);
        if self.is_code_editor() {
            context.set("mode", "editor");
        }
        if !self.is_editable() {
            context.add("readonly");
        }
        context
    }

    /// Whether this input is a source-code editor.
    #[inline]
    pub fn is_code_editor(&self) -> bool {
        M::CODE_EDITOR
    }

    /// Whether the user is allowed to copy the selection out.
    ///
    /// A masked input keeps its value out of the clipboard.
    pub fn is_copyable(&self) -> bool {
        self.selections.iter().any(|sel| !sel.is_empty()) && !self.masked
    }

    pub fn context_menu_capabilities(&self) -> InputContextMenuCapabilities {
        let (go_to_definition, code_actions) = self.extras.context_menu_capabilities();
        InputContextMenuCapabilities::new()
            .disabled(self.disabled)
            .readonly(self.readonly)
            .code_editor(self.is_code_editor())
            .selection(!self.active_selection().is_empty())
            .masked(self.masked)
            .go_to_definition(go_to_definition)
            .code_actions(code_actions)
    }

    pub fn set_text_align(&mut self, text_align: TextAlign, cx: &mut Context<Self>) {
        if !self.is_single_line() || self.text_align == text_align {
            return;
        }

        self.text_align = text_align;
        cx.notify();
    }

    /// Flip the password mask.
    ///
    /// Setting the mask is a single-line method, but flipping it stays here:
    /// the reveal button is rendered from the generic path, and it can only be
    /// switched on through [`crate::input::InputState`] anyway.
    pub fn toggle_masked(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.change_masked(!self.masked, cx);
    }

    /// The mask and the text differ in width, so the caret moves. If it is in
    /// view, the next layout reveals it again; otherwise the scroll is kept.
    fn change_masked(&mut self, masked: bool, cx: &mut Context<Self>) {
        let view = self.input_bounds;
        // Not `cursor_bounds`: a right-aligned caret is drawn at the edge even
        // when its place in the text is out of view.
        let caret_in_view = self
            .range_to_bounds(&(self.cursor()..self.cursor()))
            .is_some_and(|caret| {
                caret.left() >= view.left() - px(0.01) && caret.left() <= view.right() + px(0.01)
            });
        if self.masked != masked && caret_in_view {
            self.last_selected_range = None;
        }
        self.masked = masked;
        if masked {
            self.a11y_text_cache = None;
        }
        cx.notify();
    }

    pub fn on_context_menu(
        &mut self,
        handler: Rc<
            dyn Fn(NativeMenu, InputContextMenuCapabilities, Point<Pixels>, &mut Window, &mut App),
        >,
    ) {
        self.context_menu_handler = Some(handler);
    }

    /// Keeps the selection highlighted while this popup or one of its children has focus.
    ///
    /// This does not transfer keyboard focus or keep the caret visible. The
    /// association holds only a weak focus handle. Pass `None` to clear it.
    pub fn set_selection_focus(&mut self, focus: Option<FocusHandle>, cx: &mut Context<Self>) {
        self.selection_focus = focus.as_ref().map(FocusHandle::downgrade);
        cx.notify();
    }

    /// Whether the input or its associated selection popup has focus.
    pub fn has_selection_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.is_focused(window)
            || self
                .selection_focus
                .as_ref()
                .and_then(WeakFocusHandle::upgrade)
                .is_some_and(|focus| focus.is_focused(window) || focus.contains_focused(window, cx))
    }

    /// Build the engine. Each mode's own `new` sets its layout on top of this.
    fn new_in_mode(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let blink_cursor = cx.new(BlinkCursor::new);
        let undo_manager = UndoManager::new();

        let _subscriptions = vec![
            // Key bindings can consume events before on_key_down. Observe input
            // before action dispatch so every keystroke resets the blink delay.
            cx.intercept_keystrokes({
                let focus_handle = focus_handle.clone();
                let blink_cursor = blink_cursor.downgrade();
                move |_, window, cx| {
                    if focus_handle.is_focused(window) {
                        _ = blink_cursor.update(cx, |cursor, cx| cursor.pause(cx));
                    }
                }
            }),
            // Observe the blink cursor to repaint the view when it changes.
            cx.observe(&blink_cursor, |_, _, cx| cx.notify()),
            // Blink the cursor when the window is active, pause when it's not.
            cx.observe_window_activation(window, |input, window, cx| {
                if !window.is_window_active() {
                    input.cancel_mouse_gesture(cx);
                }
                if window.is_window_active() {
                    let focus_handle = input.focus_handle.clone();
                    if focus_handle.is_focused(window) {
                        input.blink_cursor.update(cx, |blink_cursor, cx| {
                            blink_cursor.start(cx);
                        });
                    }
                }
            }),
            observe_window_frame(window, cx, |input, cx| input.cancel_mouse_gesture(cx)),
            cx.on_focus(&focus_handle, window, Self::on_focus),
            cx.on_blur(&focus_handle, window, Self::on_blur),
        ];

        let text_style = window.text_style();

        Self {
            extras: M::Extras::default(),
            focus_handle: focus_handle.clone(),
            selection_focus: None,
            text: "".into(),
            display_map: DisplayMap::new(text_style.font(), window.rem_size(), None),
            spacers_asked: None,
            search_session: super::SearchSession::default(),
            search_activation_revision: 0,
            searchable: false,
            replaceable: true,
            soft_wrap: true,
            wrapping_indent: WrappingIndent::default(),
            indent_with_tab: true,
            accepts_tab: true,
            scroll_beyond_last_line: None,
            cursor_surrounding_lines: None,
            blink_cursor,
            undo_manager,
            inline_tokens: None,
            pending_token: None,
            replaying_history: false,
            validated_token_edit: false,
            document_revision: 0,
            font_spans_key: None,
            token_presentation: Default::default(),
            token_bounds: Default::default(),
            hovered_token: None,
            pending_token_hover_exits: Vec::new(),
            token_layout_cache: None,
            pressed_token: None,
            selections: Selections::default(),
            selected_unit: None,
            ime_marked_range: None,
            ime_original_text: None,
            input_bounds: Bounds::default(),
            selecting: false,
            touch_selection: Default::default(),
            disabled: false,
            readonly: false,
            text_align: TextAlign::Left,
            masked: false,
            clean_on_escape: false,
            submit_on_enter: false,
            input_action: None,
            autocorrect: None,
            autocapitalize: None,
            show_whitespaces: false,
            loading: false,
            pattern: None,
            validate: None,
            number_step: Some(NumberStep::Fixed(1.)),
            number_min: None,
            number_max: None,
            mode: LayoutMode::default(),
            last_layout: None,
            prepaint_caret_geometry: None,
            last_bounds: None,
            revealed_viewport: None,
            last_gutter_bounds: None,
            last_selected_range: None,
            last_input_edits: Vec::new(),
            column_select_start: None,
            last_cursor: None,
            ime_anchor: None,
            scroll_handle: ScrollHandle::new(),
            scroll_bounce: crate::ScrollBounce::enabled_by_default(),
            overscroll: Overscroll::default(),
            wheel_hold: Default::default(),
            wheel_taken: None,
            wheel_start: false,
            scroll_size: gpui::size(px(0.), px(0.)),
            scroll_y_f64: 0.0,
            deferred_scroll_y_f64: None,
            last_synced_handle_y: Cell::new(px(0.)),
            scroll_height_f64: 0.0,
            editor_scrollbar_snapshot: Cell::new(None),
            overview_ruler_rows: Default::default(),
            scrollbar_placement: ScrollbarPlacement::default(),
            gutter_side: Side::Left,
            gutter_order: GutterColumn::DEFAULT_ORDER,
            longest_line_width: Cell::new(None),
            long_lines: Default::default(),
            editor_paddings: Edges::default(),
            deferred_scroll_offset: None,
            placeholder: SharedString::default(),
            mask_pattern: MaskPattern::default(),
            mask_pattern_set: false,
            editor_style: InputEditorStyle::default(),
            projected_editor_style: InputEditorStyle::default(),
            fold_placeholder_renderer: None,
            fold_background: None,
            accessibility: None,
            a11y_text_cache: None,
            a11y_folds: None,
            #[cfg(test)]
            a11y_given_runs: Default::default(),
            scrollbar_renderer: None,
            diagnostic_popover: None,
            spelling: None,
            context_menu_handler: None,
            pending_context_menu: None,
            context_menu_offset: None,
            context_menu_hit: None,
            enable_context_menu: true,
            completion_inserting: false,
            overlay_action_handler: None,
            silent_replace_text: false,
            emit_events: true,
            _subscriptions,
            _pending_update: false,
            cursor_line_end_affinity: false,
            auto_scroll: AutoScroll::default(),
        }
    }

    /// Sets whether the context menu that shows on right-click is enabled.
    ///
    /// The context menu is enabled by default. Disabling it turns off the
    /// right-click menu entirely, including a custom menu set on the element.
    /// A custom menu already replaces the built-in one, so keep this enabled
    /// to show only your own items.
    pub fn context_menu(mut self, enable: bool) -> Self {
        self.enable_context_menu = enable;
        self
    }

    pub fn set_context_menu_enabled(&mut self, enabled: bool) {
        self.enable_context_menu = enabled;
    }

    /// Set whether search UI allows replacement, default is true.
    #[doc(hidden)]
    pub fn replaceable(mut self, allow: bool) -> Self {
        self.replaceable = allow;
        self
    }

    /// Set the maximum pause between compatible edits that can share an undo step.
    ///
    /// By default, compatible edits coalesce regardless of elapsed time. Explicit
    /// boundaries and atomic edits still start separate undo steps.
    pub fn undo_group_interval(mut self, interval: Duration) -> Self {
        self.undo_manager.set_group_interval(interval);
        self
    }

    /// Start an undo group: edits made until the matching [`end_undo_group`], typing and
    /// IME commits included, undo and redo as one step.
    ///
    /// A group can stay open across key events and cursor moves, which is what a modal
    /// editing layer needs for an insert session. Calls nest and only the outermost pair
    /// makes the step. Undo restores the selections from when the group opened and redo
    /// those from when it closed. Undo and redo close an open group first, and a later
    /// `end_undo_group` with nothing open does nothing.
    ///
    /// [`end_undo_group`]: Self::end_undo_group
    pub fn begin_undo_group(&mut self) {
        let selections = self.selections.iter().copied().collect();
        self.undo_manager.begin_group(selections);
    }

    /// End the group started by the matching [`begin_undo_group`](Self::begin_undo_group).
    pub fn end_undo_group(&mut self) {
        let selections = self.selections.iter().copied().collect();
        self.undo_manager.end_group(selections);
    }

    /// Set placeholder
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Set highlighter language for for [`LayoutMode::CodeEditor`] mode.
    pub fn set_highlighter(
        &mut self,
        new_language: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        match &mut self.mode {
            LayoutMode::CodeEditor {
                language,
                highlighter,
                bracket_matches,
                bracket_pair_color_state,
                ..
            } => {
                language.set_name(new_language.into());
                *highlighter.borrow_mut() = None;
                **bracket_matches = Default::default();
                *bracket_pair_color_state = None;
            }
            _ => {}
        }
        self.refresh(cx);
    }

    fn reset_highlighter(&mut self, cx: &mut Context<Self>) {
        match &mut self.mode {
            LayoutMode::CodeEditor { highlighter, .. } => {
                *highlighter.borrow_mut() = None;
            }
            _ => {}
        }
        cx.notify();
    }

    /// Install the parser/highlighter adapter used by code-editor mode.
    pub fn set_highlighter_factory(
        &mut self,
        factory: InputHighlighterFactory,
        cx: &mut Context<Self>,
    ) {
        self.mode.set_highlighter_factory(factory);
        self._pending_update = true;
        self.token_layout_cache = None;
        cx.notify();
    }

    /// Install a default adapter without replacing an application-provided one.
    pub fn ensure_highlighter_factory(&mut self, factory: InputHighlighterFactory) {
        self.mode.ensure_highlighter_factory(factory);
    }

    pub fn set_editor_style(&mut self, style: InputEditorStyle) {
        self.editor_style = style.clone();
        self.projected_editor_style = style;
    }

    /// Draws a placeholder right after the text of each folded line, given its
    /// buffer row. Clicking it unfolds the line.
    pub fn set_fold_placeholder_renderer(
        &mut self,
        renderer: Option<FoldPlaceholderRenderer>,
        cx: &mut Context<Self>,
    ) {
        self.fold_placeholder_renderer = renderer;
        cx.notify();
    }

    /// Fills each folded line across the editor, as VS Code's
    /// `editor.foldBackground`.
    pub fn set_fold_background(&mut self, color: Option<Hsla>, cx: &mut Context<Self>) {
        self.fold_background = color;
        cx.notify();
    }

    /// Project semantics onto the editor, never onto a second focus owner.
    pub fn set_accessibility(&mut self, accessibility: InputAccessibility) {
        self.accessibility = Some(accessibility);
    }

    fn handle_accessibility_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.disabled {
            self.focus(window, cx);
        }
    }

    fn handle_accessibility_set_value(
        &mut self,
        data: Option<&gpui::accesskit::ActionData>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(gpui::accesskit::ActionData::Value(value)) = data else {
            return;
        };
        // A fold may have closed or the field changed since the action was queued.
        if self.allows_accessibility_set_value() {
            self.replace_all(value.to_string(), window, cx);
        }
    }

    /// Set presentation padding for multi-line text and its scrollbar layout.
    #[doc(hidden)]
    pub fn set_editor_paddings(&mut self, paddings: Edges<Pixels>) {
        self.editor_paddings = paddings;
    }

    /// Supply the element painted in place of the editor's scrollbar, or
    /// `None` to keep Base's. The renderer is called where the editor paints
    /// its scrollbar, with that frame's [`EditorScrollbarContext`]. Like
    /// [`Self::set_editor_style`], this does not notify, so it can be called
    /// while rendering.
    ///
    /// [`EditorScrollbarContext`]: crate::input::EditorScrollbarContext
    pub fn set_scrollbar_renderer(
        &mut self,
        renderer: Option<crate::input::EditorScrollbarRenderer>,
    ) {
        self.scrollbar_renderer = renderer;
    }

    pub fn apply_highlighter_fold_candidates(
        &mut self,
        candidates: Vec<crate::input::FoldRange>,
        cx: &mut Context<Self>,
    ) {
        if self.mode.is_folding() {
            self.display_map.set_fold_candidates(candidates);
        }
        self.refresh_bracket_matches(cx);
        self.refresh_bracket_pair_colors(cx);
        cx.notify();
    }

    #[inline]
    pub fn diagnostics(&self) -> Option<&DiagnosticSet> {
        self.mode.diagnostics()
    }

    #[inline]
    pub fn diagnostics_mut(&mut self) -> Option<&mut DiagnosticSet> {
        self.mode.diagnostics_mut()
    }

    /// Set placeholder
    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.placeholder = placeholder.into();
        cx.notify();
    }

    /// Find which line and sub-line the given offset belongs to, along with the position within that sub-line.
    ///
    /// Returns:
    ///
    /// - The index of the line (zero-based) containing the offset.
    /// - The index of the sub-line (zero-based) within the line containing the offset.
    /// - The position of the offset.
    pub(super) fn line_and_position_for_offset(
        &self,
        offset: usize,
    ) -> (usize, usize, Option<Point<Pixels>>) {
        let Some(last_layout) = &self.last_layout else {
            return (0, 0, None);
        };
        let line_height = last_layout.line_height;
        let target_row = self.text.offset_to_point(offset.min(self.text.len())).row;

        for (vi, (line, (top, _))) in last_layout
            .lines
            .iter()
            .zip(last_layout.row_extents())
            .enumerate()
        {
            let buffer_line = last_layout.visible_buffer_lines[vi];
            if buffer_line == target_row {
                let prev_lines_offset = last_layout.visible_line_byte_offsets[vi];
                let local_offset = self
                    .display_index(offset)
                    .saturating_sub(prev_lines_offset)
                    .min(line.len());
                let pos = line
                    .position_for_index(local_offset, last_layout, false)
                    .unwrap_or_else(|| point(px(0.), px(0.)));
                let sub_line_index = (pos.y / line_height) as usize;
                let adjusted_pos = point(pos.x + last_layout.text_origin_x, pos.y + top);
                return (vi, sub_line_index, Some(adjusted_pos));
            }
        }
        (0, 0, None)
    }

    /// Set the value of the input field: plain text, or [`InputContent`] to
    /// restore text together with its inline tokens. Editing history is
    /// cleared and no [`InputEvent::Change`] is emitted.
    ///
    /// For single-line inputs the caret is placed at the end of the text while
    /// the view is scrolled back to the start, so a long value shows its
    /// beginning instead of its tail (matching HTML `<input>`). Multi-line
    /// inputs reset the selection to `0..0`.
    pub fn set_value(
        &mut self,
        value: impl Into<super::InputContent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = value.into();
        self.inline_tokens = None;
        self.undo_manager.set_ignoring(true);
        self.emit_events = false;
        self.replace_text(content.text().clone(), window, cx);
        self.ime_original_text = None;
        self.install_tokens(content);
        self.undo_manager.set_ignoring(false);
        self.emit_events = true;

        self.reset_selection();
        self.reset_lsp_state();
        self.reset_scroll_to_start();

        self.undo_manager.clear();
        cx.notify();
    }

    /// Replace the entire text content.
    ///
    /// For editable inputs, this method records the replacement in the undo
    /// stack, allowing the user to undo or redo the change. The selection is
    /// placed at the end of the new text for single-line inputs, or cleared
    /// (0..0) for multi-line inputs.
    ///
    /// Use this when programmatically replacing the full text but the
    /// user should still be able to undo the operation — e.g. formatting.
    pub fn replace_all(
        &mut self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_text(text, window, cx);
        self.reset_selection();
        self.reset_lsp_state();
        self.reset_scroll_to_start();

        cx.notify();
    }

    /// Perform `f` with the user-facing edit restrictions lifted.
    ///
    /// The `disabled` and `readonly` modes only reject the changes made by the
    /// user, the programmatic APIs must always be able to update the text.
    /// The undo manager continues to respect the original editability.
    pub(super) fn with_edits_allowed(&mut self, f: impl FnOnce(&mut Self)) {
        let (was_disabled, was_readonly) = (self.disabled, self.readonly);
        (self.disabled, self.readonly) = (false, false);
        f(self);
        (self.disabled, self.readonly) = (was_disabled, was_readonly);
    }

    /// Insert text at the current cursor position.
    ///
    /// And the cursor will be moved to the end of inserted text.
    pub fn insert(
        &mut self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text: SharedString = text.into();
        self.with_edits_allowed(|this| {
            this.undo_manager.set_pending_intent(EditIntent::Atomic);
            let range_utf16 = this.range_to_utf16(&(this.cursor()..this.cursor()));
            this.replace_text_in_range_silent(Some(range_utf16), &text, window, cx);
            let end = this.active_selection().end;
            this.set_cursor_to(end);
        });
    }

    /// Replace text at the current cursor position.
    ///
    /// And the cursor will be moved to the end of replaced text.
    pub fn replace(
        &mut self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text: SharedString = text.into();
        self.with_edits_allowed(|this| {
            this.undo_manager.set_pending_intent(EditIntent::Atomic);
            this.replace_text_in_range_silent(None, &text, window, cx);
            let end = this.active_selection().end;
            this.set_cursor_to(end);
        });
    }

    fn replace_text(
        &mut self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text: SharedString = text.into();
        self.with_edits_allowed(|this| {
            this.undo_manager.set_pending_intent(EditIntent::Atomic);
            let range = 0..this.text.len_utf16();
            this.replace_text_in_range_silent(Some(range), &text, window, cx);
            this.reset_highlighter(cx);
        });
    }

    fn reset_selection(&mut self) {
        self.selections.remove_all_but_active();

        // For single-line inputs the caret is placed at the end of the text
        // (matching HTML `<input>`); multi-line inputs reset the selection to
        // `0..0`.
        if self.is_single_line() {
            let end = self.text.len();
            self.set_cursor_to(end);
        } else {
            self.active_selection_mut().clear();
        }
    }

    fn reset_lsp_state(&mut self) {
        if self.is_code_editor() {
            self._pending_update = true;
            M::reset_language_features(self);
        }
    }

    fn reset_scroll_to_start(&mut self) {
        // Move scroll to the start. For single-line the caret is at the end, so
        // override the cursor-follow scroll for the next painted frame to keep
        // the start visible; the deferred offset is consumed during that paint.
        self.scroll_handle.set_offset(point(px(0.), px(0.)));
        self.scroll_y_f64 = 0.0;
        self.last_synced_handle_y.set(px(0.));
        if self.is_single_line() {
            self.deferred_scroll_offset = Some(point(px(0.), px(0.)));
            self.deferred_scroll_y_f64 = Some(0.0);
        }
    }

    /// Set with disabled mode.
    ///
    /// See also: [`Self::set_disabled`].
    #[allow(unused)]
    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self.undo_manager.set_enabled(self.is_editable());
        self
    }

    /// Set disabled mode.
    ///
    /// Undo and redo do nothing while the input is disabled. Their history is kept
    /// for when it is enabled again, unless the text changes in the meantime.
    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled == disabled {
            return;
        }

        self.disabled = disabled;
        self.undo_manager.set_enabled(self.is_editable());
        if disabled {
            M::hide_context_menu(self, cx);
            M::clear_inline_completion(self, cx);
        }
        cx.notify();
    }

    /// Set with read-only mode.
    ///
    /// Unlike [`Self::disabled`], a read-only input keeps the normal appearance,
    /// focus, cursor, selection and copy behavior, it only rejects any change
    /// of the text made by the user.
    ///
    /// See also: [`Self::set_readonly`].
    #[allow(unused)]
    pub(crate) fn readonly(mut self, readonly: bool) -> Self {
        self.readonly = readonly;
        self.undo_manager.set_enabled(self.is_editable());
        self
    }

    /// Set read-only mode.
    ///
    /// Undo and redo do nothing while the input is read-only. Their history is kept
    /// for when it is editable again, unless the text changes in the meantime.
    pub fn set_readonly(&mut self, readonly: bool, cx: &mut Context<Self>) {
        if self.readonly == readonly {
            return;
        }

        self.readonly = readonly;
        self.undo_manager.set_enabled(self.is_editable());
        if readonly {
            M::hide_context_menu(self, cx);
            M::clear_inline_completion(self, cx);
            self.search_session.replace_mode = false;
        }
        cx.notify();
    }

    /// Returns true if the user is allowed to change the text.
    ///
    /// This is false when the input is `disabled` or `readonly`, the programmatic
    /// APIs (e.g.: [`Self::set_value`], [`Self::insert`]) are not limited by this.
    pub fn is_editable(&self) -> bool {
        !self.disabled && !self.readonly
    }

    /// Returns true if an IME composition is currently in progress.
    pub fn is_composing(&self) -> bool {
        self.ime_marked_range.is_some()
    }

    /// Set true to clear the input by pressing Escape key.
    ///
    /// Not on Android, where Escape is also the back button.
    pub fn clean_on_escape(mut self) -> Self {
        self.clean_on_escape = true;
        self
    }

    pub fn set_clean_on_escape(&mut self, clean: bool) {
        self.clean_on_escape = clean;
    }

    /// Set true to treat `Enter` as a submit action in multi-line mode,
    /// while `Shift+Enter` inserts a newline.
    ///
    /// Default is `false` (both `Enter` and `Shift+Enter` insert a newline).
    #[doc(hidden)]
    pub fn submit_on_enter(mut self, submit: bool) -> Self {
        self.submit_on_enter = submit;
        self
    }

    pub fn set_submit_on_enter(&mut self, submit: bool, cx: &mut Context<Self>) {
        self.submit_on_enter = submit;
        cx.notify();
    }

    /// Set the action a software keyboard shows on its enter key, like Search
    /// or Send. Pressing it still emits [`InputEvent::PressEnter`].
    ///
    /// Default is [`TextInputAction::Done`] for a single-line input (and a
    /// multi-line one that submits on enter), and [`TextInputAction::Enter`]
    /// (a line break) for a multi-line input.
    pub fn input_action(mut self, action: TextInputAction) -> Self {
        self.input_action = Some(action);
        self
    }

    /// Set whether the platform may autocorrect the text and offer word
    /// suggestions.
    ///
    /// Default is `false`. Enable this explicitly for fields that accept prose;
    /// masking or revealing text does not change the setting.
    pub fn autocorrect(mut self, autocorrect: bool) -> Self {
        self.autocorrect = Some(autocorrect);
        self
    }

    /// Set how a software keyboard capitalizes the text.
    ///
    /// Default is [`Autocapitalize::None`]. Enable capitalization explicitly for
    /// fields where it is appropriate, independently of autocorrection.
    pub fn autocapitalize(mut self, autocapitalize: Autocapitalize) -> Self {
        self.autocapitalize = Some(autocapitalize);
        self
    }

    /// The text assistance a platform IME (a software keyboard) should give
    /// this input, from [`Self::input_action`], [`Self::autocorrect`] and
    /// [`Self::autocapitalize`] or the defaults they describe.
    pub fn text_input_configuration(&self) -> TextInputConfiguration {
        // Masking is a presentation choice, not a reliable content type: a
        // revealed password must not acquire text assistance. Keep assistance
        // opt-in for structured fields such as passwords, email and URLs.
        let autocorrect = self.autocorrect.unwrap_or(false);
        let input_action =
            self.input_action
                .unwrap_or(if self.is_multi_line() && !self.submit_on_enter {
                    TextInputAction::Enter
                } else {
                    TextInputAction::Done
                });
        TextInputConfiguration {
            autocorrect,
            autocapitalize: self.autocapitalize.unwrap_or(Autocapitalize::None),
            suggestions: autocorrect,
            input_action,
        }
    }

    /// Set whether to show whitespace characters.
    #[doc(hidden)]
    pub fn show_whitespaces(mut self, show: bool) -> Self {
        self.show_whitespaces = show;
        self
    }

    /// Update whether to show whitespace characters.
    pub fn set_show_whitespaces(&mut self, show: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.show_whitespaces = show;
        cx.notify();
    }

    /// Empty rows reserved below the last line of content ("scroll
    /// beyond last line"), code-editor mode only. Mirrors VSCode's
    /// `editor.scrollBeyondLastLine` / Zed's `scroll_beyond_last_line`.
    ///
    /// - `None` (default): half the viewport, floored at
    ///   [`BOTTOM_MARGIN_ROWS`] line-heights.
    /// - `Some(0)`: no trailing space; the cursor sits flush with the
    ///   last row at scroll-max.
    /// - `Some(n)`: exactly `n` rows.
    pub fn scroll_beyond_last_line(mut self, rows: Option<usize>) -> Self {
        self.scroll_beyond_last_line = rows;
        self
    }

    /// Update [`Self::scroll_beyond_last_line`] after construction.
    pub fn set_scroll_beyond_last_line(
        &mut self,
        rows: Option<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scroll_beyond_last_line == rows {
            return;
        }
        self.scroll_beyond_last_line = rows;
        cx.notify();
    }

    /// Minimum number of lines the cursor is kept clear of the viewport's
    /// top/bottom edge before auto-scroll engages. Mirrors VSCode's
    /// `editor.cursorSurroundingLines` / Zed's `vertical_scroll_margin`.
    /// Orthogonal to [`Self::scroll_beyond_last_line`], which sizes the
    /// empty region; this controls the cursor's resting distance from the
    /// edge.
    ///
    /// - `None` (default): [`BOTTOM_MARGIN_ROWS`] lines, falling back to
    ///   one line on small viewports.
    /// - `Some(n)`: requests `n` lines, clamped to half the viewport.
    ///
    /// In a constrained viewport, edge clearance yields to the cursor's
    /// complete visual row so surrounding space cannot clip the text being edited.
    pub fn cursor_surrounding_lines(mut self, lines: Option<usize>) -> Self {
        self.cursor_surrounding_lines = lines;
        self
    }

    /// Update [`Self::cursor_surrounding_lines`] after construction.
    pub fn set_cursor_surrounding_lines(
        &mut self,
        lines: Option<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cursor_surrounding_lines == lines {
            return;
        }
        self.cursor_surrounding_lines = lines;
        cx.notify();
    }

    /// Set the default value of the input field.
    pub fn default_value(mut self, value: impl Into<SharedString>) -> Self {
        let text: SharedString = value.into();
        self.text = Rope::from(self.normalize_input(&text).as_ref());
        if let Some(diagnostics) = self.mode.diagnostics_mut() {
            diagnostics.reset(&self.text)
        }
        // Note: We can't call display_map.set_text here because it needs cx.
        // The text will be set during prepare_if_need in element.rs
        self._pending_update = true;
        self
    }

    /// Return the value of the input field as an owned string.
    ///
    /// The string is materialized on each call. See [`Self::text`] for the
    /// [`Rope`] the state owns, which is borrowed and costs nothing to read.
    pub fn value(&self) -> SharedString {
        SharedString::new(self.text.to_string())
    }

    /// Return the portion of the value within the input field that
    /// is selected by the user, as an owned string.
    ///
    /// The string is materialized on each call. See [`Self::selected_text`]
    /// for the same selection borrowed out of the [`Rope`] the state owns.
    pub fn selected_value(&self) -> SharedString {
        SharedString::new(self.selected_text().to_string())
    }

    /// Return the value without mask.
    pub fn unmask_value(&self) -> SharedString {
        self.mask_pattern.unmask(&self.text.to_string()).into()
    }

    /// Kept so existing render paths keep compiling.
    ///
    /// Configuration used to be collected by a facade and applied here; the
    /// state now configures itself, so this does nothing and can be deleted at
    /// the call site.
    #[doc(hidden)]
    pub fn prepare(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    /// Return the text [`Rope`] of the input field.
    ///
    /// Borrowed from the state, so reading even a large document copies
    /// nothing. See [`Self::value`] when an owned string is wanted.
    pub fn text(&self) -> &Rope {
        &self.text
    }

    /// Report the change with its own snapshot before the legacy notification.
    fn emit_change(&mut self, cx: &mut Context<Self>) {
        if let Some(original) = self.ime_original_text.take() {
            self.last_input_edits = vec![(
                Self::full_input_edit(&original, &self.text),
                self.text.clone(),
            )];
        }
        cx.emit(InputEditsEvent {
            edits: self.last_input_edits.clone(),
        });
        cx.emit(InputEvent::Change);
    }

    fn full_input_edit(old_text: &Rope, new_text: &Rope) -> InputEdit {
        InputEdit {
            start_byte: 0,
            old_end_byte: old_text.len(),
            new_end_byte: new_text.len(),
            start_position: old_text.offset_to_point(0),
            old_end_position: old_text.offset_to_point(old_text.len()),
            new_end_position: new_text.offset_to_point(new_text.len()),
        }
    }

    /// Return the (0-based) [`Position`] of the cursor.
    pub fn cursor_position(&self) -> Position {
        let offset = self.cursor();
        self.text.offset_to_position(offset)
    }

    /// Set (0-based) [`Position`] of the cursor.
    ///
    /// This will move the cursor to the specified line and column, and update the selection range.
    pub fn set_cursor_position(
        &mut self,
        position: impl Into<Position>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let position: Position = position.into();
        let offset = self.text.position_to_offset(&position);

        self.move_to(offset, None, cx);
        self.update_preferred_column();
        self.focus(window, cx);
    }

    /// Focus the input field.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        self.blink_cursor.update(cx, |cursor, cx| {
            cursor.start(cx);
        });
    }

    /// Refresh the input, so the next render re-runs syntax highlighting and
    /// the LSP providers, not just a redraw.
    ///
    /// Assigning the `lsp` providers (or other render-affecting state) at
    /// runtime does not take effect until the text next changes. Call this
    /// afterwards to force the refresh on the next render.
    ///
    /// ```ignore
    /// input.update(cx, |state, cx| {
    ///     state.extras.lsp.hover_provider = Some(provider);
    ///     state.refresh(cx);
    /// });
    /// ```
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self._pending_update = true;
        cx.notify();
    }

    pub(super) fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.undo_manager.break_transaction_coalescing();
        let mirrored = self.arrows_mirrored(cx);
        self.select_all_cursors_to(
            move |s, sel| {
                if mirrored {
                    s.next_boundary(sel.cursor_offset())
                } else {
                    s.previous_boundary(sel.cursor_offset())
                }
            },
            cx,
        );
    }

    pub(super) fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        let mirrored = self.arrows_mirrored(cx);
        self.select_all_cursors_to(
            move |s, sel| {
                if mirrored {
                    s.previous_boundary(sel.cursor_offset())
                } else {
                    s.next_boundary(sel.cursor_offset())
                }
            },
            cx,
        );
    }

    pub(super) fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_single_line() {
            return;
        }
        self.select_all_cursors_to_with_affinity(
            |s, sel| {
                s.vertical_selection_target(
                    sel.cursor_offset(),
                    sel.column_anchor,
                    s.line_end_affinity_for(sel),
                    -1,
                )
            },
            true,
            cx,
        );
    }

    pub(super) fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_single_line() {
            return;
        }
        self.select_all_cursors_to_with_affinity(
            |s, sel| {
                s.vertical_selection_target(
                    sel.cursor_offset(),
                    sel.column_anchor,
                    s.line_end_affinity_for(sel),
                    1,
                )
            },
            true,
            cx,
        );
    }

    pub(super) fn on_action_select_all(
        &mut self,
        _: &SelectAll,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_all(window, cx);
    }

    pub(super) fn select_to_start(
        &mut self,
        _: &SelectToStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.undo_manager.break_transaction_coalescing();
        self.select_all_cursors_to(|_, _| 0, cx);
    }

    pub(super) fn select_to_end(
        &mut self,
        _: &SelectToEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.undo_manager.break_transaction_coalescing();
        let end = self.text.len();
        self.select_all_cursors_to(move |_, _| end, cx);
    }

    pub(super) fn select_to_start_of_line(
        &mut self,
        _: &SelectToStartOfLine,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.undo_manager.break_transaction_coalescing();
        self.select_all_cursors_to(
            |s, sel| s.start_of_line_at(sel.cursor_offset(), s.line_end_affinity_for(sel)),
            cx,
        );
    }

    pub(super) fn select_to_end_of_line(
        &mut self,
        _: &SelectToEndOfLine,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.undo_manager.break_transaction_coalescing();
        self.select_all_cursors_to_with_affinity(
            |s, sel| {
                (
                    s.end_of_line_at(sel.cursor_offset(), s.line_end_affinity_for(sel)),
                    true,
                )
            },
            false,
            cx,
        );
    }

    pub(super) fn select_to_previous_word(
        &mut self,
        _: &SelectToPreviousWordStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.undo_manager.break_transaction_coalescing();
        let mirrored = self.arrows_mirrored(cx);
        self.select_all_cursors_to(
            move |s, sel| {
                if mirrored {
                    s.next_end_of_word_at(sel.cursor_offset())
                } else {
                    s.previous_start_of_word_at(sel.cursor_offset())
                }
            },
            cx,
        );
    }

    pub(super) fn select_to_next_word(
        &mut self,
        _: &SelectToNextWordEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.undo_manager.break_transaction_coalescing();
        let mirrored = self.arrows_mirrored(cx);
        self.select_all_cursors_to(
            move |s, sel| {
                if mirrored {
                    s.previous_start_of_word_at(sel.cursor_offset())
                } else {
                    s.next_end_of_word_at(sel.cursor_offset())
                }
            },
            cx,
        );
    }

    /// Return the previous start offset of the word before `offset`.
    pub(super) fn previous_start_of_word_at(&self, offset: usize) -> usize {
        if self.masked {
            // The mask replaces every character, so the displayed text has no
            // word boundaries to move or delete by. Collapse the word to the
            // whole text.
            return 0;
        }

        let target = previous_word_start(&self.text, offset);
        self.token_boundary(target, Bias::Left)
    }

    /// Return the next end offset of the word after `offset`.
    pub(super) fn next_end_of_word_at(&self, offset: usize) -> usize {
        if self.masked {
            // See `previous_start_of_word_at`.
            return self.text.len();
        }

        let target = next_word_end(&self.text, offset);
        self.token_boundary(target, Bias::Right)
    }

    /// Get start of line byte offset for the given `offset`.
    ///
    /// When soft wrap is active, first press goes to visual line start,
    /// second press (already at visual start) goes to logical line start.
    pub(super) fn start_of_line_at(&self, offset: usize, line_end_affinity: bool) -> usize {
        if self.is_single_line() {
            return 0;
        }

        let row = self.text.offset_to_point(offset).row;
        let logical_start = self.text.line_start_offset(row);

        if self.soft_wrap && self.is_code_editor() {
            let wrap_point = self
                .display_map
                .offset_to_wrap_display_point_with_affinity(offset, line_end_affinity);
            if let Some(line) = self.display_map.line(row)
                && let Some(range) = line.wrapped_lines.get(wrap_point.local_row)
            {
                let visual_start = logical_start + range.start;
                if offset != visual_start {
                    return visual_start;
                }
            }
        }

        logical_start
    }

    /// Get end of line byte offset for the given `offset`.
    ///
    /// When soft wrap is active, first press goes to visual line end,
    /// second press (already at visual end) goes to logical line end.
    pub(super) fn end_of_line_at(&self, offset: usize, line_end_affinity: bool) -> usize {
        if self.is_single_line() {
            return self.text.len();
        }

        let row = self.text.offset_to_point(offset).row;
        let logical_start = self.text.line_start_offset(row);
        let logical_end = self.text.line_end_offset(row);

        if self.soft_wrap && self.is_code_editor() {
            // Use the row the caret is drawn on: at a wrap boundary the raw offset would name
            // the next row, and a second End press would keep walking down instead of falling
            // through to the logical line end.
            let wrap_point = self
                .display_map
                .offset_to_wrap_display_point_with_affinity(offset, line_end_affinity);
            if let Some(line) = self.display_map.line(row)
                && let Some(range) = line.wrapped_lines.get(wrap_point.local_row)
            {
                let visual_end = logical_start + range.end;
                if offset != visual_end {
                    return visual_end;
                }
            }
        }

        logical_end
    }

    /// Get indent string of next line.
    ///
    /// To get current and next line indent, to return more depth one.
    pub(super) fn indent_of_next_line(&mut self) -> String {
        self.indent_of_next_line_at(self.cursor())
    }

    /// Get indent string of the next line, relative to the given `offset`.
    pub(super) fn indent_of_next_line_at(&mut self, offset: usize) -> String {
        if self.is_single_line() {
            return "".into();
        }

        let mut current_indent = String::new();
        let mut next_indent = String::new();
        let row = self.text.offset_to_point(offset).row;
        let current_line_start_pos = self.text.line_start_offset(row);
        let line_end_pos = self.text.line_end_offset(row);
        // The next line starts after this line's ending.
        let mut next_line_start_pos = line_end_pos;
        if self.text.char_at(next_line_start_pos) == Some('\r') {
            next_line_start_pos += 1;
        }
        if self.text.char_at(next_line_start_pos) == Some('\n') {
            next_line_start_pos += 1;
        }
        for c in self.text.slice(current_line_start_pos..).chars() {
            if !c.is_whitespace() {
                break;
            }
            if c == '\n' || c == '\r' {
                break;
            }
            current_indent.push(c);
        }

        // A caret inside the leading whitespace splits it: the whitespace
        // after the caret already moves down with the text, so the new line
        // gets only the part before the caret, or Enter would double it.
        if offset < current_line_start_pos + current_indent.len() {
            return self.text.slice(current_line_start_pos..offset).to_string();
        }

        for c in self.text.slice(next_line_start_pos..).chars() {
            if !c.is_whitespace() {
                break;
            }
            if c == '\n' || c == '\r' {
                break;
            }
            next_indent.push(c);
        }

        // Compare by width: a tab is one byte but reaches the next tab stop.
        let tab = self.mode.tab_size();
        let indent_width = |start: usize, indent: &str| {
            if indent.is_empty() {
                return 0;
            }
            tab.indent_count(&self.text.slice(start..start + indent.len()))
        };
        if indent_width(next_line_start_pos, &next_indent)
            > indent_width(current_line_start_pos, &current_indent)
        {
            return next_indent;
        }

        // Smart indent: one extra level after lines ending with a trigger.
        // Skipped inside strings and comments: the trigger is literal text.
        if let Some(rules) = self.mode.language_config() {
            if self.mode.is_smart_indent()
                && M::editing_syntax_context(self, offset) == crate::input::SyntaxContext::Code
            {
                let line_before: String = self
                    .text
                    .slice(current_line_start_pos..offset)
                    .chars()
                    .collect();
                if rules.opens_indent(line_before.trim_end()) {
                    let tab = self.mode.tab_size();
                    if tab.hard_tabs {
                        current_indent.push('\t');
                    } else {
                        for _ in 0..tab.tab_size {
                            current_indent.push(' ');
                        }
                    }
                } else {
                    let line_after = self.text.slice(offset..line_end_pos).to_string();
                    if rules.closes_indent(&line_after) {
                        let tab = self.mode.tab_size();
                        if current_indent.ends_with('\t') {
                            current_indent.pop();
                        } else {
                            for _ in 0..tab.tab_size {
                                if !current_indent.ends_with(' ') {
                                    break;
                                }
                                current_indent.pop();
                            }
                        }
                    }
                }
            }
        }

        current_indent
    }

    /// Delete every selection as one batch. Collapsed cursors are first
    /// expanded to a deletion range by `collapsed_target` and non-empty
    /// selections delete their own range.
    ///
    /// `collapsed_intent` is the intent to record when every cursor is
    /// collapsed, which is what makes a run of single-character deletes undo
    /// as one gesture. Deleting a real selection is always atomic.
    fn delete_selections(
        &mut self,
        silent: bool,
        collapsed_intent: EditIntent,
        mut collapsed_target: impl FnMut(&mut Self, usize) -> Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editable() {
            return;
        }
        let cursors: Vec<CursorSelection> = self.selections.iter().copied().collect();
        let intent = if cursors.iter().all(|sel| sel.is_empty()) {
            collapsed_intent
        } else {
            EditIntent::Atomic
        };
        let mut new_selections: Vec<CursorSelection> = Vec::with_capacity(cursors.len());
        for sel in &cursors {
            let range = if sel.is_empty() {
                collapsed_target(self, sel.cursor_offset())
            } else {
                sel.start..sel.end
            };
            let (start, end) = (range.start.min(range.end), range.start.max(range.end));
            let mut selection = *sel;
            selection.start = start;
            selection.end = end;
            new_selections.push(selection);
        }
        // Nothing to delete, such as Delete at the end of the text. The empty
        // edit would still report a change and clear the diagnostics.
        if self.ime_marked_range.is_none() && new_selections.iter().all(|sel| sel.is_empty()) {
            self.undo_manager.break_transaction_coalescing();
            self.pause_blink_cursor(cx);
            return;
        }
        // Capture the user's selections before expanding or merging deletion
        // ranges. The edit ranges cannot reconstruct their original carets.
        self.undo_manager.begin_transaction_with(intent);
        self.undo_manager
            .record_selections(cursors.clone(), cursors.clone());
        self.selections.replace_all(new_selections);
        self.undo_manager.set_pending_intent(intent);

        let was_silent = self.silent_replace_text;
        self.silent_replace_text = silent;
        self.replace_text_in_range(None, "", window, cx);
        self.silent_replace_text = was_silent;
        self.undo_manager
            .record_selections(cursors, self.selections.iter().copied().collect());
        self.undo_manager.commit_transaction();
        self.pause_blink_cursor(cx);
    }

    /// Decide pairing against the pre-edit text, before an opening quote can
    /// change its own syntax context. Ordinary characters never query syntax.
    fn auto_close_target(&self, range: &Range<usize>, text: &str) -> Option<(usize, SharedString)> {
        if self.silent_replace_text
            || self.ime_marked_range.is_some()
            || !self.selections.is_single()
            || !self.active_selection().is_empty()
            || !range.is_empty()
            || range.start != self.cursor()
            || text.chars().count() != 1
            || !self.mode.is_auto_close()
        {
            return None;
        }
        let rules = self.mode.language_config()?;
        if self
            .text
            .chars_at(range.start)
            .next()
            .is_some_and(|c| !c.is_whitespace() && !rules.auto_close_before.contains(c))
        {
            return None;
        }
        for (open, close, not_in) in rules.closing_pairs() {
            let Some(prefix) = open.strip_suffix(text) else {
                continue;
            };
            if !self.text_before_matches(range.start, prefix) {
                continue;
            }
            let start = range.start - prefix.len();
            if open == close
                && (self.is_escaped_at(start)
                    || self
                        .text
                        .chars_at(start)
                        .reversed()
                        .next()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_'))
            {
                continue;
            }
            if not_in.contains(&M::editing_syntax_context(self, start)) {
                continue;
            }
            return Some((open.len(), close.into()));
        }
        None
    }

    fn text_before_matches(&self, offset: usize, text: &str) -> bool {
        offset >= text.len()
            && self.text.is_char_boundary(offset - text.len())
            && self.text.slice(offset - text.len()..offset) == text
    }

    fn text_after_matches(&self, offset: usize, text: &str) -> bool {
        offset + text.len() <= self.text.len()
            && self.text.is_char_boundary(offset + text.len())
            && self.text.slice(offset..offset + text.len()) == text
    }

    fn is_escaped_at(&self, offset: usize) -> bool {
        self.text
            .chars_at(offset)
            .reversed()
            .take_while(|c| *c == '\\')
            .count()
            % 2
            == 1
    }

    /// Cursor target when a typed closer should skip over an existing one.
    ///
    /// Returns `Some(offset)` when `new_text` is a single closer from the
    /// active [`LanguageConfig`](crate::input::language_config::LanguageConfig) that already follows the collapsed cursor and is
    /// not escaped. The caller then moves the cursor without editing text or
    /// history. `None` means insert normally.
    fn skip_over_target(&self, new_text: &str) -> Option<usize> {
        if !self.mode.is_auto_close() || new_text.chars().count() != 1 {
            return None;
        }
        let rules = self.mode.language_config()?;
        let cursor = self.cursor();
        for (open, close, not_in) in rules.closing_pairs() {
            for (index, _) in close.char_indices() {
                if !close[index..].starts_with(new_text)
                    || !self.text_before_matches(cursor, &close[..index])
                    || !self.text_after_matches(cursor, &close[index..])
                {
                    continue;
                }
                let context = M::editing_syntax_context(self, cursor);
                let generated =
                    self.mode
                        .auto_closed_pairs()
                        .contains_closer(cursor, index, close.len());
                if !generated
                    && not_in.contains(&context)
                    && !(context == crate::input::SyntaxContext::String && open == close)
                {
                    continue;
                }
                if self.is_escaped_at(cursor - index) {
                    continue;
                }
                return Some(cursor + new_text.len());
            }
        }
        None
    }

    pub(super) fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        // Nothing to delete at the start of the text. Propagate so an ancestor
        // (e.g. a command palette navigating back a level) can act on it.
        // This is harmless when nothing upstream is bound to backspace. With multiple
        // cursors the others can still delete, so only the lone-cursor case
        // propagates.
        if self.selections.is_single() && self.active_selection().is_empty() && self.cursor() == 0 {
            cx.propagate();
            return;
        }

        // Pair deletion follows automatic closing rules, independently of
        // structural brackets used by Enter.
        if self.mode.is_auto_close()
            && self.selections.is_single()
            && self.active_selection().is_empty()
        {
            let off = self.cursor();
            let deletion = self.mode.language_config().and_then(|rules| {
                rules.closing_pairs().find_map(|(open, close, not_in)| {
                    if !self.text_before_matches(off, open) || !self.text_after_matches(off, close)
                    {
                        return None;
                    }
                    let start = off - open.len();
                    let generated = self
                        .mode
                        .auto_closed_pairs()
                        .contains(start..off, off..off + close.len());
                    if self.is_escaped_at(start)
                        || (!generated && not_in.contains(&M::editing_syntax_context(self, start)))
                    {
                        return None;
                    }
                    Some(start..off + close.len())
                })
            });
            if let Some(range) = deletion {
                let utf16 = self.range_to_utf16(&range);
                self.replace_text_in_range_silent(Some(utf16), "", window, cx);
                return;
            }
        }

        self.delete_selections(
            false,
            EditIntent::Backspace,
            |s, offset| s.previous_boundary(offset)..offset,
            window,
            cx,
        );
    }

    pub(super) fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        self.delete_selections(
            false,
            EditIntent::DeleteForward,
            |s, offset| offset..s.next_boundary(offset),
            window,
            cx,
        );
    }

    pub(super) fn delete_to_beginning_of_line(
        &mut self,
        _: &DeleteToBeginningOfLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.delete_selections(
            true,
            EditIntent::Atomic,
            |s, offset| {
                let mut start = s.start_of_line_at(offset, s.line_end_affinity_at(offset));
                if start == offset {
                    // Keep a CRLF line break whole: take both of its bytes.
                    start = s.cursor_boundary(start.saturating_sub(1), Bias::Left);
                }
                start..offset
            },
            window,
            cx,
        );
    }

    pub(super) fn delete_to_end_of_line(
        &mut self,
        _: &DeleteToEndOfLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.delete_selections(
            true,
            EditIntent::Atomic,
            |s, offset| {
                let mut end = s.end_of_line_at(offset, s.line_end_affinity_at(offset));
                // A CRLF line ends after its `\r`. Stop before the pair so a
                // delete at the line edge takes the whole break, not half.
                if end > offset
                    && s.text.char_at(end) == Some('\n')
                    && s.text.char_at(end - 1) == Some('\r')
                {
                    end -= 1;
                }
                if end == offset {
                    end = if s.text.char_at(offset) == Some('\r')
                        && s.text.char_at(offset + 1) == Some('\n')
                    {
                        offset + 2
                    } else {
                        (offset + 1).min(s.text.len())
                    };
                }
                offset..end
            },
            window,
            cx,
        );
    }

    pub(super) fn delete_previous_word(
        &mut self,
        _: &DeleteToPreviousWordStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.delete_selections(
            true,
            EditIntent::Atomic,
            |s, offset| s.previous_start_of_word_at(offset)..offset,
            window,
            cx,
        );
    }

    pub(super) fn delete_next_word(
        &mut self,
        _: &DeleteToNextWordEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.delete_selections(
            true,
            EditIntent::Atomic,
            |s, offset| offset..s.next_word_delete_end_at(offset, !cfg!(target_os = "macos")),
            window,
            cx,
        );
    }

    /// Return where a forward word delete starting at `offset` stops.
    ///
    /// With `stop_at_whitespace` (Windows and Linux `Ctrl+Delete`, as in
    /// Notepad and VS Code), a line break or a run of blanks is deleted on its
    /// own instead of together with the word after it. macOS `Option+Delete`
    /// deletes through to the end of the next word.
    pub(super) fn next_word_delete_end_at(&self, offset: usize, stop_at_whitespace: bool) -> usize {
        if stop_at_whitespace && !self.masked {
            let mut chars = self.text.slice(offset..self.text.len()).chars();
            match chars.next() {
                Some('\r') => {
                    let next = if chars.next() == Some('\n') { 2 } else { 1 };
                    return offset + next;
                }
                Some('\n') => return offset + 1,
                Some(c) if c.is_whitespace() => {
                    let mut end = offset + c.len_utf8();
                    for c in chars {
                        if c == '\n' || c == '\r' || !c.is_whitespace() {
                            break;
                        }
                        end += c.len_utf8();
                    }
                    return end;
                }
                _ => {}
            }
        }
        self.next_end_of_word_at(offset)
    }

    pub(super) fn enter(&mut self, action: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if M::handle_context_menu_action(self, Box::new(action.clone()), window, cx) {
            return;
        }

        // Clear inline completion on enter (user chose not to accept it)
        if M::has_inline_completion(self) {
            M::clear_inline_completion(self, cx);
        }

        // In multi-line mode with `submit_on_enter` enabled, a plain `Enter`
        // (without Shift) is treated as submit: propagate the action and emit
        // PressEnter without inserting a newline. `Shift+Enter` still inserts
        // a newline. A secondary `Enter` (Cmd/Ctrl+Enter) is always a submit
        // gesture and never inserts a newline.
        let insert_newline =
            self.is_multi_line() && !action.secondary && (!self.submit_on_enter || action.shift);

        if insert_newline {
            if !self.selections.is_single() {
                // Insert a newline (with per-line indent) at every cursor.
                self.selections.merge_overlapping();
                let selections: Vec<CursorSelection> = self.selections.iter().copied().collect();
                let mut edits: Vec<(Range<usize>, String)> = Vec::with_capacity(selections.len());
                for sel in &selections {
                    let indent = if self.is_code_editor() {
                        self.indent_of_next_line_at(sel.cursor_offset())
                    } else {
                        String::new()
                    };
                    edits.push((sel.start..sel.end, format!("\n{}", indent)));
                }
                edits.sort_by_key(|(range, _)| range.start);
                self.replace_text_in_ranges(&edits, window, cx);
                self.pause_blink_cursor(cx);
            } else {
                // Bracket split: Enter between `{|}` produces `{\n  \n}`
                // with the cursor on the middle line. Controlled by smart_indent,
                // independently of automatic closing.
                // Skipped inside strings and comments: splitting there would
                // restructure literal text.
                let mut split = false;
                if self.is_code_editor() && self.active_selection().is_empty() {
                    if let Some(rules) = self.mode.language_config() {
                        if self.mode.is_smart_indent()
                            && M::editing_syntax_context(self, self.cursor())
                                == crate::input::SyntaxContext::Code
                        {
                            let off = self.cursor();
                            let is_pair = rules.brackets.iter().any(|p| {
                                !p.open.is_empty()
                                    && !p.close.is_empty()
                                    && p.open != p.close
                                    && self.text_before_matches(off, p.open.as_ref())
                                    && self.text_after_matches(off, p.close.as_ref())
                            });
                            if is_pair {
                                // Base indent: leading whitespace only, of
                                // the whole line rather than its wrapped row.
                                let row = self.text.offset_to_point(off).row;
                                let line_start = self.text.line_start_offset(row);
                                let mut indent = String::new();
                                for c in self.text.slice(line_start..).chars() {
                                    if !c.is_whitespace() || c == '\n' || c == '\r' {
                                        break;
                                    }
                                    indent.push(c);
                                }
                                // Extra level only with smart indent enabled.
                                let mut inner = indent.clone();
                                if self.mode.is_smart_indent() {
                                    let tab = self.mode.tab_size();
                                    if tab.hard_tabs {
                                        inner.push('\t');
                                    } else {
                                        for _ in 0..tab.tab_size {
                                            inner.push(' ');
                                        }
                                    }
                                }
                                let new_line_text = format!("\n{inner}\n{indent}");
                                self.replace_text_in_range_silent(None, &new_line_text, window, cx);
                                self.set_cursor_to(off + 1 + inner.len());
                                self.update_preferred_column();
                                let cursors = self.selections.iter().copied().collect::<Vec<_>>();
                                self.undo_manager
                                    .record_selections(cursors.clone(), cursors);
                                self.pause_blink_cursor(cx);
                                split = true;
                            }
                        }
                    }
                }
                if !split {
                    // Get current line indent
                    let indent = if self.is_code_editor() {
                        self.indent_of_next_line()
                    } else {
                        "".to_string()
                    };

                    // Add newline and indent
                    let new_line_text = format!("\n{}", indent);
                    self.replace_text_in_range_silent(None, &new_line_text, window, cx);
                    self.pause_blink_cursor(cx);
                }
            }
        } else {
            // Single line input or submit-on-enter: just emit the event
            // (e.g.: in a dialog to confirm, or a chat textarea to send).
            self.undo_manager.break_transaction_coalescing();
            cx.propagate();
        }

        cx.emit(InputEvent::PressEnter {
            secondary: action.secondary,
            shift: action.shift,
        });
    }

    pub fn clean(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text("", window, cx);
        self.set_selection(0, 0);
        self.scroll_to(0, None, cx);
    }

    pub(super) fn escape(&mut self, action: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if M::handle_context_menu_action(self, Box::new(action.clone()), window, cx) {
            return;
        }

        let hover_open = self.extras.hover_symbol_range().is_some();
        // Escape also dismisses a request whose popup has not arrived yet.
        M::hide_context_menu(self, cx);
        // An open hover popover is the topmost surface; closing it is all
        // this Escape does.
        if hover_open {
            return;
        }

        if M::leave_snippets(self, cx) {
            return;
        }

        // Collapse extra cursors back to the active one first.
        if !self.selections.is_single() {
            self.undo_manager.break_transaction_coalescing();
            self.selections.remove_all_but_active();
            cx.notify();
            return;
        }

        // Clear inline completion on escape
        if M::has_inline_completion(self) {
            M::clear_inline_completion(self, cx);
            return; // Consume the escape, don't propagate
        }
        M::clear_inline_completion(self, cx);

        // The handles and the edit menu are the topmost surface to dismiss.
        if self.touch_selection().is_some() {
            self.dismiss_touch_selection(cx);
            return;
        }

        if self.ime_marked_range.is_some() {
            self.unmark_text(window, cx);
        }

        // Android delivers its back button as escape, and back leaves a field's
        // text alone: it closes what is open or navigates.
        if self.clean_on_escape && !cfg!(target_os = "android") && self.text.len() > 0 {
            return self.clean(window, cx);
        }

        cx.propagate();
    }

    /// Show the right-click context menu as a native OS menu.
    pub(crate) fn handle_right_click_menu(
        &mut self,
        position: Point<Pixels>,
        offset: usize,
        hit: Option<InputHit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        if crate::GlobalState::is_in_deferred_context(cx) {
            return;
        }

        if !self.active_selection().contains(offset) {
            self.move_to(offset, None, cx);
        }
        self.open_context_menu(position, offset, hit, window, cx);
    }

    /// Opens the context menu at the caret, as a right click there would.
    ///
    /// The selection is kept, so the menu's Cut and Copy act on it. The menu
    /// opens below the caret, inside the input when the caret is scrolled out
    /// of view. The component layer calls this for `ShowContextMenu`
    /// (Shift+F10); applications dispatch that action instead.
    ///
    /// Returns `false`, opening nothing, while the input is disabled, its
    /// context menu is off, no menu is set, a popup owns the interaction, or
    /// before the input is laid out, so the caller can let the key reach an
    /// enclosing menu.
    #[doc(hidden)]
    pub fn show_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.disabled
            || !self.enable_context_menu
            || self.context_menu_handler.is_none()
            || crate::GlobalState::is_in_deferred_context(cx)
        {
            return false;
        }
        let Some(caret) = self.prepaint_caret_geometry else {
            return false;
        };
        let viewport = caret.input_bounds();
        let bounds = caret.cursor_bounds();
        // The caret's bottom edge, as a right click on its line would open
        // there; its bounds are laid out before the vertical scroll.
        let position = point(
            bounds.left().clamp(
                viewport.left(),
                (viewport.right() - px(1.)).max(viewport.left()),
            ),
            (bounds.top() + caret.scroll_offset().y + caret.line_height()).clamp(
                viewport.top(),
                (viewport.bottom() - px(1.)).max(viewport.top()),
            ),
        );
        self.open_context_menu(position, self.cursor(), None, window, cx);
        true
    }

    /// Record what the menu was opened over and hand it to the handler.
    fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        offset: usize,
        hit: Option<InputHit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu_offset = Some(offset);
        self.context_menu_hit = hit;

        if self.is_code_editor() {
            M::on_hover_definition(self, offset, window, cx);
        }

        if let Some(handler) = self.context_menu_handler.clone() {
            let capabilities = self.context_menu_capabilities();
            let input = cx.weak_entity();
            // The handler runs with the input released, so a custom builder can
            // read it (cursor, selection, text) to build its items.
            window.defer(cx, move |window, cx| {
                if input.upgrade().is_none() {
                    return;
                }
                let previous_focus = window.focused(cx);
                handler(NativeMenu::new(), capabilities, position, window, cx);
                // A drawn menu takes focus synchronously; native menus leave it
                // on the input. Capture it here rather than in the handler.
                input
                    .update(cx, |this, cx| {
                        if window.focused(cx) == previous_focus
                            && !this.focus_handle.is_focused(window)
                            && this.has_selection_focus(window, cx)
                        {
                            // A custom handler can reuse an already-focused popup.
                            return;
                        }
                        let menu_focus = window.focused(cx).filter(|focus| {
                            Some(focus) != previous_focus.as_ref() && *focus != this.focus_handle
                        });
                        this.set_selection_focus(menu_focus, cx);
                    })
                    .ok();
            });
        }
    }

    pub(super) fn add_cursor_above(
        &mut self,
        _: &AddCursorAbove,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_cursor_vertical(-1, cx);
    }

    pub(super) fn add_cursor_below(
        &mut self,
        _: &AddCursorBelow,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_cursor_vertical(1, cx);
    }

    /// Add a new cursor one display line above (`move_lines < 0`) or below each
    /// existing cursor, preserving the column. Cursors that would not move (at
    /// the first/last display row) or that would duplicate an existing cursor
    /// are skipped.
    fn add_cursor_vertical(&mut self, move_lines: isize, cx: &mut Context<Self>) {
        if !self.is_multi_line() {
            return;
        }

        self.pause_blink_cursor(cx);
        // Changing the cursor set ends the editing gesture that came before it.
        self.undo_manager.break_transaction_coalescing();

        let sources: Vec<(usize, Option<(Pixels, usize)>, bool)> = self
            .selections
            .iter()
            .map(|sel| {
                (
                    sel.cursor_offset(),
                    sel.column_anchor,
                    self.line_end_affinity_for(sel),
                )
            })
            .collect();
        let mut offsets: std::collections::HashSet<usize> =
            sources.iter().map(|(offset, _, _)| *offset).collect();

        let mut newest: Option<usize> = None;
        for (offset, anchor, line_end_affinity) in sources {
            let anchor = anchor.or_else(|| self.preferred_column_for(offset));
            let (target, _) = self.vertical_target(offset, anchor, line_end_affinity, move_lines);
            if target == offset || offsets.contains(&target) {
                continue;
            }
            offsets.insert(target);
            let id = self.selections.generate_id();
            let mut cursor = CursorSelection::new(id, target, target);
            cursor.column_anchor = anchor;
            self.selections.add(cursor);
            newest = Some(target);
        }

        if let Some(newest) = newest {
            self.scroll_to(newest, None, cx);
        }
        cx.notify();
    }

    /// Add an additional collapsed cursor at `offset`.
    ///
    /// Rejected when `offset` lands inside an existing selection or exactly on
    /// an existing cursor.
    pub(super) fn add_cursor_at(&mut self, offset: usize, cx: &mut Context<Self>) {
        if !self.is_multi_line() {
            return;
        }

        for sel in self.selections.iter() {
            if sel.contains(offset) {
                return;
            }
            if sel.is_collapsed() && sel.cursor_offset() == offset {
                return;
            }
        }

        self.undo_manager.break_transaction_coalescing();
        let id = self.selections.generate_id();
        let mut selection = CursorSelection::new(id, offset, offset);
        selection.column_anchor = self.preferred_column_for(offset);
        self.selections.add(selection);
        cx.notify();
    }

    /// Build a columnar (block) selection spanning the rows between the two
    /// points, one selection per display row at the same column span.
    ///
    /// The span keeps the columns the pointer sat past the end of a short row, so a row
    /// that runs out of text does not narrow the block for the rows that do reach that
    /// far. Each row is then clipped to its own end, selecting as much of the span as it
    /// actually has.
    pub(super) fn build_columnar_selection(
        &mut self,
        start: ColumnarPoint,
        end: ColumnarPoint,
        cx: &mut Context<Self>,
    ) {
        if !self.is_multi_line() {
            return;
        }

        self.undo_manager.break_transaction_coalescing();

        let (start_row, start_col) = self.columnar_row_column(start);
        let (end_row, end_col) = self.columnar_row_column(end);
        let (start_row, end_row) = (start_row.min(end_row), start_row.max(end_row));
        let (start_col, end_col) = (start_col.min(end_col), start_col.max(end_col));

        let mut new_selections = Vec::with_capacity(end_row - start_row + 1);
        for row in start_row..=end_row {
            if self.display_map.is_spacer_row(row) {
                continue;
            }
            let sel_start = self
                .display_map
                .display_row_column_to_offset(row, start_col);
            let sel_end = self.display_map.display_row_column_to_offset(row, end_col);
            let id = self.selections.generate_id();
            let sel_start = self.text.clip_offset(sel_start, Bias::Left);
            let sel_end = self.text.clip_offset(sel_end, Bias::Left);
            new_selections.push(CursorSelection::new(id, sel_start, sel_end));
        }

        self.selections.replace_all(new_selections);
        cx.notify();
    }

    /// Resolve a columnar point to the display row it is on and the column it reaches,
    /// counting the columns beyond the row's end so a short row keeps the full span.
    fn columnar_row_column(&self, point: ColumnarPoint) -> (usize, usize) {
        let display_point = self.display_map.offset_to_wrap_display_point(point.offset);
        let row = self
            .display_map
            .wrap_row_to_display_row(display_point.row)
            .unwrap_or_else(|| {
                self.display_map
                    .nearest_visible_display_row(display_point.row)
            });

        (row, display_point.column + point.columns_past_line_end)
    }

    pub(super) fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A token that consumed the press (a double click selecting it) must
        // not also place the caret.
        if window.default_prevented() {
            return;
        }
        // A tap asks for the virtual keyboard. Focus alone does not when it
        // moves from another input, or stays here, after the user hid it.
        if event.button == MouseButton::Left
            && crate::GlobalState::is_touch_press(cx)
            && !self.disabled
            && !self.readonly
        {
            window.request_virtual_keyboard();
        }
        self.undo_manager.break_transaction_coalescing();
        // Treat every press like a cursor move: take focus now rather than
        // after GPUI's focus observer runs, show the caret at once and restart
        // the idle delay, whatever phase the blink was in.
        if !self.disabled {
            self.focus(window, cx);
            self.pause_blink_cursor(cx);
        }
        // Input has its own text selection; suppress the window-level text
        // selection (Root) so it does not start a drag from here.
        crate::global_state::GlobalState::suppress_text_selection(cx);

        // Clear inline completion on any mouse interaction
        M::clear_inline_completion(self, cx);
        // A tap on the touch selection asks for its menu back. Any other press
        // places the caret or starts a new drag, and the handles and the menu
        // no longer belong to what is selected.
        if event.button == MouseButton::Left
            && event.click_count == 1
            && self.reopen_edit_menu_at(event.position, cx)
        {
            return;
        }
        self.dismiss_touch_selection(cx);

        // If there have IME marked range and is empty (Means pressed Esc to abort IME typing)
        // Clear the marked range.
        if let Some(ime_marked_range) = &self.ime_marked_range {
            if ime_marked_range.len() == 0 {
                self.ime_marked_range = None;
            }
        }

        self.selecting = true;
        let (offset, line_end_affinity, columns_past_line_end) =
            self.resolve_mouse_position(event.position);

        if M::on_click(self, event, offset, window, cx) {
            return;
        }

        // Triple click to select line
        if event.button == MouseButton::Left && event.click_count >= 3 {
            self.select_line(offset, window, cx);
            return;
        }

        // Double click to select word
        if event.button == MouseButton::Left && event.click_count == 2 {
            self.select_word(offset, window, cx);
            // A double tap is touch's other way to select a word, and it
            // gets the handles and the menu like a long press does.
            if crate::GlobalState::is_touch_press(cx) {
                self.keep_touch_selection(cx);
            }
            return;
        }

        // Show Mouse context menu
        if event.button == MouseButton::Right {
            if self.enable_context_menu {
                let hit = self.hit_test(event.position);
                if !self.active_selection().contains(offset) {
                    self.move_to(offset, None, cx);
                }
                self.pending_context_menu = Some((event.position, offset, hit));
            }
            return;
        }

        // Multi-cursor placement, multi-line only.
        if self.is_multi_line() && event.button == MouseButton::Left {
            if event.modifiers.alt
                && (event.modifiers.shift || (cfg!(target_os = "linux") && event.modifiers.control))
            {
                // Alt+Shift starts a block; Linux also accepts Ghostty's Ctrl+Alt.
                // Mark selecting so the drag handler extends the block.
                self.column_select_start = Some(ColumnarPoint::new(offset, columns_past_line_end));
                self.selecting = true;
                self.move_to_with_affinity(offset, None, line_end_affinity, cx);
                return;
            } else if event.modifiers.alt {
                self.add_cursor_at(offset, cx);
                // Keep click-to-add behavior, but use this press as the block
                // anchor if the user continues dragging with the left button.
                self.column_select_start = Some(ColumnarPoint::new(offset, columns_past_line_end));
                return;
            }
        }

        if event.modifiers.shift {
            self.select_to_with_affinity(offset, line_end_affinity, cx);
        } else {
            self.move_to_with_affinity(offset, None, line_end_affinity, cx)
        }
    }

    pub(super) fn on_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Right {
            if let Some((position, offset, hit)) = self.pending_context_menu.take() {
                self.handle_right_click_menu(position, offset, hit, window, cx);
            }
        }
        if self.active_selection().is_empty() {
            self.active_selection_mut().reversed = false;
        }
        self.selecting = false;
        self.selected_unit = None;
        self.column_select_start = None;
        self.auto_scroll.stop();
    }

    /// Pressing the secondary modifier over a symbol arms go-to-definition at
    /// the pointer, so Cmd/Ctrl+click works without moving the mouse first.
    fn on_modifiers_changed(
        &mut self,
        event: &gpui::ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        if !self.is_code_editor() || event.modifiers.alt || !event.modifiers.secondary(cx) {
            return;
        }
        let position = window.mouse_position();
        if !self.input_bounds.contains(&position) {
            return;
        }
        let (offset, _) = self.index_for_mouse_position(position);
        M::on_hover_definition(self, offset, window, cx);
    }

    pub(super) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // `last_bounds` is moved by the scroll offset; `input_bounds` is the visible area.
        let within_bounds = self.input_bounds.contains(&event.position);

        if !within_bounds {
            // Clear hover when mouse leaves the input
            M::clear_hover_state(self, cx);
            return;
        }

        // Show diagnostic popover on mouse move
        let (offset, _) = self.index_for_mouse_position(event.position);
        M::on_mouse_move(self, offset, event, window, cx);

        if self.is_code_editor() {
            // Keep the current popover while the pointer stays on the same
            // diagnostic, so moving over a squiggle neither repaints nor
            // rebuilds the popover.
            match self
                .mode
                .diagnostics()
                .and_then(|set| set.for_offset(offset))
            {
                Some(diagnostic) => {
                    if self.diagnostic_popover.as_deref() != Some(diagnostic) {
                        self.diagnostic_popover = Some(Rc::new(diagnostic.clone()));
                        cx.notify();
                    }
                }
                None => {
                    if self.diagnostic_popover.take().is_some() {
                        cx.notify();
                    }
                }
            }
        }
    }

    pub(super) fn wheel_pixels(
        &self,
        event: &ScrollEvent,
        window_line_height: Pixels,
    ) -> Point<Pixels> {
        let line_height = self
            .last_layout
            .as_ref()
            .map_or(window_line_height, |layout| layout.line_height);
        crate::event::wheel_pixels(event.delta, line_height, self.input_bounds.size)
    }

    pub(super) fn on_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta = self.wheel_pixels(event, window.line_height());
        let now = cx.background_executor().now();

        // An event the text declines scrolls the areas around it instead.
        self.begin_scroll(event, cx);
        let captured = self.wheel_taken.take();
        let takes = match captured {
            Some(takes) => takes,
            None => {
                crate::scroll_bounce::observe_scroll(
                    event,
                    gpui::DispatchPhase::Capture,
                    window,
                    cx,
                );
                self.takes_scroll(event, delta, false, now, cx)
            }
        };
        let mut start = std::mem::take(&mut self.wheel_start);
        if !takes {
            if self.diagnostic_popover.take().is_some() {
                cx.notify();
            }
            self.edit_menu_on_scroll(event.touch_phase, cx);
            return;
        }

        if captured.is_none() {
            start |= crate::scroll_bounce::take_scroll_start(event, window, cx);
        }
        // Clear after fallback observation: this handler now applies the
        // original phase and delta, including a terminal on input padding.
        let _ = self.wheel_hold.take_end();
        let old_offset = self.scroll_handle.offset();
        let old_y_f64 = self.effective_scroll_y_f64();
        let precise = matches!(event.delta, gpui::ScrollDelta::Pixels(_));
        if !precise || !self.scroll_bounce || cx.reduce_motion() || !self.overflows_vertically() {
            let displaced = self.overscroll.offset() != 0.;
            self.overscroll.reset();
            if displaced {
                cx.notify();
            }
        }
        let bounces = self.bounces(event, delta, cx);
        if bounces
            && event.touch_phase == gpui::TouchPhase::Started
            && delta == Point::default()
            && self.overscroll.offset() == 0.
        {
            // A zero start has not acquired movement; the eventual owner
            // receives it through the shared pending-start claim.
            self.overscroll.reset();
        } else if bounces {
            let mut overscroll = std::mem::take(&mut self.overscroll);
            if start {
                overscroll.packet(
                    0.,
                    gpui::TouchPhase::Started,
                    self.input_bounds.size.height.as_f32(),
                    now,
                    |_| 0.,
                );
            }
            let stretched = overscroll.packet(
                delta.y.as_f32(),
                event.touch_phase,
                self.input_bounds.size.height.as_f32(),
                cx.background_executor().now(),
                |dy| {
                    let before_x = self.scroll_handle.offset().x;
                    let before_y = self.effective_scroll_y_f64();
                    self.update_scroll_offset_parts(before_x, before_y + f64::from(dy), cx);
                    (self.scroll_y_f64 - before_y) as f32
                },
            );
            self.overscroll = overscroll;
            // The vertical engine can use the entire y delta on its edge
            // without calling the logical-scroll closure. Apply x once even
            // then, including a sideways terminal that releases the drag.
            if delta.x != px(0.) {
                self.update_scroll_offset_parts(
                    old_offset.x + delta.x,
                    self.effective_scroll_y_f64(),
                    cx,
                );
            }
            if stretched {
                cx.notify();
            }
        } else {
            self.overscroll
                .touch_phase(event.touch_phase, cx.background_executor().now());
            // Axis drift must not drop the end of a vertical drag.
            if matches!(
                event.touch_phase,
                gpui::TouchPhase::Ended | gpui::TouchPhase::Cancelled
            ) && self.overscroll.offset() != 0.
            {
                self.overscroll.packet(
                    0.,
                    event.touch_phase,
                    self.input_bounds.size.height.as_f32(),
                    cx.background_executor().now(),
                    |_| 0.,
                );
                cx.notify();
            }
            self.update_scroll_offset_parts(
                old_offset.x + delta.x,
                old_y_f64 + f64::from(f32::from(delta.y)),
                cx,
            );
        }

        self.wheel_hold.hold(
            bounces,
            delta != Point::default() || self.overscroll.is_dragging(),
            now,
            window,
            cx.entity().entity_id(),
            cx,
        );
        cx.stop_propagation();

        if self.diagnostic_popover.take().is_some() {
            cx.notify();
        }
        // The handles follow the text; the menu would sit over whatever
        // scrolls underneath it, so it steps aside until the finger lifts.
        self.edit_menu_on_scroll(event.touch_phase, cx);
    }

    /// Whether the text stretches past its ends for a wheel event moving by
    /// `delta`.
    fn bounces(&self, event: &ScrollEvent, delta: Point<Pixels>, cx: &App) -> bool {
        self.scroll_bounce
            && matches!(event.delta, gpui::ScrollDelta::Pixels(_))
            && !cx.reduce_motion()
            && (delta.y.abs() >= delta.x.abs()
                || (self.overscroll.is_dragging()
                    && matches!(
                        event.touch_phase,
                        gpui::TouchPhase::Ended | gpui::TouchPhase::Cancelled
                    )))
            && self.overflows_vertically()
    }

    /// A resting finger retains an acquired drag beyond the momentum gap.
    pub(super) fn holds_scroll(
        &self,
        event: &ScrollEvent,
        now: crate::overscroll::Instant,
    ) -> bool {
        event.touch_phase != gpui::TouchPhase::Started
            && ((self.wheel_hold.is_current() && self.overscroll.is_dragging())
                || self.wheel_hold.holds(event, now))
    }

    /// Whether the text takes a wheel event moving by `delta` from the
    /// scroll areas around it: it has room to move that way along the axis
    /// the event mostly moves on. At its end the wheel goes on to a scroll
    /// area around it, as nested scroll areas do on the web and on macOS.
    /// Text that bounces keeps its stretched end and the rest of a gesture it
    /// has taken, so that the gesture bounces rather than spills over, and
    /// stretches an end when no area around it takes the wheel.
    pub(super) fn takes_scroll(
        &self,
        event: &ScrollEvent,
        delta: Point<Pixels>,
        claimed_around: bool,
        now: crate::overscroll::Instant,
        cx: &App,
    ) -> bool {
        if self.overscroll.offset() != 0. || self.holds_scroll(event, now) {
            return true;
        }
        if delta.y.abs() >= delta.x.abs() {
            // A packet that moves on neither axis, such as a gesture's start
            // or end, goes to text that can scroll, which tracks the gesture.
            if !self.overflows_vertically() {
                return false;
            }
            if delta.y == px(0.) {
                return true;
            }
            let y = self.effective_scroll_y_f64();
            let next = super::element::clamp_vertical_scroll_offset_f64(
                y + f64::from(f32::from(delta.y)),
                self.content_height_f64(),
                f64::from(f32::from(self.input_bounds.size.height)),
            );
            (next - y).abs() > f64::EPSILON || (!claimed_around && self.bounces(event, delta, cx))
        } else {
            let x = self.scroll_handle.offset().x;
            super::element::clamp_horizontal_scroll_offset(
                x + delta.x,
                self.scroll_size.width,
                self.input_bounds.size.width,
                self.text_align,
            ) != x
        }
    }

    /// Observe new starts even outside the text, so a former owner lets go
    /// when a different area acquires the new gesture.
    pub(super) fn begin_scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let interrupted = self.wheel_hold.take_interruption();
        let terminal = matches!(
            event.touch_phase,
            gpui::TouchPhase::Ended | gpui::TouchPhase::Cancelled
        );
        let mut changed = false;
        if !terminal || interrupted.is_some() {
            changed |= self.finish_wheel_end();
        }
        self.wheel_hold.begin(event);
        if let Some(at) = interrupted.or_else(|| {
            (event.touch_phase == gpui::TouchPhase::Started).then(|| cx.background_executor().now())
        }) {
            changed |= self.overscroll.interrupt_drag(at);
        }
        if changed {
            cx.notify();
        }
    }

    /// A skipped owner finishes only the physical phase; the terminal delta
    /// belongs to whichever viewport or interactive child consumed it.
    fn finish_wheel_end(&mut self) -> bool {
        if let Some((phase, at)) = self.wheel_hold.take_end()
            && self.overscroll.is_dragging()
        {
            let extent = self.input_bounds().size.height.as_f32();
            let changed = self.overscroll.packet(0., phase, extent, at, |_| 0.);
            if !self.overscroll.is_dragging() {
                self.wheel_hold.note_release(at);
            }
            changed
        } else {
            false
        }
    }

    /// Preserve an earlier release before retiring a subsequently interrupted
    /// gesture. Prepaint also runs when no later wheel event reaches the Input.
    pub(super) fn release_interrupted_scroll(&mut self) {
        let interrupted = self.wheel_hold.take_interruption();
        self.finish_wheel_end();
        if let Some(at) = interrupted {
            self.overscroll.interrupt_drag(at);
        }
    }

    /// Whether multi-line text is taller than the input.
    fn overflows_vertically(&self) -> bool {
        self.is_multi_line()
            && self.content_height_f64() > f64::from(f32::from(self.input_bounds.size.height))
    }

    /// A key moved the caret, so the scrollbar shows if the text follows it.
    pub(in crate::input) fn note_key_scroll(&self, window: &Window, cx: &mut App) {
        if self.is_multi_line()
            && let Some(snapshot) = self.editor_scrollbar_snapshot.get()
        {
            crate::scroll_bounce::note_taken_scroll_in(snapshot.viewport(), window, cx);
        }
    }

    pub(super) fn effective_scroll_y_f64(&self) -> f64 {
        let handle_y = self.scroll_handle.offset().y;
        if handle_y != self.last_synced_handle_y.get() {
            f64::from(f32::from(handle_y))
        } else {
            self.scroll_y_f64
        }
    }

    pub(super) fn update_scroll_offset_parts(
        &mut self,
        mut x: Pixels,
        mut y_f64: f64,
        cx: &mut Context<Self>,
    ) {
        let content_height_f64 = self.content_height_f64();
        let viewport_height_f64 = f64::from(f32::from(self.input_bounds.size.height));
        y_f64 = if self.is_single_line() {
            0.0
        } else {
            super::element::clamp_vertical_scroll_offset_f64(
                y_f64,
                content_height_f64,
                viewport_height_f64,
            )
        };
        x = clamp_horizontal_scroll_offset(
            x,
            self.scroll_size.width,
            self.input_bounds.size.width,
            self.text_align,
        );
        let handle_y = px(y_f64 as f32);
        let prev_handle = self.scroll_handle.offset();
        let y_changed = (self.scroll_y_f64 - y_f64).abs() > f64::EPSILON
            || self.last_synced_handle_y.get() != handle_y
            || prev_handle.y != handle_y;
        self.scroll_y_f64 = y_f64;
        self.last_synced_handle_y.set(handle_y);
        let next_handle = point(x, handle_y);
        if prev_handle != next_handle || y_changed {
            if prev_handle != next_handle {
                self.scroll_handle.set_offset(next_handle);
            }
            cx.notify();
        }
    }

    #[allow(dead_code)]
    pub(super) fn update_scroll_offset(
        &mut self,
        offset: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let (x, y_f64) = match offset {
            Some(offset) => (offset.x, f64::from(f32::from(offset.y))),
            None => (self.scroll_handle.offset().x, self.effective_scroll_y_f64()),
        };
        self.update_scroll_offset_parts(x, y_f64, cx);
    }

    /// Scroll to make the given offset visible.
    ///
    /// If `direction` is Some, will keep edges at the same side.
    pub(crate) fn scroll_to(
        &mut self,
        offset: usize,
        direction: Option<MoveDirection>,
        cx: &mut Context<Self>,
    ) {
        let padding = if direction.is_some() {
            ScrollPadding::SurroundingLines
        } else {
            ScrollPadding::Minimal
        };
        self.scroll_to_with_padding(offset, direction, padding, cx);
    }

    /// Reveal an offset with independently chosen direction restriction and padding.
    /// Search uses surrounding lines without restricting movement to match order.
    pub(crate) fn scroll_to_with_padding(
        &mut self,
        offset: usize,
        direction: Option<MoveDirection>,
        padding: ScrollPadding,
        cx: &mut Context<Self>,
    ) {
        let Some(last_layout) = self.last_layout.as_ref() else {
            return;
        };
        if last_layout.masked != self.masked {
            self.last_selected_range = None;
            self.deferred_scroll_offset = None;
            self.deferred_scroll_y_f64 = None;
            cx.notify();
            return;
        }
        let Some(bounds) = self.last_bounds.as_ref() else {
            return;
        };

        let mut scroll_offset = self.scroll_handle.offset();
        let was_y_f64 = self.effective_scroll_y_f64();
        let line_height = last_layout.line_height;

        let point = self.text.offset_to_point(offset);

        let row = point.row;

        // Lines above the target that still wait to be wrapped hold their old row counts, and
        // the frame that applies this scroll wraps more of them before it, so the row would
        // be off by the difference. Wrap them now: the target's row is then exact (#5052).
        if self.display_map.has_stale_lines_in(0..row + 1) {
            self.display_map.wrap_stale_lines(0..row + 1, None, cx);
        }

        // Resolve the wrapped row even when the target is outside the last layout.
        let display_row = self
            .display_map
            .offset_to_display_row(offset, self.line_end_affinity_at(offset));
        let line_height_f64 = f64::from(f32::from(line_height));
        let row_offset_y_f64 = line_height_f64 * (display_row as f64);

        // For Right alignment use 0 margin: the cursor indicator is clamped inside bounds
        // in layout_cursors, so shifting the text here would cause a first-click visual jump.
        let safety_margin = match last_layout.text_align {
            TextAlign::Left => RIGHT_MARGIN,
            TextAlign::Right => px(0.),
            TextAlign::Center => CURSOR_WIDTH,
        };
        if let Some(vi) = last_layout
            .visible_buffer_lines
            .iter()
            .position(|&line| line == row)
        {
            let line = &last_layout.lines[vi];
            let local_offset = self
                .display_index(offset)
                .saturating_sub(last_layout.visible_line_byte_offsets[vi]);
            if let Some(pos) = line.position_for_index(local_offset, last_layout, false) {
                let bounds_width = last_layout.text_width;
                let col_offset_x = pos.x;
                if col_offset_x - safety_margin < -scroll_offset.x {
                    // If the position is out of the visible area, scroll to make it visible
                    scroll_offset.x = -col_offset_x + safety_margin;
                } else if col_offset_x + safety_margin > -scroll_offset.x + bounds_width {
                    scroll_offset.x = -(col_offset_x - bounds_width + safety_margin);
                }
            }
        }

        // Scroll the row into view. Use the same edge clearance helper as
        // `TextElement::layout_cursors` so both scroll-into-view paths agree
        // (a mismatch flickered on `Down` at end-of-buffer with a small
        // `cursor_surrounding_lines` override).
        let edge_height =
            if matches!(padding, ScrollPadding::SurroundingLines) && self.is_code_editor() {
                super::element::cursor_surrounding_padding(
                    self.mode.is_auto_grow(),
                    self.cursor_surrounding_lines,
                    super::element::viewport_visible_lines(bounds.size.height, line_height),
                    line_height,
                )
            } else {
                px(0.)
            };
        let mut target_y_f64 = super::element::reveal_row_f64(
            was_y_f64,
            row_offset_y_f64,
            line_height_f64,
            f64::from(f32::from(bounds.size.height)),
            f64::from(f32::from(edge_height)),
        );

        // Avoid necessary scroll, when it was already in the correct position.
        if direction == Some(MoveDirection::Up) {
            target_y_f64 = target_y_f64.max(was_y_f64);
        } else if direction == Some(MoveDirection::Down) {
            target_y_f64 = target_y_f64.min(was_y_f64);
        }

        // Clamp the deferred target into the same safe range that
        // `update_scroll_offset` enforces on persist, so paint never shows an
        // over-scrolled frame before the post-paint clamp pulls it back.
        target_y_f64 = super::element::clamp_vertical_scroll_offset_f64(
            target_y_f64,
            self.content_height_f64(),
            f64::from(f32::from(self.input_bounds.size.height)),
        );
        scroll_offset.x = scroll_offset.x.min(px(0.));
        scroll_offset.y = px(target_y_f64 as f32);
        self.deferred_scroll_offset = Some(scroll_offset);
        self.deferred_scroll_y_f64 = Some(target_y_f64);
        cx.notify();
    }

    pub(super) fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    /// The text of every non-empty selection, in document order.
    fn selected_texts(&self) -> Vec<String> {
        let mut selections: Vec<CursorSelection> = self
            .selections
            .iter()
            .copied()
            .filter(|sel| !sel.is_empty())
            .collect();
        selections.sort_by_key(|sel| sel.start);
        selections
            .iter()
            .map(|sel| self.text.slice(*sel).to_string())
            .collect()
    }

    pub(super) fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.selections.iter().all(|sel| sel.is_empty()) {
            // Nothing selected here: let Root copy the window's text selection.
            cx.propagate();
            return;
        }
        if !self.is_copyable() {
            return;
        }

        let texts = self.selected_texts();

        cx.write_to_clipboard(ClipboardItem::new_string(texts.join("\n")));
    }

    pub(super) fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_copyable() {
            return;
        }

        let texts = self.selected_texts();

        cx.write_to_clipboard(ClipboardItem::new_string(texts.join("\n")));

        self.undo_manager.set_pending_intent(EditIntent::Atomic);
        self.replace_text_in_range_silent(None, "", window, cx);
    }

    pub(super) fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editable() {
            return;
        }
        if let Some(clipboard) = cx.read_from_clipboard() {
            self.insert_clipboard(clipboard, window, cx);
            return;
        }
        // The synchronous read is empty on platforms whose clipboard is
        // asynchronous and permission-gated (the web), so fall back to the
        // real read. It has to start here, still inside the user activation
        // that dispatched `Paste`, or the browser refuses the read.
        let read = cx.read_from_clipboard_async();
        let target = self.paste_target();
        cx.spawn_in(window, async move |this, cx| match read.await {
            Ok(Some(clipboard)) => {
                crate::input::update_in_task_window(&this, cx, |this, window, cx| {
                    // The read can sit behind a permission prompt for as
                    // long as the user likes. If they edited, moved the
                    // caret or left the input meanwhile, the paste would
                    // land where they no longer mean it to; drop it, as the
                    // browser's own paste event only reaches the focused
                    // input too.
                    if this.is_editable()
                        && this.focus_handle.is_focused(window)
                        && this.paste_target() == target
                    {
                        this.insert_clipboard(clipboard, window, cx);
                    }
                })
                .ok();
            }
            Ok(None) => {}
            Err(error) => tracing::warn!("failed to read the clipboard for paste: {error}"),
        })
        .detach();
    }

    /// Where a paste would go right now: the document as edited so far and
    /// the selections it would replace. Two equal targets mean an edit made
    /// for one still applies to the other.
    fn paste_target(&self) -> PasteTarget {
        PasteTarget {
            document_revision: self.document_revision,
            selections: self.selections.iter().copied().collect(),
        }
    }

    /// Inserts the clipboard text the way `Paste` does: one atomic edit,
    /// line breaks pasted as spaces on a single-line input, one line per
    /// selection when the counts match on a multi-line one. A clipboard
    /// without text (an image, say) is left alone rather than replacing the
    /// selection with nothing.
    fn insert_clipboard(
        &mut self,
        clipboard: ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut new_text) = clipboard.text().filter(|text| !text.is_empty()) else {
            return;
        };
        // A paste is one atomic edit, never part of a typing run.
        self.undo_manager.set_pending_intent(EditIntent::Atomic);

        if !self.is_multi_line() {
            // Each line break in pasted text becomes one space, as browsers do
            // for a one-line field, so `12\n34` stays two words. A number field
            // keeps dropping them: a space is not a digit. Tabs are still
            // dropped by `normalize_input`. See issue #4718.
            if !matches!(self.mask_pattern, MaskPattern::Number { .. }) {
                new_text = new_text.replace("\r\n", " ").replace(['\r', '\n'], " ");
            } else {
                new_text = new_text.replace('\n', "");
            }
            self.replace_text_in_range_silent(None, &new_text, window, cx);
            return;
        }

        // Distribute one clipboard line per selection when the counts match.
        // Otherwise insert the whole clipboard text at each cursor.
        if !self.selections.is_single() {
            self.selections.merge_overlapping();
        }
        // A CRLF clipboard puts a `\r` before every `\n`. The `\n` separates
        // the lines, so the `\r` belongs to the separator: a line handed to one
        // cursor is inserted inline and must not carry half a line break.
        // `split_terminator` drops the empty tail after a final newline: a
        // copied block of complete lines ends with the terminator of its last
        // line, which is not an extra line to match against the cursor count.
        let lines: Vec<String> = new_text
            .split_terminator('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
            .collect();
        let count = self.selections.len();
        if count > 1 && lines.len() == count {
            let mut selections: Vec<CursorSelection> = self.selections.iter().copied().collect();
            selections.sort_by_key(|sel| sel.start);
            let edits: Vec<(Range<usize>, String)> = selections
                .iter()
                .zip(lines)
                .map(|(sel, line)| (sel.start..sel.end, line))
                .collect();
            self.replace_text_in_ranges(&edits, window, cx);
        } else {
            self.replace_text_in_range_silent(None, &new_text, window, cx);
        }
        self.scroll_to(self.cursor(), None, cx);
    }

    /// The intent of a batch the caller did not label: inserting text at
    /// collapsed cursors is typing, anything else stands on its own.
    fn typing_intent(&self, edits: &[(Range<usize>, String)], new_text: &str) -> EditIntent {
        if !new_text.is_empty()
            && !new_text.contains(['\n', '\r'])
            && edits.iter().all(|(range, _)| range.is_empty())
        {
            EditIntent::Typing
        } else {
            EditIntent::Atomic
        }
    }

    /// Where a cursor stood before an edit made with this intent.
    ///
    /// Backspace and forward delete expand a collapsed cursor over the text
    /// they are about to remove, so the recorded cursor has to collapse back to
    /// the side it came from for undo to restore it where the user left it.
    fn collapse_for_intent(
        intent: EditIntent,
        mut selection: CursorSelection,
        range: &Range<usize>,
    ) -> CursorSelection {
        match intent {
            EditIntent::Backspace => selection.place_at(range.end, None),
            EditIntent::DeleteForward => selection.place_at(range.start, None),
            EditIntent::Typing | EditIntent::Atomic => {}
        }
        selection
    }

    /// Whether an edit rewrites the character before a collapsed cursor, as the
    /// macOS Korean IME does on each keystroke instead of marking text.
    fn rewrites_typed_char(
        &self,
        selection: CursorSelection,
        range: &Range<usize>,
        old_text: &str,
        new_text: &str,
    ) -> bool {
        !self.silent_replace_text
            && selection.is_collapsed()
            && selection.cursor_offset() == range.end
            && old_text.chars().count() == 1
            && !old_text.contains(['\n', '\r'])
            && !new_text.contains(['\n', '\r'])
    }

    fn push_history(
        &mut self,
        text: &Rope,
        range: &Range<usize>,
        new_text: &str,
        requested_intent: Option<EditIntent>,
        selection_before: CursorSelection,
        selection_after: Option<CursorSelection>,
    ) -> bool {
        self.document_revision = self.document_revision.wrapping_add(1);
        let token_delta = self.edit_tokens(range, new_text.len());
        let range =
            text.clip_offset(range.start, Bias::Left)..text.clip_offset(range.end, Bias::Right);
        self.mode.adjust_bracket_matches(&range, new_text.len());
        self.mode.adjust_bracket_pair_colors(&range, new_text.len());
        if self.undo_manager.has_suspended_steps()
            && (token_delta.is_some() || text.slice(range.clone()) != new_text)
        {
            // Nothing records this edit, so replaying the steps from before it
            // would change the wrong text.
            self.undo_manager.discard_steps();
        }
        if self.undo_manager.is_ignoring() {
            return false;
        }

        let old_text = text.slice(range.clone()).to_string();
        let new_range = range.start..range.start + new_text.len();

        let intent = requested_intent.unwrap_or_else(|| {
            if range.is_empty()
                && old_text.is_empty()
                && !new_text.is_empty()
                && !new_text.contains(['\n', '\r'])
                || self.rewrites_typed_char(selection_before, &range, &old_text, new_text)
            {
                EditIntent::Typing
            } else {
                EditIntent::Atomic
            }
        });

        let selection_before = Self::collapse_for_intent(intent, selection_before, &range);
        let selection_after =
            selection_after.unwrap_or_else(|| (new_range.end..new_range.end).into());

        let open_transaction = self.undo_manager.has_open_transaction();
        let mut change = Change::new(range, &old_text, new_range, new_text);
        change.token_delta = token_delta;
        let recorded = self.undo_manager.record_transaction(change, intent);
        // A batch records its own cursor sets. This covers a change that is a
        // transaction on its own.
        if recorded && !open_transaction {
            self.undo_manager
                .record_selections(vec![selection_before], vec![selection_after]);
        }
        recorded
    }

    pub(super) fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        self.replay_history(true, window, cx);
    }

    pub(super) fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        self.replay_history(false, window, cx);
    }

    fn replay_history(&mut self, undo: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editable() {
            cx.propagate();
            return;
        }
        let replay = if undo {
            self.undo_manager.undo()
        } else {
            self.undo_manager.redo()
        };
        let Some(replay) = replay else {
            // Nothing to replay: let an enclosing view handle the action.
            cx.propagate();
            return;
        };
        let token_aware = self.inline_tokens.is_some()
            || replay
                .changes
                .iter()
                .any(|change| change.token_delta.is_some());

        if !self.is_multi_line() {
            let emit_events = self.emit_events;
            if token_aware {
                self.emit_events = false;
                self.last_input_edits.clear();
            }
            self.replaying_history = token_aware;
            self.undo_manager.set_ignoring(true);
            for change in &replay.changes {
                let (range, text) = if undo {
                    (change.new_range.into(), &change.old_text)
                } else {
                    (change.old_range.into(), &change.new_text)
                };
                let range_utf16 = self.range_to_utf16(&range);
                self.replace_text_in_range_silent(Some(range_utf16), text, window, cx);
                self.replay_tokens(&range, text.len(), change.token_delta.as_deref(), undo);
            }
            self.restore_selections(replay.selections);
            self.mode
                .restore_auto_closed_pairs(replay.auto_closed_pairs.unwrap_or_default());
            if token_aware {
                // Token replay bypasses IME normalization; a stale marked range
                // would otherwise describe text that no longer exists.
                self.ime_marked_range = None;
            }
            self.undo_manager.set_ignoring(false);
            self.replaying_history = false;
            self.emit_events = emit_events;
            if token_aware {
                if emit_events {
                    self.emit_change(cx);
                } else {
                    self.last_input_edits.clear();
                }
            }
            cx.notify();
            return;
        }

        // Multi-line batched replay: apply all text replacements first, flush
        // annotations/folds/wrap-map once per monotonic disjoint run (typically 1),
        // and run highlighter, diagnostics, LSP, search, and change events once.
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum RunDirection {
            Undetermined,
            Ascending,
            Descending,
        }

        let emit_events = self.emit_events;
        self.pause_blink_cursor(cx);
        M::hide_context_menu(self, cx);
        M::clear_inline_completion(self, cx);
        self.last_input_edits.clear();
        self.undo_manager.set_ignoring(true);
        self.replaying_history = token_aware;

        let mut highlighter_edits = Vec::new();
        let mut run_start_text = self.text.clone();
        let mut run_edits: Vec<(Range<usize>, usize)> = Vec::new();
        let mut run_dir = RunDirection::Undetermined;
        let mut running_delta: isize = 0;
        let mut run_count: usize = 0;
        let mut single_run_edits: Option<Vec<(Range<usize>, usize)>> = None;
        let mut last_new_end: Option<usize> = None;

        let flush_run = |state: &mut Self,
                         run_start: &mut Rope,
                         edits: &mut Vec<(Range<usize>, usize)>,
                         dir: &mut RunDirection,
                         delta: &mut isize,
                         run_count: &mut usize,
                         single_run_edits: &mut Option<Vec<(Range<usize>, usize)>>,
                         window: &mut Window,
                         cx: &mut Context<Self>| {
            if edits.is_empty() {
                return;
            }
            if *dir == RunDirection::Descending {
                edits.reverse();
            }
            M::adjust_annotations_batch(state, edits);
            state
                .display_map
                .adjust_folds_for_edits(run_start, &state.text, edits);
            if edits.len() == 1 && edits[0].0 == (0..run_start.len()) {
                state.adopt_gutter_wrap_width(run_start, window);
            }
            state
                .display_map
                .on_text_changed_batch(run_start, &state.text, edits, cx);
            *run_count += 1;
            if *run_count == 1 && state.mode.is_folding() {
                *single_run_edits = Some(std::mem::take(edits));
            } else {
                edits.clear();
                *single_run_edits = None;
            }
            *run_start = state.text.clone();
            *dir = RunDirection::Undetermined;
            *delta = 0;
        };

        for change in &replay.changes {
            let (raw_range, raw_text): (Range<usize>, &str) = if undo {
                (change.new_range.into(), &change.old_text)
            } else {
                (change.old_range.into(), &change.new_text)
            };
            let new_text = if token_aware {
                Cow::Borrowed(raw_text)
            } else {
                self.normalize_input(raw_text)
            };
            let new_text: &str = &new_text;

            let text_len = self.text.len();
            let clipped = self
                .text
                .clip_offset(raw_range.start.min(text_len), Bias::Left)
                ..self
                    .text
                    .clip_offset(raw_range.end.min(text_len), Bias::Right);
            let range = if token_aware {
                self.normalize_token_range(clipped)
            } else {
                clipped
            };

            let mut fits = false;
            if run_edits.is_empty() {
                run_edits.push((range.clone(), new_text.len()));
                running_delta = new_text.len() as isize - range.len() as isize;
                fits = true;
            } else if run_dir != RunDirection::Descending
                && range.start as isize >= running_delta
                && range.end as isize >= running_delta
            {
                let pre_start = (range.start as isize - running_delta) as usize;
                let pre_end = (range.end as isize - running_delta) as usize;
                if pre_start >= run_edits.last().unwrap().0.end && pre_end <= run_start_text.len() {
                    run_dir = RunDirection::Ascending;
                    run_edits.push((pre_start..pre_end, new_text.len()));
                    running_delta += new_text.len() as isize - range.len() as isize;
                    fits = true;
                }
            }
            if !fits
                && run_dir != RunDirection::Ascending
                && range.end <= run_edits.last().unwrap().0.start
            {
                run_dir = RunDirection::Descending;
                run_edits.push((range.clone(), new_text.len()));
                fits = true;
            }
            if !fits {
                flush_run(
                    self,
                    &mut run_start_text,
                    &mut run_edits,
                    &mut run_dir,
                    &mut running_delta,
                    &mut run_count,
                    &mut single_run_edits,
                    window,
                    cx,
                );
                run_edits.push((range.clone(), new_text.len()));
                running_delta = new_text.len() as isize - range.len() as isize;
            }

            let old_text = self.text.clone();
            self.text.replace(range.clone(), new_text);
            self.document_revision = self.document_revision.wrapping_add(1);
            self.mode.adjust_bracket_matches(&range, new_text.len());
            self.mode.adjust_bracket_pair_colors(&range, new_text.len());
            if token_aware {
                self.replay_tokens(
                    &raw_range,
                    new_text.len(),
                    change.token_delta.as_deref(),
                    undo,
                );
            }
            let edit = super::mode::replacement_input_edit(&old_text, &self.text, &range, new_text);
            if emit_events {
                self.last_input_edits.push((edit, self.text.clone()));
            }
            if self.is_code_editor() {
                highlighter_edits.push((edit, self.text.clone()));
            }
            last_new_end = Some((range.start + new_text.len()).min(self.text.len()));
        }

        flush_run(
            self,
            &mut run_start_text,
            &mut run_edits,
            &mut run_dir,
            &mut running_delta,
            &mut run_count,
            &mut single_run_edits,
            window,
            cx,
        );

        if !highlighter_edits.is_empty() {
            self.mode
                .update_highlighter_batch::<M>(&highlighter_edits, window, cx);
        }

        if self.mode.is_folding() {
            if let Some(edits) = single_run_edits {
                let mut post_ranges = Vec::with_capacity(edits.len());
                let mut shift = 0isize;
                for (range, inserted_len) in &edits {
                    let start = range.start.saturating_add_signed(shift);
                    post_ranges.push(start..start + *inserted_len);
                    shift += *inserted_len as isize - range.len() as isize;
                }
                self.update_fold_candidates_batch(&post_ranges);
            } else if run_count > 1 {
                self.update_fold_candidates();
            }
        }

        if let Some(diagnostics) = self.mode.diagnostics_mut() {
            diagnostics.reset(&self.text);
        }
        M::refresh_language_features(self, window, cx);
        self.update_search(cx);

        if replay.selections.is_some() {
            self.restore_selections(replay.selections);
        } else if let Some(offset) = last_new_end {
            self.selections.remove_all_but_active();
            self.set_cursor_to(offset);
        }
        self.mode
            .restore_auto_closed_pairs(replay.auto_closed_pairs.unwrap_or_default());
        self.ime_marked_range = None;
        self.undo_manager.set_ignoring(false);
        self.replaying_history = false;
        self.update_preferred_column();
        self.dismiss_touch_selection(cx);
        self.mode.update_auto_grow(&self.display_map);
        if emit_events {
            self.emit_change(cx);
        }
        cx.notify();
    }

    /// Restore a set of selections captured in a transaction, clamping offsets
    /// to the current text length and out of tokens. `None` leaves the current
    /// selections as the replay left them.
    fn restore_selections(&mut self, selections: Option<Vec<CursorSelection>>) {
        let Some(selections) = selections else {
            return;
        };

        let len = self.text.len();
        let restored: Vec<CursorSelection> = selections
            .into_iter()
            .map(|mut sel| {
                let (start, end) = (sel.start.min(len), sel.end.min(len));
                let start_bias = if start == end {
                    Bias::Right
                } else {
                    Bias::Left
                };
                sel.start = self.token_boundary(start, start_bias);
                sel.end = self.token_boundary(end, Bias::Right);
                sel
            })
            .collect();
        self.selections.replace_all(restored);
        self.selections.merge_overlapping();
    }

    /// Get byte offset of the text under the pointer at the right-click that last opened
    /// the context menu, or of the caret when [`Self::show_context_menu`] opened it.
    ///
    /// A right-click inside the selection keeps the selection and the cursor, so a custom
    /// context menu reads this to find the word under the pointer. The offset is the
    /// UTF-8 offset.
    pub fn context_menu_offset(&self) -> Option<usize> {
        self.context_menu_offset
    }

    /// Get what the pointer was over at the right-click that last opened the context
    /// menu, as [`Self::hit_test`] told it then, or `None` when
    /// [`Self::show_context_menu`] opened it.
    ///
    /// A custom context menu reads this to tell a right-click on the gutter from one on
    /// the text, and which row it was beside.
    pub fn context_menu_hit(&self) -> Option<InputHit> {
        self.context_menu_hit
    }

    /// Get byte offset of the cursor.
    ///
    /// The offset is the UTF-8 offset.
    pub fn cursor(&self) -> usize {
        if let Some(ime_marked_range) = &self.ime_marked_range {
            return ime_marked_range.end;
        }

        self.selections.active().cursor_offset()
    }

    /// Returns the active selection.
    pub(super) fn active_selection(&self) -> &CursorSelection {
        self.selections.active()
    }

    /// Returns a mutable reference to the active selection.
    pub(super) fn active_selection_mut(&mut self) -> &mut CursorSelection {
        self.selections.active_mut()
    }

    /// Sets the active selection to the given range, keeping its `reversed`
    /// and `column_anchor` state untouched.
    pub(super) fn set_selection(&mut self, start: usize, end: usize) {
        let range = self.normalize_token_range(start..end);
        let (start, end) = (range.start, range.end);
        let active = self.active_selection_mut();
        active.start = start;
        active.end = end;
    }

    /// Collapses the active selection to a cursor at the given offset,
    /// clearing `reversed`.
    pub(super) fn set_cursor_to(&mut self, offset: usize) {
        let offset = self.token_boundary(offset, Bias::Right);
        let active = self.active_selection_mut();
        active.start = offset;
        active.end = offset;
        active.reversed = false;
    }

    /// Visible row range in the last laid-out viewport, `None` before first layout.
    pub fn visible_row_range(&self) -> Option<std::ops::Range<usize>> {
        self.last_layout.as_ref().map(|l| l.visible_range.clone())
    }

    /// Current scroll offset of the editor viewport.
    pub fn scroll_offset(&self) -> gpui::Point<gpui::Pixels> {
        let mut offset = self.scroll_handle.offset();
        offset.y = px(self.effective_scroll_y_f64() as f32);
        offset
    }

    /// Set scroll offset of the editor viewport.
    ///
    /// The offset will be clamped to the valid range, and applied after the next layout.
    pub fn set_scroll_offset(&mut self, offset: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        self.deferred_scroll_offset = Some(offset);
        self.deferred_scroll_y_f64 = Some(f64::from(f32::from(offset.y)));
        cx.notify();
    }

    /// Authoritative vertical scroll offset in `f64` pixels (`<= 0.0`).
    pub fn scroll_y_f64(&self) -> f64 {
        self.effective_scroll_y_f64()
    }

    /// Set vertical scroll offset in `f64` pixels without `f32` quantization.
    pub fn set_scroll_y_f64(&mut self, y: f64, cx: &mut Context<Self>) {
        let x = self
            .deferred_scroll_offset
            .map_or_else(|| self.scroll_handle.offset().x, |offset| offset.x);
        self.deferred_scroll_offset = Some(point(x, px(y as f32)));
        self.deferred_scroll_y_f64 = Some(y);
        cx.notify();
    }

    /// Scroll vertically by `delta_y` in `f64` pixels without `f32` quantization.
    pub fn scroll_by_y_f64(&mut self, delta_y: f64, cx: &mut Context<Self>) {
        let current_x = self.scroll_handle.offset().x;
        let next_y = self.effective_scroll_y_f64() + delta_y;
        self.update_scroll_offset_parts(current_x, next_y, cx);
    }

    /// Authoritative vertical scrollable content height in `f64` pixels.
    pub fn content_height_f64(&self) -> f64 {
        if self.scroll_height_f64 > 0.0 {
            self.scroll_height_f64
        } else {
            f64::from(f32::from(self.scroll_size.height))
        }
    }

    /// Laid-out line height; `None` before first layout.
    pub fn line_height(&self) -> Option<gpui::Pixels> {
        self.last_layout.as_ref().map(|l| l.line_height)
    }

    /// Returns the active selection as a byte range into the text.
    ///
    /// With multiple cursors, this reads only the active selection.
    ///
    /// The range is empty (`start == end`) when no text is selected; in
    /// that case the offset equals `cursor()`. Byte offsets are measured
    /// in the underlying rope's byte units.
    pub fn selected_range(&self) -> std::ops::Range<usize> {
        (*self.selections.active()).into()
    }

    /// Whether the active selection's caret is at the start of its range.
    ///
    /// Collapsed selections are not reversed. Use this with [`Self::selected_range`]
    /// and [`Self::set_selected_range_with_direction`] to restore a selection.
    pub fn is_selection_reversed(&self) -> bool {
        let selection = self.selections.active();
        !selection.is_empty() && selection.reversed
    }

    /// Returns every selection as a UTF-8 byte range and whether it is reversed,
    /// with the active selection first and the others in text order.
    ///
    /// Pass the result to [`Self::set_selections`] to restore them. As with
    /// [`Self::is_selection_reversed`], collapsed selections are not reversed.
    pub fn selections(&self) -> Vec<(Range<usize>, bool)> {
        let mut selections: Vec<_> = self
            .selections
            .iter()
            .map(|selection| {
                let reversed = !selection.is_empty() && selection.reversed;
                (selection.start..selection.end, reversed)
            })
            .collect();
        selections[1..].sort_by_key(|(range, _)| range.start);
        selections
    }

    /// Replace every selection, taking the shape [`Self::selections`] returns:
    /// UTF-8 byte ranges with their direction, the active selection first.
    ///
    /// The first selection is set as [`Self::set_selected_range_with_direction`]
    /// sets it, and the others are clipped as [`Self::add_selection`] clips
    /// them. Overlapping selections are merged, keeping the active one. On a
    /// single-line input only the first selection is used, and an empty list
    /// changes nothing.
    pub fn set_selections(
        &mut self,
        selections: Vec<(Range<usize>, bool)>,
        cx: &mut Context<Self>,
    ) {
        let mut selections = selections.into_iter();
        let Some((range, reversed)) = selections.next() else {
            return;
        };
        self.set_selected_range_with_direction(range, reversed, cx);
        if !self.is_multi_line() {
            return;
        }

        for (range, reversed) in selections {
            let range = self.clip_selection_range(range);
            let id = self.selections.generate_id();
            let mut selection = CursorSelection::new(id, range.start, range.end);
            selection.reversed = reversed && !selection.is_empty();
            selection.column_anchor = self.preferred_column_for(selection.cursor_offset());
            self.selections.add(selection);
        }
        self.selections.merge_overlapping();
    }

    pub fn select_all(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.undo_manager.break_transaction_coalescing();
        self.selections.remove_all_but_active();
        self.set_selection(0, self.text.len());
        // The caret is at the end, whichever way the previous selection ran.
        self.active_selection_mut().reversed = false;
        self.cursor_line_end_affinity = false;
        self.update_preferred_column();
        cx.notify();
    }

    /// Set the selected range using UTF-8 byte offsets, removing additional cursors.
    ///
    /// Non-empty ranges expand to character boundaries. Empty ranges remain empty and are
    /// clipped to the preceding character boundary.
    pub fn set_selected_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.set_selected_range_with_direction(range, false, cx);
    }

    /// Set the selected UTF-8 byte range and the active caret direction.
    ///
    /// With `reversed`, the caret is at the start and the anchor is at the end.
    /// Empty ranges collapse to a caret regardless of direction. Range clipping,
    /// token boundaries and removal of additional cursors follow
    /// [`Self::set_selected_range`].
    pub fn set_selected_range_with_direction(
        &mut self,
        range: Range<usize>,
        reversed: bool,
        cx: &mut Context<Self>,
    ) {
        let range = self.normalize_token_range(range);
        let end_bias = if range.start == range.end {
            Bias::Left
        } else {
            Bias::Right
        };
        let start = self.text.clip_offset(range.start, Bias::Left);
        let end = self.text.clip_offset(range.end, end_bias);

        let (anchor, head) = if reversed { (end, start) } else { (start, end) };
        self.move_to(anchor, None, cx);
        self.active_selection_mut().reversed = false;
        self.selected_unit = None;
        self.select_to(head, cx);
    }

    /// Add `range` as an additional selection, keeping the existing ones —
    /// the programmatic equivalent of Alt-clicking another cursor into the
    /// text.
    ///
    /// The range is clipped to the text and expanded to character
    /// boundaries, like [`Self::set_selected_range`]. A range already
    /// covered by a selection adds nothing. Overlapping selections are merged,
    /// while two that only touch stay apart.
    /// On a single-line input there is no second cursor to add, so the call
    /// replaces the selection instead.
    /// The view scrolls to the new selection.
    pub fn add_selection(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        if !self.is_multi_line() {
            self.set_selected_range(range, cx);
            return;
        }

        let Range { start, end } = self.clip_selection_range(range);

        for sel in self.selections.iter() {
            if sel.start <= start && end <= sel.end {
                return;
            }
        }

        self.undo_manager.break_transaction_coalescing();
        self.selected_unit = None;
        self.pause_blink_cursor(cx);
        M::hide_context_menu(self, cx);
        M::clear_inline_completion(self, cx);
        let id = self.selections.generate_id();
        let mut selection = CursorSelection::new(id, start, end);
        selection.column_anchor = self.preferred_column_for(end);
        self.selections.add(selection);
        self.selections.merge_overlapping();
        self.scroll_to(end, None, cx);
        cx.notify();
    }

    /// Clip a range for an additional selection, matching `set_selected_range`:
    /// expand UTF-8 boundaries first, then place each endpoint without
    /// splitting a CRLF newline.
    fn clip_selection_range(&self, range: Range<usize>) -> Range<usize> {
        let range = self.normalize_token_range(range);
        let end_bias = if range.start == range.end {
            Bias::Left
        } else {
            Bias::Right
        };
        let start = self.cursor_boundary(range.start, Bias::Left);
        let end = self.cursor_boundary(self.text.clip_offset(range.end, end_bias), Bias::Left);
        start..end
    }

    /// Resolve a mouse position to a byte offset in the text.
    ///
    /// Also reports the caret's line-end affinity for that offset: `true` when the position
    /// landed on the wrap boundary of a non-final visual row, meaning the caret belongs at the
    /// end of that row rather than at the start of the next one. Callers that place or extend a
    /// selection must pass it on, or clicking past the last glyph of a wrapped row leaves a
    /// caret one row below the pointer.
    /// Map a window-space point to a byte offset and whether it fell inside the
    /// text (rather than past the last glyph of the row).
    ///
    /// Applications use this to resolve their own pointer gestures — opening a
    /// detected link, hit-testing an overlay — without reimplementing the
    /// editor's text metrics.
    pub fn index_for_mouse_position(&self, position: Point<Pixels>) -> (usize, bool) {
        let (offset, line_end_affinity, _) = self.resolve_mouse_position(position);
        (offset, line_end_affinity)
    }

    /// Resolve a mouse position to a text offset, the caret affinity to use for it, and
    /// how many columns the pointer sits past the end of that row.
    ///
    /// Only a columnar selection needs the third value; everywhere else a position past
    /// the end of a row means the end of that row, and
    /// [`Self::index_for_mouse_position`] is the call to make.
    pub(super) fn resolve_mouse_position(&self, position: Point<Pixels>) -> (usize, bool, usize) {
        // If the text is empty, always return 0
        if self.text.len() == 0 {
            return (0, false, 0);
        }

        let (Some(bounds), Some(last_layout)) =
            (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return (0, false, 0);
        };

        let line_height = last_layout.line_height;
        let text_origin_x = last_layout.text_origin_x;

        // TIP: About the IBeam cursor
        //
        // If cursor style is IBeam, the mouse mouse position is in the middle of the cursor (This is special in OS)

        // The position is relative to the bounds of the text input
        //
        // bounds.origin:
        //
        // - included the input padding.
        // - included the scroll offset.
        let inner_position = position - bounds.origin - point(text_origin_x, px(0.));

        // Position relative to the last line walked, kept for a pointer that ends up
        // below every line.
        let mut last_line_pos = None;

        // Traverse visible buffer lines (compact, no hidden entries)
        for (vi, ((line_layout, &buffer_line), (top, height))) in last_layout
            .lines
            .iter()
            .zip(last_layout.visible_buffer_lines.iter())
            .zip(last_layout.row_extents())
            .enumerate()
        {
            let line_start_offset = last_layout.visible_line_byte_offsets[vi];
            let (spacer_above, spacer_below) = last_layout.spacers(vi);
            let ghost_height = match last_layout.ghost_lines {
                Some((ghost_row, ghost_height)) if ghost_row == buffer_line => ghost_height,
                _ => px(0.),
            };

            // Calculate line origin for this display row
            let line_origin = point(px(0.), top);
            let mut pos = inner_position - line_origin;
            // A pointer on a spacer row, or on the ghost lines, is on the row
            // of text it stands beside.
            if pos.y < px(0.) && pos.y >= -spacer_above {
                pos.y = px(0.);
            } else if pos.y >= height && pos.y < height + ghost_height + spacer_below {
                pos.y = height - line_height;
            }

            // Return offset by use closest_index_for_x if is single line mode.
            if self.is_single_line() {
                let local_index = line_layout.closest_index_for_x(pos.x, last_layout);
                // A single line never wraps, so there is no boundary to disambiguate.
                return (
                    self.resolve_index(line_start_offset + local_index),
                    false,
                    0,
                );
            }

            // Check if mouse is in this line's bounds
            if let Some((local_index, line_end_affinity)) =
                line_layout.closest_index_for_position(pos, last_layout)
            {
                return (
                    self.resolve_index(line_start_offset + local_index),
                    line_end_affinity,
                    line_layout.columns_past_line_end(pos, last_layout),
                );
            } else if pos.y < px(0.) {
                // Mouse is above this line, return start of this line
                return (self.resolve_index(line_start_offset), false, 0);
            }

            last_line_pos = Some(pos);
        }

        // Clamp to the last laid-out row. Returning the end of the whole document
        // would select unseen text before drag autoscroll has reached it.
        let last_position = last_layout
            .lines
            .last()
            .zip(last_line_pos)
            .zip(last_layout.visible_line_byte_offsets.last())
            .map(|((line_layout, pos), line_start)| {
                let last_row_top = (line_layout.size(line_height).height - line_height).max(px(0.));
                let pos = point(pos.x, last_row_top);
                (
                    self.resolve_index(line_start + line_layout.len()),
                    false,
                    line_layout.columns_past_line_end(pos, last_layout),
                )
            });

        last_position.unwrap_or((self.text.len(), false, 0))
    }

    /// Map a display byte index back to a text offset, undoing the mask expansion when the
    /// laid-out text is masked.
    fn resolve_index(&self, index: usize) -> usize {
        if self.last_layout.as_ref().map_or(self.masked, |l| l.masked) {
            self.text.char_index_to_offset(index / MASK_CHAR.len_utf8())
        } else {
            index.min(self.text.len())
        }
    }

    /// Map a text offset to a display byte index, applying the mask expansion when the
    /// laid-out text is masked.
    pub(super) fn display_index(&self, offset: usize) -> usize {
        if self.last_layout.as_ref().map_or(self.masked, |l| l.masked) {
            super::element::masked_display_offset(&self.text, offset)
        } else {
            offset
        }
    }

    /// Returns a y offsetted point for the line origin.
    /// Select the text from the current cursor position to the given offset.
    ///
    /// The offset is the UTF-8 offset.
    ///
    /// Ensure the offset use self.next_boundary or self.previous_boundary to get the correct offset.
    /// Extend a single selection so its moving end lands at `offset`, flipping
    /// `reversed` when the ends cross. When a sticky `word_range` is given the
    /// selection is kept covering it.
    fn extend_selection(
        sel: &mut CursorSelection,
        offset: usize,
        word_range: Option<CursorSelection>,
    ) {
        if sel.reversed {
            sel.start = offset;
        } else {
            sel.end = offset;
        }

        if sel.end < sel.start {
            sel.reversed = !sel.reversed;
            std::mem::swap(&mut sel.start, &mut sel.end);
        }

        if let Some(word_range) = word_range {
            if sel.start > word_range.start {
                sel.start = word_range.start;
            }
            if sel.end < word_range.end {
                sel.end = word_range.end;
            }
        }
    }

    /// Extend only the active selection to `offset`. Used by mouse drag.
    pub(crate) fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.select_to_with_affinity(offset, false, cx);
    }

    /// Like [`Self::select_to`], but also carries the caret's line-end affinity.
    ///
    /// See [`Self::move_to_with_affinity`] for why the affinity travels with the offset. Note
    /// that plain [`Self::select_to`] clears the affinity: every offset it is given came from
    /// the text rather than from a visual position, so the caret has no reason to keep sticking
    /// to the end of a wrapped row.
    pub(crate) fn select_to_with_affinity(
        &mut self,
        offset: usize,
        line_end_affinity: bool,
        cx: &mut Context<Self>,
    ) {
        M::clear_inline_completion(self, cx);

        self.cursor_line_end_affinity = line_end_affinity;
        let offset = self.cursor_boundary(offset, Bias::Left);
        let offset = self.snap_to_selected_unit(offset);
        let unit_range = self.selected_unit.map(|selected| selected.range);
        Self::extend_selection(self.active_selection_mut(), offset, unit_range);
        let range = self.normalize_token_range(self.selected_range());
        self.set_selection(range.start, range.end);

        if self.active_selection().is_empty() {
            self.update_preferred_column();
        }
        cx.notify()
    }

    /// Extend every selection to the offset produced by `f`, then merge any
    /// selections that now overlap. Used by keyboard selection commands.
    fn select_all_cursors_to(
        &mut self,
        f: impl Fn(&Self, &CursorSelection) -> usize,
        cx: &mut Context<Self>,
    ) {
        self.select_all_cursors_to_with_affinity(|s, sel| (f(s, sel), false), false, cx);
    }

    /// Extend selections with caret affinity, preserving their column anchors even
    /// when vertical movement collapses a selection to a cursor.
    fn select_all_cursors_to_with_affinity(
        &mut self,
        f: impl Fn(&Self, &CursorSelection) -> (usize, bool),
        preserve_column: bool,
        cx: &mut Context<Self>,
    ) {
        self.pause_blink_cursor(cx);
        self.undo_manager.break_transaction_coalescing();
        M::clear_inline_completion(self, cx);

        let mut active_affinity = false;
        let new_selections: Vec<CursorSelection> = self
            .selections
            .iter()
            .map(|sel| {
                let (offset, affinity) = f(self, sel);
                if sel.id == self.active_selection().id {
                    active_affinity = affinity;
                }
                let offset = self.cursor_boundary(offset, Bias::Left);
                let mut new_sel = *sel;
                Self::extend_selection(&mut new_sel, offset, None);
                let range = self.normalize_token_range(new_sel.start..new_sel.end);
                new_sel.start = range.start;
                new_sel.end = range.end;
                if !preserve_column {
                    new_sel.column_anchor =
                        self.preferred_column_for_with_affinity(new_sel.cursor_offset(), affinity);
                } else if new_sel.column_anchor.is_none() {
                    new_sel.column_anchor = self.preferred_column_for_with_affinity(
                        sel.cursor_offset(),
                        self.line_end_affinity_for(sel),
                    );
                }
                new_sel
            })
            .collect();
        self.cursor_line_end_affinity = active_affinity;
        self.selections.replace_all(new_selections);
        self.selections.merge_overlapping();

        self.scroll_to(self.cursor(), None, cx);
        cx.notify()
    }

    /// Unselects the currently selected text.
    pub fn unselect(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.undo_manager.break_transaction_coalescing();
        let offset = self.cursor();
        self.set_cursor_to(offset);
        cx.notify()
    }

    #[inline]
    pub(super) fn offset_from_utf16(&self, offset: usize) -> usize {
        self.text.offset_utf16_to_offset(offset)
    }

    #[inline]
    pub(super) fn offset_to_utf16(&self, offset: usize) -> usize {
        self.text.offset_to_offset_utf16(offset)
    }

    #[inline]
    pub(crate) fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    #[inline]
    pub(super) fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    /// If offset falls on a hidden (folded) line, clamp backward to the end of
    /// the fold header line (last visible position before the fold).
    fn clamp_offset_to_visible_backward(&self, offset: usize) -> usize {
        let line = self.text.offset_to_point(offset).row;
        if self.display_map.is_buffer_line_hidden(line) {
            for fold in self.display_map.folded_ranges() {
                if line > fold.start_line && line <= fold.end_line {
                    return self.text.line_end_offset(fold.start_line);
                }
            }
        }
        offset
    }

    /// If offset falls on a hidden (folded) line, clamp forward to the start of
    /// the fold end line (first visible position after the fold).
    fn clamp_offset_to_visible_forward(&self, offset: usize) -> usize {
        let line = self.text.offset_to_point(offset).row;
        if self.display_map.is_buffer_line_hidden(line) {
            for fold in self.display_map.folded_ranges() {
                if line > fold.start_line && line <= fold.end_line {
                    return self.text.line_start_offset(fold.end_line);
                }
            }
        }
        offset
    }

    /// Clip a cursor/selection offset without splitting a CRLF newline. This does
    /// not alter the rope or its byte/UTF-16 conversion used for exact source APIs.
    pub(super) fn cursor_boundary(&self, offset: usize, bias: Bias) -> usize {
        let offset = self.token_boundary(self.text.clip_offset(offset, bias), bias);
        if offset > 0
            && self.text.char_at(offset - 1) == Some('\r')
            && self.text.char_at(offset) == Some('\n')
        {
            if bias == Bias::Left {
                offset - 1
            } else {
                offset + 1
            }
        } else {
            offset
        }
    }

    pub(super) fn previous_boundary(&self, offset: usize) -> usize {
        let offset =
            self.cursor_boundary(previous_grapheme_boundary(&self.text, offset), Bias::Left);
        self.clamp_offset_to_visible_backward(offset)
    }

    pub(super) fn next_boundary(&self, offset: usize) -> usize {
        let offset = self.cursor_boundary(next_grapheme_boundary(&self.text, offset), Bias::Right);
        self.clamp_offset_to_visible_forward(offset)
    }

    /// Returns the true to let InputElement to render cursor, when Input is focused and current BlinkCursor is visible.
    ///
    /// A read-only input or textarea shows none, as nothing can be typed at it. A read-only code editor keeps it, as
    /// commands start from it that change no text, like selecting the next occurrence.
    pub(crate) fn show_cursor(&self, window: &Window, cx: &App) -> bool {
        (self.focus_handle.is_focused(window) || M::is_context_menu_open(self, cx))
            && !self.disabled
            && (!self.readonly || M::CODE_EDITOR)
            && self.blink_cursor.read(cx).visible()
            && window.is_window_active()
    }

    fn on_focus(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.blink_cursor.update(cx, |cursor, cx| {
            cursor.start(cx);
        });
        cx.emit(InputEvent::Focus);
    }

    fn on_blur(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_mouse_gesture(cx);
        // An input that is no longer drawn is blurred while the window's
        // focus stays with it: an item scrolled out of a virtual list. It
        // has been revealed already, and must not ask again when it is
        // drawn again, or the list jumps back to it.
        if !self.focus_handle.is_focused(window) {
            self.revealed_viewport = None;
        }
        // Commit an in-progress IME composition. The marked text becomes
        // plain text, so a field that lost focus stops reporting a preedit
        // to the next input handler instead of leaving the composition
        // pinned to it. Cancelling the platform composition itself is the
        // platform layer's job.
        if self.ime_marked_range.is_some() {
            self.unmark_text(window, cx);
        }
        if M::is_context_menu_open(self, cx) {
            return;
        }

        // The window also reports a blur when another application is activated.
        // The input keeps the focus then, so a menu that was requested still
        // opens, just as one that was already open stays.
        if !self.focus_handle.is_focused(window) {
            M::hide_context_menu(self, cx);
        }
        self.undo_manager.break_transaction_coalescing();

        // NOTE: Do not cancel select, when blur.
        // Because maybe user want to copy the selected text by AppMenuBar (will take focus handle).

        M::clear_hover_state(self, cx);
        self.diagnostic_popover = None;
        M::clear_inline_completion(self, cx);
        self.dismiss_touch_selection(cx);
        self.blink_cursor.update(cx, |cursor, cx| {
            cursor.stop(cx);
        });
        self.clamp_number_value(window, cx);
        cx.emit(InputEvent::Blur);
        cx.notify();
    }

    /// Clamp the number value to the `min`/`max` range, used on blur.
    ///
    /// Out-of-range values are allowed while typing (e.g. `1` is an
    /// intermediate state of `15` when min is 10), and clamped on blur.
    fn clamp_number_value(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_single_line() {
            return;
        }
        if !matches!(self.mask_pattern, MaskPattern::Number { .. }) {
            return;
        }
        if self.number_min.is_none() && self.number_max.is_none() {
            return;
        }

        let Ok(value) = self.unmask_value().parse::<f64>() else {
            return;
        };

        let clamped = match (self.number_min, self.number_max) {
            (Some(min), _) if value < min => min,
            (_, Some(max)) if value > max => max,
            _ => return,
        };

        // The clamped value must pass the `pattern`/`validate` check,
        // otherwise keep the value as is.
        let new_text = clamped.to_string();
        if !self.is_valid_input(&new_text, cx) {
            return;
        }

        let range = self.range_to_utf16(&(0..self.text.len()));
        self.replace_text_in_range_silent(Some(range), &new_text, window, cx);
    }

    pub(super) fn pause_blink_cursor(&mut self, cx: &mut Context<Self>) {
        self.blink_cursor.update(cx, |cursor, cx| {
            cursor.pause(cx);
        });
    }

    pub(super) fn cancel_mouse_gesture(&mut self, cx: &mut Context<Self>) {
        let was_dragging = self.selecting || self.column_select_start.is_some();
        self.selecting = false;
        self.column_select_start = None;
        self.auto_scroll.stop();
        if was_dragging {
            cx.notify();
        }
    }

    pub(super) fn on_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.cancel_mouse_gesture(cx);
            return;
        }
        if self.text.len() == 0 {
            return;
        }

        if self.last_layout.is_none() {
            return;
        }

        if !self.focus_handle.is_focused(window) {
            return;
        }

        if !self.selecting {
            return;
        }

        self.auto_scroll.last_drag_position = Some(event.position);
        let (offset, line_end_affinity, columns_past_line_end) =
            self.resolve_mouse_position(event.position);
        if let Some(start) = self.column_select_start {
            let end = ColumnarPoint::new(offset, columns_past_line_end);
            self.build_columnar_selection(start, end, cx);
        } else {
            self.select_to_with_affinity(offset, line_end_affinity, cx);
        }

        if !self.is_single_line() {
            let delta = AutoScroll::compute_delta(event.position.y, self.input_bounds);
            // Input's ScrollHandle uses negative-y-is-down; negate the positive-towards-bottom delta.
            let scroll_delta = delta.map(|d| -d);
            self.auto_scroll.set(scroll_delta, cx, |delta, state, cx| {
                state.scroll_by_y_f64(f64::from(f32::from(delta)), cx);
                if let Some(pos) = state.auto_scroll.last_drag_position {
                    let (offset, line_end_affinity, columns_past_line_end) =
                        state.resolve_mouse_position(pos);
                    if let Some(start) = state.column_select_start {
                        let end = ColumnarPoint::new(offset, columns_past_line_end);
                        state.build_columnar_selection(start, end, cx);
                    } else {
                        state.select_to_with_affinity(offset, line_end_affinity, cx);
                    }
                }
            });
        }
    }

    /// Normalize the inserted text before applying it to the input.
    ///
    /// For number inputs (with [`MaskPattern::Number`]), this converts
    /// full-width number characters into their ASCII equivalents,
    /// e.g. `12。5` -> `12.5`.
    ///
    /// A single-line input drops line breaks and tabs: a one-line field has
    /// no line to break and no column to indent, and a tab in it is invisible.
    pub(super) fn normalize_input<'a>(&self, new_text: &'a str) -> Cow<'a, str> {
        let normalized = if matches!(self.mask_pattern, MaskPattern::Number { .. }) {
            normalize_number_input(new_text)
        } else {
            Cow::Borrowed(new_text)
        };

        if self.is_single_line() && normalized.contains(['\n', '\r', '\t']) {
            Cow::Owned(normalized.replace(['\n', '\r', '\t'], ""))
        } else {
            normalized
        }
    }

    pub(crate) fn is_valid_input(&self, new_text: &str, cx: &mut Context<Self>) -> bool {
        if new_text.is_empty() {
            return true;
        }

        if let Some(validate) = &self.validate {
            if !validate(new_text, cx) {
                return false;
            }
        }

        if !self.mask_pattern.is_valid(new_text) {
            return false;
        }

        let Some(pattern) = &self.pattern else {
            return true;
        };

        pattern.is_match(new_text)
    }

    /// Set the mask pattern for formatting the input text.
    ///
    /// The pattern can contain:
    /// - 9: Any digit or dot
    /// - A: Any letter
    /// - *: Any character
    /// - Other characters will be treated as literal mask characters
    ///
    /// Example: "(999)999-999" for phone numbers
    pub fn mask_pattern(mut self, pattern: impl Into<MaskPattern>) -> Self {
        self.mask_pattern = pattern.into();
        self.mask_pattern_set = true;
        if let Some(placeholder) = self.mask_pattern.placeholder() {
            self.placeholder = placeholder.into();
        }
        self
    }

    pub fn set_mask_pattern(
        &mut self,
        pattern: impl Into<MaskPattern>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mask_pattern = pattern.into();
        self.mask_pattern_set = true;
        if let Some(placeholder) = self.mask_pattern.placeholder() {
            self.placeholder = placeholder.into();
        }
        cx.notify();
    }

    /// Apply the default numeric mask unless the caller explicitly selected a mask.
    pub fn ensure_number_mask(&mut self) {
        if self.mask_pattern_set {
            return;
        }
        self.mask_pattern = MaskPattern::Number {
            separator: None,
            fraction: None,
        };
    }

    pub(super) fn set_input_bounds(&mut self, new_bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        let wrap_width_changed = self.input_bounds.size.width != new_bounds.size.width;
        self.input_bounds = new_bounds;

        // Update display_map wrap_width if changed.
        if let Some(last_layout) = self.last_layout.as_ref() {
            if wrap_width_changed {
                let wrap_width = if !self.soft_wrap {
                    // None to disable wrapping (will use Pixels::MAX)
                    None
                } else {
                    last_layout.wrap_width
                };

                self.display_map.on_layout_changed(wrap_width, cx);
                if self.is_multi_line() {
                    self.mode.update_auto_grow(&self.display_map);
                }
                cx.notify();
            }
        }
    }

    /// Return the active selection's text, borrowed out of the [`Rope`]
    /// the state owns.
    ///
    /// See [`Self::selected_value`] when an owned string is wanted.
    pub fn selected_text(&self) -> RopeSlice<'_> {
        let range_utf16 = self.range_to_utf16(&self.selected_range());
        let range = self.range_from_utf16(&range_utf16);
        self.text.slice(range)
    }

    /// Return the rendered bounds for a UTF-8 byte range in the current input contents.
    ///
    /// Returns `None` when the requested range is not currently laid out or visible.
    pub fn range_to_bounds(&self, range: &Range<usize>) -> Option<Bounds<Pixels>> {
        let Some(last_layout) = self.last_layout.as_ref() else {
            return None;
        };

        let Some(last_bounds) = self.last_bounds else {
            return None;
        };

        let (_, _, start_pos) = self.line_and_position_for_offset(range.start);
        let (_, _, end_pos) = self.line_and_position_for_offset(range.end);

        let Some(start_pos) = start_pos else {
            return None;
        };
        let Some(end_pos) = end_pos else {
            return None;
        };

        Some(Bounds::from_corners(
            last_bounds.origin + start_pos,
            last_bounds.origin + end_pos + point(px(0.), last_layout.line_height),
        ))
    }

    /// Return the rendered bounds of a zero-based buffer row, across its soft wraps.
    ///
    /// The bounds span the input from the gutter to the right edge, and follow the
    /// row down past inline completion ghost lines above it. Returns `None` when
    /// the row is not currently laid out or visible.
    pub fn row_bounds(&self, row: usize) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        let last_bounds = self.last_bounds?;
        let ix = last_layout.visible_buffer_lines.binary_search(&row).ok()?;
        let (top, height) = last_layout.row_extents().nth(ix)?;

        Some(Bounds::new(
            point(self.input_bounds.origin.x, last_bounds.origin.y + top),
            gpui::size(self.input_bounds.size.width, height),
        ))
    }

    /// Return what `position`, in window coordinates, is over, as last painted.
    ///
    /// A point on a spacer row is beside the row of text it stands by, as for
    /// a click. Returns `None` before the first paint and outside the input.
    pub fn hit_test(&self, position: Point<Pixels>) -> Option<InputHit> {
        let last_layout = self.last_layout.as_ref()?;
        let last_bounds = self.last_bounds?;
        let beside = last_layout.row_at(position.y - last_bounds.origin.y);
        let spacer = beside.is_some_and(|(_, spacer)| spacer);

        if self
            .last_gutter_bounds
            .is_some_and(|gutter| gutter.contains(&position))
        {
            let folding = self.mode.is_folding();
            let column = last_layout.gutter_order.iter().copied().find(|&column| {
                let (x, width) = super::element::gutter_column(last_layout, folding, column);
                let left = self.input_bounds.origin.x + x;
                position.x >= left && position.x < left + width
            });
            return Some(InputHit {
                area: InputHitArea::Gutter { column },
                row: beside.map(|(row, _)| row),
                spacer,
            });
        }

        let paddings = self.editor_paddings;
        let ghost_height = last_layout.ghost_lines.map_or(px(0.), |(_, height)| height);
        let outer = Bounds::from_corners(
            self.input_bounds.origin - point(paddings.left, paddings.top),
            self.input_bounds.bottom_right()
                + point(paddings.right, paddings.bottom + ghost_height),
        );
        if !outer.contains(&position) {
            return None;
        }
        let (offset, _) = self.index_for_mouse_position(position);
        Some(InputHit {
            area: InputHitArea::Text { offset },
            row: Some(self.text.offset_to_point(offset).row),
            spacer,
        })
    }

    /// Replace text in range in silent.
    ///
    /// This will not trigger any UI interaction, such as auto-completion.
    pub(crate) fn replace_text_in_range_silent(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.silent_replace_text = true;
        self.replace_text_in_range(range_utf16, new_text, window, cx);
        self.silent_replace_text = false;
    }

    /// Apply a batch of edits as one atomic history transaction.
    ///
    /// `edits` are `(byte range in the current pre-edit document, replacement)`
    /// pairs.
    pub(crate) fn replace_text_in_ranges(
        &mut self,
        edits: &[(Range<usize>, String)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editable() || edits.is_empty() {
            return;
        }

        // Every edit invalidates provider responses for the previous document,
        // including deletion and indentation which do not trigger completion.
        M::hide_context_menu(self, cx);
        M::clear_inline_completion(self, cx);

        // Sort descending by start so applying front-of-vec first edits the
        // highest offsets first, leaving lower offsets unchanged.
        let mut sorted: Vec<(Range<usize>, &str)> = edits
            .iter()
            .map(|(range, text)| (self.normalize_token_range(range.clone()), text.as_str()))
            .collect();
        sorted.sort_by_key(|edit| {
            (
                std::cmp::Reverse(edit.0.start),
                std::cmp::Reverse(edit.0.end),
            )
        });
        if !self.token_spans().is_empty() {
            let mut merged: Vec<(Range<usize>, &str)> = Vec::with_capacity(sorted.len());
            for (range, text) in sorted {
                if let Some(last) = merged
                    .last_mut()
                    .filter(|last| range.end > last.0.start || range == last.0)
                {
                    last.0.start = range.start.min(last.0.start);
                    last.0.end = range.end.max(last.0.end);
                } else {
                    merged.push((range, text));
                }
            }
            sorted = merged;
        }

        #[cfg(debug_assertions)]
        for pair in sorted.windows(2) {
            debug_assert!(
                pair[1].0.end <= pair[0].0.start,
                "replace_text_in_ranges requires disjoint ranges"
            );
        }

        // Wrap multiple edits in one explicit transaction so they undo as a
        // unit. A single edit records directly, which keeps it eligible for
        // the undo manager's typing coalescing.
        let requested_intent = self.undo_manager.take_pending_intent();
        let selection_before = *self.active_selection();
        let original_selections: Vec<CursorSelection> = self.selections.iter().copied().collect();
        // Snapshot the cursors before applying, so undo can restore them. A
        // delete has already expanded them over the text it removes, so they
        // collapse back to where the user left them.
        let selections_before: Vec<CursorSelection> = self
            .selections
            .iter()
            .map(|selection| {
                Self::collapse_for_intent(
                    requested_intent.unwrap_or(EditIntent::Atomic),
                    *selection,
                    &(selection.start..selection.end),
                )
            })
            .collect();
        let group = sorted.len() > 1;
        if group {
            self.undo_manager.begin_transaction();
        }

        let initial_text = self.text.clone();
        let ascending_edits: Vec<(Range<usize>, usize)> = sorted
            .iter()
            .rev()
            .map(|(range, text)| (range.clone(), text.len()))
            .collect();

        let auto_closed_pairs_before = self.mode.auto_closed_pairs().clone();
        let mut recorded = false;
        // Several edits reach the highlighter as one batch, so it reparses
        // once for the change instead of once per edit.
        let mut highlighter_edits = Vec::new();
        // Token-aware history replay applies several replacements but emits one
        // `Change` at the end, so its edits accumulate instead of being
        // discarded with each silent replacement.
        let accumulate_replay_edits = self.replaying_history && !self.emit_events;
        if !accumulate_replay_edits {
            self.last_input_edits.clear();
        }
        for (range, new_text) in &sorted {
            let old_text = self.text.clone();
            self.mode.adjust_auto_closed_pair(range, new_text.len());
            self.text.replace(range.clone(), new_text);

            recorded |= self.push_history(
                &old_text,
                range,
                new_text,
                requested_intent,
                selection_before,
                None,
            );

            let edit = super::mode::replacement_input_edit(&old_text, &self.text, range, new_text);
            if self.emit_events || self.replaying_history {
                self.last_input_edits.push((edit, self.text.clone()));
            }
            if self.is_code_editor() {
                highlighter_edits.push((edit, self.text.clone()));
            }
        }

        // One batched update for annotations, folds, and wrap layout instead of one per edit.
        M::adjust_annotations_batch(self, &ascending_edits);
        self.display_map
            .adjust_folds_for_edits(&initial_text, &self.text, &ascending_edits);
        if ascending_edits.len() == 1 && ascending_edits[0].0 == (0..initial_text.len()) {
            self.adopt_gutter_wrap_width(&initial_text, window);
        }
        self.display_map
            .on_text_changed_batch(&initial_text, &self.text, &ascending_edits, cx);

        if group {
            self.mode
                .update_highlighter_batch::<M>(&highlighter_edits, window, cx);

            if self.mode.is_folding() {
                // Fold candidates are read from the reparsed document, so each
                // edit is located where it ended up once every edit was applied.
                let mut post_ranges = Vec::with_capacity(ascending_edits.len());
                let mut shift = 0isize;
                for (range, inserted_len) in &ascending_edits {
                    let start = range.start.saturating_add_signed(shift);
                    post_ranges.push(start..start + *inserted_len);
                    shift += *inserted_len as isize - range.len() as isize;
                }
                self.update_fold_candidates_batch(&post_ranges);
            }

            self.undo_manager.commit_transaction();
        } else {
            let (range, new_text) = &sorted[0];
            self.mode.update_highlighter(
                super::mode::HighlighterUpdate {
                    selected_range: range,
                    old_text: &initial_text,
                    new_text: &self.text,
                    change_text: new_text,
                    force: true,
                    input_edit: highlighter_edits.pop().map(|(edit, _)| edit),
                },
                window,
                cx,
            );

            self.update_fold_candidates_incremental(range, new_text);
        }

        // One observable update per batch instead of one per edit.
        if let Some(diagnostics) = self.mode.diagnostics_mut() {
            diagnostics.reset(&self.text)
        }
        M::refresh_language_features(self, window, cx);
        self.update_search(cx);

        // Compute the resulting cursors.
        // One collapsed cursor per edit, at the end of its inserted text.
        let text_len = self.text.len();
        let mut delta: isize = 0;
        let mut edit_results = Vec::with_capacity(ascending_edits.len());
        for (range, inserted_len) in &ascending_edits {
            let offset = (range.start.saturating_add_signed(delta) + *inserted_len).min(text_len);
            edit_results.push((range.clone(), offset));
            delta += *inserted_len as isize - (range.end as isize - range.start as isize);
        }

        let mut used = vec![false; edit_results.len()];
        let mut new_selections: Vec<CursorSelection> = Vec::with_capacity(ascending_edits.len());
        for selection in original_selections {
            if let Ok(index) = edit_results
                .binary_search_by_key(&(selection.start, selection.end), |(range, _)| {
                    (range.start, range.end)
                })
                && !used[index]
            {
                let offset = edit_results[index].1;
                used[index] = true;
                let mut selection = selection;
                selection.place_at(offset, None);
                new_selections.push(selection);
            }
        }
        for (index, (_, offset)) in edit_results.into_iter().enumerate() {
            if !used[index] {
                new_selections.push(CursorSelection::new(
                    self.selections.generate_id(),
                    offset,
                    offset,
                ));
            }
        }
        self.selections.replace_all(new_selections);
        self.selections.merge_overlapping();

        // Record the cursor snapshots for undo/redo restore.
        let selections_after: Vec<CursorSelection> = self.selections.iter().copied().collect();
        if recorded {
            self.undo_manager.record_auto_closed_pairs(
                auto_closed_pairs_before,
                self.mode.auto_closed_pairs().clone(),
            );
            self.undo_manager
                .record_selections(selections_before, selections_after);
        }

        self.ime_marked_range.take();
        self.update_preferred_column();
        self.dismiss_touch_selection(cx);
        if self.is_multi_line() {
            self.mode.update_auto_grow(&self.display_map);
        }
        if self.emit_events {
            self.emit_change(cx);
        }
        cx.notify();
    }

    /// Replace each range of the ascending `edits` with its text as one undo step.
    /// The texts are inserted as they are, see [`Self::normalize_input`].
    ///
    /// The text between them is not part of the edit, so the folds there stay
    /// closed. The cursor stays where it is in the text, after the replacement if
    /// it was inside of one.
    pub(crate) fn replace_ranges_in_place(
        &mut self,
        edits: Vec<(Range<usize>, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selections.remove_all_but_active();
        let selection_before = *self.active_selection();
        let mut cursor = self.cursor();
        for (range, new_text) in edits.iter().rev() {
            if range.start < cursor {
                cursor = cursor.max(range.end) - range.len() + new_text.len();
            }
        }
        self.undo_manager.set_pending_intent(EditIntent::Atomic);
        self.replace_text_in_ranges(&edits, window, cx);

        self.selections.remove_all_but_active();
        self.set_cursor_to(cursor);
        self.update_preferred_column();
        self.undo_manager.record_selections(
            vec![selection_before],
            self.selections.iter().copied().collect(),
        );
    }

    /// Open an undo step for an edit that reaches one cursor, when a snippet has
    /// the tab stop there in other places too. Returns whether it did;
    /// [`Self::finish_repeated_edit`] brings the edit to those places.
    fn begin_repeated_edit(&mut self) -> bool {
        if !M::is_in_repeated_stop(self) {
            return false;
        }
        let selections: Vec<CursorSelection> = self.selections.iter().copied().collect();
        self.undo_manager.begin_transaction();
        self.undo_manager
            .record_selections(selections.clone(), selections);
        true
    }

    fn finish_repeated_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        M::repeat_snippet_stop(self, window, cx);
        self.undo_manager.commit_transaction();
    }

    /// Apply an accepted completion and the edits that come with it, such as an
    /// import at the top of the file, as one undo step.
    ///
    /// `additional` must not overlap `range`. Text it inserts right at the start
    /// of `range` goes before the completed word. The cursor ends after the word,
    /// and so does one in every other place of a repeated tab stop.
    pub(crate) fn replace_completion(
        &mut self,
        range: Range<usize>,
        new_text: String,
        additional: Vec<(Range<usize>, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editable() {
            return;
        }
        let repeats = self.begin_repeated_edit();
        self.selections.remove_all_but_active();
        let selection_before = *self.active_selection();
        let mut cursor = range.start + new_text.len();
        let mut edits = vec![(range.clone(), new_text)];
        // The batch applies the first of several edits at one offset first, which
        // leaves it after the others. The protocol wants them in the given order.
        for (additional, text) in additional.into_iter().rev() {
            if additional.start <= range.start {
                cursor = cursor + text.len() - additional.len();
            }
            edits.push((additional, text));
        }
        self.replace_text_in_ranges(&edits, window, cx);

        self.selections.remove_all_but_active();
        self.set_cursor_to(cursor);
        self.update_preferred_column();
        self.undo_manager.record_selections(
            vec![selection_before],
            self.selections.iter().copied().collect(),
        );
        if repeats {
            self.finish_repeated_edit(window, cx);
        }
    }

    /// Replacing the whole text can change how many digits the line-number gutter shows, and so
    /// the wrap width the next layout picks. Adopting that width before the new text is wrapped
    /// saves wrapping all of it again at that layout.
    fn adopt_gutter_wrap_width(&mut self, old_text: &Rope, window: &mut Window) {
        let Some(wrap_width) = self.display_map.wrap_width() else {
            return;
        };
        let old_digits = line_number_len(old_text.lines_len());
        let new_digits = line_number_len(self.text.lines_len());
        if !self.mode.line_number() || old_digits == new_digits {
            return;
        }
        let (font, font_size) = self.display_map.font();
        let font = font.clone();
        let old_width = line_number_digits_width(old_digits, font.clone(), font_size, window);
        let new_width = line_number_digits_width(new_digits, font, font_size, window);
        self.display_map
            .prepare_wrap_width(wrap_width - (new_width - old_width));
    }

    /// Update fold candidates from tree-sitter syntax tree (full extraction).
    /// Used only on initial load or language changes.
    fn update_fold_candidates(&mut self) {
        if !self.mode.is_folding() {
            return;
        }

        let Some(highlighter_rc) = self.mode.highlighter() else {
            return;
        };

        let highlighter = highlighter_rc.borrow();
        let Some(highlighter) = highlighter.as_ref() else {
            return;
        };

        let fold_ranges = highlighter.fold_ranges(&self.text);
        self.display_map.set_fold_candidates(fold_ranges);
    }

    /// Incrementally update fold candidates after a text edit.
    /// Only traverses the edited region of the syntax tree instead of the full tree.
    fn update_fold_candidates_incremental(&mut self, edit_range: &Range<usize>, new_text: &str) {
        if !self.mode.is_folding() {
            return;
        }

        let Some(highlighter_rc) = self.mode.highlighter() else {
            return;
        };

        let highlighter = highlighter_rc.borrow();
        let Some(highlighter) = highlighter.as_ref() else {
            return;
        };

        // The new byte range in the updated text after the edit
        let new_end = edit_range.start + new_text.len();
        self.display_map.update_fold_candidates_for_edit(
            |range, text| highlighter.fold_ranges_for_edit(range, text),
            edit_range.start..new_end,
            &self.text,
        );
    }

    /// Incrementally update fold candidates after a batch of post-edit byte ranges.
    fn update_fold_candidates_batch(&mut self, edit_ranges: &[Range<usize>]) {
        if !self.mode.is_folding() || edit_ranges.is_empty() {
            return;
        }

        let Some(highlighter_rc) = self.mode.highlighter() else {
            return;
        };

        let highlighter = highlighter_rc.borrow();
        let Some(highlighter) = highlighter.as_ref() else {
            return;
        };

        self.display_map.update_fold_candidates_for_edits(
            |range, text| highlighter.fold_ranges_for_edit(range, text),
            edit_ranges,
            &self.text,
        );
    }
}

impl<M: InputModeKind> EntityInputHandler for InputBaseState<M> {
    fn accepts_text_input(&self, window: &mut Window, _cx: &mut Context<Self>) -> bool {
        self.focus_handle.is_focused(window)
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        let range_utf16 = self.range_to_utf16(&range);
        let utf16_len = range_utf16.len();
        adjusted_range.replace(range_utf16);
        if self.masked {
            // Keep the redacted text aligned with the platform's UTF-16 range.
            return Some(MASK_CHAR.to_string().repeat(utf16_len));
        }
        Some(self.text.slice(range).to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range()),
            reversed: self.active_selection().reversed,
        })
    }

    /// The whole document's length in UTF-16 units.
    ///
    /// Platforms use this to learn that the handler has a document at all:
    /// the iOS backend only makes the view first responder, and so only shows
    /// the on-screen keyboard, when it can tell the document's range.
    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.offset_to_utf16(self.text.len()))
    }

    /// Select the given range, as the platform's own text UI asks when it
    /// drives the selection: a native selection handle, or the macOS IME.
    ///
    /// The end that moved becomes the cursor, so dragging the start handle
    /// leaves a reversed selection and keeps the moving end in view. Text and
    /// undo history are left alone.
    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self.selected_range();
        let was_reversed = self.active_selection().reversed;
        let range = self.range_from_utf16(&range_utf16);
        let range = range.start.min(range.end)..range.start.max(range.end);
        self.set_selected_range(range, cx);

        let range = self.selected_range();
        let reversed = if range == previous {
            was_reversed
        } else if !range.is_empty() && range.end == previous.start {
            true
        } else if !range.is_empty() && range.start == previous.end {
            false
        } else {
            !range.is_empty() && range.start != previous.start && range.end == previous.end
        };
        self.active_selection_mut().reversed = reversed;
        self.scroll_to(self.cursor(), None, cx);
        cx.notify();
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.ime_marked_range
            .map(|range| self.range_to_utf16(&range.into()))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_marked_range = self.ime_marked_range.take().is_some();
        // Only a composition has a transaction to close. Platforms also send this
        // without one, and committing then would close a group the host opened.
        if had_marked_range {
            self.finish_repeated_edit(window, cx);
        }
        // Unmarking keeps the preedit as committed text, which marked edits
        // never reported. Android keyboards compose every word and often end
        // with only this call (hiding the keyboard, moving the caret).
        if self.ime_original_text.as_ref() == Some(&self.text) {
            self.ime_original_text = None;
        } else if self.ime_original_text.is_some() && self.emit_events {
            self.emit_change(cx);
        }
        if had_marked_range {
            cx.notify();
        }
    }

    /// Replace text in range.
    ///
    /// - If the new text is invalid, it will not be replaced.
    /// - If `range_utf16` is not provided, the current selected range will be used.
    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let requested_intent = self.undo_manager.take_pending_intent();
        if !self.is_editable() {
            return;
        }
        let selection_before = *self.active_selection();
        // Committing a composition ends the transaction it opened, whether or
        // not the platform follows up with `unmark_text`.
        let ends_composition = self.ime_marked_range.is_some();

        self.pause_blink_cursor(cx);

        // NOTE: The normalization keeps the UTF-16 length, but may change the
        // UTF-8 byte length, so all the byte-offset calculations below must
        // use the normalized text.
        let new_text = if self.replaying_history {
            Cow::Borrowed(new_text)
        } else {
            self.normalize_input(new_text)
        };
        let new_text: &str = &new_text;

        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.ime_marked_range.map(|range| {
                let range = self.range_to_utf16(&(range.start..range.end));
                self.range_from_utf16(&range)
            }))
            .unwrap_or(self.selected_range());
        let range = self.normalize_token_range(range);

        // Skip-over as a pure cursor move: a typed closer that already follows
        // the cursor moves past it without touching text or history, so Undo
        // never exposes a transient duplicate. Only for interactive single
        // keystrokes (current selection, no IME mark, not silent replays).
        // `take_pending_intent` above already consumed any request.
        if range.is_empty()
            && range.start == self.cursor()
            && self.ime_marked_range.is_none()
            && !self.silent_replace_text
            && self.is_code_editor()
            && self.selections.is_single()
            && self.active_selection().is_empty()
        {
            if let Some(target) = self.skip_over_target(new_text) {
                self.set_cursor_to(target);
                self.update_preferred_column();
                cx.notify();
                return;
            }
        }

        if self.is_multi_line() {
            let multi_cursor = range_utf16.is_none()
                && self.ime_marked_range.is_none()
                && !self.selections.is_single();
            if multi_cursor {
                self.selections.merge_overlapping();
                let mut edits: Vec<(Range<usize>, String)> = self
                    .selections
                    .iter()
                    .map(|sel| (sel.start..sel.end, new_text.to_string()))
                    .collect();
                edits.sort_by_key(|(range, _)| range.start);
                // One keystroke across several cursors is one batch, committed
                // with the intent of the keystroke so a run of them coalesces
                // into one undo just like single-cursor typing.
                let intent =
                    requested_intent.unwrap_or_else(|| self.typing_intent(&edits, new_text));
                self.undo_manager.begin_transaction_with(intent);
                self.undo_manager.set_pending_intent(intent);
                self.replace_text_in_ranges(&edits, window, cx);
                self.undo_manager.commit_transaction();
            } else {
                let repeats = self.begin_repeated_edit();
                if range_utf16.is_some() {
                    self.selections.remove_all_but_active();
                }
                if let Some(intent) = requested_intent {
                    self.undo_manager.set_pending_intent(intent);
                }
                if let Some((open_len, closer)) = self.auto_close_target(&range, new_text) {
                    // One edit keeps the pair atomic even at undo coalescing limits.
                    let replacement = format!("{new_text}{closer}");
                    self.replace_text_in_ranges(&[(range.clone(), replacement)], window, cx);
                    let cursor = range.start + new_text.len();
                    self.mode.track_auto_closed_pair(
                        cursor - open_len..cursor,
                        cursor..cursor + closer.len(),
                    );
                    self.undo_manager
                        .record_auto_closed_pairs_after(self.mode.auto_closed_pairs().clone());
                    self.set_cursor_to(cursor);
                    self.update_preferred_column();
                    self.undo_manager.record_selections(
                        vec![selection_before],
                        self.selections.iter().copied().collect(),
                    );
                } else {
                    self.replace_text_in_ranges(
                        &[(range.clone(), new_text.to_string())],
                        window,
                        cx,
                    );
                }
                if repeats {
                    self.finish_repeated_edit(window, cx);
                }
            }
            if ends_composition {
                self.undo_manager.commit_transaction();
            }

            if !self.silent_replace_text {
                M::on_text_typed(self, &range, new_text, window, cx);
            }
            return;
        }

        // Single-line path
        let old_text = self.text.clone();
        // Token-aware history replay applies several replacements but emits one
        // `Change` at the end, so its edits accumulate instead of being
        // discarded with each silent replacement.
        let accumulate_replay_edits = self.replaying_history && !self.emit_events;
        if !accumulate_replay_edits {
            self.last_input_edits.clear();
        }
        self.mode.adjust_auto_closed_pair(&range, new_text.len());
        self.text.replace(range.clone(), new_text);

        let mut new_offset = (range.start + new_text.len()).min(self.text.len());

        // True if the mask has changed the text, e.g. regrouping the
        // separators or completing a leading dot.
        let mut mask_changed = false;

        if self.is_single_line() {
            let pending_text = self.text.to_string();
            // Check if the new text is valid.
            //
            // Only reject the edit if the old text was valid, to avoid
            // trapping a pre-existing invalid text (e.g. a `default_value`
            // that does not conform), the user can still edit to fix it.
            if !self.replaying_history
                && !self.validated_token_edit
                && !self.is_valid_input(&pending_text, cx)
                && self.is_valid_input(&old_text.to_string(), cx)
            {
                self.text = old_text;
                return;
            }

            if !self.replaying_history && !self.mask_pattern.is_none() {
                let (mask_text, masked_offset) = self
                    .mask_pattern
                    .mask_with_cursor(&pending_text, new_offset);
                mask_changed = mask_text.as_str() != pending_text;
                self.text = Rope::from(mask_text.as_str());
                new_offset = masked_offset;
            }
        }

        if mask_changed {
            // Masking rewrites the whole document, so ranges recorded against
            // the old text no longer point at anything.
            M::reset_annotations(self);
        } else {
            M::adjust_annotations(self, &range, new_text.len());
        }
        if mask_changed {
            // A segment-based history entry no longer matches the masked
            // document, record a whole-document change instead, so that
            // undo/redo can restore the text exactly.
            self.push_history(
                &old_text,
                &(0..old_text.len()),
                &self.text.to_string(),
                Some(EditIntent::Atomic),
                selection_before,
                Some((new_offset..new_offset).into()),
            );
        } else {
            self.push_history(
                &old_text,
                &range,
                &new_text,
                requested_intent,
                selection_before,
                None,
            );
        }
        if let Some(diagnostics) = self.mode.diagnostics_mut() {
            diagnostics.reset(&self.text)
        }
        // Adjust folds before updating wrap map: remove overlapping folds and shift others
        self.display_map
            .adjust_folds_for_edit(&old_text, &range, new_text);
        self.display_map
            .on_text_changed(&self.text, &range, &Rope::from(new_text), cx);

        let edit = if mask_changed {
            Self::full_input_edit(&old_text, &self.text)
        } else {
            super::mode::replacement_input_edit(&old_text, &self.text, &range, new_text)
        };
        if self.emit_events || self.replaying_history {
            self.last_input_edits.push((edit, self.text.clone()));
        }

        self.mode.update_highlighter::<M>(
            super::mode::HighlighterUpdate {
                selected_range: &range,
                old_text: &old_text,
                new_text: &self.text,
                change_text: &new_text,
                force: true,
                input_edit: Some(edit),
            },
            window,
            cx,
        );

        self.update_fold_candidates_incremental(&range, new_text);
        M::refresh_language_features(self, window, cx);
        self.set_cursor_to(new_offset);
        self.ime_marked_range.take();
        // A commit ends the IME composition: macOS delivers `insertText:` for
        // the confirmed candidate without a following `unmarkText`, so close
        // the transaction here. Leaving it open would keep merging every later
        // edit into the same change, which then carries the text and selection
        // of the first composition.
        if ends_composition {
            self.undo_manager
                .record_selections(vec![selection_before], vec![*self.active_selection()]);
            self.undo_manager.commit_transaction();
        }
        self.update_preferred_column();
        self.update_search(cx);
        self.dismiss_touch_selection(cx);
        if self.is_multi_line() {
            self.mode.update_auto_grow(&self.display_map);
        }
        if !self.silent_replace_text {
            M::on_text_typed(self, &range, &new_text, window, cx);
        }
        if self.emit_events {
            self.emit_change(cx);
        }
        cx.notify();
    }

    /// Mark text is the IME temporary insert on typing.
    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let requested_intent = self.undo_manager.take_pending_intent();
        if !self.is_editable() {
            return;
        }
        let selection_before = *self.active_selection();

        // A change in editability can discard the transaction for a live preedit.
        let opens_transaction =
            self.ime_marked_range.is_none() || !self.undo_manager.has_open_transaction();
        if opens_transaction {
            // Even a canceled preedit separates the typing gestures on either
            // side; its no-op transaction must not reconnect those gestures.
            self.undo_manager.break_transaction_coalescing();
            self.undo_manager.begin_transaction();
            // Undo brings back every cursor, not only the one composed at.
            let selections: Vec<CursorSelection> = self.selections.iter().copied().collect();
            self.undo_manager
                .record_selections(selections.clone(), selections);
        }

        // Collapse any extra cursors so we never leave stale secondary cursors behind.
        self.selections.remove_all_but_active();

        M::reset_language_features(self);

        // See the same NOTE in `replace_text_in_range`.
        let new_text = if self.replaying_history {
            Cow::Borrowed(new_text)
        } else {
            self.normalize_input(new_text)
        };
        let new_text: &str = &new_text;

        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.ime_marked_range.map(|range| {
                let range = self.range_to_utf16(&(range.start..range.end));
                self.range_from_utf16(&range)
            }))
            .unwrap_or(self.selected_range());
        let range = self.normalize_token_range(range);

        let auto_closed_pairs_before = self.mode.auto_closed_pairs().clone();
        let old_text = self.text.clone();
        // Marked text does not emit `InputEvent::Change`, so no edit belongs to
        // the most recent change after it.
        self.last_input_edits.clear();
        self.mode.adjust_auto_closed_pair(&range, new_text.len());
        self.text.replace(range.clone(), new_text);

        if self.is_single_line() {
            let pending_text = self.text.to_string();
            // See the same NOTE in `replace_text_in_range`.
            if !self.replaying_history
                && !self.validated_token_edit
                && !self.is_valid_input(&pending_text, cx)
                && self.is_valid_input(&old_text.to_string(), cx)
            {
                self.text = old_text;
                if opens_transaction {
                    self.undo_manager.commit_transaction();
                }
                return;
            }
        }

        if self.ime_original_text.is_none() {
            self.ime_original_text = Some(old_text.clone());
        }
        M::adjust_annotations(self, &range, new_text.len());
        if let Some(diagnostics) = self.mode.diagnostics_mut() {
            diagnostics.reset(&self.text)
        }
        // Adjust folds before updating wrap map: remove overlapping folds and shift others
        self.display_map
            .adjust_folds_for_edit(&old_text, &range, new_text);
        self.display_map
            .on_text_changed(&self.text, &range, &Rope::from(new_text), cx);

        self.mode.update_highlighter::<M>(
            super::mode::HighlighterUpdate {
                selected_range: &range,
                old_text: &old_text,
                new_text: &self.text,
                change_text: &new_text,
                force: true,
                input_edit: None,
            },
            window,
            cx,
        );

        self.update_fold_candidates_incremental(&range, new_text);
        M::refresh_language_features(self, window, cx);
        if new_text.is_empty() {
            // Cancel selection, when cancel IME input.
            self.set_cursor_to(range.start);
            self.ime_marked_range = None;
        } else {
            self.ime_marked_range = Some((range.start..range.start + new_text.len()).into());
            let new_range = new_selected_range_utf16
                .as_ref()
                .map(|range_utf16| {
                    let new_text = Rope::from(new_text);
                    range.start + new_text.offset_utf16_to_offset(range_utf16.start)
                        ..range.start + new_text.offset_utf16_to_offset(range_utf16.end)
                })
                .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
            self.set_selection(new_range.start, new_range.end);
        }
        if self.is_multi_line() {
            self.mode.update_auto_grow(&self.display_map);
        }
        if self.push_history(
            &old_text,
            &range,
            new_text,
            requested_intent,
            selection_before,
            Some(*self.active_selection()),
        ) {
            self.undo_manager
                .record_selections(vec![selection_before], vec![*self.active_selection()]);
            self.undo_manager.record_auto_closed_pairs(
                auto_closed_pairs_before,
                self.mode.auto_closed_pairs().clone(),
            );
        }
        if new_text.is_empty() {
            self.finish_repeated_edit(window, cx);
        }
        cx.notify();
    }

    /// Used to position IME candidates.
    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        let line_height = last_layout.line_height;
        let range = self.range_from_utf16(&range_utf16);

        let mut start_origin = None;
        let mut end_origin = None;
        let text_origin = point(last_layout.text_origin_x, px(0.));

        let start_row = self
            .text
            .offset_to_point(range.start.min(self.text.len()))
            .row;
        let end_row = self
            .text
            .offset_to_point(range.end.min(self.text.len()))
            .row;

        for (vi, (line, (top, _))) in last_layout
            .lines
            .iter()
            .zip(last_layout.row_extents())
            .enumerate()
        {
            if start_origin.is_some() && end_origin.is_some() {
                break;
            }

            let buffer_line = last_layout.visible_buffer_lines[vi];
            let index_offset = last_layout.visible_line_byte_offsets[vi];

            if start_origin.is_none() && buffer_line == start_row {
                let local_offset = self
                    .display_index(range.start)
                    .saturating_sub(index_offset)
                    .min(line.len());
                let p = line
                    .position_for_index(local_offset, last_layout, false)
                    .unwrap_or_else(|| point(px(0.), px(0.)));
                start_origin = Some(p + point(px(0.), top));
            }

            if end_origin.is_none() && buffer_line == end_row {
                let local_offset = self
                    .display_index(range.end)
                    .saturating_sub(index_offset)
                    .min(line.len());
                let p = line
                    .position_for_index(local_offset, last_layout, false)
                    .unwrap_or_else(|| point(px(0.), px(0.)));
                end_origin = Some(p + point(px(0.), top));
            }
        }

        let start_origin = start_origin.or_else(|| {
            let offset = self.last_cursor.or(Some(self.cursor()))?;
            let (_, _, origin) = self.line_and_position_for_offset(offset);
            origin.map(|origin| origin - text_origin)
        })?;
        let mut end_origin = end_origin.unwrap_or(start_origin);
        // Ensure at same line.
        end_origin.y = start_origin.y;
        if end_origin.x <= start_origin.x {
            end_origin.x = start_origin.x + px(1.);
        }

        Some(Bounds::from_corners(
            bounds.origin + text_origin + start_origin,
            // + line_height for show IME panel under the cursor line.
            bounds.origin + text_origin + point(end_origin.x, end_origin.y + line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let last_layout = self.last_layout.as_ref()?;
        // The same origin as `resolve_mouse_position`: past the gutter.
        let inner_point =
            self.last_bounds?.localize(&point)? - gpui::point(last_layout.text_origin_x, px(0.));

        for (vi, (line, (top, _))) in last_layout
            .lines
            .iter()
            .zip(last_layout.row_extents())
            .enumerate()
        {
            let offset = last_layout.visible_line_byte_offsets[vi];
            let line_point = inner_point - gpui::point(px(0.), top);
            if let Some(utf8_index) = line.index_for_position(line_point, last_layout) {
                return Some(self.offset_to_utf16(self.resolve_index(offset + utf8_index)));
            }
        }

        None
    }

    fn text_input_configuration(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> TextInputConfiguration {
        InputBaseState::text_input_configuration(self)
    }
}

impl<M: InputModeKind> Focusable for InputBaseState<M> {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// A key that moves the caret: the scrollbar shows if the text follows it.
pub(in crate::input) fn by_key<M: InputModeKind, A>(
    handler: impl Fn(&mut InputBaseState<M>, &A, &mut Window, &mut Context<InputBaseState<M>>),
) -> impl Fn(&mut InputBaseState<M>, &A, &mut Window, &mut Context<InputBaseState<M>>) {
    move |state, action, window, cx| {
        let before = *state.active_selection();
        handler(state, action, window, cx);
        // A key that moved nothing may draw no frame to read the note, which
        // would then claim a later scroll of the application.
        if state.deferred_scroll_offset.is_some() || *state.active_selection() != before {
            state.note_key_scroll(window, cx);
        }
    }
}

impl<M: InputModeKind> Render for InputBaseState<M> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_with_line_numbers((), window, cx)
    }
}

impl<M: InputModeKind> InputBaseState<M> {
    pub(crate) fn render_with_line_numbers<R: EditorLineNumberRenderer>(
        &mut self,
        line_number_renderer: R,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // Before anything reads it: the element resolves this style during
        // layout and paint, and both happen after this call in the same frame.
        self.editor_style = self
            .projected_editor_style
            .resolved(&crate::Theme::global(cx).tokens);
        let entity = cx.entity();
        // A single-line editor inside a select root is that root's control:
        // it takes the combo box role, expanded state and activation. An
        // editor with a list of its own already is a combo box and keeps it.
        let trigger = crate::select::editable_trigger()
            .filter(|trigger| {
                !trigger.disabled()
                    && self.is_editable()
                    && self.accessibility.as_ref().is_some_and(|accessibility| {
                        accessibility.expanded.is_none()
                            && accessibility.role != Some(gpui::Role::MultilineTextInput)
                    })
            })
            .filter(|trigger| trigger.claim());
        // Without a role there is no node to hold the text.
        let has_node = trigger.is_some()
            || self
                .accessibility
                .as_ref()
                .is_some_and(|accessibility| accessibility.role.is_some());
        if self._pending_update {
            self.mode.update_highlighter::<M>(
                super::mode::HighlighterUpdate {
                    selected_range: &(0..0),
                    old_text: &self.text,
                    new_text: &self.text,
                    change_text: "",
                    force: false,
                    input_edit: None,
                },
                window,
                cx,
            );

            self.update_fold_candidates();
            M::refresh_language_features(self, window, cx);
            self._pending_update = false;
        }

        let (exposed_text, text_runs) = if has_node {
            self.accessibility_text(window)
        } else {
            // Drop the runs and folded ranges an earlier role left.
            self.a11y_text_cache = None;
            self.a11y_folds = None;
            (None, None)
        };
        let has_label = self
            .accessibility
            .as_ref()
            .is_some_and(|accessibility| accessibility.label.is_some());
        let has_accessibility_id = self
            .accessibility
            .as_ref()
            .is_some_and(|accessibility| accessibility.accessibility_id.is_some());

        let element = div()
            .id(EDITOR_ELEMENT_ID)
            .key_context(self.key_context())
            .when_some(self.accessibility.as_ref(), |this, accessibility| {
                this.when_some(accessibility.role, |this, role| this.role(role))
                    .when_some(accessibility.label.clone(), |this, label| {
                        this.aria_label(label)
                    })
                    .when_some(accessibility.placeholder.clone(), |this, placeholder| {
                        this.aria_placeholder(placeholder)
                    })
                    .when_some(accessibility.accessibility_id.clone(), |this, id| {
                        this.accessibility_id(id)
                    })
                    .when_some(accessibility.expanded, |this, expanded| {
                        this.aria_expanded(expanded)
                    })
                    .when_some(exposed_text, |this, text| this.aria_value(text))
                    .when_some(text_runs, |this, runs| {
                        // Each view of the input answers for the runs it gave itself.
                        let given = Rc::new(Cell::new(None));
                        #[cfg(test)]
                        self.a11y_given_runs.borrow_mut().push(given.clone());
                        let revision = self.document_revision;
                        this.a11y_synthetic_children({
                            let given = given.clone();
                            move |builder| {
                                let first_node = runs.push(builder);
                                given.set(Some(runs.given(first_node, revision)))
                            }
                        })
                        .on_a11y_action(
                            gpui::AccessibleAction::SetTextSelection,
                            {
                                let entity = entity.clone();
                                move |data, _, cx| {
                                    let given = given.get();
                                    entity.update(cx, |state, cx| {
                                        state.handle_accessibility_set_text_selection(
                                            data, given, cx,
                                        )
                                    });
                                }
                            },
                        )
                    })
                    .on_a11y_action(gpui::AccessibleAction::Focus, {
                        let entity = entity.clone();
                        move |_, window, cx| {
                            entity.update(cx, |state, cx| {
                                state.handle_accessibility_focus(window, cx)
                            });
                        }
                    })
                    .when(has_node && self.allows_accessibility_set_value(), |this| {
                        this.on_a11y_action(gpui::AccessibleAction::SetValue, {
                            let entity = entity.clone();
                            move |data, window, cx| {
                                entity.update(cx, |state, cx| {
                                    state.handle_accessibility_set_value(data, window, cx)
                                });
                            }
                        })
                    })
            })
            .when_some(trigger, |this, trigger| {
                let open = trigger.open();
                // Windows offers ExpandCollapse instead of Invoke for a combo
                // box; only the action that changes the state activates it.
                let (change, unchanged) = if open {
                    (
                        gpui::AccessibleAction::Collapse,
                        gpui::AccessibleAction::Expand,
                    )
                } else {
                    (
                        gpui::AccessibleAction::Expand,
                        gpui::AccessibleAction::Collapse,
                    )
                };
                this.role(gpui::Role::EditableComboBox)
                    .aria_expanded(open)
                    .when(!has_label, |this| {
                        this.when_some(trigger.label().cloned(), |this, label| {
                            this.aria_label(label)
                        })
                    })
                    .when(!has_accessibility_id, |this| {
                        this.when_some(trigger.accessibility_id().cloned(), |this, id| {
                            this.accessibility_id(id)
                        })
                    })
                    .on_a11y_action(gpui::AccessibleAction::Click, {
                        let trigger = trigger.clone();
                        move |_, window, cx| trigger.activate(window, cx)
                    })
                    .on_a11y_action(change, {
                        let mut pending = Some(trigger);
                        move |_, window, cx| {
                            // Coalesce duplicate requests until the next frame.
                            if let Some(trigger) = pending.take() {
                                trigger.activate(window, cx);
                                window.refresh();
                            }
                        }
                    })
                    .on_a11y_action(unchanged, |_, _, _| {})
            })
            .when(self.is_editable(), |this| {
                this.on_action(window.listener_for(&entity, InputBaseState::backspace))
                    .on_action(window.listener_for(&entity, InputBaseState::delete))
                    .on_action(
                        window.listener_for(&entity, InputBaseState::delete_to_beginning_of_line),
                    )
                    .on_action(window.listener_for(&entity, InputBaseState::delete_to_end_of_line))
                    .on_action(window.listener_for(&entity, InputBaseState::delete_previous_word))
                    .on_action(window.listener_for(&entity, InputBaseState::delete_next_word))
                    .on_action(window.listener_for(&entity, InputBaseState::enter))
                    .on_action(window.listener_for(&entity, InputBaseState::escape))
                    .on_action(window.listener_for(&entity, InputBaseState::paste))
                    .on_action(window.listener_for(&entity, InputBaseState::cut))
                    .on_action(window.listener_for(&entity, InputBaseState::correct_spelling))
                    .on_action(window.listener_for(&entity, InputBaseState::learn_spelling))
                    .on_action(window.listener_for(&entity, InputBaseState::undo))
                    .on_action(window.listener_for(&entity, InputBaseState::redo))
                    .when(self.is_multi_line(), |this| {
                        this.on_action(window.listener_for(&entity, InputBaseState::indent_inline))
                            .on_action(window.listener_for(&entity, InputBaseState::outdent_inline))
                            .on_action(window.listener_for(&entity, InputBaseState::indent_block))
                            .on_action(window.listener_for(&entity, InputBaseState::outdent_block))
                    })
            })
            .on_action(window.listener_for(&entity, by_key(InputBaseState::left)))
            .on_action(window.listener_for(&entity, by_key(InputBaseState::right)))
            .on_action(window.listener_for(&entity, by_key(InputBaseState::select_left)))
            .on_action(window.listener_for(&entity, by_key(InputBaseState::select_right)))
            .when(self.is_multi_line(), |this| {
                this.on_action(window.listener_for(&entity, by_key(InputBaseState::up)))
                    .on_action(window.listener_for(&entity, by_key(InputBaseState::down)))
                    .on_action(window.listener_for(&entity, by_key(InputBaseState::select_up)))
                    .on_action(window.listener_for(&entity, by_key(InputBaseState::select_down)))
                    .on_action(window.listener_for(&entity, by_key(InputBaseState::page_up)))
                    .on_action(window.listener_for(&entity, by_key(InputBaseState::page_down)))
                    .on_action(
                        window.listener_for(&entity, by_key(InputBaseState::add_cursor_above)),
                    )
                    .on_action(
                        window.listener_for(&entity, by_key(InputBaseState::add_cursor_below)),
                    )
            })
            .on_action(window.listener_for(&entity, InputBaseState::on_action_select_all))
            .on_action(
                window.listener_for(&entity, by_key(InputBaseState::select_to_start_of_line)),
            )
            .on_action(window.listener_for(&entity, by_key(InputBaseState::select_to_end_of_line)))
            .on_action(
                window.listener_for(&entity, by_key(InputBaseState::select_to_previous_word)),
            )
            .on_action(window.listener_for(&entity, by_key(InputBaseState::select_to_next_word)))
            .on_action(window.listener_for(&entity, by_key(InputBaseState::home)))
            .on_action(window.listener_for(&entity, by_key(InputBaseState::end)))
            .on_action(window.listener_for(&entity, by_key(InputBaseState::move_to_start)))
            .on_action(window.listener_for(&entity, by_key(InputBaseState::move_to_end)))
            .on_action(window.listener_for(&entity, by_key(InputBaseState::move_to_previous_word)))
            .on_action(window.listener_for(&entity, by_key(InputBaseState::move_to_next_word)))
            .on_action(window.listener_for(&entity, by_key(InputBaseState::select_to_start)))
            .on_action(window.listener_for(&entity, by_key(InputBaseState::select_to_end)))
            .on_action(window.listener_for(&entity, InputBaseState::show_character_palette))
            .on_action({
                let entity = entity.clone();
                move |_: &ActivateToken, window, cx| {
                    let state = entity.read(cx);
                    let activation = state
                        .token_spans()
                        .iter()
                        .find(|span| span.range() == state.selected_range())
                        .and_then(|span| {
                            state.range_to_bounds(&span.range()).and_then(|bounds| {
                                state.token_activation(
                                    span.range().start,
                                    bounds,
                                    gpui::ClickEvent::Keyboard(gpui::KeyboardClickEvent {
                                        bounds,
                                        ..Default::default()
                                    }),
                                )
                            })
                        });
                    if let Some((listener, event)) = activation {
                        listener(&event, window, cx);
                    }
                }
            })
            .on_action(window.listener_for(&entity, InputBaseState::copy))
            .on_action(window.listener_for(&entity, InputBaseState::on_action_search))
            .on_action(window.listener_for(&entity, InputBaseState::on_action_replace))
            .on_mouse_down(
                MouseButton::Left,
                window.listener_for(&entity, InputBaseState::on_mouse_down),
            )
            .on_mouse_down(
                MouseButton::Right,
                window.listener_for(&entity, InputBaseState::on_mouse_down),
            )
            .on_mouse_up(
                MouseButton::Left,
                window.listener_for(&entity, InputBaseState::on_mouse_up),
            )
            .on_mouse_up(
                MouseButton::Right,
                window.listener_for(&entity, InputBaseState::on_mouse_up),
            )
            .on_mouse_move(window.listener_for(&entity, InputBaseState::on_mouse_move))
            .on_scroll(window.listener_for(&entity, InputBaseState::on_scroll_wheel))
            .when(self.is_multi_line() && !self.disabled, |this| {
                this.on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            })
            .when(!self.disabled, |this| {
                if self.is_multi_line() && window.modifiers().alt {
                    this.cursor_crosshair()
                } else {
                    this.cursor_text()
                }
            })
            .flex_1()
            // A single line fills the frame and sits at its vertical center,
            // so the frame needs no layout of its own to hold it. It is never
            // shorter than its line, though: this root clips (overflow-x
            // hidden clips both axes), and a frame whose padding leaves less
            // than a line, like Component's Input, would cut off descenders.
            .map(|this| {
                if self.is_multi_line() {
                    this.h_full()
                } else {
                    this.min_h_full().flex().items_center()
                }
            })
            .flex_grow_1()
            .overflow_x_hidden()
            .when(self.is_multi_line(), |this| {
                this.pt(self.editor_paddings.top)
                    .pr(self.editor_paddings.right)
                    .pb(self.editor_paddings.bottom)
                    .pl(self.editor_paddings.left)
            })
            .child(
                TextElement::new(entity.clone())
                    .with_line_number_renderer(line_number_renderer)
                    .placeholder(self.placeholder.clone()),
            )
            .when(self.shows_scrollbar(), |this| {
                this.child(EditorScrollbar::new(entity.clone()))
            });

        // Actions only one mode handles are registered by that mode, where
        // `Self` is concrete enough to name its own entity type.
        M::register_actions(element, &entity, window)
            .test_support()
            .track_focus(&self.focus_handle.clone().tab_stop(!self.disabled))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn test_tab_skips_a_disabled_input(cx: &mut TestAppContext) {
        struct Fields([Entity<crate::input::InputState>; 3]);

        impl Render for Fields {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().children(self.0.clone())
            }
        }

        cx.update(crate::init);
        let (fields, cx) = cx.add_window_view(|window, cx| {
            Fields([(); 3].map(|_| cx.new(|cx| crate::input::InputState::new(window, cx))))
        });
        let [first, middle, last] = cx.update(|_, cx| fields.read(cx).0.clone());
        let next_to_first = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                first.update(cx, |state, cx| state.focus(window, cx));
                window.focus_next(cx);
                [&middle, &last].map(|state| state.read(cx).focus_handle.is_focused(window))
            })
        };
        assert_eq!(next_to_first(cx), [true, false]);

        middle.update(cx, |state, cx| state.set_readonly(true, cx));
        assert_eq!(
            next_to_first(cx),
            [true, false],
            "read-only text can be copied"
        );

        middle.update(cx, |state, cx| state.set_disabled(true, cx));
        assert_eq!(next_to_first(cx), [false, true]);

        middle.update(cx, |state, cx| state.set_disabled(false, cx));
        assert_eq!(next_to_first(cx), [true, false]);
    }

    #[gpui::test]
    fn test_set_value_waits_for_the_first_layout(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (state, cx) = cx.add_window_view(|window, cx| {
            let mut state = crate::input::InputState::new(window, cx);
            state.set_value("hello", window, cx);
            // Made outside drawing, the state only has a placeholder font to shape with.
            assert_eq!(state.display_map().wrap_row_count(), 0);
            state
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        state.read_with(cx, |state, _| {
            assert_eq!(state.value(), "hello");
            assert_eq!(state.display_map().wrap_row_count(), 1);
        });
    }

    #[gpui::test]
    fn accessibility_actions_recheck_live_editability(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (state, cx) = cx.add_window_view(|window, cx| {
            crate::input::InputState::new(window, cx).default_value("initial")
        });
        let changes = Rc::new(Cell::new(0));
        let observed = changes.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&state, move |_, event: &InputEvent, _| {
                if matches!(event, InputEvent::Change) {
                    observed.set(observed.get() + 1);
                }
            })
        });
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.handle_accessibility_set_value(None, window, cx);
                state.handle_accessibility_focus(window, cx);
                assert!(state.focus_handle.is_focused(window));
            });
            window.draw(cx).clear(cx);
        });
        assert_eq!(state.read_with(cx, |state, _| state.value()), "initial");
        assert_eq!(changes.get(), 0);

        let action = gpui::accesskit::ActionData::Value("updated🦀".into());
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.handle_accessibility_set_value(Some(&action), window, cx)
            });
        });
        assert_eq!(state.read_with(cx, |state, _| state.value()), "updated🦀");
        assert!(state.read_with(cx, |state, _| state.undo_manager.has_undos()));
        assert_eq!(changes.get(), 1);
        for disabled in [false, true] {
            cx.update(|window, cx| {
                window.blur(cx);
                state.update(cx, |state, cx| {
                    state.set_disabled(disabled, cx);
                    state.set_readonly(!disabled, cx);
                    state.handle_accessibility_focus(window, cx);
                    assert_eq!(state.focus_handle.is_focused(window), !disabled);
                    let rejected = gpui::accesskit::ActionData::Value("rejected".into());
                    state.handle_accessibility_set_value(Some(&rejected), window, cx);
                });
            });
            assert_eq!(state.read_with(cx, |state, _| state.value()), "updated🦀");
            assert_eq!(changes.get(), 1);
        }
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.set_disabled(false, cx);
                state.set_readonly(false, cx);
                state.handle_accessibility_focus(window, cx);
            });
            window.draw(cx).clear(cx);
            window.dispatch_action(Box::new(Undo), cx);
        });
        // The edit from before the lock is still there to undo.
        assert_eq!(state.read_with(cx, |state, _| state.value()), "initial");
        let masked_action = gpui::accesskit::ActionData::Value("masked🦀".into());
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.set_masked(true, window, cx);
                state.handle_accessibility_set_value(Some(&masked_action), window, cx);
            });
        });
        assert_eq!(state.read_with(cx, |state, _| state.value()), "masked🦀");
    }

    #[gpui::test]
    fn accessibility_projects_the_expanded_state(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (state, cx) =
            cx.add_window_view(|window, cx| crate::input::InputState::new(window, cx));
        for expanded in [Some(true), Some(false), None] {
            cx.update(|window, cx| {
                state.update(cx, |state, cx| {
                    state.set_accessibility(
                        InputAccessibility::new(Some(gpui::Role::ComboBox))
                            .with_label(Some("Fruit".into()))
                            .with_expanded(expanded),
                    );
                    cx.notify();
                });
                window.draw(cx).clear(cx);
                let editor = crate::test_support::snapshots(window)
                    .into_iter()
                    .find(|node| node.role() == Some(gpui::Role::ComboBox))
                    .expect("a combo box node");
                assert_eq!(editor.label(), Some("Fruit"));
                assert_eq!(editor.expanded(), expanded);
            });
        }
    }

    #[gpui::test]
    fn accessibility_set_value_preserves_exact_editor_text(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = cx.add_window_view(|window, cx| {
            crate::input::EditorState::new(window, cx).language("rust")
        });
        let action = gpui::accesskit::ActionData::Value("(".into());
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.handle_accessibility_set_value(Some(&action), window, cx)
            });
        });
        assert_eq!(editor.read_with(cx, |editor, _| editor.value()), "(");
    }

    #[gpui::test]
    fn accessibility_set_value_cannot_replace_folded_text(cx: &mut TestAppContext) {
        use crate::input::{EditorState, FoldRange};

        cx.update(crate::init);
        let text = "start\nhidden\nend";
        let (editor, cx) = cx.add_window_view(|window, cx| {
            let mut state = EditorState::new(window, cx)
                .folding(true)
                .default_value(text);
            state.set_accessibility(InputAccessibility::new(Some(
                gpui::Role::MultilineTextInput,
            )));
            state
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 2)], cx);
            });
            window.draw(cx).clear(cx);
            assert!(window.debug_a11y_tree_json().unwrap().contains("SetValue"));

            let action = gpui::accesskit::ActionData::Value("updated\nend".into());
            editor.update(cx, |state, cx| {
                state.fold_all(cx);
                // An action queued against the previous tree can arrive before the next draw.
                state.handle_accessibility_set_value(Some(&action), window, cx);
                assert_eq!(state.value(), text);
            });
            window.draw(cx).clear(cx);
            let tree = window.debug_a11y_tree_json().unwrap();
            assert!(!tree.contains("SetValue"), "{tree}");
            editor.update(cx, |state, cx| {
                state.handle_accessibility_set_value(Some(&action), window, cx);
                assert_eq!(state.value(), text);
                state.unfold_all(cx);
            });

            window.draw(cx).clear(cx);
            assert!(window.debug_a11y_tree_json().unwrap().contains("SetValue"));
            editor.update(cx, |state, cx| {
                state.handle_accessibility_set_value(Some(&action), window, cx);
                assert_eq!(state.value(), "updated\nend");
            });
        });
    }

    #[gpui::test]
    fn accessibility_set_value_cannot_replace_a_bounded_document(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = cx.add_window_view(|window, cx| {
            crate::input::EditorState::new(window, cx).default_value(
                "x".repeat(super::super::a11y_text::FULL_ACCESSIBILITY_TEXT_LIMIT + 1),
            )
        });
        let action = gpui::accesskit::ActionData::Value("replacement".into());
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.handle_accessibility_set_value(Some(&action), window, cx)
            });
        });
        assert!(editor.read_with(cx, |editor, _| editor.value().starts_with('x')));
    }

    #[gpui::test]
    fn revealing_a_password_keeps_text_assistance_disabled(cx: &mut TestAppContext) {
        cx.update(crate::init);
        cx.open_window(size(px(400.), px(100.)), |window, cx| {
            let state = cx.new(|cx| crate::input::InputState::new(window, cx).masked(true));
            let hidden = state.read(cx).text_input_configuration();
            assert!(!hidden.autocorrect && !hidden.suggestions);
            assert_eq!(hidden.autocapitalize, Autocapitalize::None);

            // The component's reveal button uses this same state transition.
            state.update(cx, |state, cx| state.toggle_masked(window, cx));
            assert_eq!(state.read(cx).text_input_configuration(), hidden);
            state.update(cx, |state, cx| state.toggle_masked(window, cx));
            assert_eq!(state.read(cx).text_input_configuration(), hidden);
            gpui::EmptyView
        });
    }

    #[gpui::test]
    fn text_input_configuration_follows_the_input(cx: &mut TestAppContext) {
        use crate::input::{InputState, TextareaState};

        cx.update(crate::init);
        let mut states = None;
        cx.open_window(size(px(400.), px(100.)), |window, cx| {
            states = Some((
                cx.new(|cx| InputState::new(window, cx)),
                cx.new(|cx| InputState::new(window, cx).masked(true)),
                cx.new(|cx| TextareaState::new(window, cx)),
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .input_action(TextInputAction::Search)
                        .autocorrect(true)
                        .autocapitalize(Autocapitalize::Words)
                }),
            ));
            gpui::EmptyView
        });
        let (plain, masked, textarea, search) = states.unwrap();

        cx.read(|cx| {
            assert_eq!(
                plain.read(cx).text_input_configuration(),
                TextInputConfiguration {
                    input_action: TextInputAction::Done,
                    ..Default::default()
                }
            );
            assert_eq!(
                masked.read(cx).text_input_configuration(),
                TextInputConfiguration {
                    input_action: TextInputAction::Done,
                    ..Default::default()
                }
            );
            assert_eq!(
                textarea.read(cx).text_input_configuration(),
                TextInputConfiguration {
                    input_action: TextInputAction::Enter,
                    ..Default::default()
                }
            );
            let search = search.read(cx).text_input_configuration();
            assert_eq!(search.input_action, TextInputAction::Search);
            assert_eq!(search.autocapitalize, Autocapitalize::Words);
            assert!(search.autocorrect);
            assert!(search.suggestions);
        });
    }

    #[gpui::test]
    fn test_multicursor_unicode_completion_uses_post_edit_start(cx: &mut TestAppContext) {
        use crate::input::{CompletionProvider, EditorState};
        use gpui::Task;
        use lsp_types::{CompletionContext, CompletionResponse};
        use std::cell::RefCell;

        #[derive(Default)]
        struct Provider {
            starts: RefCell<Vec<usize>>,
            queries: RefCell<Vec<(usize, String)>>,
        }

        impl CompletionProvider for Provider {
            fn is_completion_trigger(&self, offset: usize, _: &str, _: &mut App) -> bool {
                self.starts.borrow_mut().push(offset);
                true
            }

            fn completions(
                &self,
                _: &Rope,
                offset: usize,
                trigger: CompletionContext,
                _: &mut Window,
                _: &mut App,
            ) -> Task<anyhow::Result<CompletionResponse>> {
                self.queries
                    .borrow_mut()
                    .push((offset, trigger.trigger_character.unwrap()));
                Task::ready(Ok(CompletionResponse::Array(vec![])))
            }
        }

        cx.update(crate::init);
        let mut editor = None;
        let window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            editor = Some(cx.new(|cx| EditorState::new(window, cx).default_value("aa")));
            gpui::EmptyView
        });
        let editor = editor.unwrap();
        let provider = Rc::new(Provider::default());
        window
            .update(cx, |_, window, cx| {
                editor.update(cx, |state, cx| {
                    state.extras.lsp.completion_provider = Some(provider.clone());
                    state
                        .extras
                        .context_menu_content
                        .completion
                        .trigger_start_offset = Some(0);
                    state.extras.context_menu_content.completion.query = "aa".into();
                    state.set_cursor_to(1);
                    state.add_cursor_at(0, cx);

                    state.replace_text_in_range(None, "中", window, cx);

                    assert_eq!(state.value(), "中a中a");
                    assert_eq!(provider.starts.borrow().as_slice(), &[4]);
                    assert_eq!(provider.queries.borrow().as_slice(), &[(7, "中".into())]);
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn selected_range_restores_unicode_direction_without_splitting_characters(
        cx: &mut TestAppContext,
    ) {
        use crate::input::EditorState;
        cx.update(crate::init);
        cx.open_window(size(px(400.), px(100.)), |window, cx| {
            let _state = cx.new(|cx| {
                let mut state = EditorState::new(window, cx).default_value("中😀a");
                state.set_selected_range_with_direction(3..8, true, cx);
                let selected = state.selected_text_range(false, window, cx).unwrap();
                assert_eq!(selected.range, 1..4);
                assert!(selected.reversed);
                assert_eq!(state.selected_range(), 3..8);
                assert!(state.is_selection_reversed());
                let range = state.selected_range();
                let reversed = state.is_selection_reversed();
                state.set_selected_range_with_direction(range, reversed, cx);
                assert!(state.is_selection_reversed());
                state.set_selected_range(3..8, cx);
                let selected = state.selected_text_range(false, window, cx).unwrap();
                assert_eq!(selected.range, 1..4);
                assert!(!selected.reversed);
                assert!(!state.is_selection_reversed());
                // A reversed Rust Range remains empty for existing callers.
                state.set_selected_range(Range { start: 8, end: 3 }, cx);
                assert_eq!(state.selected_range(), 8..8);
                assert!(!state.is_selection_reversed());
                state.set_selected_range_with_direction(4..4, true, cx);
                assert!(!state.is_selection_reversed());
                assert_eq!(
                    state.selected_text_range(false, window, cx).unwrap().range,
                    1..1
                );
                state
            });
            gpui::EmptyView
        });
    }

    #[gpui::test]
    fn test_set_tokens_keeps_text_selection_and_history(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InlineTokenError, InputContent};
        let view = InputView::build_textarea(cx, |state| state.default_value("a **b** c"));
        let bold = |text: &str| {
            InputContent::new(text.to_string())
                .with_token(2..7, InlineToken::new("bold", "**b**"))
                .unwrap()
        };
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    state.set_selected_range(9..9, cx);
                    state.insert("!", window, cx);
                    state.set_selected_range(9..9, cx);
                    state.set_tokens(bold("a **b** c!"), cx).unwrap();
                    assert_eq!(state.value(), "a **b** c!");
                    assert_eq!(state.selected_range(), 9..9);
                    assert_eq!(state.tokens().len(), 1);

                    assert_eq!(
                        state.set_tokens(bold("a **b** c"), cx),
                        Err(InlineTokenError::TextMismatch)
                    );
                    state
                        .set_tokens(InputContent::new("a **b** c!"), cx)
                        .unwrap();
                    assert!(state.tokens().is_empty());
                    state.set_selected_range(4..4, cx);
                    assert_eq!(
                        state.set_tokens(bold("a **b** c!"), cx),
                        Err(InlineTokenError::SplitsSelection)
                    );
                    state.undo(&Undo, window, cx);
                    assert_eq!(state.value(), "a **b** c");
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn test_set_tokens_rejects_a_token_through_any_cursor(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InlineTokenError, InputContent};
        let view = InputView::build_textarea(cx, |state| state.default_value("a **b** c"));
        view.window_handle
            .update(cx, |_, _, cx| {
                view.input.update(cx, |state, cx| {
                    state.set_selected_range(9..9, cx);
                    let id = state.selections.generate_id();
                    state.selections.add(CursorSelection::new(id, 4, 4));
                    let content = InputContent::new("a **b** c")
                        .with_token(2..7, InlineToken::new("bold", "**b**"))
                        .unwrap();
                    assert_eq!(
                        state.set_tokens(content, cx),
                        Err(InlineTokenError::SplitsSelection)
                    );
                    assert!(state.tokens().is_empty());
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn redo_answers_both_platform_shortcuts(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;
        cx.update(|window, cx| {
            input.update(cx, |state, cx| state.focus(window, cx));
            window.draw(cx).clear(cx);
        });

        #[cfg(target_os = "macos")]
        let (undo, redos) = ("cmd-z", ["cmd-shift-z"]);
        #[cfg(not(target_os = "macos"))]
        let (undo, redos) = ("ctrl-z", ["ctrl-y", "ctrl-shift-z"]);
        cx.simulate_input("a");
        for redo in redos {
            cx.simulate_keystrokes(undo);
            assert_eq!(input.read_with(&cx, |state, _| state.value()), "");
            cx.simulate_keystrokes(redo);
            assert_eq!(
                input.read_with(&cx, |state, _| state.value()),
                "a",
                "{redo} redoes"
            );
        }
    }

    #[gpui::test]
    fn undo_and_redo_reach_the_parent_only_without_a_step_to_replay(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        /// A parent that counts the undo and redo actions that reach it.
        struct UndoParent {
            input: Entity<InputBaseState<InputMode>>,
            undos: Rc<Cell<usize>>,
            redos: Rc<Cell<usize>>,
        }

        impl Render for UndoParent {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let (undos, redos) = (self.undos.clone(), self.redos.clone());
                div()
                    .size_full()
                    .on_action(move |_: &Undo, _, _| undos.set(undos.get() + 1))
                    .on_action(move |_: &Redo, _, _| redos.set(redos.get() + 1))
                    .child(self.input.clone())
            }
        }

        cx.update(crate::init);
        let (undos, redos) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let (parent, cx) = cx.add_window_view(|window, cx| UndoParent {
            input: cx.new(|cx| crate::input::InputState::new(window, cx)),
            undos: undos.clone(),
            redos: redos.clone(),
        });
        let input = parent.read_with(cx, |parent, _| parent.input.clone());
        cx.update(|window, cx| {
            input.update(cx, |state, cx| state.focus(window, cx));
            window.draw(cx).clear(cx);
        });

        // An editable input with no history passes both actions on.
        cx.update(|window, cx| window.dispatch_action(Box::new(Undo), cx));
        cx.update(|window, cx| window.dispatch_action(Box::new(Redo), cx));
        assert_eq!((undos.get(), redos.get()), (1, 1));

        // With a typed step, the input replays it and keeps the action.
        cx.simulate_input("a");
        cx.update(|window, cx| window.dispatch_action(Box::new(Undo), cx));
        assert_eq!(input.read_with(cx, |state, _| state.value()), "");
        cx.update(|window, cx| window.dispatch_action(Box::new(Redo), cx));
        assert_eq!(input.read_with(cx, |state, _| state.value()), "a");
        assert_eq!((undos.get(), redos.get()), (1, 1));
    }

    #[gpui::test]
    fn test_set_tokens_undo_redo_replays_edits_inside_and_before_a_token(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InputContent};
        let view = InputView::build_textarea(cx, |state| state.default_value("a **** c"));
        let bold = |text: &str, range: Range<usize>| {
            InputContent::new(text.to_string())
                .with_token(range, InlineToken::new("bold", "**b**"))
                .unwrap()
        };
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    state.set_selected_range(4..4, cx);
                    state.insert("b", window, cx);
                    state.set_selected_range(9..9, cx);
                    state.set_tokens(bold("a **b** c", 2..7), cx).unwrap();

                    state.undo(&Undo, window, cx);
                    assert_eq!(state.value(), "a **** c");
                    assert!(state.tokens().is_empty());
                    state.redo(&Redo, window, cx);
                    assert_eq!(state.value(), "a **b** c");
                    assert!(state.tokens().is_empty());
                    assert_eq!(state.selected_range(), 5..5);

                    state.set_selected_range(0..0, cx);
                    state.insert("z", window, cx);
                    state.set_selected_range(10..10, cx);
                    state.set_tokens(bold("za **b** c", 3..8), cx).unwrap();

                    state.undo(&Undo, window, cx);
                    assert_eq!(state.value(), "a **b** c");
                    let ranges: Vec<_> = state.tokens().iter().map(|s| s.range()).collect();
                    assert_eq!(ranges, vec![2..7]);
                    state.redo(&Redo, window, cx);
                    assert_eq!(state.value(), "za **b** c");
                    let ranges: Vec<_> = state.tokens().iter().map(|s| s.range()).collect();
                    assert_eq!(ranges, vec![3..8]);
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn test_set_tokens_refreshes_the_token_layout(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InputContent};
        let view = InputView::build_textarea(cx, |state| state.default_value("@a x @a y"));
        let mention = || InlineToken::new("a", "@a");
        view.window_handle
            .update(cx, |_, _, cx| {
                view.input.update(cx, |state, cx| {
                    let content = InputContent::new("@a x @a y")
                        .with_token(0..2, mention())
                        .and_then(|content| content.with_token(5..7, mention()))
                        .unwrap();
                    state.set_tokens(content, cx).unwrap();
                });
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(view.window_handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        view.input.update(&mut visual, |state, cx| {
            let content = InputContent::new("@a x @a y")
                .with_token(5..7, mention())
                .unwrap();
            state.set_tokens(content, cx).unwrap();
        });
        visual.update(|window, cx| window.draw(cx).clear(cx));
        view.input.read_with(&visual, |state, _| {
            let cache = state.token_layout_cache.as_ref().unwrap();
            let ranges: Vec<_> = cache
                .metrics
                .iter()
                .map(|(range, _)| range.clone())
                .collect();
            assert_eq!(ranges, vec![5..7]);
        });
    }

    #[gpui::test]
    fn test_inline_token_wrap_and_size_refresh(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InlineTokenPresentation};
        let width = Rc::new(Cell::new(4000.));
        let render_width = width.clone();
        let view = InputView::build_textarea(cx, |state| state.rows(4).default_value("@a@b"));
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    state
                        .replace_range_with_token(0..2, InlineToken::new("a", "@a"), window, cx)
                        .unwrap();
                    state
                        .replace_range_with_token(2..4, InlineToken::new("b", "@b"), window, cx)
                        .unwrap();
                    state.set_token_presentation(
                        InlineTokenPresentation::default()
                            .token(move |_, _, _| div().w(px(render_width.get()))),
                    );
                });
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(view.window_handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        view.input.read_with(&visual, |state, _| {
            assert_eq!(state.display_map.wrap_row_count(), 2);
            let first = state.range_to_bounds(&(0..2)).unwrap();
            let second = state.range_to_bounds(&(2..4)).unwrap();
            assert!(second.origin.y > first.origin.y);
            assert_eq!(
                state.last_layout.as_ref().unwrap().lines[0].wrapped_lines[0].len,
                2
            );
        });
        width.set(100.);
        view.input.update(&mut visual, |_, cx| cx.notify());
        visual.update(|window, cx| window.draw(cx).clear(cx));
        view.input.read_with(&visual, |state, _| {
            assert_eq!(state.display_map.wrap_row_count(), 1)
        });
    }

    #[gpui::test]
    fn test_inline_token_geometry_and_reentrant_activation(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InlineTokenPresentation};
        let view = InputView::build(cx, |state| state.default_value("before @alice after"));
        let target = view.input.clone();
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    state
                        .replace_range_with_token(
                            7..13,
                            InlineToken::new("a", "@alice"),
                            window,
                            cx,
                        )
                        .unwrap();
                    state.set_token_presentation(
                        InlineTokenPresentation::default()
                            .token(|_, _, _| div().w(px(100.)).h(px(20.)))
                            .on_token_click(move |_, window, cx| {
                                target.update(cx, |state, cx| {
                                    state.set_value("activated", window, cx)
                                })
                            }),
                    );
                    state.focus(window, cx);
                    state.set_selected_range(7..13, cx);
                });
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(view.window_handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.update(|window, cx| {
            let state = view.input.read(cx);
            let bounds = state.range_to_bounds(&(7..13)).unwrap();
            assert!((bounds.size.width - px(100.)).abs() < px(1.), "{bounds:?}");
            let (left, _) = state.index_for_mouse_position(bounds.origin + point(px(10.), px(5.)));
            let (right, _) = state.index_for_mouse_position(bounds.origin + point(px(90.), px(5.)));
            assert_eq!((left, right), (7, 13));
            window.dispatch_action(Box::new(ActivateToken), cx);
        });
        visual.run_until_parked();
        view.input.read_with(&visual, |state, _| {
            assert_eq!(state.value().as_ref(), "activated")
        });
    }

    #[gpui::test]
    fn test_inline_token_click_selects_it(cx: &mut TestAppContext) {
        use crate::input::InlineToken;
        cx.update(crate::init);
        let view = InputView::build(cx, |state| state.default_value("before @alice after"));
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    state
                        .replace_range_with_token(
                            7..13,
                            InlineToken::new("a", "@alice"),
                            window,
                            cx,
                        )
                        .unwrap();
                    state.set_selected_range(0..0, cx);
                });
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(view.window_handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let bounds = view
            .input
            .read_with(&visual, |state, _| state.range_to_bounds(&(7..13)).unwrap());
        visual.simulate_click(bounds.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        view.input.read_with(&visual, |state, _| {
            assert_eq!(state.selected_range(), 7..13, "a click selects the token");
        });
    }

    #[gpui::test]
    fn test_inline_token_hover_reports_presence_without_selecting(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InlineTokenPresentation};
        use gpui::{Bounds, point, px, size};
        cx.update(crate::init);
        let view = InputView::build(cx, |state| state.default_value("before @alice after"));
        let bounds = Bounds::new(point(px(10.), px(20.)), size(px(100.), px(20.)));
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    state
                        .replace_range_with_token(
                            7..13,
                            InlineToken::new("a", "@alice"),
                            window,
                            cx,
                        )
                        .unwrap();
                    state.set_token_presentation(
                        InlineTokenPresentation::default().on_token_hover(|_, _, _| {}),
                    );
                    state.set_selected_range(0..0, cx);
                });
            })
            .unwrap();
        view.window_handle
            .update(cx, |_, _, cx| {
                view.input.update(cx, |state, _| {
                    let (_, entered) = state
                        .token_hover(7, bounds, true, None)
                        .expect("hover enters an enabled token");
                    assert!(entered.is_hovered());
                    assert_eq!(entered.token().id().as_ref(), "a");
                    assert_eq!(entered.range(), 7..13);
                    assert_eq!(entered.bounds(), bounds);
                    let (_, left) = state
                        .token_hover(7, bounds, false, None)
                        .expect("hover leaves the same token");
                    assert!(!left.is_hovered());
                    assert_eq!(state.selected_range(), 0..0, "hover never selects");
                    assert!(state.token_hover(99, bounds, true, None).is_none());
                });
            })
            .unwrap();

        // Disabled tokens suppress hover, matching click; readonly allows it.
        view.window_handle
            .update(cx, |_, _, cx| {
                view.input.update(cx, |state, cx| {
                    state.set_disabled(true, cx);
                });
            })
            .unwrap();
        view.window_handle
            .update(cx, |_, _, cx| {
                view.input.update(cx, |state, _| {
                    assert!(state.token_hover(7, bounds, true, None).is_none())
                })
            })
            .unwrap();
        view.window_handle
            .update(cx, |_, _, cx| {
                view.input.update(cx, |state, cx| {
                    state.set_disabled(false, cx);
                    state.set_readonly(true, cx);
                });
            })
            .unwrap();
        view.window_handle
            .update(cx, |_, _, cx| {
                view.input.update(cx, |state, _| {
                    assert!(state.token_hover(7, bounds, true, None).is_some())
                })
            })
            .unwrap();

        // Without a hover listener there is no hover activation.
        view.window_handle
            .update(cx, |_, _, cx| {
                view.input.update(cx, |state, _| {
                    state.set_token_presentation(InlineTokenPresentation::default());
                });
            })
            .unwrap();
        view.window_handle
            .update(cx, |_, _, cx| {
                view.input.update(cx, |state, _| {
                    assert!(state.token_hover(7, bounds, true, None).is_none())
                })
            })
            .unwrap();
    }

    #[gpui::test]
    fn test_inline_token_hover_exit_delivered_when_token_removed(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InlineTokenPresentation};
        use std::cell::RefCell;
        use std::rc::Rc;
        cx.update(crate::init);
        let view = InputView::build(cx, |state| state.default_value("before @alice after"));
        let events: Rc<RefCell<Vec<(SharedString, bool)>>> = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    state
                        .replace_range_with_token(
                            7..13,
                            InlineToken::new("a", "@alice"),
                            window,
                            cx,
                        )
                        .unwrap();
                    state.set_token_presentation(
                        InlineTokenPresentation::default()
                            .token(|_, _, _| div().w(px(100.)).h(px(20.)))
                            .on_token_hover(move |event, _, _| {
                                sink.borrow_mut()
                                    .push((event.token().id().clone(), event.is_hovered()));
                            }),
                    );
                });
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(view.window_handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let known_bounds = view.input.read_with(&visual, |state, _| {
            state
                .token_bounds
                .get(&7)
                .copied()
                .expect("placed token bounds")
        });
        visual.simulate_mouse_move(known_bounds.center(), None, gpui::Modifiers::default());
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(events.borrow().as_slice(), &[("a".into(), true)]);

        // Remove the token while the pointer is still over its stale row: the
        // exit must fire even though the token element that owns the hover
        // mask is gone.
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input
                    .update(cx, |state, cx| state.set_value("no tokens", window, cx));
            })
            .unwrap();
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            events.borrow().as_slice(),
            &[("a".into(), true), ("a".into(), false)]
        );
    }

    #[gpui::test]
    fn test_inline_token_hover_bounds_stay_single_row_at_wrap_boundary(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InlineTokenPresentation};
        cx.update(crate::init);
        let view = InputView::build_textarea(cx, |state| {
            state
                .rows(4)
                .default_value("aaaa bbbb cccc dddd @alice eeee ffff")
        });
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    state
                        .replace_range_with_token(
                            20..26,
                            InlineToken::new("a", "@alice"),
                            window,
                            cx,
                        )
                        .unwrap();
                    state.set_token_presentation(
                        InlineTokenPresentation::default()
                            .token(|_, _, _| div().w(px(60.)).h(px(20.))),
                    );
                });
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(view.window_handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let (placed, ranged, line_height) = view.input.read_with(&visual, |state, _| {
            (
                state
                    .token_bounds
                    .get(&20)
                    .copied()
                    .expect("placed token bounds"),
                state.range_to_bounds(&(20..26)),
                state.last_layout.as_ref().unwrap().line_height,
            )
        });
        // The laid-out element always occupies exactly one row of height, even
        // when the range-extent path resolves the same end boundary onto the
        // next visual row at a soft-wrap edge.
        assert!(placed.size.height <= line_height + px(1.), "{placed:?}");
        assert!(
            placed.size.width <= px(61.) && placed.size.width > px(0.),
            "{placed:?}"
        );
        if let Some(ranged) = ranged {
            assert!(
                ranged.size.height >= placed.size.height - px(1.),
                "{ranged:?} vs {placed:?}"
            );
        }
    }

    #[gpui::test]
    fn test_inline_token_hover_same_offset_replacement_exits_predecessor(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InlineTokenPresentation};
        use std::{cell::RefCell, rc::Rc};
        cx.update(crate::init);
        let view = InputView::build(cx, |state| state.default_value("@alice!"));
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    state
                        .replace_range_with_token(0..6, InlineToken::new("a", "@alice"), window, cx)
                        .unwrap();
                    state.set_token_presentation(
                        InlineTokenPresentation::default()
                            .token(|_, _, _| div().w(px(100.)).h(px(20.)))
                            .on_token_hover(move |event, _, _| {
                                sink.borrow_mut()
                                    .push((event.token().id().clone(), event.is_hovered()));
                            }),
                    );
                });
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(view.window_handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let bounds = view
            .input
            .read_with(&visual, |state, _| state.token_bounds[&0]);
        visual.simulate_mouse_move(bounds.center(), None, gpui::Modifiers::default());
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(events.borrow().as_slice(), &[("a".into(), true)]);

        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    state
                        .replace_range_with_token(0..6, InlineToken::new("b", "@alice"), window, cx)
                        .unwrap();
                });
            })
            .unwrap();
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.simulate_mouse_move(
            bounds.center() + gpui::point(px(1.), px(0.)),
            None,
            gpui::Modifiers::default(),
        );
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            events.borrow().as_slice(),
            &[("a".into(), true), ("a".into(), false), ("b".into(), true)]
        );
        // Disabling keeps the token mounted; re-enabling must reset GPUI's
        // retained hover state even with a stationary pointer.
        view.input
            .update(&mut visual, |state, cx| state.set_disabled(true, cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();
        assert_eq!(events.borrow().last(), Some(&("b".into(), false)));
        view.input
            .update(&mut visual, |state, cx| state.set_disabled(false, cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();
        visual.simulate_mouse_move(bounds.center(), None, gpui::Modifiers::default());
        visual.run_until_parked();
        assert_eq!(
            events.borrow().as_slice(),
            &[
                ("a".into(), true),
                ("a".into(), false),
                ("b".into(), true),
                ("b".into(), false),
                ("b".into(), true)
            ]
        );
        visual.simulate_mouse_move(
            bounds.bottom_right() + gpui::point(px(10.), px(10.)),
            None,
            gpui::Modifiers::default(),
        );
        visual.run_until_parked();
        assert_eq!(
            events.borrow().as_slice(),
            &[
                ("a".into(), true),
                ("a".into(), false),
                ("b".into(), true),
                ("b".into(), false),
                ("b".into(), true),
                ("b".into(), false)
            ]
        );
    }

    #[gpui::test]
    fn test_inline_token_hover_older_exit_keeps_newer_snapshot(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InlineTokenPresentation};
        use gpui::{Bounds, point, px, size};
        cx.update(crate::init);
        let view = InputView::build(cx, |state| state.default_value("@a @b"));
        let bounds = Bounds::new(point(px(10.), px(20.)), size(px(100.), px(20.)));
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    state
                        .replace_range_with_token(0..2, InlineToken::new("a", "@a"), window, cx)
                        .unwrap();
                    state
                        .replace_range_with_token(3..5, InlineToken::new("b", "@b"), window, cx)
                        .unwrap();
                    state.set_token_presentation(
                        InlineTokenPresentation::default().on_token_hover(|_, _, _| {}),
                    );
                    // The pointer moves A -> B; GPUI dispatches B's enter
                    // before A's exit.
                    state
                        .token_hover(0, bounds, true, None)
                        .expect("hover enters A");
                    state
                        .token_hover(3, bounds, true, None)
                        .expect("hover enters B");
                    let (_, exit_a) = state.token_hover(0, bounds, false, None).expect("A exits");
                    assert!(!exit_a.is_hovered());
                    // B's snapshot must survive A's late exit.
                    assert_eq!(
                        state
                            .hovered_token
                            .as_ref()
                            .expect("B still hovered")
                            .span
                            .token()
                            .id()
                            .as_ref(),
                        "b"
                    );
                    // Removing B afterwards still produces B's reconciled exit.
                    state.set_value("no tokens", window, cx);
                    state.token_bounds.clear();
                    let (listener, exit_b) = state.reconcile_token_hover().expect("B must exit");
                    assert!(!exit_b.is_hovered());
                    assert_eq!(exit_b.token().id().as_ref(), "b");
                    drop(listener);
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn test_inline_token_hover_late_exit_matches_replaced_token(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InlineTokenPresentation};
        cx.update(crate::init);
        let view = InputView::build(cx, |state| state.default_value("@a"));
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    let a = InlineToken::new("a", "@a");
                    let b = InlineToken::new("b", "@a");
                    state
                        .replace_range_with_token(0..2, a.clone(), window, cx)
                        .unwrap();
                    state.set_token_presentation(
                        InlineTokenPresentation::default().on_token_hover(|_, _, _| {}),
                    );
                    let bounds = gpui::Bounds::default();
                    state.token_hover(0, bounds, true, Some(&a)).unwrap();
                    state
                        .replace_range_with_token(0..2, b.clone(), window, cx)
                        .unwrap();
                    state.token_hover(0, bounds, true, Some(&b)).unwrap();
                    let (_, exit_a) = state.token_hover(0, bounds, false, Some(&a)).unwrap();
                    assert_eq!(exit_a.token().id().as_ref(), "a");
                    assert_eq!(state.hovered_token.as_ref().unwrap().span.token(), &b);
                    let (_, exit_b) = state.token_hover(0, bounds, false, Some(&b)).unwrap();
                    assert_eq!(exit_b.token().id().as_ref(), "b");
                    assert!(state.pending_token_hover_exits.is_empty());
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn test_inline_token_hover_exit_keeps_entry_utf16_after_edit(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InlineTokenPresentation};
        use gpui::EntityInputHandler as _;
        cx.update(crate::init);
        let view = InputView::build(cx, |state| state.default_value("🙂 @a"));
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    state
                        .replace_range_with_token(5..7, InlineToken::new("a", "@a"), window, cx)
                        .unwrap();
                    state.set_token_presentation(
                        InlineTokenPresentation::default().on_token_hover(|_, _, _| {}),
                    );
                    let bounds = gpui::Bounds::default();
                    let (_, enter) = state.token_hover(5, bounds, true, None).unwrap();
                    assert_eq!(enter.range_utf16(), (3, 5));
                    state.replace_text_in_range(Some(0..2), "abcd", window, cx);
                    assert_eq!(state.token_spans()[0].range(), 5..7);
                    let (_, exit) = state.token_hover(5, bounds, false, None).unwrap();
                    assert_eq!(exit.range_utf16(), (3, 5));
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn test_text_length_utf16(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler as _;
        cx.update(crate::init);
        // "🙂" is 2 UTF-16 units and 4 bytes; "й" is 1 UTF-16 unit and 2 bytes.
        let view = InputView::build(cx, |state| state.default_value("🙂 й"));
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    assert_eq!(state.text_length_utf16(window, cx), Some(4));
                    state.replace_text_in_range(None, "ab", window, cx);
                    assert_eq!(state.text_length_utf16(window, cx), Some(6));
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn test_set_selected_text_range(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler as _;
        cx.update(crate::init);
        // "🙂" is 2 UTF-16 units and 4 bytes.
        let view = InputView::build(cx, |state| state.default_value("🙂 hello world"));
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    fn selection(
                        state: &mut InputBaseState<InputMode>,
                        window: &mut Window,
                        cx: &mut Context<InputBaseState<InputMode>>,
                    ) -> (Range<usize>, bool) {
                        let selection = state.selected_text_range(false, window, cx).unwrap();
                        (selection.range, selection.reversed)
                    }

                    state.set_selected_text_range(3..8, window, cx);
                    assert_eq!(state.selected_range(), 5..10);
                    assert_eq!(selection(state, window, cx), (3..8, false));

                    // Dragging the end handle keeps the selection forward.
                    state.set_selected_text_range(3..14, window, cx);
                    assert_eq!(selection(state, window, cx), (3..14, false));
                    assert_eq!(state.cursor(), 16);

                    // Dragging the start handle reverses it, so the start is the cursor.
                    state.set_selected_text_range(9..14, window, cx);
                    assert_eq!(selection(state, window, cx), (9..14, true));
                    assert_eq!(state.cursor(), 11);

                    // A repeated range keeps its direction.
                    state.set_selected_text_range(9..14, window, cx);
                    assert_eq!(selection(state, window, cx), (9..14, true));

                    // Out of range clamps; a backwards range is normalized.
                    state.set_selected_text_range(100..9, window, cx);
                    assert_eq!(selection(state, window, cx), (9..14, true));

                    // Either handle can cross the stationary end.
                    state.set_selected_text_range(3..8, window, cx);
                    state.set_selected_text_range(2..3, window, cx);
                    assert_eq!(selection(state, window, cx), (2..3, true));
                    assert_eq!(state.cursor(), 4);
                    state.set_selected_text_range(3..8, window, cx);
                    state.set_selected_text_range(8..9, window, cx);
                    assert_eq!(selection(state, window, cx), (8..9, false));
                    assert_eq!(state.cursor(), 11);

                    // Collapsing places a forward cursor and leaves the text alone.
                    state.set_selected_text_range(2..2, window, cx);
                    assert_eq!(selection(state, window, cx), (2..2, false));
                    assert_eq!(state.value(), "🙂 hello world");
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn test_inline_token_hover_callback_edit_preserves_both_exits(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InlineTokenPresentation};
        cx.update(crate::init);
        let view = InputView::build(cx, |state| state.default_value("@a @b"));
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    state
                        .replace_range_with_token(0..2, InlineToken::new("a", "@a"), window, cx)
                        .unwrap();
                    state
                        .replace_range_with_token(3..5, InlineToken::new("b", "@b"), window, cx)
                        .unwrap();
                    state.set_token_presentation(
                        InlineTokenPresentation::default().on_token_hover(|_, _, _| {}),
                    );
                    let bounds = gpui::Bounds::default();
                    state.token_hover(0, bounds, true, None).unwrap();
                    state.token_hover(3, bounds, true, None).unwrap();
                    // Model an edit in B's enter callback before A's queued exit.
                    state.set_value("gone", window, cx);
                    let (_, exit_a) = state.token_hover(0, bounds, false, None).unwrap();
                    assert_eq!(exit_a.token().id().as_ref(), "a");
                    let (_, exit_b) = state.reconcile_token_hover().unwrap();
                    assert_eq!(exit_b.token().id().as_ref(), "b");
                    assert!(state.token_hover(0, bounds, false, None).is_none());
                    assert!(state.reconcile_token_hover().is_none());
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn test_inline_token_edit_history_and_validation(cx: &mut TestAppContext) {
        let view = InputView::build(cx, |state| state.default_value("问 @alice!"));
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    let token =
                        crate::input::InlineToken::new("alice-1", "@alice").with_label("Alice");
                    state
                        .replace_range_with_token(4..10, token.clone(), window, cx)
                        .unwrap();
                    assert_eq!(state.value().as_ref(), "问 @alice!");
                    assert_eq!(state.tokens()[0].range(), 4..10);
                    assert_eq!(state.next_end_of_word_at(4), 10);
                    assert_eq!(state.previous_start_of_word_at(10), 4);
                    state.undo(&Undo, window, cx);
                    assert!(
                        state.tokens().is_empty(),
                        "identity-only association is undoable"
                    );
                    assert_eq!(state.value().as_ref(), "问 @alice!");
                    state.redo(&Redo, window, cx);
                    assert_eq!(state.tokens()[0].token(), &token);
                    state.set_selected_range(6..7, cx);
                    assert_eq!(state.selected_range(), 4..10);
                    state.replace("", window, cx);
                    assert_eq!(state.value().as_ref(), "问 !");
                    assert!(state.tokens().is_empty());
                    state.undo(&Undo, window, cx);
                    assert_eq!(state.tokens()[0].token(), &token);
                    state.set_selected_range(0..0, cx);
                    state.replace("🙂", window, cx);
                    assert_eq!(state.tokens()[0].range(), 8..14);
                    state.undo(&Undo, window, cx);
                    assert_eq!(state.tokens()[0].range(), 4..10);
                    let before = state.content();
                    state
                        .replace_range_with_token(0..0, token.clone(), window, cx)
                        .expect("the same reference may occur twice");
                    assert_eq!(state.value().as_ref(), "@alice问 @alice!");
                    assert_eq!(state.tokens().len(), 2);
                    assert_eq!(state.tokens()[1].token(), &token);
                    state.undo(&Undo, window, cx);
                    assert_eq!(state.content(), before);
                    state.set_value(before.text().clone(), window, cx);
                    assert!(state.tokens().is_empty());
                    assert!(!state.undo_manager.has_undos());
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn test_inline_token_textarea_ime_and_modes(cx: &mut TestAppContext) {
        use crate::input::{InlineToken, InlineTokenError, InputContent};
        let view = InputView::build_textarea(cx, |state| state);
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    let content = InputContent::new("@a@b\n后面")
                        .with_token(0..2, InlineToken::new("a", "@a"))
                        .unwrap()
                        .with_token(2..4, InlineToken::new("b", "@b"))
                        .unwrap();
                    state.set_value(content.clone(), window, cx);
                    state.set_selected_range(2..2, cx);
                    assert_eq!(state.previous_boundary(2), 0);
                    assert_eq!(state.next_boundary(2), 4);
                    state.replace_and_mark_text_in_range(Some(1..2), "中", Some(1..1), window, cx);
                    assert_eq!(state.value().as_ref(), "中@b\n后面");
                    assert_eq!(state.tokens().len(), 1);
                    assert_eq!(
                        state.replace_with_token(InlineToken::new("x", "x"), window, cx),
                        Err(InlineTokenError::CompositionActive)
                    );
                    state.replace_text_in_range(None, "中文", window, cx);
                    state.undo(&Undo, window, cx);
                    assert_eq!(state.content(), content);
                    state.redo(&Redo, window, cx);
                    assert_eq!(state.value().as_ref(), "中文@b\n后面");
                    state.undo(&Undo, window, cx);
                    state.replace_all("plain", window, cx);
                    assert!(state.tokens().is_empty());
                    state.undo(&Undo, window, cx);
                    assert_eq!(state.content(), content);
                });
            })
            .unwrap();
        let view = InputView::build(cx, |state| state);
        view.window_handle
            .update(cx, |_, window, cx| {
                view.input.update(cx, |state, cx| {
                    assert_eq!(
                        InputContent::new("a\u{301}")
                            .with_token(0..1, InlineToken::new("bad", "a"))
                            .err(),
                        Some(InlineTokenError::InvalidBoundary)
                    );
                    assert_eq!(
                        InputContent::new("@a@a")
                            .with_token(0..2, InlineToken::new("a", "@a"))
                            .unwrap()
                            .with_token(1..3, InlineToken::new("x", "a@"))
                            .err(),
                        Some(InlineTokenError::OverlappingTokens)
                    );
                    state
                        .replace_with_token(InlineToken::new("a", "@a"), window, cx)
                        .unwrap();
                    let before = state.content();
                    state.set_masked(true, window, cx);
                    assert!(!state.tokens_visible());
                    assert_eq!(
                        state.replace_with_token(InlineToken::new("b", "b"), window, cx),
                        Err(InlineTokenError::UnsupportedMode)
                    );
                    assert_eq!(state.content(), before);
                    state.undo(&Undo, window, cx);
                    assert!(state.tokens().is_empty());
                    state.redo(&Redo, window, cx);
                    assert_eq!(state.content(), before);
                    assert!(!state.tokens_visible());
                });
            })
            .unwrap();
    }

    use crate::theme::Theme;
    use gpui::{TestAppContext, VisualTestContext, size};

    use crate::input::{EditorMode, EditorState, InputMode, LanguageConfig, TabSize, TextareaMode};

    fn set_test_syntax_provider(
        provider: Rc<dyn crate::input::SyntaxContextProvider>,
        cx: &mut App,
    ) {
        struct TestLanguages(Rc<dyn crate::input::SyntaxContextProvider>);
        impl crate::input::LanguageProvider for TestLanguages {
            fn syntax_context_provider(
                &self,
                _: &str,
            ) -> Option<Rc<dyn crate::input::SyntaxContextProvider>> {
                Some(self.0.clone())
            }
        }
        crate::input::set_language_provider(Rc::new(TestLanguages(provider)), cx);
    }

    struct TestRoot<M: InputModeKind>(Entity<InputBaseState<M>>);

    impl<M: InputModeKind> Render for TestRoot<M> {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    struct InputView<M: InputModeKind> {
        input: Entity<InputBaseState<M>>,
        window_handle: gpui::WindowHandle<TestRoot<M>>,
    }

    /// Helper to open a state of one mode in a window for testing.
    impl<M: InputModeKind> InputView<M> {
        fn build_with(
            cx: &mut TestAppContext,
            make: impl FnOnce(&mut Window, &mut Context<InputBaseState<M>>) -> InputBaseState<M>
            + 'static,
        ) -> Self {
            let input_slot = std::rc::Rc::new(std::cell::RefCell::new(None));
            let window = cx.update(|cx| {
                cx.open_window(Default::default(), {
                    let input_slot = input_slot.clone();
                    move |window, cx| {
                        // Set up the theme first
                        cx.set_global(Theme::default());
                        // Initialize input keybindings
                        super::super::init(cx);

                        *input_slot.borrow_mut() = Some(cx.new(|cx| make(window, cx)));

                        cx.new(|_| TestRoot(input_slot.borrow().clone().unwrap()))
                    }
                })
            });
            let window = cx.foreground_executor().block_test(window).unwrap();
            let input = input_slot.take();

            Self {
                input: input.unwrap(),
                window_handle: window,
            }
        }
    }

    impl InputView<EditorMode> {
        /// An editor state, for the tests that exercise code-editor behavior.
        fn new(cx: &mut TestAppContext) -> Self {
            Self::build_editor(cx, |state| state)
        }

        fn build_editor(
            cx: &mut TestAppContext,
            f: impl FnOnce(InputBaseState<EditorMode>) -> InputBaseState<EditorMode> + 'static,
        ) -> Self {
            Self::build_with(cx, move |window, cx| {
                f(crate::input::EditorState::new(window, cx).language("sql"))
            })
        }
    }

    impl InputView<TextareaMode> {
        fn build_textarea(
            cx: &mut TestAppContext,
            f: impl FnOnce(InputBaseState<TextareaMode>) -> InputBaseState<TextareaMode> + 'static,
        ) -> Self {
            Self::build_with(cx, move |window, cx| {
                f(crate::input::TextareaState::new(window, cx))
            })
        }
    }

    impl InputView<InputMode> {
        /// A single-line state, the default these tests were written against.
        fn build(
            cx: &mut TestAppContext,
            f: impl FnOnce(InputBaseState<InputMode>) -> InputBaseState<InputMode> + 'static,
        ) -> Self {
            Self::build_with(cx, move |window, cx| {
                f(crate::input::InputState::new(window, cx))
            })
        }
    }

    /// Sends one trackpad packet straight to the input.
    fn swipe<M: InputModeKind>(
        view: &InputView<M>,
        cx: &mut VisualTestContext,
        dy: f32,
        phase: gpui::TouchPhase,
    ) {
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.on_scroll_wheel(
                    &ScrollEvent {
                        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(dy))),
                        touch_phase: phase,
                        ..Default::default()
                    },
                    window,
                    cx,
                )
            })
        });
    }

    fn long_text() -> String {
        (0..60)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[gpui::test]
    fn test_scroll_bounce_stretches_past_the_end_and_springs_back(cx: &mut TestAppContext) {
        use gpui::TouchPhase::{Ended, Moved, Started};

        let view = InputView::build_textarea(cx, |state| {
            state.scroll_bounce(true).default_value(long_text())
        });
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let drawn_at = |cx: &mut VisualTestContext| {
            view.input
                .read_with(cx, |state, _| state.last_bounds.unwrap().origin.y)
        };

        swipe(&view, &mut cx, -20., Started);
        swipe(&view, &mut cx, -100_000., Moved);
        let (end, stretch) = view.input.read_with(&cx, |state, _| {
            (state.scroll_handle.offset().y, state.overscroll.offset())
        });
        assert!(end < px(0.), "the text scrolled to its end");
        assert!(stretch < 0., "the rest stretched the edge: {stretch}");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let stretched_at = drawn_at(&mut cx);

        swipe(&view, &mut cx, 0., Ended);
        for _ in 0..120 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        view.input.read_with(&cx, |state, _| {
            assert_eq!(state.overscroll.offset(), 0., "the edge sprang back");
            assert_eq!(
                state.scroll_handle.offset().y,
                end,
                "scrolling stayed exact"
            );
        });
        let moved = (stretched_at - drawn_at(&mut cx)).as_f32();
        assert!(
            (moved - stretch).abs() < 0.001,
            "the stretch only moved where the text was drawn: {moved} vs {stretch}"
        );
    }

    /// Swipes far past the end of the text and returns where the text
    /// scrolled to and how far its edge stretched.
    fn swipe_past_the_end(
        view: &InputView<TextareaMode>,
        cx: &mut VisualTestContext,
    ) -> (Pixels, f32) {
        use gpui::TouchPhase::{Moved, Started};

        cx.update(|window, cx| window.draw(cx).clear(cx));
        swipe(view, cx, -20., Started);
        swipe(view, cx, -100_000., Moved);
        view.input.read_with(cx, |state, _| {
            (state.scroll_handle.offset().y, state.overscroll.offset())
        })
    }

    #[gpui::test]
    fn test_scroll_bounce_stays_put_under_reduced_motion(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let view = InputView::build_textarea(cx, |state| {
            state.scroll_bounce(true).default_value(long_text())
        });
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let (end, stretch) = swipe_past_the_end(&view, &mut cx);
        assert!(end < px(0.), "the text still scrolls");
        assert_eq!(stretch, 0., "the edge does not stretch");
    }

    #[gpui::test]
    fn test_scroll_bounce_follows_the_platform_by_default(cx: &mut TestAppContext) {
        let view = InputView::build_textarea(cx, |state| state.default_value(long_text()));
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let (end, stretch) = swipe_past_the_end(&view, &mut cx);
        assert!(end < px(0.), "the text scrolls");
        assert_eq!(
            stretch != 0.,
            crate::ScrollBounce::enabled_by_default(),
            "the edge stretches where the platform's scroll views do"
        );
    }

    #[gpui::test]
    fn test_scroll_bounce_leaves_text_that_fits(cx: &mut TestAppContext) {
        let view = InputView::build_textarea(cx, |state| {
            state.scroll_bounce(true).default_value("one line")
        });
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let (end, stretch) = swipe_past_the_end(&view, &mut cx);
        assert_eq!((end, stretch), (px(0.), 0.));
    }

    #[gpui::test]
    fn test_scroll_bounce_resets_when_replacement_text_fits(cx: &mut TestAppContext) {
        let view = InputView::build_textarea(cx, |state| {
            state.scroll_bounce(true).default_value(long_text())
        });
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let (_, stretch) = swipe_past_the_end(&view, &mut cx);
        assert!(stretch < 0.);
        cx.update(|window, cx| {
            view.input
                .update(cx, |state, cx| state.set_value("short", window, cx));
            window.draw(cx).clear(cx);
        });
        swipe(&view, &mut cx, 0., gpui::TouchPhase::Ended);
        view.input.read_with(&cx, |state, _| {
            assert_eq!(state.overscroll.offset(), 0.);
            assert_eq!(state.scroll_handle.offset().y, px(0.));
        });
    }

    #[gpui::test]
    fn test_scroll_bounce_releases_when_the_end_packet_is_horizontal(cx: &mut TestAppContext) {
        let view = InputView::build_textarea(cx, |state| {
            state.scroll_bounce(true).default_value(long_text())
        });
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let (_, stretch) = swipe_past_the_end(&view, &mut cx);
        assert!(stretch < 0.);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.on_scroll_wheel(
                    &ScrollEvent {
                        delta: gpui::ScrollDelta::Pixels(point(px(1.), px(0.))),
                        touch_phase: gpui::TouchPhase::Ended,
                        ..Default::default()
                    },
                    window,
                    cx,
                );
            });
        });
        for _ in 0..120 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        assert_eq!(
            view.input
                .read_with(&cx, |state, _| state.overscroll.offset()),
            0.
        );
    }

    #[gpui::test]
    fn test_scroll_bounce_ordinary_mouse_wheel_does_not_stretch(cx: &mut TestAppContext) {
        let view = InputView::build_textarea(cx, |state| {
            state.scroll_bounce(true).default_value(long_text())
        });
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            view.input.update(cx, |state, cx| {
                state.on_scroll_wheel(
                    &ScrollEvent {
                        delta: gpui::ScrollDelta::Lines(point(0., -100_000.)),
                        touch_phase: gpui::TouchPhase::Moved,
                        ..Default::default()
                    },
                    window,
                    cx,
                );
                assert!(state.scroll_handle.offset().y < px(0.));
                assert_eq!(state.overscroll.offset(), 0.);
            });
        });
    }

    #[gpui::test]
    fn test_scroll_bounce_new_wheel_input_interrupts_the_return(cx: &mut TestAppContext) {
        let view = InputView::build_textarea(cx, |state| {
            state.scroll_bounce(true).default_value(long_text())
        });
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let (end, stretch) = swipe_past_the_end(&view, &mut cx);
        assert!(stretch < 0.);
        swipe(&view, &mut cx, 0., gpui::TouchPhase::Ended);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            view.input.update(cx, |state, cx| {
                state.on_scroll_wheel(
                    &ScrollEvent {
                        delta: gpui::ScrollDelta::Lines(point(0., 2.)),
                        touch_phase: gpui::TouchPhase::Moved,
                        ..Default::default()
                    },
                    window,
                    cx,
                );
                assert!(state.scroll_handle.offset().y > end);
                assert_eq!(state.overscroll.offset(), 0.);
            });
        });
    }

    #[gpui::test]
    fn test_turning_scroll_bounce_off_drops_the_stretch(cx: &mut TestAppContext) {
        let view = InputView::build_textarea(cx, |state| {
            state.scroll_bounce(true).default_value(long_text())
        });
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let (_, stretch) = swipe_past_the_end(&view, &mut cx);
        assert!(stretch < 0., "the edge stretched: {stretch}");
        view.input
            .update(&mut cx, |state, cx| state.set_scroll_bounce(false, cx));
        assert_eq!(
            view.input
                .read_with(&cx, |state, _| state.overscroll.offset()),
            0.
        );
    }

    /// The frame is laid out by the application, which should not have to
    /// center a single line inside it.
    #[gpui::test]
    fn single_line_is_centered_in_a_taller_frame(cx: &mut TestAppContext) {
        struct Frame(Entity<InputBaseState<InputMode>>);
        impl Render for Frame {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                crate::input::InputBase::new("frame")
                    .h(px(60.))
                    .child(crate::input::Input::new(&self.0))
            }
        }

        cx.update(crate::init);
        let mut input = None;
        let window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            let state = cx.new(|cx| crate::input::InputState::new(window, cx).default_value("a"));
            input = Some(state.clone());
            Frame(state)
        });
        let input = input.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        input.read_with(&cx, |state, _| {
            let line = state.input_bounds;
            assert_eq!(line.center().y, px(30.), "line {line:?}");
        });
    }

    #[gpui::test]
    fn test_noop_scroll_notifies_diagnostic_dismissal(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        cx.update(crate::init);
        let mut input = None;
        let window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            input = Some(cx.new(|cx| crate::input::EditorState::new(window, cx)));
            gpui::EmptyView
        });
        let input = input.unwrap();
        input.update(cx, |state, cx| {
            state.input_bounds = Bounds::new(Point::default(), size(px(100.), px(20.)));
            state.scroll_size = size(px(100.), px(20.));
            state.present_diagnostic(crate::input::DiagnosticEntry::default(), cx);
        });
        let notifications = Rc::new(Cell::new(0));
        let count = notifications.clone();
        let _subscription =
            cx.update(|cx| cx.observe(&input, move |_, _| count.set(count.get() + 1)));

        window
            .update(cx, |_, window, cx| {
                input.update(cx, |state, cx| {
                    state.on_scroll_wheel(
                        &ScrollEvent {
                            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-40.))),
                            ..Default::default()
                        },
                        window,
                        cx,
                    );
                    assert_eq!(state.scroll_handle.offset(), Point::default());
                    assert!(state.diagnostic_popover().is_none());
                });
            })
            .unwrap();
        assert_eq!(
            notifications.get(),
            1,
            "clearing a diagnostic must notify even when scrolling is clamped"
        );
        window
            .update(cx, |_, window, cx| {
                input.update(cx, |state, cx| {
                    state.on_scroll_wheel(
                        &ScrollEvent {
                            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-40.))),
                            ..Default::default()
                        },
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        assert_eq!(notifications.get(), 1, "an unchanged input must stay quiet");
    }

    /// Replacing the text with one whose line numbers need another digit narrows the wrap width
    /// by that digit up front, so the next layout does not wrap the new text a second time.
    #[gpui::test]
    fn replacing_the_text_wraps_at_the_width_its_line_numbers_leave(cx: &mut TestAppContext) {
        struct Panel(Entity<crate::input::EditorState>);
        impl Render for Panel {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }
        cx.update(crate::init);
        let mut input = None;
        let window = cx.open_window(size(px(400.), px(300.)), |window, cx| {
            let state = cx.new(|cx| {
                crate::input::EditorState::new(window, cx)
                    .line_number(true)
                    .soft_wrap(true)
            });
            input = Some(state.clone());
            Panel(state)
        });
        cx.run_until_parked();
        let input = input.unwrap();
        let wrap_width = |cx: &mut TestAppContext| {
            input.read_with(cx, |state, _| state.display_map.wrap_width())
        };
        let three_digits = wrap_width(cx).expect("a soft wrapped editor has a wrap width");

        let predicted = window
            .update(cx, |_, window, cx| {
                input.update(cx, |state, cx| {
                    state.set_value("line\n".repeat(1_000), window, cx);
                    state.display_map.wrap_width()
                })
            })
            .unwrap()
            .unwrap();
        assert!(
            predicted < three_digits,
            "a fourth digit must narrow the text"
        );
        cx.run_until_parked();
        assert_eq!(
            wrap_width(cx),
            Some(predicted),
            "the layout must keep the width the text was wrapped at"
        );
    }

    /// Hover must reach the whole visible editor after scrolling, not only
    /// the part that overlaps the unscrolled text bounds.
    #[gpui::test]
    fn test_hover_reaches_bottom_of_scrolled_editor(cx: &mut TestAppContext) {
        use crate::input::{Diagnostic, Position};
        struct Frame(Entity<crate::input::EditorState>);
        impl Render for Frame {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                crate::input::InputBase::new("frame")
                    .h(px(100.))
                    .child(crate::input::Editor::new(&self.0))
            }
        }

        cx.update(crate::init);
        let text = (0..100).map(|i| format!("line {i}\n")).collect::<String>();
        let mut input = None;
        let window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            let state = cx.new(|cx| crate::input::EditorState::new(window, cx).default_value(text));
            input = Some(state.clone());
            Frame(state)
        });
        let input = input.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        input.update(&mut cx, |state, _| {
            state.diagnostics_mut().unwrap().push(Diagnostic::new(
                Position::new(0, 0)..Position::new(100, 0),
                "everywhere",
            ));
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.on_scroll_wheel(
                    &ScrollEvent {
                        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-400.))),
                        ..Default::default()
                    },
                    window,
                    cx,
                );
            })
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let bounds = input.read_with(&cx, |state, _| state.input_bounds);
        cx.simulate_mouse_move(
            point(bounds.center().x, bounds.bottom() - px(5.)),
            None,
            gpui::Modifiers::default(),
        );
        assert!(
            input.read_with(&cx, |state, _| state.diagnostic_popover().is_some()),
            "no hover at the bottom of a scrolled editor, bounds {bounds:?}"
        );
    }

    #[gpui::test]
    fn test_cursor_layout_consumer_updates_after_selection(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};
        struct Panel {
            input: Entity<crate::input::EditorState>,
            observed: Rc<Cell<Option<(Bounds<Pixels>, Pixels)>>>,
        }
        impl Render for Panel {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.observed.set(self.input.read(cx).cursor_layout());
                div().size_full().child(self.input.clone())
            }
        }
        struct Root(Entity<Panel>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(
                    self.0
                        .clone()
                        .cached(gpui::StyleRefinement::default().size_full()),
                )
            }
        }
        cx.update(crate::init);
        let observed = Rc::new(Cell::new(None));
        let mut input = None;
        let window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            let state = cx.new(|cx| {
                let mut state = crate::input::EditorState::new(window, cx);
                state.set_value("abcdefgh", window, cx);
                state
            });
            input = Some(state.clone());
            Root(cx.new(|_| Panel {
                input: state,
                observed: observed.clone(),
            }))
        });
        cx.run_until_parked();
        let input = input.unwrap();
        let before = input.read_with(cx, |state, _| state.cursor_layout());
        // The caret geometry only exists once the input has painted, and a
        // notify sent from inside a draw marks the view dirty without asking
        // for another frame, so the consumer reads the geometry on the next
        // invalidation rather than during the paint that produced it.
        input.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(observed.get(), before);
        window
            .update(cx, |_, _, cx| {
                input.update(cx, |state, cx| state.select_to_with_affinity(3, false, cx));
            })
            .unwrap();
        cx.run_until_parked();
        window.update(cx, |_, _, cx| cx.notify()).unwrap();
        let after = input.read_with(cx, |state, _| state.cursor_layout());
        assert_ne!(after, before, "the caret must actually move");
        assert_eq!(
            observed.get(),
            after,
            "render consumers must receive the newly painted caret geometry"
        );
    }

    #[gpui::test]
    fn test_input_scroll_offset_notifies_only_on_change(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        cx.update(crate::init);
        let mut input = None;
        let _window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            input = Some(cx.new(|cx| crate::input::InputState::new(window, cx)));
            gpui::EmptyView
        });
        let input = input.unwrap();
        let notifications = Rc::new(Cell::new(0));
        let count = notifications.clone();
        let _subscription =
            cx.update(|cx| cx.observe(&input, move |_, _| count.set(count.get() + 1)));

        input.update(cx, |state, _| {
            state.input_bounds = Bounds::new(Point::default(), size(px(100.), px(20.)));
            state.scroll_size = size(px(300.), px(20.));
        });
        for target in [
            None,
            Some(point(px(0.), px(0.))),
            Some(point(px(20.), px(50.))),
        ] {
            input.update(cx, |state, cx| state.update_scroll_offset(target, cx));
            assert_eq!(
                notifications.get(),
                0,
                "an unchanged clamped offset must stay quiet"
            );
        }
        input.update(cx, |state, cx| {
            state.update_scroll_offset(Some(point(px(-40.), px(0.))), cx);
            assert_eq!(state.scroll_handle.offset(), point(px(-40.), px(0.)));
        });
        assert_eq!(notifications.get(), 1, "a scroll must notify");
        input.update(cx, |state, cx| {
            state.update_scroll_offset(Some(point(px(-400.), px(50.))), cx);
            assert_eq!(state.scroll_handle.offset(), point(px(-200.), px(0.)));
        });
        assert_eq!(notifications.get(), 2);
        input.update(cx, |state, cx| {
            state.update_scroll_offset(Some(point(px(-500.), px(0.))), cx);
        });
        assert_eq!(
            notifications.get(),
            2,
            "clamping to the current offset must stay quiet"
        );
        input.update(cx, |state, cx| {
            state.scroll_size.width = px(110.);
            state.update_scroll_offset(None, cx);
            assert_eq!(state.scroll_handle.offset(), point(px(-10.), px(0.)));
        });
        assert_eq!(
            notifications.get(),
            3,
            "a smaller scroll range must clamp and notify"
        );
    }

    #[gpui::test]
    fn test_set_line_number_notifies_only_on_change(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        cx.update(crate::init);
        let mut input = None;
        let window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            input = Some(cx.new(|cx| crate::input::EditorState::new(window, cx)));
            gpui::EmptyView
        });
        let input = input.unwrap();
        let shown = input.read_with(cx, |state, _| state.mode.line_number());
        let notifications = Rc::new(Cell::new(0));
        let count = notifications.clone();
        let _subscription =
            cx.update(|cx| cx.observe(&input, move |_, _| count.set(count.get() + 1)));

        window
            .update(cx, |_, window, cx| {
                input.update(cx, |state, cx| state.set_line_number(shown, window, cx))
            })
            .unwrap();
        assert_eq!(notifications.get(), 0);

        window
            .update(cx, |_, window, cx| {
                input.update(cx, |state, cx| state.set_line_number(!shown, window, cx))
            })
            .unwrap();
        assert_eq!(notifications.get(), 1);
        assert_eq!(
            input.read_with(cx, |state, _| state.mode.line_number()),
            !shown
        );
    }

    #[gpui::test]
    fn test_set_value_on_unfocused_input_stays_quiet(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        cx.update(crate::init);
        let mut input = None;
        let window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            input = Some(cx.new(|cx| crate::input::InputState::new(window, cx)));
            gpui::EmptyView
        });
        let input = input.unwrap();
        cx.run_until_parked();

        let notifications = Rc::new(Cell::new(0));
        let count = notifications.clone();
        let _subscription =
            cx.update(|cx| cx.observe(&input, move |_, _| count.set(count.get() + 1)));
        cx.run_until_parked();

        // Seeding a form is a write, so it notifies once. The input is not
        // focused and draws no caret, so nothing may notify after that.
        window
            .update(cx, |_, window, cx| {
                input.update(cx, |state, cx| state.set_value("seeded", window, cx));
            })
            .unwrap();
        cx.run_until_parked();
        let settled = notifications.get();

        cx.executor()
            .advance_clock(std::time::Duration::from_secs(3));
        cx.run_until_parked();

        assert_eq!(
            notifications.get(),
            settled,
            "an unfocused input is blinking, and every blink repaints the view it is in"
        );
    }

    #[gpui::test]
    fn test_input_does_not_invalidate_cached_parent_during_paint(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        struct Panel {
            input: Entity<crate::input::InputState>,
            renders: Rc<Cell<usize>>,
        }
        impl Render for Panel {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                div().size_full().child(self.input.clone())
            }
        }
        struct Root(Entity<Panel>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(
                    self.0
                        .clone()
                        .cached(gpui::StyleRefinement::default().size_full()),
                )
            }
        }

        cx.update(crate::init);
        let renders = Rc::new(Cell::new(0));
        let mut input = None;
        let window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            let state = cx.new(|cx| crate::input::InputState::new(window, cx));
            input = Some(state.clone());
            Root(cx.new(|_| Panel {
                input: state,
                renders: renders.clone(),
            }))
        });
        cx.run_until_parked();
        let before = renders.get();
        assert!(before > 0);
        for _ in 0..60 {
            window.update(cx, |_, _, cx| cx.notify()).unwrap();
        }
        assert_eq!(
            renders.get(),
            before,
            "an idle input must not invalidate its cached parent"
        );

        let input = input.unwrap();
        window
            .update(cx, |_, window, cx| {
                input.update(cx, |state, cx| state.set_value("changed", window, cx));
            })
            .unwrap();
        assert!(
            renders.get() > before,
            "text changes must invalidate the parent"
        );
        // The first paint reports the changed text extent to layout consumers.
        window.update(cx, |_, _, cx| cx.notify()).unwrap();
        let before = renders.get();
        for _ in 0..60 {
            window.update(cx, |_, _, cx| cx.notify()).unwrap();
        }
        assert_eq!(renders.get(), before, "the edited input must settle again");

        cx.simulate_window_resize(window.into(), size(px(240.), px(100.)));
        cx.run_until_parked();
        assert!(renders.get() > before, "resizing must invalidate layout");
    }

    #[gpui::test]
    fn textarea_cursor_treats_crlf_as_one_newline(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                for original in ["\r\nlast", "\u{feff}first\r\nlast\n", "first\nlast\r\n"] {
                    state.set_value(original, window, cx);
                    let newline = original.find('\n').unwrap();
                    let end = if original.as_bytes()[newline.saturating_sub(1)] == b'\r' {
                        newline - 1
                    } else {
                        newline
                    };
                    state.end(&MoveEnd, window, cx);
                    assert_eq!(state.cursor(), end);
                    state.right(&MoveRight, window, cx);
                    assert_eq!(state.cursor(), newline + 1);
                    state.left(&MoveLeft, window, cx);
                    assert_eq!(state.cursor(), end);
                    state.select_to_end_of_line(&SelectToEndOfLine, window, cx);
                    assert_eq!(state.selected_range(), end..end);
                    state.move_to_end(&MoveToEnd, window, cx);
                    assert_eq!(state.cursor(), original.len());
                    state.move_to_start(&MoveToStart, window, cx);
                    assert_eq!(state.cursor(), 0);
                    assert_eq!(state.value().as_bytes(), original.as_bytes());
                }
                // A lone CR is an ordinary character; it must not skip its neighbour.
                state.set_value("a\rb", window, cx);
                state.right(&MoveRight, window, cx);
                assert_eq!(state.cursor(), 1);
                state.right(&MoveRight, window, cx);
                assert_eq!(state.cursor(), 2);
            })
        });
    }

    #[gpui::test]
    fn only_a_multi_line_input_paints_scrollbars(cx: &mut TestAppContext) {
        cx.update(crate::init);

        // A single-line input keeps its caret in view by moving its own offset;
        // it has no viewport to drag, so a scrollbar in a text field is a
        // control that does not exist.
        let single = InputView::build(cx, |state| state);
        single
            .input
            .update(cx, |state, _| assert!(!state.shows_scrollbar()));

        let multi = InputView::build_textarea(cx, |state| state);
        multi
            .input
            .update(cx, |state, _| assert!(state.shows_scrollbar()));
    }

    #[gpui::test]
    fn context_menu_handler_is_deferred_and_respects_disabled(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};
        cx.update(crate::init);
        let input_view = InputView::new(cx);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;
        let calls = Rc::new(Cell::new(0usize));
        let items = Rc::new(Cell::new(0usize));
        let menu_focus = cx.update(|_, cx| cx.focus_handle());

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                let calls2 = calls.clone();
                let items2 = items.clone();
                let menu_focus = menu_focus.clone();
                state.on_context_menu(Rc::new(move |menu, _, _, window, cx| {
                    calls2.set(calls2.get() + 1);
                    items2.set(menu.items.len());
                    menu_focus.focus(window, cx);
                }));
                state.handle_right_click_menu(point(px(0.), px(0.)), 0, None, window, cx);
            })
        });
        assert_eq!(calls.get(), 1);
        assert_eq!(items.get(), 0);
        input.read_with(&cx, |state, _| {
            assert_eq!(
                state
                    .selection_focus
                    .as_ref()
                    .and_then(WeakFocusHandle::upgrade)
                    .as_ref(),
                Some(&menu_focus),
                "the menu callback must retain selection without reborrowing its input"
            );
        });

        // A custom handler may keep using the same, already-focused menu.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.handle_right_click_menu(point(px(0.), px(0.)), 0, None, window, cx);
            });
        });
        assert_eq!(calls.get(), 2);
        cx.update(|window, cx| {
            assert!(input.read(cx).has_selection_focus(window, cx));
        });

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.disabled = true;
                state.handle_right_click_menu(point(px(0.), px(0.)), 0, None, window, cx);
            })
        });
        assert_eq!(calls.get(), 2);
    }

    #[gpui::test]
    fn context_menu_handler_can_read_its_input(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};
        cx.update(crate::init);
        let input_view = InputView::new(cx);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;
        let cursor = Rc::new(Cell::new(None));

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("hello", window, cx);
                let weak = cx.weak_entity();
                let cursor = cursor.clone();
                state.on_context_menu(Rc::new(move |_, _, _, _, cx| {
                    cursor.set(weak.upgrade().map(|input| input.read(cx).cursor()));
                }));
                state.handle_right_click_menu(point(px(0.), px(0.)), 2, None, window, cx);
            })
        });
        assert_eq!(cursor.get(), Some(2));
    }

    #[gpui::test]
    fn context_menu_handler_can_read_the_offset_under_the_pointer(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};
        cx.update(crate::init);
        let input_view = InputView::new(cx);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;
        let seen = Rc::new(Cell::new(None));

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("hello world", window, cx);
                assert_eq!(state.context_menu_offset(), None);
                state.select_all(window, cx);
                let weak = cx.weak_entity();
                let seen = seen.clone();
                state.on_context_menu(Rc::new(move |_, _, _, _, cx| {
                    seen.set(weak.upgrade().map(|input| {
                        let input = input.read(cx);
                        (input.cursor(), input.context_menu_offset())
                    }));
                }));
                // A right-click inside the selection keeps the cursor at its end.
                state.handle_right_click_menu(point(px(0.), px(0.)), 2, None, window, cx);
            })
        });
        assert_eq!(seen.get(), Some((11, Some(2))));
    }

    #[gpui::test]
    fn show_context_menu_opens_below_the_caret_and_keeps_the_selection(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};
        cx.update(crate::init);
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;
        let opened = Rc::new(Cell::new(None));

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                // Nothing to show yet: the key goes on to an enclosing menu.
                assert!(!state.show_context_menu(window, cx));

                let opened = opened.clone();
                state.on_context_menu(Rc::new(move |_, capabilities, position, _, _| {
                    opened.set(Some((position, capabilities.has_selection())));
                }));
                state.set_value("one\ntwo three", window, cx);
                state.focus(window, cx);
                state.set_selected_range(8..13, cx);
            })
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let caret = cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                assert!(state.show_context_menu(window, cx));
                state.prepaint_caret_geometry().expect("caret laid out")
            })
        });
        cx.run_until_parked();

        let (position, has_selection) = opened.get().expect("the menu handler ran");
        assert_eq!(position.x, caret.cursor_bounds().left());
        assert_eq!(
            position.y,
            caret.cursor_bounds().top() + caret.scroll_offset().y + caret.line_height()
        );
        assert!(has_selection, "the menu must offer Cut and Copy");
        input.read_with(&cx, |state, _| {
            assert_eq!(state.selected_range(), 8..13);
            assert_eq!(state.context_menu_offset(), Some(13));
            assert_eq!(state.context_menu_hit(), None);
        });

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_context_menu_enabled(false);
                assert!(!state.show_context_menu(window, cx));
                state.set_context_menu_enabled(true);
                state.disabled = true;
                assert!(!state.show_context_menu(window, cx));
            })
        });
    }

    #[gpui::test]
    fn test_readonly_shows_a_caret_in_a_code_editor_only(cx: &mut TestAppContext) {
        fn check<M: InputModeKind>(
            view: InputView<M>,
            shown_when_readonly: bool,
            cx: &mut TestAppContext,
        ) {
            let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
            cx.update(|window, cx| {
                window.activate_window();
                view.input.update(cx, |state, cx| {
                    state.set_value("hello", window, cx);
                    state.focus(window, cx);
                });
            });
            cx.run_until_parked();

            for (readonly, shown) in [(false, true), (true, shown_when_readonly), (false, true)] {
                cx.update(|window, cx| {
                    view.input.update(cx, |state, cx| {
                        state.set_readonly(readonly, cx);
                        assert_eq!(state.show_cursor(window, cx), shown, "readonly: {readonly}");
                        // The text can be selected and copied either way.
                        state.select_all(window, cx);
                        assert_eq!(state.selected_text().to_string(), "hello");
                    });
                });
            }
        }

        check(InputView::build(cx, |state| state), false, cx);
        check(InputView::build_textarea(cx, |state| state), false, cx);
        check(InputView::build_editor(cx, |state| state), true, cx);
    }

    #[gpui::test]
    fn test_readonly_rejects_user_edits_only(cx: &mut TestAppContext) {
        let input_view = InputView::new(cx);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("hello", window, cx);
                state.set_readonly(true, cx);
            });
        });

        cx.update(|_, cx| {
            input.read_with(cx, |state, _| {
                assert!(!state.is_editable());
                assert!(!state.is_replaceable());
            });
        });

        // Typing (and IME) goes through the input handler, it must be rejected.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, " world", window, cx);
                state.replace_and_mark_text_in_range(None, "あ", None, window, cx);
            });
        });
        cx.update(|_, cx| {
            input.read_with(cx, |state, _| assert_eq!(state.value(), "hello"));
        });

        // The programmatic APIs are not limited by the readonly mode.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.insert(" world", window, cx);
                state.set_value("changed", window, cx);
            });
        });
        cx.update(|_, cx| {
            input.read_with(cx, |state, _| assert_eq!(state.value(), "changed"));
        });

        // And the user can edit again after leaving the readonly mode.
        // The caret is at the start, because `set_value` has reset the selection.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_readonly(false, cx);
                state.replace_text_in_range(None, "!", window, cx);
            });
        });
        cx.update(|_, cx| {
            input.read_with(cx, |state, _| {
                assert!(state.is_editable());
                assert_eq!(state.value(), "!changed");
            });
        });
    }

    /// Regression test: editing at a caret that sits far outside the viewport
    /// must reveal it in one frame. The cursor-follow in `layout_cursors` runs
    /// only on the frame the selection changes, so its old one-line step left
    /// the caret offscreen after typing at the end of a long paste.
    #[gpui::test]
    fn test_edit_reveals_far_offscreen_caret(cx: &mut TestAppContext) {
        let mut input = None;
        let window = cx.open_window(size(px(720.), px(400.)), |window, cx| {
            cx.set_global(Theme::default());
            super::super::init(cx);
            let state = cx.new(|cx| crate::input::TextareaState::new(window, cx).auto_grow(1, 6));
            input = Some(state.clone());
            TestRoot(state)
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let input = input.unwrap();

        let text: String = (1..=100)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value(text, window, cx);
                let end = state.text.len();
                state.set_selection(end, end);
            });
        });
        cx.run_until_parked();

        // The user scrolled back to the top to read the pasted text.
        cx.update(|_, cx| {
            input.update(cx, |state, cx| {
                state.scroll_handle.set_offset(point(px(0.), px(0.)));
                cx.notify();
            });
        });
        cx.run_until_parked();

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "X", window, cx);
            });
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            input.read_with(cx, |state, _| {
                assert!(state.value().ends_with("line 100X"));
                let (caret, _) = state.cursor_layout().expect("caret painted");
                let viewport = state.input_bounds();
                let scroll_y = state.scroll_handle.offset().y;
                let top = caret.origin.y + scroll_y - viewport.origin.y;
                assert!(
                    top >= px(0.) && top + caret.size.height <= viewport.size.height,
                    "caret top {top:?} outside viewport height {:?} (scroll {scroll_y:?})",
                    viewport.size.height,
                );
            });
        });
    }

    /// Regression test: changing the auto-grow limits keeps the rows fitted to
    /// the text. `set_auto_grow` used to start over at `min_rows`, and the rows
    /// were counted again only on the next edit or wrap width change.
    #[gpui::test]
    fn test_set_auto_grow_keeps_rows_fitted(cx: &mut TestAppContext) {
        let mut input = None;
        let window = cx.open_window(size(px(720.), px(400.)), |window, cx| {
            cx.set_global(Theme::default());
            super::super::init(cx);
            let state = cx.new(|cx| crate::input::TextareaState::new(window, cx).auto_grow(1, 10));
            input = Some(state.clone());
            TestRoot(state)
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let input = input.unwrap();

        let text: String = (1..=8)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| state.set_value(text, window, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| input.read_with(cx, |state, _| assert_eq!(state.mode.rows(), 8)));

        // A larger maximum keeps all eight rows.
        cx.update(|_, cx| input.update(cx, |state, cx| state.set_auto_grow(1, 12, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| input.read_with(cx, |state, _| assert_eq!(state.mode.rows(), 8)));

        // A smaller maximum caps them.
        cx.update(|_, cx| input.update(cx, |state, cx| state.set_auto_grow(1, 4, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| input.read_with(cx, |state, _| assert_eq!(state.mode.rows(), 4)));
    }

    /// Regression test: `scroll_to` at end-of-buffer must produce a deferred
    /// scroll target within the safe scroll range, so the painted frame
    /// matches what `update_scroll_offset` persists (no jitter). A small
    /// `cursor_surrounding_lines` override used to mismatch the hardcoded
    /// 3-line edge clearance in `scroll_to`, overshooting `safe_y_min`.
    #[gpui::test]
    fn test_scroll_to_eob_does_not_overshoot_safe_range(cx: &mut TestAppContext) {
        let input_view = InputView::new(cx);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        // JetBrains-style: 1 trailing empty row + 1-line cursor surrounding.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_scroll_beyond_last_line(Some(1), window, cx);
                state.set_cursor_surrounding_lines(Some(1), window, cx);
                let text: String = (1..=50)
                    .map(|i| format!("line {i}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                state.set_value(text, window, cx);
            });
        });
        cx.run_until_parked();

        // Sanity: paint populated `scroll_size` and `input_bounds` — without
        // these, `safe_y_min` below collapses to 0 and the assertion is vacuous.
        cx.update(|_, cx| {
            input.read_with(cx, |state, _| {
                assert!(
                    state.scroll_size.height > px(0.),
                    "scroll_size not populated by initial paint"
                );
                assert!(
                    state.input_bounds.size.height > px(0.),
                    "input_bounds not populated by initial paint"
                );
            });
        });

        // Move cursor to end with downward direction — same code path as a
        // `Down` keystroke at EOB. `scroll_to` runs synchronously inside
        // `move_to`; inspect `deferred_scroll_offset` in the same closure
        // before the next paint consumes and clears it.
        cx.update(|_, cx| {
            input.update(cx, |state, cx| {
                let end = state.text.len();
                state.move_to(end, Some(MoveDirection::Down), cx);

                let deferred = state
                    .deferred_scroll_offset
                    .expect("scroll_to should populate deferred_scroll_offset");
                let safe_y_min =
                    (-state.scroll_size.height + state.input_bounds.size.height).min(px(0.));

                assert!(
                    deferred.y >= safe_y_min,
                    "deferred_scroll_offset.y = {:?} below safe_y_min = {:?} \
                     — paint would jitter (Bug C regression)",
                    deferred.y,
                    safe_y_min,
                );
            });
        });
    }

    #[gpui::test]
    fn test_next_search_match_reveals_with_padding_after_manual_scroll(cx: &mut TestAppContext) {
        assert_search_reveals_with_padding_after_manual_scroll(false, cx);
    }

    #[gpui::test]
    fn test_previous_search_match_reveals_with_padding_after_manual_scroll(
        cx: &mut TestAppContext,
    ) {
        assert_search_reveals_with_padding_after_manual_scroll(true, cx);
    }

    fn assert_search_reveals_with_padding_after_manual_scroll(
        previous: bool,
        cx: &mut TestAppContext,
    ) {
        let input_view = InputView::new(cx);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;
        let text = (0..160)
            .map(|row| {
                if matches!(row, 20 | 60 | 100) {
                    format!("match on row {row}")
                } else {
                    format!("line {row}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let start = text.match_indices("match").nth(1).unwrap().0;
        let expected_match = start..start + "match".len();
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_cursor_surrounding_lines(Some(3), window, cx);
                state.set_value(text, window, cx);
                state.set_search_query("match", true, cx);
                if previous {
                    state.search_session.matcher.next();
                    state.search_session.matcher.next();
                }
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            input.update(cx, |state, cx| {
                let line_height = state.last_layout.as_ref().unwrap().line_height;
                let y = if previous { px(0.) } else { -line_height * 80. };
                state.set_scroll_offset(point(px(0.), y), cx);
            });
        });
        cx.run_until_parked();
        input.read_with(&cx, |state, _| {
            let visible = state.visible_row_range().unwrap();
            if previous {
                assert!(visible.end <= 60, "target must be below the viewport");
            } else {
                assert!(visible.start > 60, "target must be above the viewport");
            }
        });
        cx.update(|_, cx| {
            input.update(cx, |state, cx| {
                let range = if previous {
                    state.previous_search_match(cx)
                } else {
                    state.next_search_match(cx)
                };
                assert_eq!(range, Some(expected_match));
                assert_eq!(state.search_session.matcher.label(), "2/3");
            });
        });
        cx.run_until_parked();
        input.read_with(&cx, |state, _| {
            assert!(state.visible_row_range().unwrap().contains(&60));
            let line_height = state.last_layout.as_ref().unwrap().line_height;
            let target_y = line_height * 60. + state.scroll_handle.offset().y;
            // Three lines of edge clearance include the matched line itself.
            assert!(target_y >= line_height * 2. - px(0.1));
            assert!(
                target_y + line_height * 3.
                    <= state.last_bounds.as_ref().unwrap().size.height + px(0.1),
                "search must preserve the configured surrounding-line padding"
            );
        });
    }

    /// A host that wants the search shortcut for its own search UI.
    struct SearchHost {
        editor: Entity<InputBaseState<EditorMode>>,
        search_requests: Rc<Cell<usize>>,
    }

    impl Render for SearchHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let search_requests = self.search_requests.clone();
            div()
                .size_full()
                .on_action(cx.listener(move |_, _: &Search, _, _| {
                    search_requests.set(search_requests.get() + 1);
                }))
                .child(self.editor.clone())
        }
    }

    /// Opens an editor inside [`SearchHost`], focused, and presses the search
    /// shortcut once. Returns the editor and the host's request count.
    fn press_search_shortcut(
        cx: &mut TestAppContext,
        searchable: bool,
    ) -> (Entity<InputBaseState<EditorMode>>, Rc<Cell<usize>>) {
        let search_requests = Rc::new(Cell::new(0));
        let editor_slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), {
                let editor_slot = editor_slot.clone();
                let search_requests = search_requests.clone();
                move |window, cx| {
                    cx.set_global(Theme::default());
                    super::super::init(cx);
                    let state = cx.new(|cx| {
                        crate::input::EditorState::new(window, cx).searchable(searchable)
                    });
                    *editor_slot.borrow_mut() = Some(state.clone());
                    cx.new(|_| SearchHost {
                        editor: state,
                        search_requests: search_requests.clone(),
                    })
                }
            })
        });
        let window = cx.foreground_executor().block_test(window).unwrap();
        let editor = editor_slot.take();
        let editor = editor.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| state.focus(window, cx));
        });
        cx.run_until_parked();
        #[cfg(target_os = "macos")]
        cx.simulate_keystrokes("cmd-f");
        #[cfg(not(target_os = "macos"))]
        cx.simulate_keystrokes("ctrl-f");
        cx.run_until_parked();
        (editor, search_requests)
    }

    #[gpui::test]
    fn test_search_shortcut_reaches_the_host_when_not_searchable(cx: &mut TestAppContext) {
        let (editor, search_requests) = press_search_shortcut(cx, false);
        assert_eq!(search_requests.get(), 1);
        editor.read_with(cx, |state, _| {
            assert!(!state.search_session().open);
            assert!(!state.search_session().is_active());
        });
    }

    #[gpui::test]
    fn test_search_shortcut_opens_the_panel_when_searchable(cx: &mut TestAppContext) {
        let (editor, search_requests) = press_search_shortcut(cx, true);
        assert_eq!(search_requests.get(), 0);
        editor.read_with(cx, |state, _| {
            assert!(state.search_session().open);
            assert!(state.search_session().is_active());
        });
    }

    #[gpui::test]
    fn replace_in_one_line_moves_past_only_the_text_inserted(cx: &mut TestAppContext) {
        let view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                for (regex, query, replacement) in [(false, "a", "A\r\n"), (true, "(a)", "$1\t\n")]
                {
                    state.set_value("a a a", window, cx);
                    state.set_search_regex(regex, cx);
                    state.set_search_query(query, true, cx);
                    for next in [1, 2, 0] {
                        assert!(state.replace_current_search_match(replacement, window, cx));
                        assert_eq!(state.search_session().matcher.current(), Some(next));
                    }
                    assert_eq!(
                        state.text().to_string(),
                        if regex { "a a a" } else { "A A A" }
                    );
                }
            });
        });
    }

    #[gpui::test]
    fn replace_moves_on_when_the_field_refuses_an_edit(cx: &mut TestAppContext) {
        let view = InputView::build(cx, |state| state.validate(|text, _| !text.contains('x')));
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_value("a a a", window, cx);
                state.set_search_query("a", false, cx);
                for next in [1, 2, 0] {
                    assert!(state.replace_current_search_match("x", window, cx));
                    assert_eq!(state.text().to_string(), "a a a");
                    assert_eq!(state.search_session().matcher.current(), Some(next));
                }
            });
        });
    }

    #[gpui::test]
    fn test_replace_moves_past_a_replacement_that_matches(cx: &mut TestAppContext) {
        let input_view = InputView::<EditorMode>::new(cx);
        let input = input_view.input;
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);

        for (replacement, steps) in [
            ("Foo", ["Foo foo foo", "Foo Foo foo", "Foo Foo Foo"]),
            (
                "foobar",
                [
                    "foobar foo foo",
                    "foobar foobar foo",
                    "foobar foobar foobar",
                ],
            ),
        ] {
            cx.update(|window, cx| {
                input.update(cx, |state, cx| {
                    state.set_value("foo foo foo", window, cx);
                    state.set_search_query("foo", true, cx);
                    for (ix, step) in steps.into_iter().enumerate() {
                        assert_eq!(state.search_session().matcher.current(), Some(ix));
                        assert!(state.replace_current_search_match(replacement, window, cx));
                        assert_eq!(state.text().to_string(), step);
                    }
                    // Past the last match, the search is back at the first.
                    assert_eq!(state.search_session().matcher.current(), Some(0));
                });
            });
        }
    }

    #[gpui::test]
    fn test_replace_all_edits_only_the_matches(cx: &mut TestAppContext) {
        use crate::input::FoldRange;

        let input_view = InputView::<EditorMode>::new(cx);
        let input = input_view.input;
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                let text = "foo\nb {\n  c\n}\nfoo foo\nlast";
                state.set_value(text, window, cx);
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(1, 3)], cx);
                assert!(state.set_folded(1, true, cx));
                let last = text.find("last").unwrap();
                state.set_selected_range(last..last, cx);

                state.set_search_query("foo", true, cx);
                assert_eq!(state.replace_all_search_matches("quux", window, cx), 3);

                let replaced = "quux\nb {\n  c\n}\nquux quux\nlast";
                assert_eq!(state.text().to_string(), replaced);
                let folded = |state: &InputBaseState<EditorMode>| {
                    let folds = state.display_map.folded_ranges().iter();
                    folds.map(|fold| fold.start_line).collect::<Vec<_>>()
                };
                assert_eq!(folded(state), [1]);
                let last = replaced.find("last").unwrap();
                assert_eq!(state.selected_range(), last..last);

                state.undo(&Undo, window, cx);
                assert_eq!(state.text().to_string(), text);
                assert_eq!(folded(state), [1]);
                state.redo(&Redo, window, cx);
                assert_eq!(state.text().to_string(), replaced);
            });
        });
    }

    #[gpui::test]
    fn dense_replace_all_keeps_the_fold_between_matches_through_undo(cx: &mut TestAppContext) {
        use crate::input::FoldRange;

        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let side = "x 命中\r\n".repeat(40);
        let text = format!("before\r\n{side}b {{\r\n  c\r\n}}\r\n{side}after");
        let expected = text.replace("命中", "a\r\nb");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_value(text.as_str(), window, cx);
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(41, 43)], cx);
                assert!(state.set_folded(41, true, cx));
                let at = text.find("after").unwrap();
                state.set_selected_range(at..at, cx);
            });
            window.draw(cx).clear(cx);
            view.input.update(cx, |state, cx| {
                let check = |state: &InputBaseState<EditorMode>, value: &str, row: usize| {
                    assert_eq!(state.text().to_string(), value);
                    assert_eq!(state.display_map.wrap_row_count(), state.text().lines_len());
                    assert_eq!(
                        state.display_map.folded_ranges(),
                        &[FoldRange::new(row, row + 2)]
                    );
                    let at = value.find("after").unwrap();
                    assert_eq!(state.selected_range(), at..at);
                };
                state.set_search_query("命中", false, cx);
                assert_eq!(state.replace_all_search_matches("a\r\nb", window, cx), 80);
                assert_eq!(state.last_input_edits.len(), 80);
                check(state, &expected, 81);
                state.undo(&Undo, window, cx);
                check(state, &text, 41);
                state.redo(&Redo, window, cx);
                check(state, &expected, 81);
            });
        });
    }

    #[gpui::test]
    fn test_regex_search_replaces_each_match_once(cx: &mut TestAppContext) {
        let input_view = InputView::<EditorMode>::new(cx);
        let input = input_view.input;
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("a1 b2 a3", window, cx);
                state.set_search_query(r"([a-z])\d", true, cx);
                state.set_search_regex(true, cx);
                // The replacement is a match of its own, which is not replaced
                // again. It is shorter than its template, and the next match is
                // still found right after it.
                for (ix, step) in ["a0 b2 a3", "a0 b0 a3", "a0 b0 a0"].into_iter().enumerate() {
                    assert_eq!(state.search_session().matcher.current(), Some(ix));
                    assert!(state.replace_current_search_match("${1}0", window, cx));
                    assert_eq!(state.text().to_string(), step);
                }

                state.set_value("one\r\n\r\ntwo\r\n", window, cx);
                state.set_search_query("^.*$", true, cx);
                assert_eq!(state.replace_all_search_matches("<$0>", window, cx), 2);
                assert_eq!(state.text().to_string(), "<one>\r\n\r\n<two>\r\n");

                // A pattern that matches no characters has nothing to replace.
                state.set_search_query("^", true, cx);
                assert!(!state.replace_current_search_match("> ", window, cx));
                assert_eq!(state.replace_all_search_matches("> ", window, cx), 0);
                assert_eq!(state.text().to_string(), "<one>\r\n\r\n<two>\r\n");
            });
        });
    }

    /// Replace the matches one by one and then all at once, which have to agree.
    fn check_replacement<M: InputModeKind>(
        state: &mut InputBaseState<M>,
        (text, query, replacement, expected): (&str, &str, &str, &str),
        window: &mut Window,
        cx: &mut Context<InputBaseState<M>>,
    ) {
        state.set_value(text, window, cx);
        state.set_search_query(query, false, cx);
        let count = state.search_session().matcher.len();
        assert!(count > 0, "{query}");
        for _ in 0..count {
            assert!(state.replace_current_search_match(replacement, window, cx));
        }
        assert_eq!(state.text().to_string(), expected, "{query} one by one");

        state.set_value(text, window, cx);
        assert_eq!(
            state.replace_all_search_matches(replacement, window, cx),
            count
        );
        assert_eq!(state.text().to_string(), expected, "{query} all at once");
    }

    #[gpui::test]
    fn test_regex_replacement_expands_capture_groups(cx: &mut TestAppContext) {
        let input_view = InputView::<EditorMode>::new(cx);
        let input = input_view.input;
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_search_regex(true, cx);
                for case in [
                    ("a=1 b=2", r"(\w)=(\d)", "$2=$1", "1=a 2=b"),
                    ("a=1 b=2", r"(?<key>\w)=(?<n>\d)", "$n=${key}s", "1=as 2=bs"),
                    ("a=1 b=2", r"\w=\d", "[$0]", "[a=1] [b=2]"),
                    // A group that is not in the pattern or not in the match is
                    // empty.
                    ("a b", "(a)|(b)", "<$1$2$3$no>", "<a> <b>"),
                    ("a b", "(a)|(b)", "<$1|$2>", "<a|> <|b>"),
                    // A number ends at the last digit that still names a group.
                    ("a=1 b=2", r"(\w)=(\d)", "$1_$2", "a_1 b_2"),
                    ("a=1 b=2", r"(\w)=(\d)", "$12$20", "a210 b220"),
                    ("a b", "(a|b)", "$1st ${1}st", "ast ast bst bst"),
                    ("a b", "(a|b)", "$$1_ $$$1_", "$1_ $a_ $1_ $b_"),
                    ("a b", "(a|b)", "$$1 $ $$$1", "$1 $ $a $1 $ $b"),
                    // The groups depend on the text around the match.
                    (
                        "xcatx cat",
                        r"\B(cat)\B|(cat)",
                        "<$1|$2>",
                        "x<cat|>x <|cat>",
                    ),
                    ("aa\naa", "^(a)|(a)", "<$1|$2>", "<a|><|a>\n<a|><|a>"),
                    ("aa\naa", "(a)$|(a)", "<$1|$2>", "<|a><a|>\n<|a><a|>"),
                    ("one\r\ntwo\r\n", r"^(\w)(\w+)$", "$2$1", "neo\r\nwot\r\n"),
                    ("one\r\ntwo", r"(\w+)(\s+)(\w+)", "$3$2$1", "two\r\none"),
                    (
                        "clé=été 键=値🦀",
                        r"(\w+)=(\w+)",
                        "$2=$1",
                        "été=clé 値=键🦀",
                    ),
                ] {
                    check_replacement(state, case, window, cx);
                }

                // The bounds of a whole word do not shift the group numbers.
                state.set_search_whole_word(true, cx);
                let case = ("cat cats", "(cat)(s)?", "$2-$1", "-cat s-cat");
                check_replacement(state, case, window, cx);
            });
        });
    }

    #[gpui::test]
    fn test_regex_replacement_expands_capture_groups_in_one_line(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let input = input_view.input;
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_search_regex(true, cx);
                let case = ("é=1 bb=22", r"(\w+)=(\d+)", "$2=$1$1", "1=éé 22=bbbb");
                check_replacement(state, case, window, cx);
            });
        });
    }

    #[gpui::test]
    fn test_literal_search_inserts_the_replacement_as_typed(cx: &mut TestAppContext) {
        let input_view = InputView::<EditorMode>::new(cx);
        let input = input_view.input;
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                let case = (
                    "(a) (a)",
                    "(a)",
                    "$0 $1 ${1} $$",
                    "$0 $1 ${1} $$ $0 $1 ${1} $$",
                );
                check_replacement(state, case, window, cx);

                // Turning the option off ends the expansion.
                state.set_search_regex(true, cx);
                check_replacement(state, ("a a", "(a)", "$1$1", "aa aa"), window, cx);
                state.set_search_regex(false, cx);
                check_replacement(state, case, window, cx);
            });
        });
    }

    #[gpui::test]
    fn test_regex_replace_all_is_one_undo_step_and_keeps_the_cursor(cx: &mut TestAppContext) {
        let input_view = InputView::<EditorMode>::new(cx);
        let input = input_view.input;
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                // One replacement is longer than its match and one is shorter.
                let text = "a=1\nb=22222\nlast";
                let replaced = "aaaa1\nbbbb2\nlast";
                state.set_value(text, window, cx);
                let last = text.find("last").unwrap();
                state.set_selected_range(last..last, cx);

                state.set_search_regex(true, cx);
                state.set_search_query(r"(\w)=(\d)\d*", true, cx);
                assert_eq!(
                    state.replace_all_search_matches("$1$1$1$1$2", window, cx),
                    2
                );
                assert_eq!(state.text().to_string(), replaced);
                let last = replaced.find("last").unwrap();
                assert_eq!(state.selected_range(), last..last);

                state.undo(&Undo, window, cx);
                assert_eq!(state.text().to_string(), text);
                state.redo(&Redo, window, cx);
                assert_eq!(state.text().to_string(), replaced);
            });
        });
    }

    #[gpui::test]
    fn test_open_search_finds_the_selected_text_with_regex_on(cx: &mut TestAppContext) {
        let input_view = InputView::<EditorMode>::new(cx);
        let input = input_view.input;
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("f(x)\r\n\ty f(x)\r\n\ty", window, cx);
                state.set_search_regex(true, cx);
                state.set_selected_range(0..8, cx);
                state.open_search(false, cx);
                let session = state.search_session();
                assert_eq!(session.query, r"f\(x\)\r\n\ty");
                assert_eq!(session.matcher.matched_ranges().as_ref(), &[0..8, 9..17]);

                // The same selection keeps the current match.
                state.next_search_match(cx);
                state.open_search(false, cx);
                assert_eq!(state.search_session().matcher.label(), "2/2");
            });
        });
    }

    #[gpui::test]
    fn test_search_changes_look_at_text_edited_while_closed(cx: &mut TestAppContext) {
        let input_view = InputView::<EditorMode>::new(cx);
        let input = input_view.input;
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_search_query("b.r", true, cx);
                state.close_search(cx);

                state.set_value("ab.r b.r bar", window, cx);
                state.set_search_whole_word(true, cx);
                let matcher = &state.search_session().matcher;
                assert_eq!(matcher.matched_ranges().as_ref(), &[5..8]);

                state.set_value("bar abar b.r", window, cx);
                state.set_search_regex(true, cx);
                let matcher = &state.search_session().matcher;
                assert_eq!(matcher.matched_ranges().as_ref(), &[0..3, 9..12]);

                state.set_value("a foo", window, cx);
                state.set_search_query("f.+", true, cx);
                let matcher = &state.search_session().matcher;
                assert_eq!(matcher.matched_ranges().as_ref(), &[2..5]);
            });
        });
    }

    #[gpui::test]
    fn test_set_search_query_highlights_without_the_panel(cx: &mut TestAppContext) {
        let input_view = InputView::build_editor(cx, |state| state.searchable(false));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("foo bar foo", window, cx);
                state.set_search_query("foo", true, cx);
            });
        });
        cx.run_until_parked();
        input.read_with(&cx, |state, _| {
            let session = state.search_session();
            assert!(session.is_active());
            assert!(!session.open);
            assert_eq!(session.matcher.len(), 2);
        });
        cx.update(|_, cx| {
            input.update(cx, |state, cx| state.close_search(cx));
        });
        input.read_with(&cx, |state, _| {
            assert!(!state.search_session().is_active());
        });
    }

    /// A closed search skips rescanning on edits, so every path that reads
    /// the matches again must see the edited text, not the text at close.
    #[gpui::test]
    fn test_closed_search_resyncs_matches_after_edits(cx: &mut TestAppContext) {
        let input_view = InputView::build_editor(cx, |state| state.searchable(false));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("foo bar foo", window, cx);
                state.set_search_query("foo", true, cx);
                state.close_search(cx);

                state.set_value("bar foo", window, cx);
                assert_eq!(state.next_search_match(cx), Some(4..7));

                state.set_value("foo foo foo", window, cx);
                state.set_search_query("foo", true, cx);
                assert_eq!(state.search_session().matcher.len(), 3);
            });
        });
    }

    #[gpui::test]
    fn test_search_reveals_offscreen_wrapped_match(cx: &mut TestAppContext) {
        let input_view = InputView::new(cx);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;
        let text = format!(
            "match\n{}\n{}match\n{}",
            "line\n".repeat(80),
            "wrapped text ".repeat(500),
            "line\n".repeat(80)
        );
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_cursor_surrounding_lines(Some(3), window, cx);
                state.set_value(text, window, cx);
                state.set_search_query("match", true, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            input.update(cx, |state, cx| {
                state.next_search_match(cx).unwrap();
            });
        });
        cx.run_until_parked();
        input.read_with(&cx, |state, _| {
            let range = state.search_session.matcher.matched_ranges()[1].clone();
            let layout = state.last_layout.as_ref().unwrap();
            let (_, _, position) = state.line_and_position_for_offset(range.end);
            let y = position.expect("wrapped match must be laid out").y;
            assert!(y >= layout.line_height * 2. - px(0.1));
            assert!(
                y + layout.line_height * 3. <= state.last_bounds.unwrap().size.height + px(0.1),
                "wrapped match must retain surrounding display rows"
            );
        });
    }

    #[gpui::test]
    fn test_number_step(cx: &mut TestAppContext) {
        let input = InputView::build(cx, |state| state).input;

        cx.update(|cx| {
            input.update(cx, |_state, cx| {
                assert_eq!(
                    NumberStep::from(5.).value(123., StepAction::Increment, cx),
                    5.
                );

                // The step can differ by direction at a boundary: at 1.0 it
                // is 0.1 going down and 0.5 going up.
                let step = NumberStep::by_value(|value, action, _cx| {
                    let below = match action {
                        StepAction::Increment => value < 1.0,
                        StepAction::Decrement => value <= 1.0,
                    };
                    if below { 0.1 } else { 0.5 }
                });
                assert_eq!(step.value(0.5, StepAction::Increment, cx), 0.1);
                assert_eq!(step.value(1.0, StepAction::Increment, cx), 0.5);
                assert_eq!(step.value(1.0, StepAction::Decrement, cx), 0.1);
                assert_eq!(step.value(2.0, StepAction::Decrement, cx), 0.5);
            });
        });
    }

    #[gpui::test]
    fn test_number_input_normalization(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| {
            state.mask_pattern(MaskPattern::Number {
                separator: None,
                fraction: None,
            })
        });
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        // Full-width digits and the ideographic full stop are normalized,
        // and the cursor is at the end (in normalized bytes, not the
        // original 12 bytes).
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "12。5", window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            input.read_with(cx, |state, _| {
                assert_eq!(state.value(), "12.5");
                let cursor: Range<usize> = state.selected_range();
                assert_eq!(cursor, 4..4);
            });
        });

        // Non-numeric input is rejected.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "abc", window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            input.read_with(cx, |state, _| {
                assert_eq!(state.value(), "12.5");
            });
        });

        // A bare leading dot is kept as-is (normalized from the ideographic
        // full stop), not completed to "0.", so it stays editable.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                let range = state.range_to_utf16(&(0..state.text.len()));
                state.replace_text_in_range(Some(range), "。", window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            input.read_with(cx, |state, _| {
                assert_eq!(state.value(), ".");
                let cursor: Range<usize> = state.selected_range();
                assert_eq!(cursor, 1..1);
            });
        });
    }

    #[gpui::test]
    fn test_mask_pattern_accepts_non_ascii_text(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state.mask_pattern("9999年99月"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "2024年12月", window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            input.read_with(cx, |state, _| {
                assert_eq!(state.value(), "2024年12月");
            });
        });
    }

    #[gpui::test]
    fn test_number_input_normalization_with_separator(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| {
            state.mask_pattern(MaskPattern::Number {
                separator: Some(','),
                fraction: Some(2),
            })
        });
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "1234", window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            input.read_with(cx, |state, _| {
                assert_eq!(state.value(), "1,234");
                assert_eq!(state.unmask_value(), "1234");
            });
        });
    }

    #[gpui::test]
    fn test_number_input_fraction_limit_without_separator(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| {
            state.mask_pattern(MaskPattern::Number {
                separator: None,
                fraction: Some(2),
            })
        });
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "1234.5678", window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            input.read_with(cx, |state, _| assert_eq!(state.value(), "1234.56"));
        });
    }

    #[gpui::test]
    fn test_number_input_clamp_on_blur(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| {
            state
                .mask_pattern(MaskPattern::Number {
                    separator: None,
                    fraction: None,
                })
                .min(10.)
                .max(100.)
        });
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        // Out-of-range values are allowed while typing, and clamped on blur.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "1000", window, cx);
                assert_eq!(state.value(), "1000");
                state.clamp_number_value(window, cx);
                assert_eq!(state.value(), "100");

                let range = state.range_to_utf16(&(0..state.text.len()));
                state.replace_text_in_range(Some(range), "1", window, cx);
                assert_eq!(state.value(), "1");
                state.clamp_number_value(window, cx);
                assert_eq!(state.value(), "10");
            });
        });
    }

    #[gpui::test]
    fn test_number_input_cursor_counts_digits_across_separators(cx: &mut TestAppContext) {
        // Separator, value, UTF-16 selection, replacement, masked value, cursor.
        let cases = [
            (
                '\u{2019}',
                "1\u{2019}234\u{2019}567",
                2..3,
                "",
                "134\u{2019}567",
                1,
            ),
            (
                '\u{2019}',
                "1\u{2019}234\u{2019}567",
                2..4,
                "9",
                "194\u{2019}567",
                2,
            ),
            (
                '\u{2019}',
                "1\u{2019}234\u{2019}567",
                3..4,
                "",
                "124\u{2019}567",
                2,
            ),
            ('\u{a0}', "1\u{a0}234\u{a0}567", 2..4, "", "14\u{a0}567", 1),
            (
                '\u{a0}',
                "1\u{a0}234\u{a0}567",
                3..5,
                "9",
                "129\u{a0}567",
                3,
            ),
            (',', "1,234,567", 2..3, "", "134,567", 1),
            (',', "234", 0..0, "9", "9,234", 1),
        ];
        for (separator, value, selection, replacement, masked, cursor) in cases {
            let input_view = InputView::build(cx, move |state| {
                state.mask_pattern(MaskPattern::number(Some(separator)))
            });
            input_view
                .window_handle
                .update(cx, |_, window, cx| {
                    input_view.input.update(cx, |state, cx| {
                        state.set_value(value, window, cx);
                        state.set_selected_text_range(selection.clone(), window, cx);
                        state.replace_text_in_range(None, replacement, window, cx);
                        assert_eq!(state.value(), masked, "{value:?} {selection:?}");
                        assert_eq!(
                            state.selected_range(),
                            cursor..cursor,
                            "{value:?} {selection:?}"
                        );
                    });
                })
                .unwrap();
        }

        // Backspace over a separator the mask puts back moves past it,
        // instead of deleting it again on every press.
        let input_view = InputView::build(cx, |state| {
            state.mask_pattern(MaskPattern::number(Some(',')))
        });
        input_view
            .window_handle
            .update(cx, |_, window, cx| {
                input_view.input.update(cx, |state, cx| {
                    state.set_value("1,234", window, cx);
                    state.set_selected_range(2..2, cx);
                    state.backspace(&Backspace, window, cx);
                    assert_eq!(state.value(), "1,234");
                    assert_eq!(state.selected_range(), 1..1);
                    state.backspace(&Backspace, window, cx);
                    assert_eq!(state.value(), "234");
                    assert_eq!(state.selected_range(), 0..0);
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn test_number_input_undo_with_mask(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| {
            state.mask_pattern(MaskPattern::Number {
                separator: Some(','),
                fraction: None,
            })
        });
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        // When the mask changes the text (regrouping separators), a
        // whole-document change is recorded, so undo/redo can restore it.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "1234", window, cx);
                assert_eq!(state.value(), "1,234");
                state.replace_text_in_range(None, "5", window, cx);
                assert_eq!(state.value(), "12,345");

                // Each whole-document mask rewrite is an atomic undo step.
                // Before the whole-document history fix, undo produced a
                // corrupted value like "1,2344".
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "1,234");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "1,234");
                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "12,345");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_coalesces_adjacent_typing_transactions(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
                state.replace_text_in_range(None, "b", window, cx);
                assert_eq!(state.value(), "ab");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    /// Replaces "hello" with nothing and types "XY" in its place, the way a modal
    /// editing layer does for a change command followed by an insert session.
    fn change_word_and_type(
        state: &mut InputBaseState<InputMode>,
        window: &mut Window,
        cx: &mut Context<InputBaseState<InputMode>>,
    ) {
        state.set_value("hello world", window, cx);
        state.set_selected_range(0..5, cx);
        state.replace_text_in_range(None, "", window, cx);
        state.replace_text_in_range(None, "X", window, cx);
        state.replace_text_in_range(None, "Y", window, cx);
    }

    #[gpui::test]
    fn test_undo_without_a_group_keeps_a_replace_and_the_typing_apart(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                change_word_and_type(state, window, cx);
                assert_eq!(state.value(), "XY world");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), " world");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "hello world");
            });
        });
    }

    #[gpui::test]
    fn test_undo_group_makes_a_replace_and_typing_one_step(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("hello world", window, cx);
                state.set_selected_range(0..5, cx);
                state.begin_undo_group();
                state.replace_text_in_range(None, "", window, cx);
                state.replace_text_in_range(None, "X", window, cx);
                state.replace_text_in_range(None, "Y", window, cx);
                state.end_undo_group();
                assert_eq!(state.value(), "XY world");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "hello world");
                assert_eq!(state.selected_range(), 0..5);

                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "XY world");
                assert_eq!(state.selected_range(), 2..2);
            });
        });
    }

    #[gpui::test]
    fn test_undo_group_survives_cursor_moves(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("ab", window, cx);
                state.set_selected_range(2..2, cx);
                state.begin_undo_group();
                state.replace_text_in_range(None, "1", window, cx);
                state.left(&MoveLeft, window, cx);
                state.replace_text_in_range(None, "2", window, cx);
                state.end_undo_group();
                assert_eq!(state.value(), "ab21");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "ab");
            });
        });
    }

    #[gpui::test]
    fn test_undo_group_holds_ime_composition(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.begin_undo_group();
                state.replace_text_in_range(None, "a ", window, cx);
                state.replace_and_mark_text_in_range(None, "n", None, window, cx);
                state.replace_and_mark_text_in_range(None, "ni", None, window, cx);
                state.replace_and_mark_text_in_range(None, "你", None, window, cx);
                state.unmark_text(window, cx);
                state.replace_text_in_range(None, " b", window, cx);
                state.end_undo_group();
                assert_eq!(state.value(), "a 你 b");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_group_survives_an_unmark_without_a_composition(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.begin_undo_group();
                state.replace_text_in_range(None, "a", window, cx);
                // platforms send this on focus changes and input source switches
                state.unmark_text(window, cx);
                state.replace_text_in_range(None, "b", window, cx);
                state.end_undo_group();
                assert_eq!(state.value(), "ab");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_groups_nest_and_only_the_outermost_makes_the_step(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.begin_undo_group();
                state.begin_undo_group();
                state.insert("one", window, cx);
                state.end_undo_group();
                state.insert(" two", window, cx);
                state.end_undo_group();
                assert_eq!(state.value(), "one two");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_closes_an_open_group_and_a_late_end_does_nothing(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.begin_undo_group();
                state.insert("a", window, cx);
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");

                state.end_undo_group();
                state.insert("b", window, cx);
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
                assert!(!state.undo_manager.has_open_transaction());
            });
        });
    }

    #[gpui::test]
    fn test_an_empty_undo_group_leaves_no_step(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|_window, cx| {
            input.update(cx, |state, _cx| {
                state.begin_undo_group();
                state.end_undo_group();

                assert!(!state.undo_manager.has_undos());
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_group_interval_splits_typing(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state.undo_group_interval(Duration::ZERO));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
                state.replace_text_in_range(None, "b", window, cx);
                assert_eq!(state.value(), "ab");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "a");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_cursor_movement_splits_typing(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
                state.replace_text_in_range(None, "b", window, cx);
                state.left(&MoveLeft, window, cx);
                state.replace_text_in_range(None, "x", window, cx);
                assert_eq!(state.value(), "axb");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "ab");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_splits_backward_and_forward_delete(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("abcd", window, cx);
                state.set_selected_range(2..2, cx);
                state.backspace(&Backspace, window, cx);
                state.delete(&Delete, window, cx);
                assert_eq!(state.value(), "ad");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "acd");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "abcd");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_coalesces_directional_character_deletes(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("abcd", window, cx);
                state.backspace(&Backspace, window, cx);
                state.backspace(&Backspace, window, cx);
                assert_eq!(state.value(), "ab");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "abcd");
                assert_eq!(state.selected_range(), 4..4);

                state.set_value("abcd", window, cx);
                state.set_selected_range(1..1, cx);
                state.delete(&Delete, window, cx);
                state.delete(&Delete, window, cx);
                assert_eq!(state.value(), "ad");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "abcd");
                assert_eq!(state.selected_range(), 1..1);
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_atomic_paste_isolated_from_typing(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("P".to_string()));
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
                state.paste(&Paste, window, cx);
                state.replace_text_in_range(None, "b", window, cx);
                assert_eq!(state.value(), "aPb");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "aP");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "a");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_programmatic_insert_is_atomic(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
                state.insert("P", window, cx);
                state.replace_text_in_range(None, "b", window, cx);
                assert_eq!(state.value(), "aPb");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "aP");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "a");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_selection_round_trip_splits_typing(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
                state.replace_text_in_range(None, "b", window, cx);
                state.select_all(window, cx);
                state.unselect(window, cx);
                state.replace_text_in_range(None, "c", window, cx);

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "ab");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    /// Select All puts the caret at the end, whichever way the selection it
    /// replaces was made.
    #[gpui::test]
    fn test_select_all_after_a_reversed_selection(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state.default_value("one\ntwo"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_selected_range(3..3, cx);
                state.select_left(&SelectLeft, window, cx);
                assert!(state.is_selection_reversed());

                state.select_all(window, cx);
                assert!(!state.is_selection_reversed());
                assert_eq!(state.cursor(), 7);

                state.select_left(&SelectLeft, window, cx);
                assert_eq!(state.selected_range(), 0..6);
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_enter_is_atomic(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
                state.enter(
                    &Enter {
                        secondary: false,
                        shift: false,
                    },
                    window,
                    cx,
                );
                state.replace_text_in_range(None, "b", window, cx);

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "a\n");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "a");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_textarea_secondary_enter_does_not_insert_newline(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "hello", window, cx);
                state.set_selection(0, 0);
                state.enter(
                    &Enter {
                        secondary: true,
                        shift: false,
                    },
                    window,
                    cx,
                );
                assert_eq!(state.value(), "hello");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_single_line_return_commits_the_typing_session(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                for part in ["a", "b", "c"] {
                    state.replace_text_in_range(None, part, window, cx);
                }
                state.enter(
                    &Enter {
                        secondary: false,
                        shift: false,
                    },
                    window,
                    cx,
                );
                for part in ["d", "e", "f"] {
                    state.replace_text_in_range(None, part, window, cx);
                }
                assert_eq!(state.value(), "abcdef");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "abc");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_submit_on_enter_commits_the_textarea_session(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state.submit_on_enter(true));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "before submit", window, cx);
                state.enter(
                    &Enter {
                        secondary: false,
                        shift: false,
                    },
                    window,
                    cx,
                );
                state.replace_text_in_range(None, " after submit", window, cx);
                assert_eq!(state.value(), "before submit after submit");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "before submit");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_blur_commits_the_typing_session(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "before blur", window, cx);
                state.on_blur(window, cx);
                state.on_focus(window, cx);
                state.replace_text_in_range(None, " after focus", window, cx);
                assert_eq!(state.value(), "before blur after focus");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "before blur");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_keeps_rapid_lines_in_distinct_transactions(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                let enter = Enter {
                    secondary: false,
                    shift: false,
                };
                state.replace_text_in_range(None, "a", window, cx);
                state.enter(&enter, window, cx);
                state.replace_text_in_range(None, "b", window, cx);
                state.enter(&enter, window, cx);
                state.replace_text_in_range(None, "c", window, cx);
                assert_eq!(state.value(), "a\nb\nc");

                for expected in ["a\nb\n", "a\nb", "a\n", "a", ""] {
                    state.undo(&Undo, window, cx);
                    assert_eq!(state.value(), expected);
                }
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_coalesces_long_unicode_typing_without_a_timer(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;
        let parts = [
            "The ",
            "quick ",
            "brown fox, ",
            "你好，世界 ",
            "🦀 jumps over 13 lazy dogs.",
        ];
        let expected = parts.concat();

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                for part in parts {
                    state.replace_text_in_range(None, part, window, cx);
                }
                assert_eq!(state.value(), expected);

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), expected);
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_long_multiline_sequence_has_structural_boundaries(
        cx: &mut TestAppContext,
    ) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;
        let enter = Enter {
            secondary: false,
            shift: false,
        };

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                for (index, line) in [
                    "first line with punctuation!",
                    "第二行包含 Unicode 🦀",
                    "third line has several words",
                ]
                .into_iter()
                .enumerate()
                {
                    for chunk in line.split_inclusive(' ') {
                        state.replace_text_in_range(None, chunk, window, cx);
                    }
                    if index < 2 {
                        state.enter(&enter, window, cx);
                    }
                }

                assert_eq!(
                    state.value(),
                    "first line with punctuation!\n第二行包含 Unicode 🦀\nthird line has several words"
                );
                state.undo(&Undo, window, cx);
                assert_eq!(
                    state.value(),
                    "first line with punctuation!\n第二行包含 Unicode 🦀\n"
                );
                state.undo(&Undo, window, cx);
                assert_eq!(
                    state.value(),
                    "first line with punctuation!\n第二行包含 Unicode 🦀"
                );
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "first line with punctuation!\n");
            });
        });
    }

    #[gpui::test]
    fn test_masked_input_keeps_its_value_out_of_the_clipboard(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("hunter2", window, cx);
                state.set_masked(true, window, cx);
                state.select_all(window, cx);
                cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into()));

                state.copy(&Copy, window, cx);
                assert_eq!(
                    cx.read_from_clipboard().and_then(|item| item.text()),
                    Some("sentinel".to_string())
                );

                // Cut neither copies nor deletes.
                state.cut(&Cut, window, cx);
                assert_eq!(state.value(), "hunter2");
                assert_eq!(
                    cx.read_from_clipboard().and_then(|item| item.text()),
                    Some("sentinel".to_string())
                );

                // Revealing the value restores both.
                state.set_masked(false, window, cx);
                state.copy(&Copy, window, cx);
                assert_eq!(
                    cx.read_from_clipboard().and_then(|item| item.text()),
                    Some("hunter2".to_string())
                );
            });
        });
    }

    #[gpui::test]
    fn test_masked_input_redacts_ime_text(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state.masked(true).default_value("a🦀b"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        cx.update(|window, cx| {
            input_view.input.update(cx, |state, cx| {
                let mut adjusted = None;
                assert_eq!(
                    state.text_for_range(1..5, &mut adjusted, window, cx),
                    Some("•••".into())
                );
                assert_eq!(adjusted, Some(1..4));

                state.set_masked(false, window, cx);
                assert_eq!(
                    state.text_for_range(1..5, &mut adjusted, window, cx),
                    Some("🦀b".into())
                );
                assert_eq!(adjusted, Some(1..4));
            });
        });
    }

    #[gpui::test]
    fn test_masked_input_collapses_word_boundaries(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("aaa bbb ccc", window, cx);
                state.set_masked(true, window, cx);
                state.set_selected_range(7..7, cx);

                // The mask hides word boundaries, so a word delete takes
                // everything before the caret and leaves the rest.
                state.delete_previous_word(&DeleteToPreviousWordStart, window, cx);
                assert_eq!(state.value(), " ccc");
                assert_eq!(state.selected_range(), 0..0);

                state.delete_next_word(&DeleteToNextWordEnd, window, cx);
                assert_eq!(state.value(), "");

                // A double click takes the whole value, not one word.
                state.set_value("aaa bbb ccc", window, cx);
                state.select_word(9, window, cx);
                assert_eq!(state.selected_range(), 0..11);

                // Unmasked, the same delete only takes one word.
                state.set_masked(false, window, cx);
                state.set_value("aaa bbb ccc", window, cx);
                state.set_selected_range(11..11, cx);
                state.delete_previous_word(&DeleteToPreviousWordStart, window, cx);
                assert_eq!(state.value(), "aaa bbb ");

                state.set_value("aaa bbb ccc", window, cx);
                state.select_word(9, window, cx);
                assert_eq!(state.selected_range(), 8..11);
            });
        });
    }

    #[gpui::test]
    fn test_dragging_after_triple_click_keeps_the_clicked_line(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("aaa\nbbb\nccc", window, cx);
                state.select_line(5, window, cx);
                assert_eq!(state.selected_range(), 4..7);

                // Dragging up reaches the line above and still covers the clicked line.
                state.select_to(0, cx);
                assert_eq!(state.selected_range(), 0..7);
            });
        });
    }

    #[gpui::test]
    fn test_triple_click_on_a_crlf_line_keeps_its_newline(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("first\r\nsecond", window, cx);
                state.select_line(2, window, cx);
                assert_eq!(state.selected_range(), 0..5);

                // Typing over the line leaves its CRLF whole.
                state.replace_text_in_range(None, "one", window, cx);
                assert_eq!(state.value(), "one\r\nsecond");

                // Dragging up from the last line still stops before the CRLF above.
                state.select_line(7, window, cx);
                assert_eq!(state.selected_range(), 5..11);
                state.select_to(1, cx);
                assert_eq!(state.selected_range(), 0..11);
            });
        });
    }

    #[gpui::test]
    fn test_dragging_after_double_click_extends_by_words(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("one two three\nfour five", window, cx);
                state.select_word(5, window, cx);
                assert_eq!(state.selected_range(), 4..7);

                // Into a word takes all of it.
                state.select_to(10, cx);
                assert_eq!(state.selected_range(), 4..13);
                // At the start of a word, only the space before it.
                state.select_to(8, cx);
                assert_eq!(state.selected_range(), 4..8);
                // Back inside the clicked word, it stays selected.
                state.select_to(5, cx);
                assert_eq!(state.selected_range(), 4..7);
                state.select_to(1, cx);
                assert_eq!(state.selected_range(), 0..7);
                state.select_to(16, cx);
                assert_eq!(state.selected_range(), 4..18);
            });
        });
    }

    #[gpui::test]
    fn test_dragging_after_triple_click_extends_by_lines(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("aaa\nbbb\nccc", window, cx);
                state.select_line(5, window, cx);
                assert_eq!(state.selected_range(), 4..7);

                state.select_to(9, cx);
                assert_eq!(state.selected_range(), 4..11);
                state.select_to(1, cx);
                assert_eq!(state.selected_range(), 0..7);
            });
        });
    }

    #[gpui::test]
    fn test_dragging_after_a_single_click_extends_by_characters(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("one two three", window, cx);
                state.set_selected_range(5..5, cx);
                state.select_to(10, cx);
                assert_eq!(state.selected_range(), 5..10);
            });
        });
    }

    #[gpui::test]
    fn test_ctrl_delete_stops_at_whitespace(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                // Indentation goes on its own, the word after it stays.
                state.set_value("    four leading spaces", window, cx);
                assert_eq!(state.next_word_delete_end_at(0, true), 4);
                assert_eq!(state.next_word_delete_end_at(4, true), 8);
                assert_eq!(state.next_word_delete_end_at(8, true), 9);
                // macOS Option+Delete still takes the blanks and the word.
                assert_eq!(state.next_word_delete_end_at(0, false), 8);

                // At a line end only the line break goes, not the next
                // line's indentation or first word.
                state.set_value("one\n    two", window, cx);
                assert_eq!(state.next_word_delete_end_at(3, true), 4);
                state.set_value("one\r\n  two", window, cx);
                assert_eq!(state.next_word_delete_end_at(3, true), 5);
                // Trailing blanks stop at the line break.
                state.set_value("one  \ntwo", window, cx);
                assert_eq!(state.next_word_delete_end_at(3, true), 5);

                state.set_value("    four leading spaces", window, cx);
                state.set_selected_range(0..0, cx);
                state.delete_next_word(&DeleteToNextWordEnd, window, cx);
                #[cfg(not(target_os = "macos"))]
                assert_eq!(state.value(), "four leading spaces");
                #[cfg(target_os = "macos")]
                assert_eq!(state.value(), " leading spaces");
            });
        });
    }

    #[gpui::test]
    fn test_line_deletes_do_not_split_crlf(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                // Delete at the end of a CRLF line joins the next line, as it
                // does for LF, instead of removing only the `\r`.
                state.set_value("one\r\ntwo", window, cx);
                state.set_selected_range(3..3, cx);
                state.delete_to_end_of_line(&DeleteToEndOfLine, window, cx);
                assert_eq!(state.value(), "onetwo");

                // Backspace at the start of a line removes the whole break,
                // not only the `\n`.
                state.set_value("one\r\ntwo", window, cx);
                state.set_selected_range(5..5, cx);
                state.delete_to_beginning_of_line(&DeleteToBeginningOfLine, window, cx);
                assert_eq!(state.value(), "onetwo");

                // In the middle of a line only its content goes, and the
                // line ending stays a CRLF pair.
                state.set_value("one\r\ntwo", window, cx);
                state.set_selected_range(1..1, cx);
                state.delete_to_end_of_line(&DeleteToEndOfLine, window, cx);
                assert_eq!(state.value(), "o\r\ntwo");
            });
        });
    }

    #[gpui::test]
    fn test_masked_input_disables_the_copy_context_menu_items(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("hunter2", window, cx);
                state.select_all(window, cx);
                assert!(state.context_menu_capabilities().is_copyable());

                state.set_masked(true, window, cx);
                let capabilities = state.context_menu_capabilities();
                assert!(capabilities.is_masked());
                assert!(capabilities.has_selection());
                assert!(!capabilities.is_copyable());
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_cut_and_repeated_pastes_are_distinct_transactions(
        cx: &mut TestAppContext,
    ) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "alpha beta gamma", window, cx);
                state.set_selected_range(6..10, cx);
                state.cut(&Cut, window, cx);
                assert_eq!(state.value(), "alpha  gamma");

                state.paste(&Paste, window, cx);
                state.paste(&Paste, window, cx);
                assert_eq!(state.value(), "alpha betabeta gamma");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "alpha beta gamma");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "alpha  gamma");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "alpha beta gamma");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_word_and_line_deletes_do_not_coalesce(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("one two three\nfour five", window, cx);
                state.set_selected_range(13..13, cx);
                state.delete_previous_word(&DeleteToPreviousWordStart, window, cx);
                assert_eq!(state.value(), "one two \nfour five");
                state.delete_to_end_of_line(&DeleteToEndOfLine, window, cx);
                assert_eq!(state.value(), "one two four five");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "one two \nfour five");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "one two three\nfour five");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_multiline_replacement_is_one_atomic_transaction(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "before", window, cx);
                state.set_selected_range(0..6, cx);
                state.replace_text_in_range(None, "line one\nline two\n第三行", window, cx);
                assert_eq!(state.value(), "line one\nline two\n第三行");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "before");
                assert_eq!(state.selected_range(), 0..6);
                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "line one\nline two\n第三行");
            });
        });
    }

    #[gpui::test]
    fn test_readonly_textarea_does_not_record_programmatic_edits(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state.readonly(true));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("first\nold", window, cx);
                state.set_selected_range(6..9, cx);
                state.replace("new", window, cx);
                state.insert("\nlast", window, cx);
                assert_eq!(state.value(), "first\nnew\nlast");
                assert!(!state.undo_manager.has_undos());

                state.replace_all("replacement", window, cx);
                assert_eq!(state.value(), "replacement");
                assert!(!state.undo_manager.has_undos());
            });
        });
    }

    #[gpui::test]
    fn test_leaving_editable_mode_keeps_undo_and_redo(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("original", window, cx);
                state.set_selected_range(8..8, cx);
                state.insert(" one", window, cx);
                state.insert(" two", window, cx);
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "original one");

                for readonly in [false, true] {
                    let lock = |state: &mut InputBaseState<_>, locked: bool, cx: &mut _| {
                        if readonly {
                            state.set_readonly(locked, cx);
                        } else {
                            state.set_disabled(locked, cx);
                        }
                    };
                    lock(state, true, cx);
                    // Nothing replays while it is locked.
                    state.undo(&Undo, window, cx);
                    state.redo(&Redo, window, cx);
                    assert_eq!(state.value(), "original one");
                    // Rewriting the text as it is leaves the steps valid.
                    state.replace_all("original one", window, cx);
                    lock(state, false, cx);

                    state.redo(&Redo, window, cx);
                    assert_eq!(state.value(), "original one two");
                    state.undo(&Undo, window, cx);
                    state.undo(&Undo, window, cx);
                    assert_eq!(state.value(), "original");
                    state.redo(&Redo, window, cx);
                    assert_eq!(state.value(), "original one");
                }
            });
        });
    }

    #[gpui::test]
    fn test_typing_after_a_lock_is_its_own_undo_step(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
                state.begin_undo_group();
                state.replace_text_in_range(None, "b", window, cx);
                state.set_disabled(true, cx);
                assert!(!state.undo_manager.has_open_transaction());
                state.set_disabled(false, cx);
                state.end_undo_group();
                state.replace_text_in_range(None, "c", window, cx);
                assert_eq!(state.value(), "abc");

                for expected in ["ab", "a", ""] {
                    state.undo(&Undo, window, cx);
                    assert_eq!(state.value(), expected);
                }
            });
        });
    }

    #[gpui::test]
    fn test_editing_a_locked_input_clears_undo_and_redo(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("original", window, cx);
                state.insert(" one", window, cx);
                state.insert(" two", window, cx);
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "original one");
                assert!(state.undo_manager.has_undos());

                state.set_readonly(true, cx);
                state.set_disabled(true, cx);
                state.set_readonly(false, cx);
                assert!(state.undo_manager.has_undos());
                state.insert(" disabled", window, cx);
                assert_eq!(state.value(), "original one disabled");
                assert!(!state.undo_manager.has_undos());

                state.set_disabled(false, cx);
                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "original one disabled");

                state.insert(" editable", window, cx);
                assert_eq!(state.value(), "original one disabled editable");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "original one disabled");
                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "original one disabled editable");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_composition_isolated_from_long_typing(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "prefix ", window, cx);
                state.replace_and_mark_text_in_range(None, "n", None, window, cx);
                state.replace_and_mark_text_in_range(None, "ni", None, window, cx);
                state.replace_and_mark_text_in_range(None, "你", None, window, cx);
                state.unmark_text(window, cx);
                state.replace_text_in_range(None, " suffix", window, cx);
                assert_eq!(state.value(), "prefix 你 suffix");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "prefix 你");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "prefix ");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_selected_replacement_is_atomic(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "abc", window, cx);
                state.set_selected_range(1..2, cx);
                state.replace_text_in_range(None, "X", window, cx);
                state.replace_text_in_range(None, "z", window, cx);
                assert_eq!(state.value(), "aXzc");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "aXc");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "abc");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_number_input_leading_dot_editable(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| {
            state.mask_pattern(MaskPattern::Number {
                separator: None,
                fraction: None,
            })
        });
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "1.2", window, cx);

                // Delete the integer part "1": the value keeps the leading dot
                // (".2"), not completed to "0.2", so the digits before the dot
                // stay editable.
                let range = state.range_to_utf16(&(0..1));
                state.replace_text_in_range(Some(range), "", window, cx);
                assert_eq!(state.value(), ".2");
                let cursor: Range<usize> = state.selected_range();
                assert_eq!(cursor, 0..0);

                // The user can type a new integer part.
                state.replace_text_in_range(Some(0..0), "3", window, cx);
                assert_eq!(state.value(), "3.2");
            });
        });
    }

    #[gpui::test]
    fn test_number_input_escape_invalid_text(cx: &mut TestAppContext) {
        // A pre-existing invalid text (e.g. a `default_value` that does not
        // conform) must not trap the user, the edit is allowed to fix it.
        let input_view = InputView::build(cx, |state| {
            state
                .mask_pattern(MaskPattern::Number {
                    separator: None,
                    fraction: None,
                })
                .default_value("1,234")
        });
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                // Delete the last char, the pending text "1,23" is still
                // invalid, but the edit is allowed since the old text was
                // already invalid.
                let range = state.range_to_utf16(&(4..5));
                state.replace_text_in_range(Some(range), "", window, cx);
                assert_eq!(state.value(), "1,23");

                // Once the text becomes valid, the validation works as usual.
                let range = state.range_to_utf16(&(1..2));
                state.replace_text_in_range(Some(range), "", window, cx);
                assert_eq!(state.value(), "123");
                state.replace_text_in_range(None, "a", window, cx);
                assert_eq!(state.value(), "123");
            });
        });
    }

    /// After `set_value` on a single-line input the caret sits at the end (like
    /// HTML `<input>`), yet the view is scrolled back to the start so a long
    /// value shows its beginning instead of its tail.
    #[gpui::test]
    fn test_set_value_single_line_caret_at_end_view_at_start(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        // Long enough to overflow any reasonable single-line input width.
        let value = format!("https://example.com/v1/users?{}", "x=1&".repeat(120));
        let len = value.len();

        // Right after `set_value`, before the next paint consumes the deferred
        // offset: caret is at the end, and the view is forced back to the start.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value(value.clone(), window, cx);

                assert_eq!(
                    state.selected_range(),
                    len..len,
                    "single-line caret should be at the end after set_value"
                );
                assert_eq!(
                    state.deferred_scroll_offset,
                    Some(point(px(0.), px(0.))),
                    "the view should be forced back to the start"
                );
            });
        });

        // After a paint, the steady-state view stays at the start (x == 0) even
        // though the caret is at the far end.
        cx.run_until_parked();
        cx.update(|_, cx| {
            input.read_with(cx, |state, _| {
                assert!(
                    state.scroll_size.width > state.input_bounds.size.width,
                    "value must overflow the input width or this test is vacuous"
                );
                assert_eq!(
                    state.scroll_handle.offset().x,
                    px(0.),
                    "long value should display from its start, not its tail"
                );
            });
        });
    }

    /// `replace_all` on a single-line input replaces the text, puts the
    /// caret at the end, and — like `set_value` — snaps the view back to the
    /// start so a long value shows its beginning instead of its tail.
    #[gpui::test]
    fn test_replace_all_single_line(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        // Long enough to overflow any reasonable single-line input width.
        let value = format!("https://example.com/v1/users?{}", "x=1&".repeat(120));
        let len = value.len();

        // Right after `replace_all`, before the next paint consumes the
        // deferred offset: caret is at the end, and the view is forced back
        // to the start.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("hello", window, cx);
                state.replace_all(value.clone(), window, cx);
                assert_eq!(state.value(), value);
                assert_eq!(
                    state.selected_range(),
                    len..len,
                    "single-line caret should be at the end after replace_all"
                );
                assert_eq!(
                    state.scroll_handle.offset(),
                    point(px(0.), px(0.)),
                    "the scroll offset should be reset to the start"
                );
                assert_eq!(
                    state.deferred_scroll_offset,
                    Some(point(px(0.), px(0.))),
                    "single-line should set a deferred scroll offset to keep the start visible"
                );
            });
        });

        // After a paint, the steady-state view stays at the start (x == 0)
        // even though the caret is at the far end.
        cx.run_until_parked();
        cx.update(|_, cx| {
            input.read_with(cx, |state, _| {
                assert!(
                    state.scroll_size.width > state.input_bounds.size.width,
                    "value must overflow the input width or this test is vacuous"
                );
                assert_eq!(
                    state.scroll_handle.offset().x,
                    px(0.),
                    "long value should display from its start, not its tail"
                );
            });
        });
    }

    #[gpui::test]
    fn aligned_input_paints_at_the_scrolled_text_origin(cx: &mut TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| crate::LayoutDirection::Rtl.set_global(cx));
        let window = cx.open_window(size(px(240.), px(60.)), |window, cx| {
            // Twenty characters fit exactly in the headless font.
            window.set_rem_size(px(20.));
            TestRoot(cx.new(|cx| crate::input::InputState::new(window, cx)))
        });
        let input = window
            .root(cx)
            .unwrap()
            .read_with(cx, |view, _| view.0.clone());
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let mut check = |text: &str, align, target| {
            let (click, index) = cx.update(|window, cx| {
                input.update(cx, |state, cx| {
                    state.set_text_align(align, cx);
                    let all = 0..state.text.len_utf16();
                    state.replace_and_mark_text_in_range(Some(all), text, None, window, cx);
                    state.set_scroll_offset(point(target, px(0.)), cx);
                });
                window.draw(cx).clear(cx);

                // The IME underline is painted with the glyphs, even in a headless window.
                let painted = window.painted_underlines();
                assert_eq!(painted.len(), 1, "{text} {align:?} {target:?}");
                let left = px(painted[0].bounds.left().0 / window.scale_factor());
                let state = input.read(cx);
                let layout = state.last_layout.as_ref().unwrap();
                let row = &layout.lines[0].wrapped_lines[0];
                let space = (layout.content_width - row.width).max(px(0.));
                if target == px(0.) {
                    assert_eq!(state.scroll_offset().x, px(0.));
                } else {
                    assert!(left + row.width <= state.input_bounds.right() + px(1.));
                }
                let inset = match align {
                    TextAlign::Left => px(0.),
                    TextAlign::Center => space / 2.,
                    TextAlign::Right => space,
                };
                let expected = state.input_bounds.left() + state.scroll_offset().x + inset;
                assert!(
                    (left - expected).abs() <= px(1.),
                    "{text} {align:?} {target:?}: painted at {left:?}, expected {expected:?}"
                );

                // Select up to a visible character and hit its edge in the painted line.
                let center = state.input_bounds.center();
                let index = row.closest_index_for_x(center.x - left);
                let x = left + row.x_for_index(index);
                let range = state.previous_boundary(index)..index;
                input.update(cx, |state, cx| {
                    state.unmark_text(window, cx);
                    state.set_selected_range(range.clone(), cx);
                    state.set_scroll_offset(point(target, px(0.)), cx);
                });
                window.draw(cx).clear(cx);
                input.update(cx, |state, cx| {
                    let caret = state.last_layout.as_ref().unwrap().cursor_bounds.unwrap();
                    let selection = state.range_to_bounds(&range).unwrap();
                    let offset = text[..index].encode_utf16().count();
                    let bounds = state.last_bounds.unwrap();
                    let ime = state
                        .bounds_for_range(offset..offset, bounds, window, cx)
                        .unwrap();
                    assert!((caret.left() - x).abs() <= px(1.));
                    assert_eq!(selection.right(), caret.left());
                    assert_eq!(ime.left(), caret.left());
                });
                (point(x - px(1.), center.y), index)
            });
            cx.simulate_click(click, gpui::Modifiers::default());
            input.read_with(&cx, |state, _| {
                assert_eq!(state.selected_range(), index..index)
            });
        };

        for text in [
            "folder/file.txt",
            "01234567890123456789",
            "/documents/quarterly/report.pdf",
            "هذا نص عربي طويل يتجاوز عرض الحقل",
        ] {
            for align in [TextAlign::Right, TextAlign::Center, TextAlign::Left] {
                for target in [px(0.), px(-1000.)] {
                    check(text, align, target);
                }
            }
        }
    }

    /// Pasting past the right edge of a single-line input scrolls the caret
    /// into view in the paint that lays the pasted text out.
    #[gpui::test]
    fn test_paste_reveals_caret_single_line(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;
        cx.run_until_parked();

        let value = format!("https://example.com/v1/users?{}", "x=1&".repeat(120));
        cx.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
            input.update(cx, |state, cx| state.paste(&Paste, window, cx));
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            input.read_with(cx, |state, _| {
                assert!(
                    state.scroll_size.width > state.input_bounds.size.width,
                    "value must overflow the input width or this test is vacuous"
                );
                let caret = state
                    .last_layout
                    .as_ref()
                    .and_then(|layout| layout.cursor_bounds)
                    .expect("a caret");
                assert!(
                    caret.left() >= state.input_bounds.left()
                        && caret.right() <= state.input_bounds.right(),
                    "the caret at {caret:?} should be inside {:?}",
                    state.input_bounds
                );
            });
        });
    }

    /// A masked input lays out one mask character per character of the text, so
    /// the caret has to be looked up there, not at its offset in the text.
    #[gpui::test]
    fn test_masked_input_scrolls_to_the_caret(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for text in ["0123456789".repeat(5), "aé🦀".repeat(15)] {
            let window = cx.open_window(size(px(240.), px(60.)), |window, cx| {
                TestRoot(cx.new(|cx| {
                    crate::input::InputState::new(window, cx)
                        .masked(true)
                        .default_value(text.clone())
                }))
            });
            let input = window
                .root(cx)
                .unwrap()
                .read_with(cx, |view, _| view.0.clone());
            let mut cx = VisualTestContext::from_window(window.into(), cx);

            // Draw, then check that the caret is in view and that everything
            // anchored to its offset is placed with it.
            let check = |cx: &mut VisualTestContext, step: &str| {
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    input.update(cx, |state, cx| {
                        let offset = state.cursor();
                        let caret = state.last_layout.as_ref().unwrap().cursor_bounds.unwrap();
                        let view = state.input_bounds;
                        assert!(state.scroll_size.width > view.size.width);
                        assert!(
                            caret.left() >= view.left() && caret.right() <= view.right(),
                            "{step}, offset {offset} of {text}: {caret:?} is outside {view:?}"
                        );
                        let bounds = state.range_to_bounds(&(offset..offset)).unwrap();
                        assert_eq!(bounds.left(), caret.left(), "{step}, offset {offset}");
                        let utf16 = state.offset_to_utf16(offset);
                        let text_bounds = state.last_bounds.unwrap();
                        let ime = state
                            .bounds_for_range(utf16..utf16, text_bounds, window, cx)
                            .unwrap();
                        assert_eq!(ime.left(), caret.left(), "{step}, offset {offset}");
                        let ime = state
                            .bounds_for_range(0..utf16, text_bounds, window, cx)
                            .unwrap();
                        let end = caret.left().max(text_bounds.left() + px(1.));
                        assert!(
                            (ime.right() - end).abs() < px(0.1),
                            "{step}, offset {offset}"
                        );
                    });
                });
            };

            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                input.update(cx, |state, cx| state.home(&MoveHome, window, cx));
            });
            check(&mut cx, "Home");
            cx.update(|window, cx| input.update(cx, |state, cx| state.end(&MoveEnd, window, cx)));
            check(&mut cx, "End");

            for typed in ["x", "é", "🦀"] {
                cx.update(|window, cx| {
                    input.update(cx, |state, cx| {
                        state.replace_text_in_range(None, typed, window, cx);
                    });
                });
                check(&mut cx, "typing");
            }
            cx.update(|window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                input.update(cx, |state, cx| state.paste(&Paste, window, cx));
            });
            check(&mut cx, "paste");

            for _ in 0..input.read_with(&cx, |state, _| state.text.chars().count()) {
                cx.update(|window, cx| {
                    input.update(cx, |state, cx| state.left(&MoveLeft, window, cx));
                });
                check(&mut cx, "Left");
            }
            input.read_with(&cx, |state, _| {
                assert_eq!(state.cursor(), 0);
                assert_eq!(state.scroll_offset().x, px(0.));
            });
        }
    }

    /// Showing or hiding the value changes its width. A caret in view stays in
    /// view, at the end without a gap after it; a field at its start stays there.
    #[gpui::test]
    fn test_toggle_masked_keeps_the_caret_in_view(cx: &mut TestAppContext) {
        cx.update(crate::init);
        // Each crab is twice as wide as a mask character.
        let text = "🦀".repeat(50);
        let window = cx.open_window(size(px(240.), px(60.)), |window, cx| {
            TestRoot(cx.new(|cx| {
                crate::input::InputState::new(window, cx)
                    .masked(true)
                    .default_value(text.clone())
            }))
        });
        let input = window
            .root(cx)
            .unwrap()
            .read_with(cx, |view, _| view.0.clone());
        let mut cx = VisualTestContext::from_window(window.into(), cx);

        let caret_in_view = |cx: &mut VisualTestContext, step: &str| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let state = input.read(cx);
                let caret = state.last_layout.as_ref().unwrap().cursor_bounds.unwrap();
                let view = state.input_bounds;
                assert!(
                    caret.left() >= view.left() && caret.right() <= view.right(),
                    "{step}: {caret:?} is outside {view:?}"
                );
                caret.left()
            })
        };
        let toggle = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                input.update(cx, |state, cx| state.toggle_masked(window, cx));
            });
        };

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            input.update(cx, |state, cx| state.end(&MoveEnd, window, cx));
        });
        let end = caret_in_view(&mut cx, "End");
        toggle(&mut cx);
        assert_eq!(caret_in_view(&mut cx, "shown at the end"), end);
        toggle(&mut cx);
        assert_eq!(caret_in_view(&mut cx, "hidden at the end"), end);

        cx.update(|_, cx| {
            input.update(cx, |state, cx| state.move_to(text.len() / 2, None, cx));
        });
        caret_in_view(&mut cx, "middle");
        for step in ["shown in the middle", "hidden in the middle"] {
            toggle(&mut cx);
            caret_in_view(&mut cx, step);
        }

        // A new value shows its start, with the caret out of view at the end.
        for align in [TextAlign::Left, TextAlign::Right] {
            cx.update(|window, cx| {
                input.update(cx, |state, cx| {
                    state.set_text_align(align, cx);
                    state.set_value(text.clone(), window, cx);
                });
                window.draw(cx).clear(cx);
            });
            for _ in 0..2 {
                toggle(&mut cx);
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    let state = input.read(cx);
                    assert_eq!(state.cursor(), text.len());
                    assert_eq!(state.scroll_offset().x, px(0.), "{align:?}");
                });
            }
        }
    }

    /// Changing the mask and moving the caret in the same update still reveals
    /// the caret on the next draw, instead of scrolling against the old mask.
    #[gpui::test]
    fn test_set_masked_and_move_in_same_update_keeps_caret_in_view(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = "0123456789".repeat(5);
        let window = cx.open_window(size(px(240.), px(60.)), |window, cx| {
            TestRoot(
                cx.new(|cx| crate::input::InputState::new(window, cx).default_value(text.clone())),
            )
        });
        let input = window
            .root(cx)
            .unwrap()
            .read_with(cx, |view, _| view.0.clone());
        let mut cx = VisualTestContext::from_window(window.into(), cx);

        let assert_caret_in_view = |cx: &mut VisualTestContext, step: &str| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let state = input.read(cx);
                let caret = state.last_layout.as_ref().unwrap().cursor_bounds.unwrap();
                let view = state.input_bounds;
                assert!(
                    caret.left() >= view.left() && caret.right() <= view.right(),
                    "{step}: {caret:?} is outside {view:?}"
                );
            });
        };

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            input.update(cx, |state, cx| {
                state.set_masked(true, window, cx);
                state.end(&MoveEnd, window, cx);
            });
        });
        assert_caret_in_view(&mut cx, "masked and End in one update");

        cx.update(|window, cx| {
            input.update(cx, |state, cx| state.home(&MoveHome, window, cx));
            window.draw(cx).clear(cx);
            input.update(cx, |state, cx| {
                state.set_masked(false, window, cx);
                state.end(&MoveEnd, window, cx);
            });
        });
        assert_caret_in_view(&mut cx, "unmasked and End in one update");

        // After `set_value`, the caret is already at the end and out of view;
        // masking and pressing End in one update still brings it into view.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| state.set_value(text.clone(), window, cx));
            window.draw(cx).clear(cx);
            input.update(cx, |state, cx| {
                state.set_masked(true, window, cx);
                state.end(&MoveEnd, window, cx);
            });
        });
        assert_caret_in_view(&mut cx, "masked and End from out-of-view end");

        // Selecting the whole value brings the end that moved into view. The
        // caret is at the end here, then at the start.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_masked(false, window, cx);
                state.select_to_start(&SelectToStart, window, cx);
            });
        });
        assert_caret_in_view(&mut cx, "unmasked and selected to the start");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_masked(true, window, cx);
                state.set_selected_range(0..text.len(), cx);
            });
        });
        assert_caret_in_view(&mut cx, "masked and selected to the end");

        // `set_value` followed by `set_masked` without moving keeps the start.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value(text.clone(), window, cx);
                state.set_masked(false, window, cx);
            });
            window.draw(cx).clear(cx);
            let state = input.read(cx);
            assert_eq!(state.cursor(), text.len());
            assert_eq!(state.scroll_offset().x, px(0.));
        });
    }

    #[gpui::test]
    fn test_single_line_removes_newlines(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state.default_value("default\nvalue"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                assert_eq!(state.value(), "defaultvalue");

                state.set_value("first\nsecond\r\nthird\rfourth", window, cx);
                assert_eq!(state.value(), "firstsecondthirdfourth");

                state.set_value("", window, cx);
                state.insert("a\nb", window, cx);
                assert_eq!(state.value(), "ab");
            });

            cx.write_to_clipboard(ClipboardItem::new_string("a\r\nb\nc\rd".to_string()));
            input.update(cx, |state, cx| {
                state.set_value("", window, cx);
                state.paste(&Paste, window, cx);
                assert_eq!(state.value(), "a b c d");
            });

            // Issue #4718: a pasted line break separates words; a tab is still dropped.
            for (clip, expected) in [
                ("12\n34", "12 34"),
                ("12\r\n34", "12 34"),
                ("12\r34", "12 34"),
                ("12\t34", "1234"),
            ] {
                cx.write_to_clipboard(ClipboardItem::new_string(clip.to_string()));
                input.update(cx, |state, cx| {
                    state.set_value("", window, cx);
                    state.paste(&Paste, window, cx);
                    assert_eq!(state.value(), expected, "{clip:?}");
                });
            }
        });

        cx.run_until_parked();
    }

    /// A number field keeps dropping pasted line breaks: a space is not a
    /// digit, so `12\n34` still pastes as `1234`. See issue #4718.
    #[gpui::test]
    fn test_single_line_number_paste_still_drops_line_breaks(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| {
            state.mask_pattern(MaskPattern::Number {
                separator: None,
                fraction: None,
            })
        });
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("", window, cx);
                cx.write_to_clipboard(ClipboardItem::new_string("12\n34".to_string()));
                state.paste(&Paste, window, cx);
                assert_eq!(state.value(), "1234");
            });
        });

        cx.run_until_parked();
    }

    /// Tab is bound to `IndentInline`, which a single-line input propagates.
    /// Unhandled, the keystroke reaches the input as text, so the field
    /// drops the tab as it drops a newline. See issue #4069.
    #[gpui::test]
    fn test_single_line_removes_tabs(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| state.focus(window, cx));
        });
        cx.run_until_parked();

        cx.simulate_input("a");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("b");
        input.read_with(&cx, |state, _| assert_eq!(state.value(), "ab"));

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("c\td\ne", window, cx);
                assert_eq!(state.value(), "cde");
            });
        });
    }

    /// Pasting text with line breaks into a single-line input keeps the
    /// tokens apart: each `\n`, `\r\n` or `\r` becomes one space, as a
    /// browser does, while tabs are still dropped. See issue #4718.
    #[gpui::test]
    fn test_single_line_paste_turns_line_breaks_into_spaces(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                for (clip, expected) in [
                    ("12\n34", "12 34"),
                    ("12\r\n34", "12 34"),
                    ("12\r34", "12 34"),
                    ("12\t34", "1234"),
                ] {
                    state.set_value("", window, cx);
                    cx.write_to_clipboard(ClipboardItem::new_string(clip.to_string()));
                    state.paste(&Paste, window, cx);
                    assert_eq!(state.value(), expected, "pasting {clip:?}");
                }
            });
        });

        cx.run_until_parked();
    }

    /// `replace_all` on a multi-line (non-code-editor) input clears the
    /// selection to `0..0` and resets the scroll offset, but does not set a
    /// deferred scroll offset (single-line only).
    #[gpui::test]
    fn test_replace_all_multi_line(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("foo\nbar", window, cx);
                state.replace_all("baz\nqux", window, cx);
                assert_eq!(state.value(), "baz\nqux");
                assert_eq!(
                    state.selected_range(),
                    0..0,
                    "multi-line selection should be cleared after replace_all"
                );
                assert_eq!(
                    state.scroll_handle.offset(),
                    point(px(0.), px(0.)),
                    "the scroll offset should be reset to the start"
                );
                assert!(
                    state.deferred_scroll_offset.is_none(),
                    "multi-line should not set a deferred scroll offset"
                );
            });
        });
    }

    /// Unlike `set_value`, `replace_all` records the change so the user can
    /// undo it back to the previous text and redo to the new text.
    #[gpui::test]
    fn test_replace_all_preserves_undo_history(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                // Seed with a value and clear history so the baseline is clean.
                state.set_value("first", window, cx);
                assert!(
                    !state.undo_manager.has_undos(),
                    "history should be empty after set_value"
                );

                // replace_all records a single undoable change.
                state.replace_all("second", window, cx);
                assert_eq!(state.value(), "second");
                assert!(
                    state.undo_manager.has_undos(),
                    "replace_all should record an undo step"
                );

                // Undo restores the previous text.
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "first");

                // Redo reapplies the replacement.
                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "second");
            });
        });
    }

    /// `replace_all` on a code editor marks a pending update and resets LSP
    /// state, so diagnostics/completions refresh against the new text.
    #[gpui::test]
    fn test_replace_all_code_editor(cx: &mut TestAppContext) {
        let input_view = InputView::new(cx);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                // Plant a pending-update flag and some LSP state to verify reset.
                state.set_value("select 1", window, cx);
                state._pending_update = false;

                state.replace_all("select 2", window, cx);
                assert_eq!(state.value(), "select 2");
                assert!(
                    state._pending_update,
                    "replace_all on a code editor should request a pending update"
                );
            });
        });
    }

    #[gpui::test]
    fn test_set_selected_range(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state.default_value("hello world"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|_, cx| {
            input.update(cx, |s, cx| {
                s.set_selected_range(0..5, cx);
                assert_eq!(s.selected_range(), 0..5);
                assert_eq!(s.selected_text().to_string(), "hello");

                s.set_selected_range(6..11, cx);
                assert_eq!(s.selected_text().to_string(), "world");

                // clamped + collapsed
                s.set_selected_range(100..100, cx);
                assert_eq!(s.selected_range(), 11..11);
            });
        });
    }

    /// A single-edit batch round-trips through undo/redo.
    #[gpui::test]
    fn test_replace_text_in_ranges_single_edit(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state.default_value("hello world"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |s, cx| {
                s.replace_text_in_ranges(&[(0..5, "HELLO".to_string())], window, cx);
                assert_eq!(s.value(), "HELLO world");

                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), "hello world");

                s.redo(&Redo, window, cx);
                assert_eq!(s.value(), "HELLO world");
            });
        });
    }

    /// A single undo restores the exact original text and a single redo
    /// re-applies all edits, verifying the back-to-front application ordering.
    #[gpui::test]
    fn test_replace_text_in_ranges_multi_edit_transaction(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state.default_value("aaa bbb ccc"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |s, cx| {
                // Two edits at different positions, given in pre-edit
                // coordinates and in arbitrary (non-sorted) order.
                s.replace_text_in_ranges(
                    &[(0..3, "X".to_string()), (8..11, "Y".to_string())],
                    window,
                    cx,
                );
                assert_eq!(s.value(), "X bbb Y");

                // One collapsed cursor per edit, at the end of each inserted text.
                let cursors: Vec<usize> =
                    s.selections.iter().map(|sel| sel.cursor_offset()).collect();
                assert_eq!(cursors, vec![1, 7]);

                // The whole batch is a single undo transaction.
                assert_eq!(s.undo_manager.undo_count(), 1);

                // One undo restores the exact original text.
                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), "aaa bbb ccc");

                // One redo re-applies all edits.
                s.redo(&Redo, window, cx);
                assert_eq!(s.value(), "X bbb Y");
            });
        });
    }

    #[gpui::test]
    fn test_editor_replace_ranges_single_undo_step(cx: &mut TestAppContext) {
        let input_view = InputView::build_editor(cx, |state| state.default_value("ab cd"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let editor = input_view.input;
        let changes = Rc::new(Cell::new(0usize));
        let changes_for_sub = changes.clone();

        cx.update(|_, cx| {
            cx.subscribe(&editor, move |_, event: &InputEvent, _| {
                if matches!(event, InputEvent::Change) {
                    changes_for_sub.set(changes_for_sub.get() + 1);
                }
            })
            .detach();
        });

        cx.update(|window, cx| {
            editor.update(cx, |s, cx| {
                s.set_selections(vec![(0..2, false), (3..5, false)], cx);
                s.replace_ranges([(0..2, "xxxx"), (3..5, "y")], window, cx);
                assert_eq!(s.value(), "xxxx y");
                assert_eq!(s.undo_manager.undo_count(), 1);
            });
        });
        assert_eq!(changes.get(), 1);

        cx.update(|window, cx| {
            editor.update(cx, |s, cx| {
                // Callers can restore or override selections after the batch.
                s.set_selections(vec![(4..4, false)], cx);
                assert_eq!(s.selections(), vec![(4..4, false)]);

                // One undo restores the full pre-batch text and selections.
                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), "ab cd");
                assert_eq!(s.selections(), vec![(0..2, false), (3..5, false)]);

                // One redo re-applies both edits together.
                s.redo(&Redo, window, cx);
                assert_eq!(s.value(), "xxxx y");

                // Owned String and SharedString values are also accepted.
                s.replace_ranges(vec![(0..4, String::from("hi"))], window, cx);
                assert_eq!(s.value(), "hi y");
                s.replace_ranges(vec![(3..4, SharedString::from("there"))], window, cx);
                assert_eq!(s.value(), "hi there");
            });
        });
    }

    #[gpui::test]
    fn test_editor_replace_ranges_ordering_and_adjacent_inserts(cx: &mut TestAppContext) {
        let input_view = InputView::build_editor(cx, |state| state.default_value("ab cd"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let editor = input_view.input;

        cx.update(|window, cx| {
            editor.update(cx, |s, cx| {
                // Unsorted ranges apply in pre-edit coordinates.
                s.replace_ranges([(3..5, "y"), (0..2, "xxxx")], window, cx);
                assert_eq!(s.value(), "xxxx y");
                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), "ab cd");

                // An empty insertion right before a non-empty edit at the same start offset.
                s.replace_ranges([(2..2, "!"), (2..5, "Z")], window, cx);
                assert_eq!(s.value(), "ab!Z");
                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), "ab cd");
                s.redo(&Redo, window, cx);
                assert_eq!(s.value(), "ab!Z");
                s.undo(&Undo, window, cx);

                // Multiple empty insertions at the same offset preserve input order.
                s.replace_ranges([(2..2, "A"), (2..2, "B")], window, cx);
                assert_eq!(s.value(), "abAB cd");
                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), "ab cd");
                s.redo(&Redo, window, cx);
                assert_eq!(s.value(), "abAB cd");
            });
        });
    }

    #[gpui::test]
    fn test_editor_replace_ranges_edge_cases(cx: &mut TestAppContext) {
        let input_view = InputView::build_editor(cx, |state| state.default_value("ab cd"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let editor = input_view.input;
        let changes = Rc::new(Cell::new(0usize));
        let changes_for_sub = changes.clone();

        cx.update(|_, cx| {
            cx.subscribe(&editor, move |_, event: &InputEvent, _| {
                if matches!(event, InputEvent::Change) {
                    changes_for_sub.set(changes_for_sub.get() + 1);
                }
            })
            .detach();
        });

        cx.update(|window, cx| {
            editor.update(cx, |s, cx| {
                s.set_selected_range(1..2, cx);

                // Empty batch does nothing.
                s.replace_ranges(Vec::<(Range<usize>, &str)>::new(), window, cx);
                assert_eq!(s.value(), "ab cd");
                assert_eq!(s.selected_range(), 1..2);
                assert_eq!(s.undo_manager.undo_count(), 0);

                // Overlapping ranges leave the document unchanged.
                for overlapping in [
                    vec![(0..3, "X"), (2..5, "Y")],
                    vec![(0..2, "X"), (0..2, "Y")],
                    vec![(0..5, "X"), (2..2, "Y")],
                ] {
                    s.replace_ranges(overlapping, window, cx);
                    assert_eq!(s.value(), "ab cd");
                    assert_eq!(s.selected_range(), 1..2);
                    assert_eq!(s.undo_manager.undo_count(), 0);
                }
            });
        });
        assert_eq!(changes.get(), 0);

        cx.update(|window, cx| {
            editor.update(cx, |s, cx| {
                // Multi-byte UTF-8 boundary clipping, out-of-bounds clamping, and inverted range.
                s.set_value("a😀b", window, cx);
                // Two sub-ranges inside the same 4-byte emoji expand to 1..5 and overlap -> no-op.
                s.replace_ranges([(1..2, "X"), (3..4, "Y")], window, cx);
                assert_eq!(s.value(), "a😀b");
                assert_eq!(s.undo_manager.undo_count(), 0);

                // Mid-char non-empty range expands to 1..5, out-of-bounds clamps to 6..6.
                s.replace_ranges([(2..3, "X"), (100..200, "!")], window, cx);
                assert_eq!(s.value(), "aXb!");
                assert_eq!(s.undo_manager.undo_count(), 1);
                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), "a😀b");

                // Mid-char empty insertion snaps left (1..1), inverted range inserts at clipped start.
                s.replace_ranges([(2..2, "["), (5..1, "]")], window, cx);
                assert_eq!(s.value(), "a[😀]b");
                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), "a😀b");
            });
        });
    }

    #[gpui::test]
    fn test_editor_replace_ranges_atomic_intent_and_disabled_readonly(cx: &mut TestAppContext) {
        let input_view = InputView::build_editor(cx, |state| state.default_value(""));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let editor = input_view.input;

        cx.update(|window, cx| {
            editor.update(cx, |s, cx| {
                // Single-edit replace_ranges is atomic and does not coalesce with typing or itself.
                s.replace_text_in_range(None, "a", window, cx);
                s.replace_ranges([(1..1, "b")], window, cx);
                s.replace_ranges([(2..2, "c")], window, cx);
                assert_eq!(s.value(), "abc");
                assert_eq!(s.undo_manager.undo_count(), 3);

                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), "ab");
                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), "a");

                // Disabled and readonly still allow programmatic updates without recording undo.
                s.set_disabled(true, cx);
                s.replace_ranges([(0..1, "disabled"), (1..1, "!")], window, cx);
                assert_eq!(s.value(), "disabled!");
                assert!(!s.undo_manager.has_undos());

                s.set_disabled(false, cx);
                s.set_readonly(true, cx);
                s.replace_ranges([(0..8, "readonly")], window, cx);
                assert_eq!(s.value(), "readonly!");
                assert!(!s.undo_manager.has_undos());
            });
        });
    }

    /// A multi-edit change reaches the highlighter once, with every edit in
    /// application order and the text right after each, which is what the
    /// default `update_batch` replays through `update` one edit at a time.
    #[gpui::test]
    fn test_replace_text_in_ranges_drives_the_highlighter_once(cx: &mut TestAppContext) {
        use crate::input::{FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter};
        use gpui::HighlightStyle;
        use std::cell::RefCell;

        struct RecordingHighlighter(Rc<RefCell<Vec<Vec<String>>>>);

        impl InputHighlighter for RecordingHighlighter {
            fn language(&self) -> SharedString {
                "recording".into()
            }

            fn update(
                &mut self,
                _: Option<InputEdit>,
                text: &Rope,
                _: bool,
                _: &mut Window,
                _: &mut Context<EditorState>,
            ) {
                self.0.borrow_mut().push(vec![text.to_string()]);
            }

            fn update_batch(
                &mut self,
                edits: &[(InputEdit, Rope)],
                _: bool,
                _: &mut Window,
                _: &mut Context<EditorState>,
            ) {
                let texts = edits.iter().map(|(_, text)| text.to_string()).collect();
                self.0.borrow_mut().push(texts);
            }

            fn styles(
                &self,
                range: &Range<usize>,
                _: &dyn HighlightStyleResolver,
            ) -> Vec<(Range<usize>, HighlightStyle)> {
                vec![(range.clone(), HighlightStyle::default())]
            }

            fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
                Vec::new()
            }
        }

        let updates = Rc::new(RefCell::new(Vec::new()));
        let input_view = InputView::new(cx);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |s, cx| {
                s.set_value("aaa bbb ccc", window, cx);
                let recorded = updates.clone();
                s.set_highlighter_factory(
                    Rc::new(move |_: &str| {
                        let highlighter: Box<dyn InputHighlighter> =
                            Box::new(RecordingHighlighter(recorded.clone()));
                        Some(highlighter)
                    }),
                    cx,
                );
                s.replace_text_in_ranges(
                    &[(0..3, "X".to_string()), (8..11, "Y".to_string())],
                    window,
                    cx,
                );
            });
        });

        assert_eq!(
            *updates.borrow(),
            vec![vec!["aaa bbb Y".to_string(), "X bbb Y".to_string()]]
        );
    }

    /// Undo and redo of a multi-edit transaction drive the highlighter once as a
    /// batch, coalesce contiguous fold-candidate extraction, and keep decorations
    /// and search matches consistent.
    #[gpui::test]
    fn test_replay_history_batches_highlighter_folds_and_decorations(cx: &mut TestAppContext) {
        use crate::input::{
            FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, RangeDecoration,
            TextDecoration,
        };
        use gpui::HighlightStyle;
        use std::cell::RefCell;

        struct CountingHighlighter {
            update_calls: Rc<RefCell<usize>>,
            batch_calls: Rc<RefCell<Vec<usize>>>,
            fold_extract_calls: Rc<RefCell<usize>>,
        }

        impl InputHighlighter for CountingHighlighter {
            fn language(&self) -> SharedString {
                "counting".into()
            }
            fn update(
                &mut self,
                _: Option<InputEdit>,
                _: &Rope,
                _: bool,
                _: &mut Window,
                _: &mut Context<EditorState>,
            ) {
                *self.update_calls.borrow_mut() += 1;
            }
            fn update_batch(
                &mut self,
                edits: &[(InputEdit, Rope)],
                _: bool,
                _: &mut Window,
                _: &mut Context<EditorState>,
            ) {
                self.batch_calls.borrow_mut().push(edits.len());
            }
            fn styles(
                &self,
                range: &Range<usize>,
                _: &dyn HighlightStyleResolver,
            ) -> Vec<(Range<usize>, HighlightStyle)> {
                vec![(range.clone(), HighlightStyle::default())]
            }
            fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
                let lines = text.lines_len();
                (0..lines / 2)
                    .map(|i| FoldRange::new(i * 2, i * 2 + 1))
                    .collect()
            }
            fn fold_ranges_for_edit(&self, range: Range<usize>, text: &Rope) -> Vec<FoldRange> {
                *self.fold_extract_calls.borrow_mut() += 1;
                let start_row = text.offset_to_point(range.start).row;
                let end_row = text.offset_to_point(range.end.min(text.len())).row;
                (start_row / 2..=end_row / 2)
                    .filter(|&i| i * 2 + 1 < text.lines_len())
                    .map(|i| FoldRange::new(i * 2, i * 2 + 1))
                    .collect()
            }
        }

        let update_calls = Rc::new(RefCell::new(0usize));
        let batch_calls = Rc::new(RefCell::new(Vec::<usize>::new()));
        let fold_extract_calls = Rc::new(RefCell::new(0usize));

        let doc = "fn a() {\n}\nfn b() {\n}\nfn c() {\n}\nfn d() {\n}\n";
        let input_view = InputView::new(cx);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        let mut _keep_deco = None;
        let mut _keep_range = None;

        cx.update(|window, cx| {
            input.update(cx, |s, cx| {
                let u = update_calls.clone();
                let b = batch_calls.clone();
                let f = fold_extract_calls.clone();
                s.set_highlighter_factory(
                    Rc::new(move |_: &str| {
                        Some(Box::new(CountingHighlighter {
                            update_calls: u.clone(),
                            batch_calls: b.clone(),
                            fold_extract_calls: f.clone(),
                        }) as Box<dyn InputHighlighter>)
                    }),
                    cx,
                );
                s.set_value(doc, window, cx);
                s.display_map.ensure_text_prepared(&s.text, cx);
                s.update_fold_candidates();

                // Track a decoration on line 2 ("fn b() {") and line 6 ("fn d() {").
                let l2 = s.text.line_start_offset(2);
                let l6 = s.text.line_start_offset(6);
                _keep_deco = Some(s.create_decorations_collection(
                    vec![TextDecoration::new(l2..l2 + 4, HighlightStyle::default())],
                    cx,
                ));
                _keep_range = Some(s.create_range_decorations_collection(
                    vec![RangeDecoration::new(l6..l6 + 4)],
                    cx,
                ));

                s.open_search(false, cx);
                s.search_session.matcher.update_query("fn ", false);
                s.update_search(cx);
                assert_eq!(s.search_session.matcher.len(), 4);

                *update_calls.borrow_mut() = 0;
                batch_calls.borrow_mut().clear();
                *fold_extract_calls.borrow_mut() = 0;

                // Indent all 8 lines as one batch.
                let edits: Vec<(Range<usize>, String)> = (0..8)
                    .map(|row| {
                        let off = s.text.line_start_offset(row);
                        (off..off, "  ".to_string())
                    })
                    .collect();
                s.replace_text_in_ranges(&edits, window, cx);

                assert_eq!(*update_calls.borrow(), 0);
                assert_eq!(*batch_calls.borrow(), vec![8]);
                assert_eq!(*fold_extract_calls.borrow(), 1);
                assert_eq!(s.search_session.matcher.len(), 4);
                assert_eq!(s.display_map.fold_candidates().len(), 4);

                // Undo should also batch into 1 highlighter call and 1 fold extraction.
                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), doc);
                assert_eq!(*update_calls.borrow(), 0);
                assert_eq!(*batch_calls.borrow(), vec![8, 8]);
                assert_eq!(*fold_extract_calls.borrow(), 2);
                assert_eq!(s.search_session.matcher.len(), 4);
                assert_eq!(s.display_map.fold_candidates().len(), 4);

                // Redo should also batch into 1 highlighter call and 1 fold extraction.
                s.redo(&Redo, window, cx);
                assert_eq!(*update_calls.borrow(), 0);
                assert_eq!(*batch_calls.borrow(), vec![8, 8, 8]);
                assert_eq!(*fold_extract_calls.borrow(), 3);
                assert_eq!(s.search_session.matcher.len(), 4);
                assert_eq!(s.display_map.fold_candidates().len(), 4);
            });
        });
    }

    /// Batch range/point adjustment matches sequential single-edit adjustment across
    /// insertions, deletions, replacements, and touching boundaries.
    #[test]
    fn test_adjust_range_for_edits_matches_sequential() {
        use crate::input::decorations::{
            adjust_range_for_edit, adjust_range_for_edits, prefix_deltas,
        };

        let batches: Vec<Vec<(Range<usize>, usize)>> = vec![
            vec![(0..0, 4), (5..5, 4), (10..10, 4)],
            vec![(0..3, 1), (3..5, 0), (5..5, 2), (8..12, 6)],
            vec![(2..2, 3), (2..2, 2), (6..9, 0)],
            vec![(0..10, 0)],
            vec![(1..4, 2), (4..7, 5), (7..10, 1)],
        ];

        for edits in &batches {
            let prefix = prefix_deltas(edits);
            for start in 0..=14 {
                for end in start..=14 {
                    let range = start..end;
                    let batched = adjust_range_for_edits(&range, edits, &prefix);

                    // Apply sequentially from highest offset to lowest (same as replace_text_in_ranges).
                    let mut seq = range.clone();
                    for (edit_range, inserted_len) in edits.iter().rev() {
                        seq = adjust_range_for_edit(&seq, edit_range, *inserted_len);
                    }
                    assert_eq!(
                        batched, seq,
                        "mismatch for range {range:?} with edits {edits:?}"
                    );
                }
            }
        }
    }

    /// One keypress records a single edit with the text right after it.
    #[gpui::test]
    fn test_last_input_edits_single_insert(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state.default_value("hello world"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_ranges(&[(5..5, " big".to_string())], window, cx);

                let edits = state.last_input_edits.as_slice();
                assert_eq!(edits.len(), 1);
                let (edit, text_after) = &edits[0];
                assert_eq!(edit.start_byte, 5);
                assert_eq!(edit.old_end_byte, 5);
                assert_eq!(edit.new_end_byte, 9);
                assert_eq!(edit.start_position, crate::input::Point::new(0, 5));
                assert_eq!(edit.old_end_position, crate::input::Point::new(0, 5));
                assert_eq!(edit.new_end_position, crate::input::Point::new(0, 9));
                assert_eq!(text_after.to_string(), "hello big world");
            });
        });
    }

    /// Deletion and a multi-line paste each describe their whole replacement.
    #[gpui::test]
    fn test_last_input_edits_delete_and_paste(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state.default_value("hello world"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_ranges(&[(5..11, String::new())], window, cx);
                assert_eq!(state.value(), "hello");

                let edits = state.last_input_edits.as_slice();
                assert_eq!(edits.len(), 1);
                let (edit, text_after) = &edits[0];
                assert_eq!(edit.start_byte, 5);
                assert_eq!(edit.old_end_byte, 11);
                assert_eq!(edit.new_end_byte, 5);
                assert_eq!(text_after.to_string(), "hello");

                state.replace_text_in_ranges(&[(5..5, "\nnext".to_string())], window, cx);
                assert_eq!(state.value(), "hello\nnext");

                let edits = state.last_input_edits.as_slice();
                assert_eq!(edits.len(), 1);
                let (edit, text_after) = &edits[0];
                assert_eq!(edit.start_byte, 5);
                assert_eq!(edit.old_end_byte, 5);
                assert_eq!(edit.new_end_byte, 10);
                assert_eq!(edit.start_position, crate::input::Point::new(0, 5));
                assert_eq!(edit.old_end_position, crate::input::Point::new(0, 5));
                assert_eq!(edit.new_end_position, crate::input::Point::new(1, 4));
                assert_eq!(text_after.to_string(), "hello\nnext");
            });
        });
    }

    /// A grouped change records every applied edit in application order.
    #[gpui::test]
    fn test_last_input_edits_grouped_change(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state.default_value("aaa bbb ccc"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_ranges(
                    &[(0..3, "X".to_string()), (8..11, "Y".to_string())],
                    window,
                    cx,
                );
                assert_eq!(state.value(), "X bbb Y");

                let edits = state.last_input_edits.as_slice();
                assert_eq!(edits.len(), 2);
                // The higher offset is applied first, before the lower one.
                assert_eq!(edits[0].0.start_byte, 8);
                assert_eq!(edits[0].0.old_end_byte, 11);
                assert_eq!(edits[0].0.new_end_byte, 9);
                assert_eq!(edits[0].0.start_position, crate::input::Point::new(0, 8));
                assert_eq!(edits[0].0.old_end_position, crate::input::Point::new(0, 11));
                assert_eq!(edits[0].0.new_end_position, crate::input::Point::new(0, 9));
                assert_eq!(edits[0].1.to_string(), "aaa bbb Y");

                assert_eq!(edits[1].0.start_byte, 0);
                assert_eq!(edits[1].0.old_end_byte, 3);
                assert_eq!(edits[1].0.new_end_byte, 1);
                assert_eq!(edits[1].0.start_position, crate::input::Point::new(0, 0));
                assert_eq!(edits[1].0.old_end_position, crate::input::Point::new(0, 3));
                assert_eq!(edits[1].0.new_end_position, crate::input::Point::new(0, 1));
                assert_eq!(edits[1].1.to_string(), "X bbb Y");
            });
        });
    }

    /// Edits are recorded even when no highlighter can be installed.
    #[gpui::test]
    fn test_last_input_edits_without_a_highlighter(cx: &mut TestAppContext) {
        let input_view = InputView::new(cx);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("fn main() {}", window, cx);
                let no_highlighter: InputHighlighterFactory = Rc::new(|_: &str| None);
                state.set_highlighter_factory(no_highlighter, cx);
                assert!(state.last_input_edits.as_slice().is_empty());

                state.replace_text_in_ranges(&[(12..12, "\n".to_string())], window, cx);
                assert_eq!(state.value(), "fn main() {}\n");

                let edits = state.last_input_edits.as_slice();
                assert_eq!(edits.len(), 1);
                let (edit, text_after) = &edits[0];
                assert_eq!(edit.start_byte, 12);
                assert_eq!(edit.old_end_byte, 12);
                assert_eq!(edit.new_end_byte, 13);
                assert_eq!(edit.start_position, crate::input::Point::new(0, 12));
                assert_eq!(edit.old_end_position, crate::input::Point::new(0, 12));
                assert_eq!(edit.new_end_position, crate::input::Point::new(1, 0));
                assert_eq!(text_after.to_string(), "fn main() {}\n");
            });
        });
    }

    /// `set_value` is silent and leaves no edits behind for the next change.
    #[gpui::test]
    fn test_last_input_edits_cleared_by_set_value(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state.default_value("hello"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_ranges(&[(5..5, "!".to_string())], window, cx);
                assert_eq!(state.last_input_edits.as_slice().len(), 1);

                state.set_value("replaced", window, cx);
                assert!(state.last_input_edits.as_slice().is_empty());

                state.replace_text_in_ranges(&[(8..8, "?".to_string())], window, cx);
                let edits = state.last_input_edits.as_slice();
                assert_eq!(edits.len(), 1);
                assert_eq!(edits[0].1.to_string(), "replaced?");
            });
        });
    }

    /// Apply an emitted batch as an incremental consumer would and verify every snapshot.
    fn replay_input_edits(text: &mut String, event: &InputEditsEvent) {
        for (edit, after) in event.edits() {
            let replacement = after.slice(edit.start_byte..edit.new_end_byte).to_string();
            text.replace_range(edit.start_byte..edit.old_end_byte, &replacement);
            assert_eq!(*text, after.to_string());
        }
    }

    #[gpui::test]
    fn input_edits_events_preserve_queued_changes_and_undo(cx: &mut TestAppContext) {
        let view = InputView::build_textarea(cx, |state| state.default_value("hello"));
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;
        let observed = Rc::new(std::cell::RefCell::new(Vec::<InputEditsEvent>::new()));
        let seen = observed.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&input, move |_, event: &InputEditsEvent, _| {
                seen.borrow_mut().push(event.clone());
            })
        });
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_ranges(&[(5..5, "!".into())], window, cx);
                state.replace_text_in_ranges(&[(6..6, "?".into())], window, cx);
                state.undo(&Undo, window, cx);
            });
        });
        let events = observed.borrow();
        assert!(events.len() >= 3);
        let mut text = "hello".to_string();
        for event in events.iter() {
            replay_input_edits(&mut text, event);
        }
        assert_eq!(
            text,
            input.read_with(&cx, |state, _| state.value().to_string())
        );
        assert_eq!(events[0].edits()[0].1.to_string(), "hello!");
        assert_eq!(events[1].edits()[0].1.to_string(), "hello!?");
    }

    #[gpui::test]
    fn input_edits_event_replays_ime_commit(cx: &mut TestAppContext) {
        let view = InputView::build_textarea(cx, |state| state.default_value(""));
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;
        let observed = Rc::new(std::cell::RefCell::new(Vec::<InputEditsEvent>::new()));
        let seen = observed.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&input, move |_, event: &InputEditsEvent, _| {
                seen.borrow_mut().push(event.clone());
            })
        });
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
                state.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
                state.replace_text_in_range(None, "你", window, cx);
            });
        });
        let events = observed.borrow();
        assert_eq!(events.len(), 1);
        let mut text = String::new();
        replay_input_edits(&mut text, &events[0]);
        assert_eq!(text, "你");
    }

    #[gpui::test]
    fn input_edits_event_replays_after_cancelled_composition(cx: &mut TestAppContext) {
        let view = InputView::build_textarea(cx, |state| state.default_value(""));
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;
        let observed = Rc::new(std::cell::RefCell::new(Vec::<InputEditsEvent>::new()));
        let seen = observed.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&input, move |_, event: &InputEditsEvent, _| {
                seen.borrow_mut().push(event.clone());
            })
        });
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
                state.replace_and_mark_text_in_range(None, "", None, window, cx);
                state.replace_text_in_range(None, "x", window, cx);
            });
        });
        let events = observed.borrow();
        assert_eq!(events.len(), 1);
        let mut text = String::new();
        replay_input_edits(&mut text, &events[0]);
        assert_eq!(text, "x");
    }

    #[gpui::test]
    fn input_edits_event_replays_mask_rewrite(cx: &mut TestAppContext) {
        let view = InputView::build(cx, |state| {
            state
                .mask_pattern(MaskPattern::Number {
                    separator: Some(','),
                    fraction: None,
                })
                .default_value("999")
        });
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;
        let observed = Rc::new(std::cell::RefCell::new(Vec::<InputEditsEvent>::new()));
        let seen = observed.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&input, move |_, event: &InputEditsEvent, _| {
                seen.borrow_mut().push(event.clone());
            })
        });
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_cursor_to(3);
                state.replace_text_in_range(None, "9", window, cx)
            });
        });
        let events = observed.borrow();
        assert_eq!(events.len(), 1);
        let mut text = "999".to_string();
        replay_input_edits(&mut text, &events[0]);
        assert_eq!(text, "9,999");
    }

    /// An IME composition (marking then commit) undoes as a single unit.
    #[gpui::test]
    fn test_ime_composition_undoes_as_one_unit(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state.default_value(""));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |s, cx| {
                // Simulate an IME composition: mark, refine, then commit.
                s.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
                s.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
                s.replace_text_in_range(None, "你", window, cx);
                assert_eq!(s.value(), "你");

                // The entire composition is one undo transaction.
                assert_eq!(s.undo_manager.undo_count(), 1);

                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), "");

                s.redo(&Redo, window, cx);
                assert_eq!(s.value(), "你");
            });
        });
    }

    /// A keystroke right after a committed composition must be its own undo
    /// entry, not merged into the (finalized) composition transaction.
    #[gpui::test]
    fn test_edit_after_composition_is_separate_undo(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state.default_value(""));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |s, cx| {
                s.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
                s.replace_text_in_range(None, "你", window, cx);
                assert_eq!(s.value(), "你");
                assert_eq!(s.undo_manager.undo_count(), 1);

                // Typing after the commit is a distinct transaction.
                s.replace_text_in_range(None, "x", window, cx);
                assert_eq!(s.value(), "你x");
                assert_eq!(s.undo_manager.undo_count(), 2);

                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), "你");
                s.undo(&Undo, window, cx);
                assert_eq!(s.value(), "");
            });
        });
    }

    /// Canceling a composition via `unmark_text` closes its transaction so it
    /// does not leak and swallow a later edit.
    #[gpui::test]
    fn test_composition_cancel_via_unmark_does_not_leak(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| state.default_value(""));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |s, cx| {
                // Start a composition, then cancel it via unmark.
                s.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
                s.unmark_text(window, cx);
                let after_cancel = s.undo_manager.undo_count();

                // A later edit is recorded independently.
                s.replace_text_in_range(None, "x", window, cx);
                assert_eq!(s.undo_manager.undo_count(), after_cancel + 1);
            });
        });
    }

    /// Pressing Delete at the end, or deleting a word or line at either end,
    /// changes nothing, so nothing is reported and the diagnostics stay.
    #[gpui::test]
    fn test_deleting_nothing_is_not_a_change(cx: &mut TestAppContext) {
        use crate::input::{Diagnostic, Position};
        use std::cell::Cell;
        use std::rc::Rc;

        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("hello", window, cx);
                state.diagnostics_mut().unwrap().push(Diagnostic::new(
                    Position::new(0, 0)..Position::new(0, 5),
                    "unknown word",
                ));
            });
        });
        let changes = Rc::new(Cell::new(0));
        let _subscription = cx.update(|_, cx| {
            let changes = changes.clone();
            cx.subscribe(&input, move |_, event: &InputEvent, _| {
                if matches!(event, InputEvent::Change) {
                    changes.set(changes.get() + 1);
                }
            })
        });

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_selected_range(5..5, cx);
                state.delete(&Delete, window, cx);
                state.delete_next_word(&DeleteToNextWordEnd, window, cx);
                state.delete_to_end_of_line(&DeleteToEndOfLine, window, cx);
                state.set_selected_range(0..0, cx);
                state.delete_previous_word(&DeleteToPreviousWordStart, window, cx);
                state.delete_to_beginning_of_line(&DeleteToBeginningOfLine, window, cx);
                assert_eq!(state.value(), "hello");
                assert_eq!(state.diagnostics().unwrap().len(), 1);
            });
        });
        assert_eq!(changes.get(), 0);

        cx.update(|window, cx| {
            input.update(cx, |state, cx| state.delete(&Delete, window, cx));
        });
        assert_eq!(changes.get(), 1);
        assert_eq!(input.read_with(&cx, |state, _| state.value()), "ello");
    }

    #[gpui::test]
    fn test_unmark_text_notifies_when_clearing_marked_range(cx: &mut TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        let input_view = InputView::build(cx, |state| state.default_value("hello"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        let notify_count = Rc::new(Cell::new(0usize));
        let change_count = Rc::new(Cell::new(0usize));
        let _subscriptions = cx.update(|_window, cx| {
            let notify_count = notify_count.clone();
            let observe = cx.observe(&input, move |_, _| {
                notify_count.set(notify_count.get() + 1);
            });
            let change_count = change_count.clone();
            let subscribe = cx.subscribe(&input, move |_, event: &InputEvent, _| {
                if matches!(event, InputEvent::Change) {
                    change_count.set(change_count.get() + 1);
                }
            });
            (observe, subscribe)
        });

        // Case 1: marked range covers existing text (text unchanged from ime_original_text).
        // unmark_text must still notify so the composition underline is cleared.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(Some(0..5), "hello", None, window, cx);
                assert!(state.marked_text_range(window, cx).is_some());
            });
        });
        cx.run_until_parked();
        notify_count.set(0);
        change_count.set(0);

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.unmark_text(window, cx);
                assert!(state.marked_text_range(window, cx).is_none());
            });
        });
        cx.run_until_parked();
        assert_eq!(notify_count.get(), 1);
        assert_eq!(change_count.get(), 0);

        // Calling unmark_text again without a marked range should not emit a redundant notify.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.unmark_text(window, cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(notify_count.get(), 1);

        // Case 2: marked text changed the content; unmark_text emits Change and notifies.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(None, "!", Some(1..1), window, cx);
                assert!(state.marked_text_range(window, cx).is_some());
            });
        });
        cx.run_until_parked();
        notify_count.set(0);
        change_count.set(0);

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.unmark_text(window, cx);
                assert!(state.marked_text_range(window, cx).is_none());
            });
        });
        cx.run_until_parked();
        assert_eq!(notify_count.get(), 1);
        assert_eq!(change_count.get(), 1);
    }

    /// Leaving a field commits an in-progress IME composition instead of
    /// leaving it marked: the preedit becomes text, and the field no longer
    /// reports a marked range to the next input handler.
    #[gpui::test]
    fn test_blur_commits_ime_composition(cx: &mut TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        let input_view = InputView::build_textarea(cx, |state| state.default_value(""));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        let changes = Rc::new(Cell::new(0usize));
        let observed = changes.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&input, move |_, event: &InputEvent, _| {
                if matches!(event, InputEvent::Change) {
                    observed.set(observed.get() + 1);
                }
            })
        });

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.focus(window, cx);
                state.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
                assert!(state.marked_text_range(window, cx).is_some());
            });
        });
        cx.run_until_parked();
        changes.set(0);

        // Focus moves away, for example to a button or another field.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| state.on_blur(window, cx));
        });

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                assert!(state.marked_text_range(window, cx).is_none());
                assert_eq!(state.value(), "ni");
            });
        });
        assert_eq!(changes.get(), 1);
    }

    #[gpui::test]
    fn test_set_selected_range_clips_to_utf8_boundaries(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state.default_value("éx"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_selected_range(0..1, cx);
                assert_eq!(state.selected_range(), 0..2);
                state.copy(&Copy, window, cx);

                state.set_selected_range(1..1, cx);
                assert_eq!(state.selected_range(), 0..0);
            });
        });
    }

    #[gpui::test]
    fn test_is_composing_lifecycle(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state.default_value("hello"));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                assert!(!state.is_composing());

                state.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
                assert!(state.is_composing());
                assert!(state.marked_text_range(window, cx).is_some());

                // Committing the composition clears the marked range.
                state.replace_text_in_range(None, "你", window, cx);
                assert!(!state.is_composing());
                assert!(state.marked_text_range(window, cx).is_none());

                // Starting another composition and ending it with unmark_text.
                state.replace_and_mark_text_in_range(None, "hao", Some(3..3), window, cx);
                assert!(state.is_composing());
                state.unmark_text(window, cx);
                assert!(!state.is_composing());
                assert!(state.marked_text_range(window, cx).is_none());

                // Replacing the marked range with empty text also ends composition.
                state.replace_and_mark_text_in_range(None, "a", Some(1..1), window, cx);
                assert!(state.is_composing());
                state.replace_and_mark_text_in_range(None, "", None, window, cx);
                assert!(!state.is_composing());
            });
        });
    }

    #[gpui::test]
    fn test_ime_selection_is_relative_to_replacement_start(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state.default_value("你好 "));
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_selected_range(7..7, cx);
                state.replace_and_mark_text_in_range(None, "s", Some(1..1), window, cx);
                state.replace_and_mark_text_in_range(None, "sh", Some(2..2), window, cx);

                assert_eq!(state.value(), "你好 sh");
                assert_eq!(state.selected_range(), 9..9);
                assert_eq!(state.ime_marked_range, Some((7..9).into()));
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_composition_is_one_undo_group(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("a", window, cx);
                state.replace_and_mark_text_in_range(None, "s", None, window, cx);
                state.replace_and_mark_text_in_range(None, "sh", None, window, cx);
                state.replace_text_in_range(None, "是", window, cx);
                assert_eq!(state.value(), "a是");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "a");
                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "a是");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_composition_resumes_after_readonly(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("a", window, cx);
                state.replace_and_mark_text_in_range(None, "s", None, window, cx);
                state.set_readonly(true, cx);
                state.set_readonly(false, cx);
                state.replace_and_mark_text_in_range(None, "sh", None, window, cx);
                state.replace_text_in_range(None, "是", window, cx);
                assert_eq!(state.value(), "a是");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "as");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "a");
                assert!(!state.undo_manager.has_undos());
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_consecutive_compositions_are_separate_groups(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                // First composition: "jin" -> "今天"
                state.replace_and_mark_text_in_range(None, "j", None, window, cx);
                state.replace_and_mark_text_in_range(None, "jin", None, window, cx);
                state.replace_text_in_range(None, "今天", window, cx);
                // Second composition: "wo" -> "我们"
                state.replace_and_mark_text_in_range(None, "w", None, window, cx);
                state.replace_and_mark_text_in_range(None, "wo", None, window, cx);
                state.replace_text_in_range(None, "我们", window, cx);
                assert_eq!(state.value(), "今天我们");
                assert_eq!(state.selected_range(), 12..12);

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "今天");
                assert_eq!(state.selected_range(), 6..6);

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
                assert_eq!(state.selected_range(), 0..0);

                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "今天");
                assert_eq!(state.selected_range(), 6..6);

                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "今天我们");
                assert_eq!(state.selected_range(), 12..12);
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_typing_after_composition_is_a_separate_group(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(None, "n", None, window, cx);
                state.replace_text_in_range(None, "你", window, cx);
                state.undo_manager.set_pending_intent(EditIntent::Typing);
                state.replace_text_in_range(None, "a", window, cx);
                state.undo_manager.set_pending_intent(EditIntent::Typing);
                state.replace_text_in_range(None, "b", window, cx);
                assert_eq!(state.value(), "你ab");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "你");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_composition_cancel_leaves_no_entry(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("a", window, cx);
                state.replace_and_mark_text_in_range(None, "s", None, window, cx);
                state.replace_and_mark_text_in_range(None, "", None, window, cx);

                assert_eq!(state.value(), "a");
                assert!(!state.undo_manager.has_undos());
            });
        });
    }

    /// The macOS Korean IME rewrites the character it just inserted.
    #[gpui::test]
    fn test_undo_manager_ime_rewrites_of_typed_char_are_one_group(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("é ", window, cx);
                state.set_selected_range(3..3, cx);
                // g k s r m f: "ㅎ" -> "하" -> "한", then "ㄱ" -> "그" -> "글"
                state.replace_text_in_range(None, "ㅎ", window, cx);
                state.replace_text_in_range(Some(2..3), "하", window, cx);
                state.replace_text_in_range(Some(2..3), "한", window, cx);
                state.replace_text_in_range(None, "ㄱ", window, cx);
                state.replace_text_in_range(Some(3..4), "그", window, cx);
                state.replace_text_in_range(Some(3..4), "글", window, cx);
                assert_eq!(state.value(), "é 한글");
                assert_eq!(state.undo_manager.undo_count(), 1);

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "é ");
                assert_eq!(state.selected_range(), 3..3);

                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "é 한글");
                assert_eq!(state.selected_range(), 9..9);
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_rewrite_after_cursor_movement_is_separate(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "c", window, cx);
                state.replace_text_in_range(None, "e", window, cx);
                state.left(&MoveLeft, window, cx);
                state.right(&MoveRight, window, cx);
                state.replace_text_in_range(Some(1..2), "é", window, cx);
                assert_eq!(state.value(), "cé");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "ce");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_selection_restored_by_undo_and_redo(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("abc", window, cx);
                state.set_selected_range(1..2, cx);
                state.replace_text_in_range(None, "X", window, cx);

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "abc");
                assert_eq!(state.selected_range(), 1..2);

                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "aXc");
                assert_eq!(state.selected_range(), 2..2);
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_forward_delete_restores_cursor(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("abc", window, cx);
                state.set_selected_range(1..1, cx);
                state.delete(&Delete, window, cx);

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "abc");
                assert_eq!(state.selected_range(), 1..1);
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_selection_movement_preserves_redo(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "ab", window, cx);
                state.undo(&Undo, window, cx);
                state.set_selected_range(0..0, cx);
                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "ab");

                state.undo(&Undo, window, cx);
                state.replace_text_in_range(None, "x", window, cx);
                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "x");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_noop_edit_preserves_redo(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
                state.move_to(0, None, cx);
                state.replace_text_in_range(None, "", window, cx);
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "a");
                assert_eq!(state.cursor(), 1);
            });
        });
    }

    #[gpui::test]
    fn test_cursor_round_trip_stops_typing_coalescing(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
                state.left(&MoveLeft, window, cx);
                state.right(&MoveRight, window, cx);
                state.replace_text_in_range(None, "b", window, cx);

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "a");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_noop_edit_breaks_coalescing_without_clearing_history(
        cx: &mut TestAppContext,
    ) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "alpha", window, cx);
                state.replace_text_in_range(None, "", window, cx);
                state.replace_text_in_range(None, "beta", window, cx);
                assert_eq!(state.value(), "alphabeta");

                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "alpha");
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "");
            });
        });
    }

    #[gpui::test]
    fn test_undo_manager_masked_redo_restores_actual_cursor(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| {
            state.mask_pattern(MaskPattern::Number {
                separator: Some(','),
                fraction: None,
            })
        });
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("12345", window, cx);
                state.set_selected_range(2..2, cx);
                state.replace_text_in_range(None, "9", window, cx);
                let selection_after_edit = state.selected_range();
                assert_ne!(selection_after_edit.end, state.value().len());

                state.undo(&Undo, window, cx);
                state.redo(&Redo, window, cx);
                assert_eq!(state.selected_range(), selection_after_edit);
            });
        });
    }

    #[gpui::test]
    fn initial_folds_apply_once_as_candidates_arrive(cx: &mut TestAppContext) {
        use crate::input::FoldRange;

        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_value("a\nb\nc\nd\ne\nf\ng\nh\ni\nj", window, cx);
                let outer = FoldRange::new(0, 5);
                let nested = FoldRange::new(2, 4);
                let sibling = FoldRange::new(6, 9);
                state.apply_highlighter_fold_candidates(vec![outer, nested], cx);
                assert!(state.set_folded(0, true, cx));
                state.set_initial_folded_lines([2, 2, 6, usize::MAX], cx);
                assert_eq!(state.display_map.folded_ranges(), &[outer, nested]);

                assert!(state.set_folded(2, false, cx));
                state.apply_highlighter_fold_candidates(vec![outer, nested, sibling], cx);
                assert_eq!(state.display_map.folded_ranges(), &[outer, sibling]);
                assert!(state.display_map.is_buffer_line_hidden(7));
            });
        });
    }

    /// New candidates decide what stays folded, so the lines of a fold they
    /// drop or shorten show again while the other folds stay closed.
    #[gpui::test]
    fn folds_follow_their_candidates(cx: &mut TestAppContext) {
        use crate::input::FoldRange;

        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_value("a\nb\nc\nd\ne\nf\ng\nh\ni\nj", window, cx);
                let first = FoldRange::new(0, 3);
                state.apply_highlighter_fold_candidates(vec![first, FoldRange::new(4, 9)], cx);
                assert!(state.set_folded(0, true, cx));
                assert!(state.set_folded(4, true, cx));
                assert!(state.display_map.is_buffer_line_hidden(8));

                let shorter = FoldRange::new(4, 7);
                state.apply_highlighter_fold_candidates(vec![first, shorter], cx);
                assert_eq!(state.display_map.folded_ranges(), &[first, shorter]);
                assert!(state.display_map.is_buffer_line_hidden(6));
                assert!(!state.display_map.is_buffer_line_hidden(8));

                state.apply_highlighter_fold_candidates(vec![first], cx);
                assert_eq!(state.display_map.folded_ranges(), &[first]);
                assert!(state.display_map.is_buffer_line_hidden(1));
                assert!(!state.display_map.is_buffer_line_hidden(6));
            });
        });
    }

    #[gpui::test]
    fn initial_folds_can_be_replaced_or_cancelled_before_parsing(cx: &mut TestAppContext) {
        use crate::input::FoldRange;

        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                let first = FoldRange::new(0, 3);
                let second = FoldRange::new(4, 7);
                state.set_value("a\nb\nc\nd\ne\nf\ng\nh", window, cx);
                state.set_initial_folded_lines([0], cx);
                state.set_initial_folded_lines([4], cx);
                state.apply_highlighter_fold_candidates(vec![first, second], cx);
                assert_eq!(state.display_map.folded_ranges(), &[second]);

                state.apply_highlighter_fold_candidates(vec![], cx);
                state.set_initial_folded_lines([0], cx);
                state.unfold_all(cx);
                state.apply_highlighter_fold_candidates(vec![first], cx);
                assert!(state.display_map.folded_ranges().is_empty());

                state.apply_highlighter_fold_candidates(vec![], cx);
                state.set_initial_folded_lines([0], cx);
                state.set_value("w\nx\ny\nz", window, cx);
                state.apply_highlighter_fold_candidates(vec![first], cx);
                assert!(state.display_map.folded_ranges().is_empty());

                state.apply_highlighter_fold_candidates(vec![], cx);
                state.set_initial_folded_lines([0], cx);
                state.insert("new\n", window, cx);
                state.apply_highlighter_fold_candidates(vec![first], cx);
                assert!(state.display_map.folded_ranges().is_empty());

                state.apply_highlighter_fold_candidates(vec![], cx);
                state.set_initial_folded_lines([0], cx);
                state.set_folding(false, window, cx);
                state.set_initial_folded_lines([0], cx);
                state.set_folding(true, window, cx);
                state.apply_highlighter_fold_candidates(vec![first], cx);
                assert!(state.display_map.folded_ranges().is_empty());
            });
        });
    }

    /// fold_all, fold_at_level and unfold_all change only the folded set; the
    /// candidates stay. A level counts the candidates that contain a range.
    /// The next edit clamps the rows to the limits, which panics when the
    /// maximum is below the minimum.
    #[gpui::test]
    fn test_auto_grow_accepts_a_maximum_below_the_minimum(cx: &mut TestAppContext) {
        fn rows_after_typing(view: &InputView<TextareaMode>, cx: &mut TestAppContext) -> usize {
            view.window_handle
                .update(cx, |_, window, cx| {
                    view.input.update(cx, |state, cx| {
                        state.replace_text_in_range(None, "a", window, cx);
                        state.mode.rows()
                    })
                })
                .unwrap()
        }

        let view = InputView::build_textarea(cx, |state| state.auto_grow(3, 2));
        assert_eq!(rows_after_typing(&view, cx), 3);

        view.input
            .update(cx, |state, cx| state.set_auto_grow(3, 6, cx));
        view.input.update(cx, |state, cx| state.set_rows(2, cx));
        assert_eq!(rows_after_typing(&view, cx), 2);

        let view = InputView::build_textarea(cx, |state| state.auto_grow(3, 6).rows(2));
        assert_eq!(rows_after_typing(&view, cx), 2);
    }

    #[gpui::test]
    fn test_fold_all_and_fold_at_level(cx: &mut TestAppContext) {
        use crate::input::FoldRange;

        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        // Level 1: 0..=9; level 2: 1..=4 and 5..=8; level 3: 2..=3.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("a\nb\nc\nd\ne\nf\ng\nh\ni\nj", window, cx);
                state.apply_highlighter_fold_candidates(
                    vec![
                        FoldRange::new(0, 9),
                        FoldRange::new(1, 4),
                        FoldRange::new(2, 3),
                        FoldRange::new(5, 8),
                    ],
                    cx,
                );
            });
        });
        let folded = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                input.read_with(cx, |state, _| {
                    state
                        .display_map
                        .folded_ranges()
                        .iter()
                        .map(|f| f.start_line)
                        .collect::<Vec<_>>()
                })
            })
        };

        cx.update(|_, cx| input.update(cx, |state, cx| state.fold_all(cx)));
        assert_eq!(folded(&mut cx), vec![0, 1, 2, 5]);

        cx.update(|_, cx| input.update(cx, |state, cx| state.fold_at_level(2, cx)));
        assert_eq!(folded(&mut cx), vec![1, 5]);

        cx.update(|_, cx| input.update(cx, |state, cx| state.fold_at_level(1, cx)));
        assert_eq!(folded(&mut cx), vec![0]);

        cx.update(|_, cx| input.update(cx, |state, cx| state.fold_at_level(3, cx)));
        assert_eq!(folded(&mut cx), vec![2]);

        cx.update(|_, cx| input.update(cx, |state, cx| state.unfold_all(cx)));
        assert!(folded(&mut cx).is_empty());
        cx.update(|_, cx| {
            input.read_with(cx, |state, _| assert_eq!(state.fold_candidates().len(), 4));
        });

        cx.update(|_, cx| {
            input.update(cx, |state, cx| {
                assert!(state.set_folded(5, true, cx));
                assert!(!state.set_folded(6, true, cx));
            })
        });
        assert_eq!(folded(&mut cx), vec![5]);
    }

    /// Unfolding at a position opens exactly the folds hiding it.
    ///
    /// A fold keeps its own first and last line visible, so a position on
    /// either of them opens nothing. Nested folds all open at once, sibling
    /// folds stay closed, and the opened ranges stay fold candidates.
    #[gpui::test]
    fn test_unfold_at(cx: &mut TestAppContext) {
        use crate::input::{FoldRange, Position};

        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        // An outer fold over lines 0..=5, a fold nested inside it, and a
        // sibling fold that must never be touched.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl", window, cx);
                state.apply_highlighter_fold_candidates(
                    vec![
                        FoldRange::new(0, 5),
                        FoldRange::new(2, 4),
                        FoldRange::new(7, 10),
                    ],
                    cx,
                );
                state.display_map.set_folded(0, true);
                state.display_map.set_folded(2, true);
                state.display_map.set_folded(7, true);
            });
        });

        // The outer fold's own first and last line stay visible, so neither
        // position opens anything.
        for line in [0, 5] {
            cx.update(|_, cx| {
                input.update(cx, |state, cx| {
                    assert!(!state.display_map.is_buffer_line_hidden(line));
                    assert!(!state.unfold_at(Position::new(line as u32, 0), cx));
                });
                input.read_with(cx, |state, _| {
                    assert!(state.display_map.is_folded_at(0));
                    assert!(state.display_map.is_folded_at(2));
                    assert!(state.display_map.is_folded_at(7));
                });
            });
        }

        // Line 3 is hidden by both the outer and the nested fold, so both
        // open; the sibling fold does not.
        cx.update(|_, cx| {
            input.update(cx, |state, cx| {
                assert!(state.unfold_at(Position::new(3, 0), cx));
            });
            input.read_with(cx, |state, _| {
                assert!(!state.display_map.is_buffer_line_hidden(3));
                assert!(!state.display_map.is_folded_at(0));
                assert!(!state.display_map.is_folded_at(2));
                assert!(state.display_map.is_folded_at(7));
                // The opened ranges are still candidates for refolding.
                assert!(state.display_map.is_fold_candidate(0));
                assert!(state.display_map.is_fold_candidate(2));
            });
        });

        // Nothing is hidden there any more, so a second call is a no-op.
        cx.update(|_, cx| {
            input.update(cx, |state, cx| {
                assert!(!state.unfold_at(Position::new(3, 0), cx));
            });
        });
    }

    /// Losing focus hides the hover popover but keeps the decorations.
    ///
    /// Both used to be dropped by one call, so clicking away threw away
    /// decorations the application had installed and never asked to remove.
    #[gpui::test]
    fn test_blur_keeps_decorations(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("select 1", window, cx);
                let _collection = state.create_decorations_collection(
                    vec![crate::input::TextDecoration::new(
                        0..6,
                        gpui::HighlightStyle {
                            font_weight: Some(gpui::FontWeight::BOLD),
                            ..Default::default()
                        },
                    )],
                    cx,
                );
                state.present_hover(
                    0..6,
                    lsp_types::Hover {
                        contents: lsp_types::HoverContents::Scalar(
                            lsp_types::MarkedString::String("docs".into()),
                        ),
                        range: None,
                    },
                    cx,
                );
                assert!(state.hover_popover().is_some());

                state.on_blur(window, cx);

                assert!(
                    state.hover_popover().is_none(),
                    "blur should hide the hover popover"
                );
                let decorations = state.extras.decoration_layers();
                assert!(
                    decorations.iter().any(|layer| !layer.is_empty()),
                    "blur must not discard decorations"
                );
            });
        });
    }

    /// The mode marker is the only source of truth for the kind of input.
    ///
    /// An auto-growing textarea capped at one row used to report itself as
    /// single-line, because the answer was derived from the row counts.
    #[gpui::test]
    fn test_kind_does_not_follow_the_row_count(cx: &mut TestAppContext) {
        let view = InputView::build_textarea(cx, |state| state.auto_grow(1, 1));
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        view.input.read_with(&mut cx, |state, _| {
            assert!(state.is_multi_line());
            assert!(!state.is_single_line());
            assert!(!state.is_code_editor());
        });
    }

    #[gpui::test]
    fn test_textarea_prewrap_prepares_content_rows_before_layout(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for (value, expected_rows) in [("", 1), ("one\ntwo", 2)] {
            cx.open_window(size(px(400.), px(100.)), |window, cx| {
                let font = window.text_style().font();
                cx.new(|cx| {
                    let mut state = crate::input::TextareaState::new(window, cx)
                        .rows(12)
                        .default_value(value);
                    assert_eq!(state.display_map().wrap_row_count(), 0);
                    state.prewrap(font, px(14.), px(120.), cx);
                    assert_eq!(state.display_map().wrap_row_count(), expected_rows);
                    assert_eq!(state.value(), value);
                    state
                });
                gpui::EmptyView
            });
        }
    }

    #[gpui::test]
    fn test_textarea_prewrap_respects_soft_wrap_before_layout(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let value = "select id, name, email, phone from users where active\nlimit 10";
        for soft_wrap in [true, false] {
            cx.open_window(size(px(400.), px(100.)), |window, cx| {
                let font = window.text_style().font();
                cx.new(|cx| {
                    let mut state = crate::input::TextareaState::new(window, cx)
                        .rows(1)
                        .soft_wrap(soft_wrap)
                        .default_value(value);
                    state.prewrap(font, px(14.), px(120.), cx);
                    let rows = state.display_map().wrap_row_count();
                    if soft_wrap {
                        assert!(rows > 2, "the first logical line must wrap");
                    } else {
                        assert_eq!(rows, 2);
                    }
                    assert_eq!(state.value(), value);
                    state
                });
                gpui::EmptyView
            });
        }
    }

    #[gpui::test]
    fn test_prewrap_counts_wrapped_rows_before_the_first_paint(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = "select id, name, email, phone from users where active\nlimit 10";
        for (soft_wrap, wraps) in [(true, true), (false, false)] {
            let mut input = None;
            cx.open_window(size(px(400.), px(100.)), |window, cx| {
                let font = window.text_style().font();
                let editor = cx.new(|cx| {
                    let mut state = crate::input::EditorState::new(window, cx)
                        .soft_wrap(soft_wrap)
                        .default_value(text);
                    state.prewrap(font, px(14.), px(120.), cx);
                    state
                });
                input = Some(editor);
                gpui::EmptyView
            });
            let rows = input
                .unwrap()
                .read_with(cx, |state, _| state.display_map().wrap_row_count());
            // Two lines; at 120px the first wraps unless soft wrap is off.
            assert_eq!(rows > 2, wraps, "soft_wrap({soft_wrap}): {rows} rows");
            if !wraps {
                assert_eq!(rows, 2);
            }
        }
    }

    #[gpui::test]
    fn test_prewrap_uses_the_configured_tab_stops(cx: &mut TestAppContext) {
        cx.update(crate::init);
        cx.open_window(size(px(400.), px(100.)), |window, cx| {
            let font = window.text_style().font();
            let font_size = px(14.);
            let font_id = window.text_system().resolve_font(&font);
            let space_width = window.text_system().layout_width(font_id, font_size, ' ');
            cx.new(|cx| {
                let mut state = crate::input::EditorState::new(window, cx)
                    .tab_size(TabSize {
                        tab_size: 4,
                        hard_tabs: true,
                    })
                    .default_value("\t\t");
                for (tab_size, expected_rows) in [(4, 2), (2, 1), (8, 2)] {
                    state.set_tab_size(
                        TabSize {
                            tab_size,
                            hard_tabs: true,
                        },
                        cx,
                    );
                    assert_eq!(state.indent_tab_size().tab_size, tab_size);
                    state.prewrap(font.clone(), font_size, space_width * 5. + RIGHT_MARGIN, cx);
                    assert_eq!(state.display_map().wrap_row_count(), expected_rows);
                }
                state
            });
            gpui::EmptyView
        });
    }

    /// Prewrap counts with the state's wrapping indent, as the first layout
    /// does: continuation rows indented as deep as their line take more rows.
    #[gpui::test]
    fn test_prewrap_wraps_with_the_wrapping_indent(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = "            select id, name, email, phone from users where active";
        let mut rows = Vec::new();
        for indent in [WrappingIndent::Same, WrappingIndent::None] {
            let mut input = None;
            cx.open_window(size(px(400.), px(100.)), |window, cx| {
                let font = window.text_style().font();
                input = Some(cx.new(|cx| {
                    let mut state = crate::input::EditorState::new(window, cx)
                        .wrapping_indent(indent)
                        .default_value(text);
                    state.prewrap(font, px(14.), px(200.), cx);
                    state
                }));
                gpui::EmptyView
            });
            rows.push(
                input
                    .unwrap()
                    .read_with(cx, |state, _| state.display_map().wrap_row_count()),
            );
        }
        assert!(rows[0] > rows[1], "rows with Same, None: {rows:?}");
    }

    /// Once the editor is laid out, layout owns the wrap and prewrap leaves it.
    #[gpui::test]
    fn test_prewrap_does_nothing_once_laid_out(cx: &mut TestAppContext) {
        struct Frame(Entity<crate::input::EditorState>);
        impl Render for Frame {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                crate::input::InputBase::new("frame")
                    .h(px(100.))
                    .child(crate::input::Editor::new(&self.0))
            }
        }

        cx.update(crate::init);
        let text = "select id, name, email, phone from users where active\nlimit 10";
        let mut input = None;
        let window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            let state = cx.new(|cx| crate::input::EditorState::new(window, cx).default_value(text));
            input = Some(state.clone());
            Frame(state)
        });
        let input = input.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let laid_out = input.read_with(&cx, |state, _| state.display_map().wrap_row_count());
        assert!(laid_out >= 2, "laid out to {laid_out} rows");
        let font = cx.update(|window, _| window.text_style().font());
        input.update(&mut cx, |state, cx| {
            state.prewrap(font, px(14.), px(60.), cx)
        });
        assert_eq!(
            input.read_with(&cx, |state, _| state.display_map().wrap_row_count()),
            laid_out
        );
    }

    /// Soft wrap is on by default, for every mode that can wrap.
    ///
    /// The default lives in the shared constructor, where a mode-specific
    /// `new` can silently fail to restore it; this pins it down.
    #[gpui::test]
    fn test_soft_wrap_is_enabled_by_default(cx: &mut TestAppContext) {
        let textarea = InputView::build_textarea(cx, |state| state);
        let mut textarea_cx = VisualTestContext::from_window(textarea.window_handle.into(), cx);
        textarea
            .input
            .read_with(&mut textarea_cx, |state, _| assert!(state.soft_wrap));

        let editor = InputView::<EditorMode>::new(cx);
        let mut editor_cx = VisualTestContext::from_window(editor.window_handle.into(), cx);
        editor
            .input
            .read_with(&mut editor_cx, |state, _| assert!(state.soft_wrap));
    }

    /// Parse a cursor spec into `(text, cursor_offsets)`. Non-empty lines are
    /// joined with `\n` plus a trailing `\n`. `|` marks a cursor. Leading
    /// whitespace is kept, so a spec can express indentation.
    fn parse_cursor_spec(input: &str) -> (String, Vec<usize>) {
        let mut full_text = String::new();
        let mut cursor_offsets = Vec::new();
        let non_empty_lines: Vec<&str> = input.lines().filter(|l| !l.is_empty()).collect();

        for (line_idx, line) in non_empty_lines.iter().enumerate() {
            let mut positions = Vec::new();
            let mut text = String::new();
            for ch in line.chars() {
                if ch == '|' {
                    positions.push(text.len());
                } else {
                    text.push(ch);
                }
            }

            if line_idx > 0 {
                full_text.push('\n');
            }
            let line_start = full_text.len();
            for pos in positions {
                cursor_offsets.push(line_start + pos);
            }
            full_text.push_str(&text);
        }
        full_text.push('\n');

        (full_text, cursor_offsets)
    }

    /// Build a multi-line input for multi-cursor tests.
    fn multi_line(cx: &mut TestAppContext) -> InputView<TextareaMode> {
        InputView::build_textarea(cx, |state| state)
    }

    /// Set the text and cursor positions from a spec (see [`parse_cursor_spec`]).
    fn setup_cursors<M: InputModeKind>(
        cx: &mut VisualTestContext,
        input: &Entity<InputBaseState<M>>,
        spec: &str,
    ) {
        let (full_text, offsets) = parse_cursor_spec(spec);
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value(&full_text, window, cx);
                let selections = offsets
                    .into_iter()
                    .map(|offset| {
                        CursorSelection::new(state.selections.generate_id(), offset, offset)
                    })
                    .collect();
                state.selections.replace_all(selections);
                cx.notify();
            });
        });
    }

    /// Assert the text and cursor positions match a spec.
    #[track_caller]
    fn assert_cursors<M: InputModeKind>(
        cx: &mut VisualTestContext,
        input: &Entity<InputBaseState<M>>,
        spec: &str,
    ) {
        let (expected_text, mut expected_cursors) = parse_cursor_spec(spec);
        expected_cursors.sort();

        let (actual_text, mut actual_cursors) = input.read_with(cx, |state, _| {
            (
                state.text.to_string(),
                state
                    .selections
                    .iter()
                    .map(|s| s.cursor_offset())
                    .collect::<Vec<_>>(),
            )
        });
        actual_cursors.sort();

        assert_eq!(
            actual_text, expected_text,
            "Text mismatch:\nExpected: {expected_text:?}\nActual:   {actual_text:?}"
        );
        assert_eq!(
            actual_cursors, expected_cursors,
            "Cursor mismatch:\nExpected: {expected_cursors:?}\nActual:   {actual_cursors:?}"
        );
    }

    /// While the window is inactive, Cmd-hover and Cmd-click read the current
    /// keyboard state instead of the stale modifiers of the mouse event, as
    /// after a Cmd-click that brought a browser to the front.
    #[gpui::test]
    fn test_modifier_hover_and_click_while_the_window_is_inactive(cx: &mut TestAppContext) {
        struct Target;

        impl crate::input::DefinitionProvider for Target {
            fn definitions(
                &self,
                _: &Rope,
                _: usize,
                _: &mut Window,
                _: &mut gpui::App,
            ) -> gpui::Task<anyhow::Result<Vec<lsp_types::LocationLink>>> {
                gpui::Task::ready(Ok(vec![lsp_types::LocationLink {
                    origin_selection_range: None,
                    target_uri: "file:///tmp/target.rs".parse().unwrap(),
                    target_range: Default::default(),
                    target_selection_range: Default::default(),
                }]))
            }
        }

        cx.update(crate::init);
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let shown = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        cx.update(|_, cx| {
            view.input.update(cx, |state, _| {
                state.extras.lsp.definition_provider = Some(Rc::new(Target));
                let shown = shown.clone();
                state.extras.lsp.show_document = Some(Rc::new(move |params, _, _| {
                    shown.borrow_mut().push(params.uri.to_string());
                    true
                }));
            });
        });
        setup_cursors(&mut cx, &view.input, "|alpha beta");
        let center = |cx: &mut VisualTestContext, range: Range<usize>| {
            view.input.read_with(cx, |state, _| {
                state.range_to_bounds(&range).unwrap().center()
            })
        };
        let held = cx.update(|_, cx| gpui::Modifiers::secondary_key(cx));
        let alpha = center(&mut cx, 1..2);
        let beta = center(&mut cx, 7..8);

        cx.deactivate_window();
        crate::input::lsp::set_test_current_modifiers(Some(held));
        cx.simulate_mouse_move(alpha, None, gpui::Modifiers::default());
        cx.run_until_parked();
        view.input.read_with(&cx, |state, _| {
            assert!(state.extras.hover_definition.is_same(1));
        });
        cx.simulate_mouse_down(alpha, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(alpha, MouseButton::Left, gpui::Modifiers::default());
        assert_eq!(*shown.borrow(), ["file:///tmp/target.rs"]);

        // Releasing Cmd while another app is active removes the link on the next move.
        crate::input::lsp::set_test_current_modifiers(Some(gpui::Modifiers::default()));
        cx.simulate_mouse_move(beta, None, gpui::Modifiers::default());
        cx.run_until_parked();
        view.input.read_with(&cx, |state, _| {
            assert!(state.extras.hover_definition.is_empty());
        });
        crate::input::lsp::set_test_current_modifiers(None);
    }

    /// An open menu stays open while another application is active, so an
    /// answer still on its way opens the menu as well. Moving the focus to
    /// another element of the window discards it.
    #[gpui::test]
    fn test_pending_completion_survives_only_a_window_deactivation(cx: &mut TestAppContext) {
        use futures::channel::oneshot;
        use lsp_types::{CompletionItem, CompletionResponse};
        use std::cell::RefCell;

        #[derive(Default)]
        struct Slow(RefCell<Option<oneshot::Sender<CompletionResponse>>>);

        impl crate::input::CompletionProvider for Slow {
            fn is_completion_trigger(&self, _: usize, _: &str, _: &mut gpui::App) -> bool {
                true
            }

            fn completions(
                &self,
                _: &Rope,
                _: usize,
                _: lsp_types::CompletionContext,
                _: &mut Window,
                cx: &mut gpui::App,
            ) -> gpui::Task<anyhow::Result<CompletionResponse>> {
                let (sender, answer) = oneshot::channel();
                self.0.replace(Some(sender));
                cx.spawn(async move |_| Ok(answer.await?))
            }
        }

        cx.update(crate::init);
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let provider = Rc::new(Slow::default());
        cx.update(|window, cx| {
            window.activate_window();
            view.input.update(cx, |state, cx| {
                state.extras.lsp.completion_provider = Some(provider.clone());
                state.focus(window, cx);
            });
        });
        cx.run_until_parked();

        let mut answer_after = |leave: fn(&mut VisualTestContext)| {
            cx.update(|window, cx| {
                view.input.update(cx, |state, cx| {
                    state.replace_text_in_range(None, "a", window, cx);
                });
            });
            cx.run_until_parked();
            leave(&mut cx);
            cx.run_until_parked();
            let answer = CompletionResponse::Array(vec![CompletionItem::default()]);
            let delivered = provider.0.take().unwrap().send(answer).is_ok();
            cx.run_until_parked();
            let open = view
                .input
                .read_with(&cx, |state, _| state.completion_menu_state().open);
            (delivered, open)
        };
        assert_eq!(answer_after(|cx| cx.deactivate_window()), (true, true));
        assert_eq!(
            answer_after(|cx| cx.update(|window, _| {
                window.activate_window();
            })),
            (true, true)
        );
        assert_eq!(
            answer_after(|cx| cx.update(|window, cx| window.blur(cx))),
            (false, false)
        );
    }

    #[gpui::test]
    fn test_alt_drag_selects_a_block_and_replaces_each_row(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        for modifiers in [
            gpui::Modifiers {
                alt: true,
                ..Default::default()
            },
            gpui::Modifiers {
                alt: true,
                shift: true,
                ..Default::default()
            },
            #[cfg(target_os = "linux")]
            gpui::Modifiers {
                alt: true,
                control: true,
                ..Default::default()
            },
        ] {
            setup_cursors(&mut cx, &view.input, "|abcd\nabcd\nabcd");
            cx.update(|window, cx| {
                view.input.update(cx, |state, cx| state.focus(window, cx));
            });
            let (start, end) = view.input.read_with(&cx, |state, _| {
                let layout = state.last_layout.as_ref().unwrap();
                let origin = state.last_bounds.unwrap().origin;
                let position = |row: usize, col| {
                    let local = layout.lines[row]
                        .position_for_index(col, layout, false)
                        .unwrap();
                    origin
                        + point(
                            layout.line_number_width + local.x,
                            layout.line_height * (row as f32 + 0.5),
                        )
                };
                (position(0, 1), position(2, 3))
            });
            // Land inside the third column instead of exactly on its trailing
            // glyph boundary, where pixel rounding can select the next column.
            let end = point(end.x - px(0.5), end.y);
            // A cached Ctrl-hover definition must not steal a column gesture.
            cx.update(|_, cx| {
                view.input.update(cx, |state, _| {
                    state.extras.hover_definition.update(
                        0..4,
                        vec![lsp_types::LocationLink {
                            origin_selection_range: None,
                            target_uri: "file:///tmp/column-selection.rs".parse().unwrap(),
                            target_range: Default::default(),
                            target_selection_range: Default::default(),
                        }],
                    );
                });
            });
            cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
            cx.simulate_mouse_move(end, MouseButton::Left, modifiers);
            cx.simulate_mouse_up(end, MouseButton::Left, modifiers);
            view.input.read_with(&cx, |state, _| {
                let ranges: Vec<_> = state
                    .selections
                    .iter()
                    .map(|sel| sel.start..sel.end)
                    .collect();
                assert_eq!(ranges, vec![1..3, 6..8, 11..13]);
            });
            // Moving after release must leave the block intact.
            cx.simulate_mouse_move(start, None, modifiers);
            cx.simulate_keystrokes("x");
            assert_cursors(&mut cx, &view.input, "ax|d\nax|d\nax|d");
        }
    }

    #[gpui::test]
    fn test_alt_drag_extends_upward_from_an_existing_cursor(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "abcd\nabcd\na|bcd");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| state.focus(window, cx));
        });
        let (start, end) = view.input.read_with(&cx, |state, _| {
            let layout = state.last_layout.as_ref().unwrap();
            let origin = state.last_bounds.unwrap().origin;
            let local = layout.lines[0]
                .position_for_index(1, layout, false)
                .unwrap();
            let x = layout.line_number_width + local.x;
            (
                origin + point(x, layout.line_height * 2.5),
                origin + point(x, layout.line_height * 0.5),
            )
        });
        let modifiers = gpui::Modifiers {
            alt: true,
            ..Default::default()
        };
        cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
        cx.simulate_mouse_move(end, MouseButton::Left, modifiers);
        cx.simulate_mouse_up(end, MouseButton::Left, modifiers);
        assert_cursors(&mut cx, &view.input, "a|bcd\na|bcd\na|bcd");
    }

    #[gpui::test]
    fn test_alt_drag_over_a_short_row_keeps_the_block_width(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "abcdef\nab\nabcdef");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| state.focus(window, cx));
        });
        // Drag from row 0 column 1 down to row 1, at the x of row 0's column 5. Row 1
        // only has two characters, so the pointer ends past its end.
        let (start, end) = view.input.read_with(&cx, |state, _| {
            let layout = state.last_layout.as_ref().unwrap();
            let origin = state.last_bounds.unwrap().origin;
            let x_of = |index| {
                layout.line_number_width
                    + layout.lines[0]
                        .position_for_index(index, layout, false)
                        .unwrap()
                        .x
            };
            (
                origin + point(x_of(1), layout.line_height * 0.5),
                origin + point(x_of(5), layout.line_height * 1.5),
            )
        });
        let modifiers = gpui::Modifiers {
            alt: true,
            shift: true,
            ..Default::default()
        };
        cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
        cx.simulate_mouse_move(end, MouseButton::Left, modifiers);
        cx.simulate_mouse_up(end, MouseButton::Left, modifiers);

        // The short row is clipped to its own end; the long row keeps the full span.
        view.input.read_with(&cx, |state, _| {
            let ranges: Vec<_> = state.selections.iter().map(|s| (s.start, s.end)).collect();
            assert_eq!(ranges, vec![(1, 5), (8, 9)]);
        });
    }

    #[gpui::test]
    fn test_lost_mouse_release_ends_selection_on_plain_motion(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|alpha bravo charlie delta");
        let (start, end, beyond) = view.input.read_with(&cx, |state, _| {
            (
                state.range_to_bounds(&(0..1)).unwrap().center(),
                state.range_to_bounds(&(6..7)).unwrap().center(),
                state.range_to_bounds(&(18..19)).unwrap().center(),
            )
        });
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(end, MouseButton::Left, gpui::Modifiers::default());
        let selected = view.input.read_with(&cx, |state, _| {
            assert!(state.selecting);
            let text = state.selected_value();
            assert!(!text.is_empty());
            text
        });
        cx.simulate_mouse_move(beyond, None, gpui::Modifiers::default());
        view.input.read_with(&cx, |state, _| {
            assert!(!state.selecting);
            assert_eq!(state.selected_value(), selected);
        });
    }

    /// On Windows, the press that activates a window reaches it before the
    /// activation does, and GPUI reports an activation as a bounds change (#5353).
    #[gpui::test]
    fn test_drag_that_activates_the_window_selects(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|alpha bravo charlie delta");
        let (start, end) = view.input.read_with(&cx, |state, _| {
            (
                state.range_to_bounds(&(0..1)).unwrap().center(),
                state.range_to_bounds(&(6..7)).unwrap().center(),
            )
        });
        cx.deactivate_window();
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::default());
        cx.update(|window, _| {
            assert!(!window.is_window_active());
            window.activate_window();
        });
        cx.run_until_parked();
        cx.update(|window, _| assert!(window.is_window_active()));
        cx.simulate_mouse_move(end, MouseButton::Left, gpui::Modifiers::default());
        view.input.read_with(&cx, |state, _| {
            assert!(state.selecting);
            assert!(!state.selected_value().is_empty());
        });

        // A new size still ends the drag: its release may be lost.
        let size = cx.update(|window, _| window.bounds().size);
        cx.simulate_resize(gpui::size(size.width + px(10.), size.height));
        view.input
            .read_with(&cx, |state, _| assert!(!state.selecting));
    }

    #[gpui::test]
    fn test_alt_mouse_release_outside_editor_ends_column_selection(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|abcd\nabcd");
        let position = view.input.read_with(&cx, |state, _| {
            let layout = state.last_layout.as_ref().unwrap();
            state.last_bounds.unwrap().origin
                + point(layout.line_number_width + px(2.), layout.line_height * 0.5)
        });
        let modifiers = gpui::Modifiers {
            alt: true,
            ..Default::default()
        };
        cx.simulate_mouse_down(position, MouseButton::Left, modifiers);
        cx.simulate_mouse_up(point(px(-100.), px(-100.)), MouseButton::Left, modifiers);
        view.input.read_with(&cx, |state, _| {
            assert!(!state.selecting);
            assert!(state.column_select_start.is_none());
        });
    }

    #[gpui::test]
    fn test_consumed_keystrokes_keep_cursor_visible(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "a|b");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.focus(window, cx);
                state.pause_blink_cursor(cx);
            });
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(300));
        cx.run_until_parked();
        view.input.read_with(&cx, |state, cx| {
            assert!(!state.blink_cursor.read(cx).visible());
        });
        // Copy consumes its shortcut without editing text or moving selections.
        for _ in 0..5 {
            #[cfg(target_os = "macos")]
            cx.simulate_keystrokes("cmd-c");
            #[cfg(not(target_os = "macos"))]
            cx.simulate_keystrokes("ctrl-c");
            cx.run_until_parked();
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(200));
            cx.run_until_parked();
            view.input.read_with(&cx, |state, cx| {
                assert!(state.blink_cursor.read(cx).visible());
            });
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[gpui::test]
    fn test_insert_shortcuts_copy_and_paste(cx: &mut TestAppContext) {
        let view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "a|bc");

        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.focus(window, cx);
            });
        });

        // Shift+Insert pastes the clipboard content at the cursor.
        cx.write_to_clipboard(ClipboardItem::new_string("P".to_string()));
        cx.simulate_keystrokes("shift-insert");
        cx.run_until_parked();
        view.input.read_with(&cx, |state, _| {
            assert_eq!(state.value(), "aPbc");
        });

        // Ctrl+Insert copies the active selection to the clipboard.
        cx.update(|_window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_selected_range(1..3, cx);
            });
        });
        cx.simulate_keystrokes("ctrl-insert");
        cx.run_until_parked();
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("Pb".to_string())
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gpui::test]
    fn test_shift_delete_cuts_selection(cx: &mut TestAppContext) {
        let view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "a|bc");

        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.focus(window, cx);
            });
        });

        // Shift+Delete moves the selected text to the clipboard instead of
        // silently deleting it.
        cx.update(|_window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_selected_range(1..3, cx);
            });
        });
        cx.simulate_keystrokes("shift-delete");
        cx.run_until_parked();
        view.input.read_with(&cx, |state, _| {
            assert_eq!(state.value(), "a");
        });
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("bc".to_string())
        );
    }

    #[gpui::test]
    fn test_mouse_down_shows_cursor_like_a_cursor_move(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "abcd|efgh");
        let position = |offset: Pixels, cx: &mut VisualTestContext| {
            view.input.read_with(cx, |state, _| {
                let layout = state.last_layout.as_ref().unwrap();
                state.last_bounds.unwrap().origin
                    + point(layout.line_number_width + offset, layout.line_height * 0.5)
            })
        };
        let visible = |cx: &mut VisualTestContext| {
            view.input
                .read_with(cx, |state, cx| state.blink_cursor.read(cx).visible())
        };

        // The press itself shows the caret, without waiting for the focus
        // observer, and the idle delay holds it there like a cursor move.
        let first = position(px(2.), &mut cx);
        cx.simulate_mouse_down(first, MouseButton::Left, Default::default());
        assert!(visible(&mut cx));
        cx.simulate_mouse_up(first, MouseButton::Left, Default::default());
        cx.run_until_parked();

        // Pressing elsewhere in the focused input, in the hidden phase of the
        // blink, shows the caret again at the press.
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(400));
        cx.run_until_parked();
        assert!(!visible(&mut cx));
        let second = position(px(30.), &mut cx);
        cx.simulate_mouse_down(second, MouseButton::Left, Default::default());
        assert!(visible(&mut cx));
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(250));
        cx.run_until_parked();
        assert!(visible(&mut cx));
        cx.simulate_mouse_up(second, MouseButton::Left, Default::default());
    }

    #[gpui::test]
    fn test_multi_cursor_actions_reveal_hidden_carets(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "ab\na|b\nab");
        // Start each action in the hidden phase without depending on a
        // key-down listener: actions and text input also arrive directly.
        for action in 0..6 {
            cx.update(|_, cx| {
                view.input.update(cx, |state, cx| {
                    state.blink_cursor = cx.new(BlinkCursor::new);
                    state.blink_cursor.update(cx, |cursor, cx| cursor.start(cx));
                });
            });
            cx.run_until_parked();
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(500));
            cx.run_until_parked();
            view.input.read_with(&cx, |state, cx| {
                assert!(!state.blink_cursor.read(cx).visible(), "action {action}");
            });

            cx.update(|window, cx| {
                view.input.update(cx, |state, cx| {
                    match action {
                        0 => state.add_cursor_above(&AddCursorAbove, window, cx),
                        1 => state.add_cursor_below(&AddCursorBelow, window, cx),
                        2 => state.select_up(&SelectUp, window, cx),
                        3 => state.select_down(&SelectDown, window, cx),
                        4 => state.replace_text_in_range(None, "x", window, cx),
                        _ => state.backspace(&Backspace, window, cx),
                    }
                    assert!(state.blink_cursor.read(cx).visible(), "action {action}");
                });
            });
        }
    }

    #[gpui::test]
    fn test_multi_cursor_keyboard_dispatch(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "ab\na|b\nab");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| state.focus(window, cx));
        });
        #[cfg(target_os = "macos")]
        cx.simulate_keystrokes("cmd-alt-up");
        #[cfg(target_os = "windows")]
        cx.simulate_keystrokes("ctrl-alt-up");
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        cx.simulate_keystrokes("alt-shift-up");
        view.input
            .read_with(&cx, |state, _| assert_eq!(state.selections.len(), 2));
        #[cfg(target_os = "macos")]
        cx.simulate_keystrokes("cmd-alt-down");
        #[cfg(target_os = "windows")]
        cx.simulate_keystrokes("ctrl-alt-down");
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        cx.simulate_keystrokes("alt-shift-down");
        view.input
            .read_with(&cx, |state, _| assert_eq!(state.selections.len(), 3));
        cx.simulate_keystrokes("x");
        assert_cursors(&mut cx, &view.input, "ax|b\nax|b\nax|b");
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn test_control_editing_keys_dispatch(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "a|bc\nde");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| state.focus(window, cx));
        });
        cx.simulate_keystrokes("ctrl-f");
        assert_cursors(&mut cx, &view.input, "ab|c\nde");
        cx.simulate_keystrokes("ctrl-b");
        assert_cursors(&mut cx, &view.input, "a|bc\nde");
        cx.simulate_keystrokes("ctrl-n");
        assert_cursors(&mut cx, &view.input, "abc\nd|e");
        cx.simulate_keystrokes("ctrl-p");
        assert_cursors(&mut cx, &view.input, "a|bc\nde");
        cx.simulate_keystrokes("ctrl-h");
        assert_cursors(&mut cx, &view.input, "|bc\nde");
        cx.simulate_keystrokes("ctrl-f ctrl-k");
        assert_cursors(&mut cx, &view.input, "b|\nde");
        cx.simulate_keystrokes("ctrl-k");
        assert_cursors(&mut cx, &view.input, "b|de");

        view.input
            .update(&mut cx, |state, cx| state.set_selected_range(0..2, cx));
        cx.simulate_keystrokes("ctrl-k");
        assert_cursors(&mut cx, &view.input, "|e");
        cx.simulate_keystrokes("ctrl-d");
        assert_cursors(&mut cx, &view.input, "|");
    }

    /// `on_mac` where Up and Down go on to the document edges, `elsewhere` where the caret stays put.
    fn past_the_edge(on_mac: usize, elsewhere: usize) -> usize {
        if super::super::movement::PLAIN_MOVE_REACHES_EDGE {
            on_mac
        } else {
            elsewhere
        }
    }

    #[gpui::test]
    fn test_up_and_down_past_the_first_and_last_row(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_value("ab\nab\nab", window, cx);
                state.set_selected_range(4..4, cx);
                state.focus(window, cx);
            });
        });
        let cursor =
            |cx: &mut VisualTestContext| view.input.read_with(cx, |state, _| state.cursor());

        cx.simulate_keystrokes("up");
        assert_eq!(cursor(&mut cx), 1);
        cx.simulate_keystrokes("up up");
        assert_eq!(cursor(&mut cx), past_the_edge(0, 1));
        // Like Shift-Up and Shift-Down, the move keeps its column through the edge.
        cx.simulate_keystrokes("down");
        assert_eq!(cursor(&mut cx), 4);
        cx.simulate_keystrokes("down");
        assert_eq!(cursor(&mut cx), 7);
        cx.simulate_keystrokes("down");
        assert_eq!(cursor(&mut cx), past_the_edge(8, 7));
    }

    /// Up from a selection moves from its start, and Down from its end, to
    /// the same column of the row above or below, as text views do.
    #[gpui::test]
    fn test_up_and_down_leave_a_selection_from_its_start_and_end(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_value("abcd\nabcd\nabcd", window, cx);
                state.focus(window, cx);
            });
        });
        let press = |cx: &mut VisualTestContext, selected: Range<usize>, key: &str| {
            view.input
                .update(cx, |state, cx| state.set_selected_range(selected, cx));
            cx.simulate_keystrokes(key);
            view.input.read_with(cx, |state, _| state.selected_range())
        };

        // The selection starts at the start of the last line.
        assert_eq!(press(&mut cx, 10..12, "up"), 5..5);
        assert_eq!(press(&mut cx, 12..14, "up"), 7..7);
        assert_eq!(press(&mut cx, 1..3, "down"), 8..8);
    }

    #[gpui::test]
    fn test_up_and_down_past_the_first_and_last_wrapped_row(cx: &mut TestAppContext) {
        struct Panel(Entity<crate::input::TextareaState>);
        impl Render for Panel {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .child(crate::input::Textarea::new(&self.0))
            }
        }
        cx.update(crate::init);
        let text = "abcdef ".repeat(30);
        let mut input = None;
        let window = cx.open_window(size(px(120.), px(400.)), |window, cx| {
            let state = cx.new(|cx| {
                let mut state = crate::input::TextareaState::new(window, cx);
                state.set_value(text.clone(), window, cx);
                state
            });
            input = Some(state.clone());
            Panel(state)
        });
        let input = input.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| input.update(cx, |state, cx| state.focus(window, cx)));
        cx.run_until_parked();
        let (second_row, last_row) = input.read_with(&cx, |state, _| {
            let rows = &state.display_map.line(0).unwrap().wrapped_lines;
            assert!(rows.len() > 2);
            (rows[1].start, rows[rows.len() - 1].start)
        });
        let cursor = |cx: &mut VisualTestContext| input.read_with(cx, |state, _| state.cursor());
        let place = |cx: &mut VisualTestContext, offset: usize| {
            input.update(cx, |state, cx| state.set_selected_range(offset..offset, cx));
        };

        // A row of the same line above or below is not an edge.
        place(&mut cx, second_row + 2);
        cx.simulate_keystrokes("up");
        assert_eq!(cursor(&mut cx), 2);
        cx.simulate_keystrokes("up");
        assert_eq!(cursor(&mut cx), past_the_edge(0, 2));

        place(&mut cx, last_row + 2);
        cx.simulate_keystrokes("down");
        assert_eq!(cursor(&mut cx), past_the_edge(text.len(), last_row + 2));
    }

    #[gpui::test]
    fn test_up_goes_through_every_row_of_a_wrapped_line_above_the_view(cx: &mut TestAppContext) {
        struct Panel(Entity<crate::input::TextareaState>);
        impl Render for Panel {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .child(crate::input::Textarea::new(&self.0))
            }
        }
        cx.update(crate::init);
        let paragraph = "abcdef ".repeat(30);
        let text = format!("{paragraph}\n{paragraph}");
        let mut input = None;
        let window = cx.open_window(size(px(120.), px(100.)), |window, cx| {
            let state = cx.new(|cx| {
                let mut state = crate::input::TextareaState::new(window, cx);
                state.set_value(text, window, cx);
                state
            });
            input = Some(state.clone());
            Panel(state)
        });
        let input = input.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| input.update(cx, |state, cx| state.focus(window, cx)));
        cx.run_until_parked();

        // The row the caret is on, and how far into it.
        let caret = |cx: &mut VisualTestContext| {
            input.read_with(cx, |state, _| {
                let point = state
                    .display_map
                    .offset_to_wrap_display_point_with_affinity(
                        state.cursor(),
                        state.cursor_line_end_affinity,
                    );
                (point.row, point.column)
            })
        };
        let end = paragraph.len() * 2 + 1;
        input.update(&mut cx, |state, cx| state.set_selected_range(end..end, cx));
        cx.simulate_keystrokes("up");
        cx.simulate_keystrokes("up");
        let (mut row, column) = caret(&mut cx);
        assert!(row > 10, "both lines wrap to more rows than the view shows");
        while row > 0 {
            cx.simulate_keystrokes("up");
            let (next, next_column) = caret(&mut cx);
            assert_eq!(next, row - 1, "Up from row {row}");
            assert!(
                next_column.abs_diff(column) <= 1,
                "from column {column} to {next_column} on row {next}"
            );
            row = next;
        }
    }

    /// Page Down to a wrapped line below the view keeps the column, as to a line
    /// that does not wrap.
    #[gpui::test]
    fn test_page_down_to_a_wrapped_line_below_the_view_keeps_the_column(cx: &mut TestAppContext) {
        struct Panel(Entity<EditorState>);
        impl Render for Panel {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(crate::input::Editor::new(&self.0))
            }
        }
        cx.update(crate::init);
        let text = format!("{}{}", "x\n".repeat(99), "abcdefghijklmnopq ".repeat(20));
        let mut input = None;
        let window = cx.open_window(size(px(400.), px(300.)), |window, cx| {
            let state = cx.new(|cx| {
                let mut state = EditorState::new(window, cx);
                state.set_soft_wrap(true, window, cx);
                state.set_value(text, window, cx);
                state
            });
            input = Some(state.clone());
            Panel(state)
        });
        let input = input.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| input.update(cx, |state, cx| state.focus(window, cx)));
        cx.run_until_parked();

        let page = input.read_with(&cx, |state, _| {
            let layout = state.last_layout.as_ref().unwrap();
            assert!(layout.line(99).is_none(), "the line is below the view");
            (state.input_bounds.size.height / layout.line_height) as usize
        });
        // A line of the same letters above, one page before the wrapped one.
        let from = (99 - page) * 2;
        input.update(&mut cx, |state, cx| {
            state.set_selected_range(from..from, cx);
        });
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "abcdefghijklmnop", window, cx)
            });
        });
        for column in [5, 10, 15] {
            input.update(&mut cx, |state, cx| {
                state.set_selected_range(0..0, cx);
            });
            cx.run_until_parked();
            input.update(&mut cx, |state, cx| {
                state.set_selected_range(from + column..from + column, cx);
            });
            cx.run_until_parked();
            input.read_with(&cx, |state, _| {
                assert!(state.last_layout.as_ref().unwrap().line(99).is_none());
            });
            cx.simulate_keystrokes("pagedown");
            input.read_with(&cx, |state, _| {
                let caret = state.text.offset_to_point(state.cursor());
                assert_eq!((caret.row, caret.column), (99, column));
            });
        }
    }

    #[gpui::test]
    fn test_multi_cursor_platform_word_selection_dispatch(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "one |two\none |two");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| state.focus(window, cx));
        });
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        cx.simulate_keystrokes("alt-shift-right");
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        cx.simulate_keystrokes("ctrl-shift-right");
        cx.simulate_keystrokes("x");
        assert_cursors(&mut cx, &view.input, "one x|\none x|");
        setup_cursors(&mut cx, &view.input, "one two|\none two|");
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        cx.simulate_keystrokes("alt-shift-left");
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        cx.simulate_keystrokes("ctrl-shift-left");
        cx.simulate_keystrokes("x");
        assert_cursors(&mut cx, &view.input, "one x|\none x|");
    }

    #[cfg(not(target_os = "macos"))]
    #[gpui::test]
    fn test_multi_cursor_horizontal_selection_dispatch(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "ab\na|b");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| state.focus(window, cx));
        });
        #[cfg(target_os = "windows")]
        cx.simulate_keystrokes("ctrl-alt-up");
        #[cfg(not(target_os = "windows"))]
        cx.simulate_keystrokes("alt-shift-up");
        #[cfg(target_os = "linux")]
        cx.simulate_keystrokes("shift-right");
        #[cfg(not(target_os = "linux"))]
        cx.simulate_keystrokes("alt-shift-right");
        view.input.read_with(&cx, |state, _| {
            assert_eq!(
                state
                    .selections
                    .iter()
                    .map(|s| s.start..s.end)
                    .collect::<Vec<_>>(),
                vec![4..5, 1..2]
            );
        });
        #[cfg(target_os = "linux")]
        cx.simulate_keystrokes("shift-left shift-left");
        #[cfg(not(target_os = "linux"))]
        cx.simulate_keystrokes("alt-shift-left alt-shift-left");
        view.input.read_with(&cx, |state, _| {
            assert_eq!(
                state
                    .selections
                    .iter()
                    .map(|s| s.start..s.end)
                    .collect::<Vec<_>>(),
                vec![3..4, 0..1]
            );
        });
        cx.simulate_keystrokes("x");
        assert_cursors(&mut cx, &view.input, "x|b\nx|b");
    }

    #[gpui::test]
    fn test_multi_cursor_alt_click_dispatch(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "a|b\nab\nab");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| state.focus(window, cx));
        });
        let position = view.input.read_with(&cx, |state, _| {
            let bounds = state.last_bounds.unwrap();
            let layout = state.last_layout.as_ref().unwrap();
            bounds.origin + point(layout.line_number_width + px(2.), layout.line_height * 1.5)
        });
        cx.simulate_click(
            position,
            gpui::Modifiers {
                alt: true,
                ..Default::default()
            },
        );
        view.input
            .read_with(&cx, |state, _| assert_eq!(state.selections.len(), 2));
    }

    #[gpui::test]
    fn test_selections_round_trip_with_directions(cx: &mut TestAppContext) {
        let view =
            InputView::build_editor(cx, |state| state.default_value("one two three four five"));
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        // The active selection is reversed and not the first in the text, and
        // a collapsed caret asks to be reversed.
        let expected = vec![(8..13, true), (0..3, false), (5..5, false), (19..23, true)];
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.focus(window, cx);
                assert_eq!(state.selections(), vec![(0..0, false)]);

                state.set_selections(
                    vec![(8..13, true), (19..23, true), (5..5, true), (0..3, false)],
                    cx,
                );
                assert_eq!(state.selections(), expected);
                assert_eq!(state.selected_range(), 8..13);
                assert!(state.is_selection_reversed());
                assert_eq!(state.cursor(), 8);

                let saved = state.selections();
                state.set_selections(saved, cx);
                assert_eq!(state.selections(), expected);
            });
        });
        // The restored selections are live: typing replaces each of them.
        cx.simulate_keystrokes("x");
        view.input.update_in(&mut cx, |state, window, cx| {
            assert_eq!(state.value(), "x txwo x four x");
            state.undo(&Undo, window, cx);
            assert_eq!(state.value(), "one two three four five");
            assert_eq!(state.selections(), expected);

            // Each caret extends from the end its direction puts it on.
            state.select_right(&SelectRight, window, cx);
            assert_eq!(
                state.selections(),
                vec![(9..13, true), (0..4, false), (5..6, false), (20..23, true)]
            );
        });
    }

    #[gpui::test]
    fn test_set_selections_clips_and_merges(cx: &mut TestAppContext) {
        let view = InputView::build_textarea(cx, |state| state.default_value("abcdef\r\nxyz"));
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.focus(window, cx);

                // Overlapping selections merge into the active one, which
                // keeps its direction.
                state.set_selections(vec![(2..5, true), (0..3, false), (4..6, false)], cx);
                assert_eq!(state.selections(), vec![(0..6, true)]);

                // A collapsed caret is not reversed, so merging it into a
                // forward selection keeps that selection forward.
                state.set_selections(vec![(0..1, false), (3..3, true), (3..5, false)], cx);
                assert_eq!(state.selections(), vec![(0..1, false), (3..5, false)]);

                // Offsets past the end are clipped, and a caret inside CRLF
                // moves before it, as with `add_selection`.
                state.set_selections(vec![(9..9, false), (7..7, false), (20..30, true)], cx);
                assert_eq!(
                    state.selections(),
                    vec![(9..9, false), (6..6, false), (11..11, false)]
                );

                // An empty list keeps the current selections.
                state.set_selections(Vec::new(), cx);
                assert_eq!(state.selections().len(), 3);

                // Setting one range still removes the other cursors.
                state.set_selected_range(1..2, cx);
                assert_eq!(state.selections(), vec![(1..2, false)]);

                // A selection shrunk back to a caret reads as not reversed.
                state.select_left(&SelectLeft, window, cx);
                state.select_left(&SelectLeft, window, cx);
                state.select_right(&SelectRight, window, cx);
                assert_eq!(state.selections(), vec![(1..1, false)]);
            });
        });
    }

    #[gpui::test]
    fn test_set_selections_keeps_first_on_single_line(cx: &mut TestAppContext) {
        let view = InputView::build(cx, |state| state.default_value("one two"));
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.focus(window, cx);
                state.set_selections(vec![(4..7, true), (0..3, false)], cx);
                assert_eq!(state.selections(), vec![(4..7, true)]);
            });
        });
    }

    /// A long monospace line is shaped only around the viewport, while carets,
    /// hit testing and the scroll extent keep exact cell geometry across the whole line.
    #[gpui::test]
    fn long_monospace_lines_shape_only_their_visible_window(cx: &mut TestAppContext) {
        let view = InputView::build_editor(cx, |state| {
            let mut long_lines = state.long_lines.borrow_mut();
            long_lines.forced_advance = Some(px(8.));
            long_lines.trust_shaped_windows = true;
            drop(long_lines);
            state.soft_wrap(false)
        });
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;
        let ascii = "abcdefghij".repeat(1000);
        let czech = "žluťoučký kůň ".repeat(400);
        let text = format!("short\n{ascii}\n{czech}\n");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| state.set_value(text.as_str(), window, cx));
        });
        cx.run_until_parked();

        let advance =
            cx.update(|window, cx| input.read(cx).long_lines.borrow_mut().advance(window));
        let advance = advance.expect("the forced test cell advance is used");

        input.read_with(&cx, |state, _| {
            let layout = state.last_layout.as_ref().unwrap();
            assert!(!layout.line(0).unwrap().wrapped_lines[0].is_windowed());
            for row in [1, 2] {
                let line = layout.line(row).unwrap();
                let row_line = &line.wrapped_lines[0];
                assert!(row_line.is_windowed(), "row {row} should be windowed");
                let shaped: usize = row_line.shaped_ranges().iter().map(|r| r.len()).sum();
                assert!(shaped < 2_000, "row {row} shaped {shaped} bytes");
                let columns = row_line.text.chars().count();
                // Exact geometry far outside the shaped window.
                assert_eq!(row_line.width, advance * columns as f32);
                let (byte, _) = row_line.text.char_indices().nth(3_000).unwrap();
                assert_eq!(row_line.x_for_index(byte), advance * 3_000.);
                assert_eq!(row_line.closest_index_for_x(advance * 3_000.2), byte);
            }
            let longest = state.scroll_size.width;
            assert!(
                longest >= advance * 10_000.,
                "scroll extent covers the long line"
            );
        });

        // Jump to the end of the long line: the frame must shape the window around the caret.
        let end = 6 + ascii.len();
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_selected_range_with_direction(end..end, false, cx);
                state.focus(window, cx);
            });
        });
        cx.run_until_parked();
        input.read_with(&cx, |state, _| {
            let layout = state.last_layout.as_ref().unwrap();
            let row_line = &layout.line(1).unwrap().wrapped_lines[0];
            let shaped = row_line.shaped_ranges();
            assert!(
                shaped.iter().any(|range| range.end == ascii.len()),
                "the window follows the caret to the line end: {shaped:?}"
            );
        });
    }

    /// A shaped window whose glyphs leave the cell grid (here: the test text system's zero-wide
    /// glyphs, standing in for a bold or italic face with a different advance) is not joined to
    /// the cell-measured rest of the line: the line falls back to full shaping.
    #[gpui::test]
    fn long_lines_whose_window_leaves_the_cell_grid_are_shaped_in_full(cx: &mut TestAppContext) {
        let view = InputView::build_editor(cx, |state| {
            state.long_lines.borrow_mut().forced_advance = Some(px(8.));
            state.soft_wrap(false)
        });
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;
        let ascii = "abcdefghij".repeat(1000);
        let text = format!("short\n{ascii}\n");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| state.set_value(text.as_str(), window, cx));
        });
        cx.run_until_parked();

        for _ in 0..2 {
            input.read_with(&cx, |state, _| {
                let layout = state.last_layout.as_ref().unwrap();
                let row_line = &layout.line(1).unwrap().wrapped_lines[0];
                assert!(
                    !row_line.is_windowed(),
                    "the off-grid window must not be used"
                );
                assert_eq!(row_line.shaped_ranges(), vec![0..ascii.len()]);
            });
            // The next frame keeps the full-shaping path for the rejected line.
            cx.update(|window, cx| {
                input.update(cx, |_, cx| cx.notify());
                window.refresh();
            });
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn test_add_selection(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.focus(window, cx);
                state.set_value("foo bar foo", window, cx);
                state.set_selected_range(0..3, cx);
                // The programmatic second cursor: the next occurrence.
                state.add_selection(8..11, cx);
                // Adding a range that is already selected changes nothing.
                state.add_selection(0..3, cx);
            });
        });
        view.input.read_with(&cx, |state, _| {
            let mut ranges: Vec<Range<usize>> =
                state.selections.iter().map(|s| s.start..s.end).collect();
            ranges.sort_by_key(|r| r.start);
            assert_eq!(ranges, vec![0..3, 8..11]);
        });
        // Typing replaces every selection at once.
        cx.simulate_keystrokes("x");
        view.input.read_with(&cx, |state, _| {
            assert_eq!(state.text.to_string(), "x bar x")
        });
    }

    #[gpui::test]
    fn test_add_selection_preserves_crlf_boundaries(cx: &mut TestAppContext) {
        let view = InputView::build_textarea(cx, |state| state.default_value("a\r\nb"));
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.focus(window, cx);
                state.set_selected_range(4..4, cx);
                state.add_selection(2..2, cx);
                let ranges: Vec<_> = state.selections.iter().map(|s| s.start..s.end).collect();
                assert_eq!(ranges, vec![4..4, 1..1]);
            });
        });
        cx.simulate_keystrokes("x");
        view.input.read_with(&cx, |state, _| {
            assert_eq!(state.value(), "ax\r\nbx");
        });
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_value("a\r\nb", window, cx);
                state.set_selected_range(4..4, cx);
                state.add_selection(2..3, cx);
                state.cut(&Cut, window, cx);
                assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), "\r\n");
                assert_eq!(state.value(), "ab");
            });
        });
    }

    #[gpui::test]
    fn test_add_selection_merges_overlaps_before_copy_and_cut(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                // Cover partial overlaps, a containing range, and a bridge
                // between two previously disjoint selections.
                for additions in [vec![2..5], vec![0..5], vec![3..5, 2..4]] {
                    state.set_value("abcdef", window, cx);
                    state.set_selected_range(0..3, cx);
                    let active_id = state.active_selection().id;
                    for range in additions {
                        state.add_selection(range, cx);
                    }
                    assert_eq!(state.active_selection().id, active_id);
                    assert_eq!(state.selected_range(), 0..5);
                    assert_eq!(state.selections.len(), 1);
                    state.copy(&Copy, window, cx);
                    assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), "abcde");
                    state.cut(&Cut, window, cx);
                    assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), "abcde");
                    assert_eq!(state.value(), "f");
                    state.undo(&Undo, window, cx);
                    assert_eq!(state.value(), "abcdef");
                    assert_eq!(state.selected_range(), 0..5);
                }
            });
        });
    }

    #[gpui::test]
    fn test_completions_apply_when_another_window_reads_editor(cx: &mut TestAppContext) {
        use crate::input::CompletionProvider;
        use gpui::Task;
        use lsp_types::{CompletionContext, CompletionItem, CompletionResponse};

        struct Provider;

        impl CompletionProvider for Provider {
            fn is_completion_trigger(&self, _: usize, _: &str, _: &mut App) -> bool {
                false
            }

            fn completions(
                &self,
                _: &Rope,
                _: usize,
                _: CompletionContext,
                _: &mut Window,
                _: &mut App,
            ) -> Task<anyhow::Result<CompletionResponse>> {
                Task::ready(Ok(CompletionResponse::Array(vec![CompletionItem {
                    label: "hello".into(),
                    ..Default::default()
                }])))
            }
        }

        /// A second window whose render reads the editor, which makes it the
        /// editor's "current window" in GPUI after it draws.
        struct Reader<M: InputModeKind>(Entity<InputBaseState<M>>);

        impl<M: InputModeKind> Render for Reader<M> {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let _ = self.0.read(cx).cursor();
                div()
            }
        }

        let view = InputView::<EditorMode>::new(cx);
        let input = view.input.clone();
        let reader =
            cx.update(|cx| cx.open_window(Default::default(), |_, cx| cx.new(|_| Reader(input))));
        let reader = cx.foreground_executor().block_test(reader).unwrap();
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.extras.lsp.completion_provider = Some(Rc::new(Provider));
                state.focus(window, cx);
                state.set_value("he", window, cx);
                state.set_selected_range(2..2, cx);
            });
        });
        cx.run_until_parked();

        // Let the other window draw last, then request completions in the
        // editor's own window.
        cx.update(|_, cx| {
            cx.update_window(reader.into(), |_, window, cx| {
                window.refresh();
                let frame = window.draw(cx);
                frame.clear(cx);
            })
            .unwrap();
        });
        cx.update(|window, cx| {
            view.input
                .update(cx, |state, cx| state.show_completions(window, cx));
        });
        cx.run_until_parked();

        view.input.read_with(&cx, |state, _| {
            assert!(state.extras.context_menu_content.completion.open);
            assert_eq!(state.extras.context_menu_content.completion.items.len(), 1);
        });
    }

    #[gpui::test]
    fn test_add_selection_clears_inline_completion(cx: &mut TestAppContext) {
        use crate::input::CompletionProvider;
        use gpui::Task;
        use lsp_types::{
            CompletionContext, CompletionResponse, InlineCompletionContext, InlineCompletionItem,
            InlineCompletionResponse,
        };
        use std::time::Duration;

        struct Provider(Rc<Cell<usize>>);

        impl CompletionProvider for Provider {
            fn is_completion_trigger(&self, _: usize, _: &str, _: &mut App) -> bool {
                false
            }

            fn completions(
                &self,
                _: &Rope,
                _: usize,
                _: CompletionContext,
                _: &mut Window,
                _: &mut App,
            ) -> Task<anyhow::Result<CompletionResponse>> {
                Task::ready(Ok(CompletionResponse::Array(vec![])))
            }

            fn inline_completion(
                &self,
                _: &Rope,
                _: usize,
                _: InlineCompletionContext,
                _: &mut Window,
                _: &mut App,
            ) -> Task<anyhow::Result<InlineCompletionResponse>> {
                self.0.set(self.0.get() + 1);
                Task::ready(Ok(InlineCompletionResponse::Array(vec![])))
            }
        }

        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let calls = Rc::new(Cell::new(0));
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.focus(window, cx);
                state.set_value("aa\naa", window, cx);
                state.set_selected_range(2..2, cx);
                state.extras.inline_completion.item = Some(InlineCompletionItem {
                    insert_text: "suggestion".into(),
                    filter_text: None,
                    range: None,
                    command: None,
                    insert_text_format: None,
                });
                state.add_selection(5..5, cx);
                assert!(!state.has_inline_completion());
                state.indent_inline(&IndentInline, window, cx);
                assert_eq!(state.value(), "aa  \naa  ");
                assert_eq!(state.selections.len(), 2);

                // The active cursor stays put, so only canceling the task
                // prevents this pending request from fetching a suggestion.
                state.set_value("aa\naa", window, cx);
                state.set_selected_range(2..2, cx);
                state.extras.lsp.completion_provider = Some(Rc::new(Provider(calls.clone())));
                state.schedule_inline_completion(window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.input
                .update(cx, |state, cx| state.add_selection(5..5, cx));
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(calls.get(), 0);
        view.input.read_with(&cx, |state, _| {
            assert!(!state.has_inline_completion());
            assert_eq!(state.selections.len(), 2);
            assert_eq!(state.value(), "aa\naa");
        });
    }

    #[gpui::test]
    fn test_word_delete_undo_restores_caret(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "hello|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.delete_previous_word(&DeleteToPreviousWordStart, window, cx);
                state.undo(&Undo, window, cx);
                assert_eq!(state.selected_range(), 5..5);
            });
        });
    }

    #[gpui::test]
    fn test_merged_delete_undo_restores_all_carets(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "a|b|c");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.backspace(&Backspace, window, cx);
                state.undo(&Undo, window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "a|b|c");
    }

    #[gpui::test]
    fn test_shift_end_respects_soft_wrap_end(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_value("abcdef ".repeat(30), window, cx);
                state.display_map.on_layout_changed(Some(px(60.)), cx);
                let line = state.display_map.line(0).unwrap();
                assert!(line.wrapped_lines.len() > 1);
                let boundary = line.wrapped_lines[0].end;
                state.move_to_with_affinity(boundary, None, true, cx);
                state.select_to_end_of_line(&SelectToEndOfLine, window, cx);
                assert_eq!(state.selected_range(), boundary..state.text.len());
            });
        });
    }

    #[gpui::test]
    fn test_outdent_unindented_unicode_is_unchanged(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|你好\n|世界");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.outdent(false, window, cx);
                state.outdent(true, window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "|你好\n|世界");
    }

    #[gpui::test]
    fn test_column_selection_stays_on_unicode_boundaries(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "ab\n你好\ncd");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.build_columnar_selection(
                    ColumnarPoint::new(1, 0),
                    ColumnarPoint::new(11, 0),
                    cx,
                );
                let text = state.value();
                for sel in state.selections.iter() {
                    assert!(text.is_char_boundary(sel.start));
                    assert!(text.is_char_boundary(sel.end));
                }
                state.replace_text_in_range(None, "X", window, cx);
            });
        });
    }

    #[gpui::test]
    fn test_cursor_moves_and_deletes_whole_graphemes(cx: &mut TestAppContext) {
        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        let graphemes = ["a", "\u{267B}\u{FE0F}", "👍🏽", "👨‍👩‍👧", "🇸🇪", "e\u{301}", "b"];
        let text = graphemes.concat();
        let ends: Vec<usize> = graphemes
            .iter()
            .scan(0, |end, g| {
                *end += g.len();
                Some(*end)
            })
            .collect();

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value(text.clone(), window, cx);
                state.set_selected_range(0..0, cx);
                for &end in &ends {
                    state.right(&MoveRight, window, cx);
                    assert_eq!(state.cursor(), end);
                }
                for &end in ends.iter().rev().skip(1).chain([&0]) {
                    state.left(&MoveLeft, window, cx);
                    assert_eq!(state.cursor(), end);
                }

                state.set_selected_range(ends[3]..ends[3], cx);
                state.backspace(&Backspace, window, cx);
                assert_eq!(
                    state.value(),
                    ["a", graphemes[1], graphemes[2]].concat() + &graphemes[4..].concat()
                );
                state.delete(&Delete, window, cx);
                assert_eq!(
                    state.value(),
                    ["a", graphemes[1], graphemes[2]].concat() + &graphemes[5..].concat()
                );
            });
        });
    }

    #[gpui::test]
    fn test_editor_decorations_follow_typing(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_value("abc def", window, cx);
                state.create_decorations_collection(
                    vec![crate::input::TextDecoration::new(
                        4..7,
                        gpui::HighlightStyle::default(),
                    )],
                    cx,
                );
                state.set_selected_range(0..0, cx);
                state.replace_text_in_range(None, "X", window, cx);
                let layers = state.extras.decoration_layers();
                assert_eq!(layers.into_iter().flatten().next().unwrap().range, 5..8);
            });
        });
    }

    #[gpui::test]
    fn test_backspace_preserves_escaped_quote_terminator(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, r#"{"s":"\"|"}"#);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                set_test_syntax_provider(std::rc::Rc::new(StringAllProvider), cx);
                state.backspace(&Backspace, window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, r#"{"s":"\|"}"#);
    }

    #[gpui::test]
    fn test_ordinary_typing_does_not_query_syntax(cx: &mut TestAppContext) {
        struct UnexpectedQuery;
        impl crate::input::SyntaxContextProvider for UnexpectedQuery {
            fn context_at(&self, _: &ropey::Rope, _: usize) -> crate::input::SyntaxContext {
                panic!("ordinary typing must not query syntax");
            }
        }
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                set_test_syntax_provider(std::rc::Rc::new(UnexpectedQuery), cx);
                for c in ["a", "b", "c"] {
                    state.replace_text_in_range(None, c, window, cx);
                }
            });
        });
        assert_cursors(&mut cx, &view.input, "abc|");
    }

    #[gpui::test]
    fn test_auto_close_is_atomic_at_history_limit(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                for _ in 0..999 {
                    state.replace_text_in_range(None, "a", window, cx);
                }
                state.replace_text_in_range(None, "(", window, cx);
                state.undo(&Undo, window, cx);
                assert!(!state.text.to_string().contains('('));
                assert!(!state.text.to_string().contains(')'));
                state.redo(&Redo, window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, &format!("{}(|)", "a".repeat(999)));
    }

    #[gpui::test]
    fn test_comment_closer_is_inserted_literally(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "// (|)");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                set_test_syntax_provider(std::rc::Rc::new(CommentAllProvider), cx);
                state.replace_text_in_range(None, ")", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "// ()|)");
    }

    #[gpui::test]
    fn test_explicit_range_skip_does_not_delete_existing_closer_on_undo(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "(a|)");
        let before = view.input.read_with(&cx, |state, _| state.text.to_string());
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(Some(2..2), ")", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "(a)|");
        cx.update(|window, cx| {
            view.input
                .update(cx, |state, cx| state.undo(&Undo, window, cx));
        });
        view.input.read_with(&cx, |state, _| {
            assert_eq!(
                state.text.to_string(),
                before,
                "skip must not remove an existing closer on undo"
            );
        });
    }

    #[gpui::test]
    fn test_pair_redo_restores_interior_cursor(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "(", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "(|)");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.undo(&Undo, window, cx);
                state.redo(&Redo, window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "(|)");
    }

    #[gpui::test]
    fn test_pair_enter_redo_restores_interior_cursor(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "{|}");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.enter(
                    &Enter {
                        secondary: false,
                        shift: false,
                    },
                    window,
                    cx,
                );
            });
        });
        assert_cursors(&mut cx, &view.input, "{\n  |\n}");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.undo(&Undo, window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "{|}");
        cx.update(|window, cx| {
            view.input
                .update(cx, |state, cx| state.redo(&Redo, window, cx));
        });
        assert_cursors(&mut cx, &view.input, "{\n  |\n}");
    }

    #[gpui::test]
    fn test_auto_close_parens(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "(", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "(|)");
        // Selection must be collapsed: typing next must insert, not replace.
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "x", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "(x|)");
    }

    #[gpui::test]
    fn test_auto_close_skip_over_closer(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "(|)");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, ")", window, cx);
            });
        });
        // No duplicate closer, cursor moves past the existing one.
        assert_cursors(&mut cx, &view.input, "()|");
        // Selection must be collapsed, not covering blank space.
        view.input.read_with(&cx, |state, _| {
            assert!(state.active_selection().is_empty());
        });
    }

    #[gpui::test]
    fn test_auto_close_no_pair_inside_word(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "don|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "'", window, cx);
            });
        });
        // Contraction: no auto-close.
        assert_cursors(&mut cx, &view.input, "don'|");
    }

    #[gpui::test]
    fn test_auto_close_quote_after_cjk(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        // Unicode-safe previous-char lookup: must not panic on multi-byte prefix.
        // CJK counts as word-like, so no pairing — single quote inserted.
        setup_cursors(&mut cx, &view.input, "中|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "'", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "中'|");
    }

    #[gpui::test]
    fn test_auto_close_closer_skips_at_string_end(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        // Cursor before existing closing quote: typing `"` skips past it.
        setup_cursors(&mut cx, &view.input, "\"hello|\"");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "\"", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "\"hello\"|");
        view.input.read_with(&cx, |state, _| {
            assert!(state.active_selection().is_empty());
        });
    }

    #[gpui::test]
    fn test_backspace_pair_with_cjk_prefix(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        // UTF-16 conversion: deleting `()` after CJK must not touch neighbors.
        setup_cursors(&mut cx, &view.input, "中(|)abc");
        cx.update(|window, cx| {
            view.input
                .update(cx, |state, cx| state.backspace(&Backspace, window, cx));
        });
        assert_cursors(&mut cx, &view.input, "中|abc");
    }

    #[gpui::test]
    fn test_enter_split_respects_smart_indent_off(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "{|}");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_smart_indent(false, window, cx);
                state.enter(
                    &Enter {
                        secondary: false,
                        shift: false,
                    },
                    window,
                    cx,
                );
            });
        });
        // Smart indent controls both structural splitting and extra indentation.
        assert_cursors(&mut cx, &view.input, "{\n|}");
    }

    #[gpui::test]
    fn test_enter_split_is_independent_of_auto_close(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "{|}");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_auto_close(false, window, cx);
                state.enter(
                    &Enter {
                        secondary: false,
                        shift: false,
                    },
                    window,
                    cx,
                );
            });
        });
        // Disabling automatic insertion does not disable structural indentation.
        assert_cursors(&mut cx, &view.input, "{\n  |\n}");
    }

    #[gpui::test]
    fn test_language_config_applies_before_render_and_on_language_change(cx: &mut TestAppContext) {
        use crate::input::{AutoClosingPair, set_language_config};
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            set_language_config(
                "alpha",
                LanguageConfig::default().auto_closing_pairs([AutoClosingPair::new("«", "»")]),
                cx,
            );
            set_language_config(
                "beta",
                LanguageConfig::default().auto_closing_pairs([AutoClosingPair::new("‹", "›")]),
                cx,
            );
            let first = cx.new(|cx| EditorState::new(window, cx).language("ALPHA"));
            let second = cx.new(|cx| EditorState::new(window, cx).language("beta"));
            first.update(cx, |state, cx| {
                state.replace_text_in_range(None, "«", window, cx);
                assert_eq!(state.text().to_string(), "«»");
                state.set_value("", window, cx);
                state.set_smart_indent(false, window, cx);
                state.set_highlighter("beta", cx);
                assert!(!state.mode.is_smart_indent());
                state.replace_text_in_range(None, "‹", window, cx);
                assert_eq!(state.text().to_string(), "‹›");
                state.set_value("", window, cx);
                state.set_highlighter("unknown", cx);
                state.replace_text_in_range(None, "(", window, cx);
                assert_eq!(state.text().to_string(), "()");
            });
            second.update(cx, |state, cx| {
                state.replace_text_in_range(None, "‹", window, cx);
                assert_eq!(state.text().to_string(), "‹›");
            });
        });
    }

    #[gpui::test]
    fn test_language_service_replacement_updates_syntax_without_render(cx: &mut TestAppContext) {
        use crate::input::{LanguageProvider, SyntaxContextProvider, set_language_provider};
        struct StringLanguages(Rc<Cell<usize>>);
        impl LanguageProvider for StringLanguages {
            fn syntax_context_provider(&self, _: &str) -> Option<Rc<dyn SyntaxContextProvider>> {
                self.0.set(self.0.get() + 1);
                Some(Rc::new(StringAllProvider))
            }
        }
        struct CodeLanguages;
        impl LanguageProvider for CodeLanguages {}
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            let creations = Rc::new(Cell::new(0));
            set_language_provider(Rc::new(StringLanguages(creations.clone())), cx);
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "(", window, cx);
                state.replace_text_in_range(None, "[", window, cx);
                assert_eq!(state.text().to_string(), "([");
                assert_eq!(
                    creations.get(),
                    1,
                    "retain the document provider between edits"
                );
            });
            set_language_provider(Rc::new(CodeLanguages), cx);
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "{", window, cx);
                assert_eq!(state.text().to_string(), "([{}");
            });
        });
    }

    #[gpui::test]
    fn test_language_config_updates_existing_editors(cx: &mut TestAppContext) {
        use crate::input::{AutoClosingPair, set_language_config};
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_highlighter("CUSTOM", cx);
                state.set_auto_close(false, window, cx);
                state.set_smart_indent(false, window, cx);
            });
            set_language_config(
                "custom",
                LanguageConfig::default().auto_closing_pairs([AutoClosingPair::new("«", "»")]),
                cx,
            );
            // Batched registrations must update every affected language.
            set_language_config("other", LanguageConfig::default(), cx);
            view.input.update(cx, |state, cx| {
                assert!(!state.mode.is_auto_close());
                assert!(!state.mode.is_smart_indent());
                state.set_auto_close(true, window, cx);
                state.replace_text_in_range(None, "«", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "«|»");
    }

    /// The brackets outlined once the text and the carets rest.
    fn bracket_matches(
        input: &Entity<InputBaseState<EditorMode>>,
        cx: &mut VisualTestContext,
    ) -> Vec<Range<usize>> {
        cx.run_until_parked();
        cx.executor()
            .advance_clock(crate::input::bracket_match::SEARCH_DELAY);
        cx.run_until_parked();
        input.read_with(cx, |state, _| state.bracket_matches().to_vec())
    }

    #[gpui::test]
    fn test_bracket_matches_follow_the_text_the_carets_and_the_language(cx: &mut TestAppContext) {
        use crate::input::{
            BracketPair, SyntaxContext, SyntaxContextProvider, set_language_config,
        };
        /// Counts the queries, and takes what is in double quotes for a string.
        struct Quotes(Rc<Cell<usize>>);
        impl SyntaxContextProvider for Quotes {
            fn context_at(&self, text: &ropey::Rope, offset: usize) -> SyntaxContext {
                self.0.set(self.0.get() + 1);
                match text.slice(..offset).chars().filter(|c| *c == '"').count() % 2 {
                    0 => SyntaxContext::Code,
                    _ => SyntaxContext::String,
                }
            }
        }

        let view = InputView::<EditorMode>::new(cx);
        let input = &view.input;
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let queries = Rc::new(Cell::new(0));
        input.update_in(&mut cx, |state, window, cx| {
            set_test_syntax_provider(Rc::new(Quotes(queries.clone())), cx);
            let pairs = [BracketPair::new("begin", "end")];
            set_language_config("words", LanguageConfig::default().brackets(pairs), cx);
            set_language_config("prose", LanguageConfig::default().brackets([]), cx);
            window.activate_window();
            state.focus(window, cx);
        });
        cx.run_until_parked();

        setup_cursors(&mut cx, input, "|(\")\") begin [b|] end");
        let expected = [0..1, 4..5, 12..13, 14..15];
        assert_eq!(bracket_matches(input, &mut cx), expected);
        assert_eq!(bracket_matches(input, &mut cx), expected);
        assert_eq!(queries.get(), 5, "each bracket once, and not again");

        // The caret stays at the same offset through the edit and its undo.
        setup_cursors(&mut cx, input, "a(b)|");
        assert_eq!(bracket_matches(input, &mut cx), [1..2, 3..4]);
        input.update_in(&mut cx, |state, window, cx| {
            state.replace_ranges([(0..4, "(é)")], window, cx);
        });
        assert_cursors(&mut cx, input, "(é)|");
        assert_eq!(bracket_matches(input, &mut cx), [0..1, 3..4], "an edit");
        input.update_in(&mut cx, |state, window, cx| state.undo(&Undo, window, cx));
        assert_cursors(&mut cx, input, "a(b)|");
        assert_eq!(bracket_matches(input, &mut cx), [1..2, 3..4], "undo");
        input.update_in(&mut cx, |state, window, cx| {
            state.set_value("[ab]", window, cx);
            state.set_selected_range(4..4, cx);
        });
        assert_eq!(bracket_matches(input, &mut cx), [0..1, 3..4], "set_value");

        setup_cursors(&mut cx, input, "(a) |begin end");
        assert!(bracket_matches(input, &mut cx).is_empty());
        input.update_in(&mut cx, |state, _, cx| state.set_highlighter("words", cx));
        assert_eq!(bracket_matches(input, &mut cx), [4..9, 10..13], "language");

        input.update_in(&mut cx, |state, _, cx| state.set_selected_range(4..9, cx));
        assert!(bracket_matches(input, &mut cx).is_empty(), "a selection");
        setup_cursors(&mut cx, input, "|begin end");
        input.update_in(&mut cx, |state, _, cx| state.set_disabled(true, cx));
        assert!(bracket_matches(input, &mut cx).is_empty(), "disabled");
        input.update_in(&mut cx, |state, _, cx| state.set_disabled(false, cx));
        assert_eq!(bracket_matches(input, &mut cx), [0..5, 6..9]);
        cx.update(|window, cx| window.blur(cx));
        assert!(bracket_matches(input, &mut cx).is_empty(), "without focus");
        input.update_in(&mut cx, |state, window, cx| state.focus(window, cx));
        assert_eq!(bracket_matches(input, &mut cx), [0..5, 6..9]);
        cx.deactivate_window();
        assert!(
            bracket_matches(input, &mut cx).is_empty(),
            "an inactive window"
        );

        cx.update(|window, _| window.activate_window());
        assert_eq!(bracket_matches(input, &mut cx), [0..5, 6..9]);
        input.update_in(&mut cx, |state, _, cx| state.set_highlighter("prose", cx));
        assert!(bracket_matches(input, &mut cx).is_empty(), "no brackets");
    }

    #[gpui::test]
    fn test_bracket_matches_wait_until_the_text_and_the_carets_rest(cx: &mut TestAppContext) {
        use crate::input::{SyntaxContext, SyntaxContextProvider, bracket_match::SEARCH_DELAY};
        struct Counter(Rc<Cell<usize>>);
        impl SyntaxContextProvider for Counter {
            fn context_at(&self, _: &ropey::Rope, _: usize) -> SyntaxContext {
                self.0.set(self.0.get() + 1);
                SyntaxContext::Code
            }
        }

        let view = InputView::<EditorMode>::new(cx);
        let input = &view.input;
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let queries = Rc::new(Cell::new(0));
        input.update_in(&mut cx, |state, window, cx| {
            set_test_syntax_provider(Rc::new(Counter(queries.clone())), cx);
            window.activate_window();
            state.focus(window, cx);
        });
        setup_cursors(&mut cx, input, "f(|) [b]");
        assert_eq!(bracket_matches(input, &mut cx), [1..2, 2..3]);

        let shown = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            input.read_with(cx, |state, _| state.bracket_matches().to_vec())
        };
        // Until the search, the outlines move with the text.
        queries.set(0);
        for close in 3..=5 {
            input.update_in(&mut cx, |state, window, cx| {
                state.replace_text_in_range(None, "a", window, cx);
            });
            assert_eq!(shown(&mut cx), [1..2, close..close + 1]);
            cx.executor().advance_clock(SEARCH_DELAY / 2);
            assert_eq!(shown(&mut cx), [1..2, close..close + 1]);
        }
        input.update_in(&mut cx, |state, window, cx| state.undo(&Undo, window, cx));
        assert_eq!(shown(&mut cx), [1..2, 2..3], "undo");
        input.update_in(&mut cx, |state, window, cx| state.redo(&Redo, window, cx));
        assert_eq!(shown(&mut cx), [1..2, 5..6], "redo");
        assert_eq!(queries.get(), 0, "typing pays for a search");
        assert_eq!(bracket_matches(input, &mut cx), [1..2, 5..6]);

        // An edited bracket loses its outline, and so does all of a new text.
        input.update_in(&mut cx, |state, window, cx| {
            state.replace_ranges([(0..2, "g")], window, cx);
        });
        assert_eq!(shown(&mut cx), [4..5]);
        input.update_in(&mut cx, |state, window, cx| {
            state.set_value("f(aaa) [b]", window, cx);
            state.set_selected_range(5..5, cx);
        });
        assert!(shown(&mut cx).is_empty(), "a new text");
        assert_eq!(bracket_matches(input, &mut cx), [1..2, 5..6]);

        // A caret on its way to another bracket does not make the outlines blink.
        for offset in [6, 7] {
            input.update_in(&mut cx, |state, _, cx| {
                state.set_selected_range(offset..offset, cx);
            });
            assert_eq!(shown(&mut cx), [1..2, 5..6]);
            cx.executor().advance_clock(SEARCH_DELAY / 2);
        }
        assert_eq!(bracket_matches(input, &mut cx), [7..8, 9..10]);
        input.update_in(&mut cx, |state, _, cx| state.set_selected_range(6..9, cx));
        assert!(shown(&mut cx).is_empty(), "a selection");
    }

    #[gpui::test]
    fn test_bracket_matches_can_be_turned_off(cx: &mut TestAppContext) {
        use crate::input::{SyntaxContext, SyntaxContextProvider};
        struct Counter(Rc<Cell<usize>>);
        impl SyntaxContextProvider for Counter {
            fn context_at(&self, _: &ropey::Rope, _: usize) -> SyntaxContext {
                self.0.set(self.0.get() + 1);
                SyntaxContext::Code
            }
        }

        let view = InputView::<EditorMode>::new(cx);
        let input = &view.input;
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let queries = Rc::new(Cell::new(0));
        input.update_in(&mut cx, |state, window, cx| {
            let off = cx.new(|cx| EditorState::new(window, cx).match_brackets(false));
            assert!(matches!(
                off.read(cx).mode,
                LayoutMode::CodeEditor {
                    match_brackets: false,
                    ..
                }
            ));
            set_test_syntax_provider(Rc::new(Counter(queries.clone())), cx);
            window.activate_window();
            state.focus(window, cx);
        });
        setup_cursors(&mut cx, input, "f(|)");
        assert_eq!(bracket_matches(input, &mut cx), [1..2, 2..3], "the default");

        // Off, the outlines go at once, and nothing searches or waits to: not after a
        // new tree of the highlighter, an edit, nor a caret move.
        let is_waiting = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            input.read_with(cx, |state, _| {
                matches!(&state.mode, LayoutMode::CodeEditor { bracket_matches, .. }
                    if bracket_matches.search.is_some())
            })
        };
        queries.set(0);
        input.update_in(&mut cx, |state, window, cx| {
            state.set_match_brackets(false, window, cx);
            assert!(state.bracket_matches().is_empty());
            state.apply_highlighter_fold_candidates(Vec::new(), cx);
        });
        assert!(!is_waiting(&mut cx));
        input.update_in(&mut cx, |state, window, cx| {
            state.replace_text_in_range(None, "a", window, cx);
        });
        assert!(!is_waiting(&mut cx));
        input.update_in(&mut cx, |state, _, cx| state.set_selected_range(1..1, cx));
        assert!(!is_waiting(&mut cx));
        assert!(bracket_matches(input, &mut cx).is_empty());
        assert_eq!(queries.get(), 0);

        // On again, it searches without an edit, also when it is off for a moment.
        for _ in 0..2 {
            queries.set(0);
            input.update_in(&mut cx, |state, window, cx| {
                state.set_match_brackets(false, window, cx);
                state.set_match_brackets(true, window, cx);
            });
            assert!(is_waiting(&mut cx));
            assert_eq!(bracket_matches(input, &mut cx), [1..2, 3..4]);
            assert_ne!(queries.get(), 0);
        }

        // Turning it off drops a search that was on its way.
        input.update_in(&mut cx, |state, _, cx| state.set_selected_range(0..0, cx));
        assert!(is_waiting(&mut cx));
        queries.set(0);
        input.update_in(&mut cx, |state, window, cx| {
            state.set_match_brackets(false, window, cx);
        });
        assert!(bracket_matches(input, &mut cx).is_empty());
        assert_eq!(queries.get(), 0);
    }

    #[gpui::test]
    fn test_bracket_matches_are_none_when_the_search_is_late(cx: &mut TestAppContext) {
        use crate::input::{SyntaxContext, SyntaxContextProvider};
        /// Takes some milliseconds for each query.
        struct Slow(gpui::BackgroundExecutor, Rc<Cell<u64>>);
        impl SyntaxContextProvider for Slow {
            fn context_at(&self, _: &ropey::Rope, _: usize) -> SyntaxContext {
                self.0.advance_clock(Duration::from_millis(self.1.get()));
                SyntaxContext::Code
            }
        }

        let view = InputView::<EditorMode>::new(cx);
        let input = &view.input;
        let slow = Slow(cx.executor(), Rc::new(Cell::new(1)));
        let query_time = slow.1.clone();
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        input.update_in(&mut cx, |state, window, cx| {
            set_test_syntax_provider(Rc::new(slow), cx);
            window.activate_window();
            state.focus(window, cx);
        });
        setup_cursors(&mut cx, input, "|([])");
        assert_eq!(bracket_matches(input, &mut cx), [0..1, 3..4]);
        // The first caret has its pair by then, but not the second.
        let nested = format!("{}{}", "(".repeat(9), ")".repeat(9));
        setup_cursors(&mut cx, input, &format!("|() |{nested}"));
        assert!(bracket_matches(input, &mut cx).is_empty());
        // The last query is the one that takes too long.
        query_time.set(2);
        setup_cursors(&mut cx, input, "|()");
        assert!(bracket_matches(input, &mut cx).is_empty());
    }

    #[gpui::test]
    fn test_bracket_matches_ask_the_highlighter_before_the_provider(cx: &mut TestAppContext) {
        use crate::input::{
            HighlightStyleResolver, InputEdit, InputHighlighter, SyntaxContext,
            SyntaxContextProvider,
        };
        use std::cell::RefCell;
        /// Tells what is code from a tree that arrives after the text.
        struct Late(Rc<RefCell<Option<Vec<(Range<usize>, SyntaxContext)>>>>);
        impl InputHighlighter for Late {
            fn language(&self) -> SharedString {
                "late".into()
            }

            fn update(
                &mut self,
                _: Option<InputEdit>,
                _: &Rope,
                _: bool,
                _: &mut Window,
                _: &mut Context<EditorState>,
            ) {
            }

            fn styles(
                &self,
                _: &Range<usize>,
                _: &dyn HighlightStyleResolver,
            ) -> Vec<(Range<usize>, gpui::HighlightStyle)> {
                Vec::new()
            }

            fn fold_ranges(&self, _: &Rope) -> Vec<crate::input::FoldRange> {
                Vec::new()
            }

            fn syntax_contexts(
                &self,
                _: &Range<usize>,
            ) -> Option<Vec<(Range<usize>, SyntaxContext)>> {
                self.0.borrow().clone()
            }
        }
        /// Takes everything for code, and counts the queries.
        struct Code(Rc<Cell<usize>>);
        impl SyntaxContextProvider for Code {
            fn context_at(&self, _: &ropey::Rope, _: usize) -> SyntaxContext {
                self.0.set(self.0.get() + 1);
                SyntaxContext::Code
            }
        }
        let install = |state: &mut EditorState, tree: &Rc<RefCell<_>>, cx: &mut Context<_>| {
            let tree = tree.clone();
            state.set_highlighter_factory(
                Rc::new(move |_| Some(Box::new(Late(tree.clone())) as Box<dyn InputHighlighter>)),
                cx,
            );
        };

        let view = InputView::<EditorMode>::new(cx);
        let input = &view.input;
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let tree = Rc::new(RefCell::new(None));
        let queries = Rc::new(Cell::new(0));
        input.update_in(&mut cx, |state, window, cx| {
            set_test_syntax_provider(Rc::new(Code(queries.clone())), cx);
            install(state, &tree, cx);
            window.activate_window();
            state.focus(window, cx);
        });
        setup_cursors(&mut cx, input, "|()))");
        assert_eq!(bracket_matches(input, &mut cx), [0..1, 1..2]);
        assert_eq!(queries.take(), 2, "the highlighter has no answer yet");
        *tree.borrow_mut() = Some(vec![(1..2, SyntaxContext::String)]);
        assert_eq!(bracket_matches(input, &mut cx), [0..1, 1..2]);
        input.update_in(&mut cx, |state, _, cx| {
            state.apply_highlighter_fold_candidates(Vec::new(), cx);
            assert_eq!(state.bracket_matches(), [0..1, 2..3], "a new tree");
            let only_code = Rc::new(RefCell::new(Some(Vec::new())));
            install(state, &only_code, cx);
        });
        assert_eq!(
            bracket_matches(input, &mut cx),
            [0..1, 1..2],
            "a new highlighter"
        );
        assert_eq!(queries.get(), 0, "the highlighter answered");
    }

    #[gpui::test]
    fn test_bracket_matches_are_at_the_caret_of_a_composition(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let input = &view.input;
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        // The composition selects its start, and its caret is drawn at its end.
        input.update_in(&mut cx, |state, window, cx| {
            window.activate_window();
            state.focus(window, cx);
            state.replace_and_mark_text_in_range(None, "x()", Some(0..0), window, cx);
        });
        cx.run_until_parked();
        assert_eq!(bracket_matches(input, &mut cx), [1..2, 2..3]);
        input.update_in(&mut cx, |state, window, cx| state.unmark_text(window, cx));
        assert!(bracket_matches(input, &mut cx).is_empty());
    }

    fn colored_brackets(
        input: &Entity<EditorState>,
        cx: &mut VisualTestContext,
    ) -> Vec<(
        Range<usize>,
        crate::input::bracket_pair_colors::BracketColor,
    )> {
        cx.run_until_parked();
        cx.executor()
            .advance_clock(crate::input::bracket_pair_colors::UPDATE_DELAY);
        cx.run_until_parked();
        input.read_with(cx, |state, _| {
            state
                .colored_brackets(0..state.text.len())
                .into_iter()
                .map(|b| (b.range, b.color))
                .collect()
        })
    }

    #[gpui::test]
    fn test_bracket_pair_colors_off_by_default_and_zero_work_when_off(cx: &mut TestAppContext) {
        use crate::input::{
            SyntaxContext, SyntaxContextProvider, bracket_pair_colors::BracketColor,
        };
        struct Counter(Rc<Cell<usize>>);
        impl SyntaxContextProvider for Counter {
            fn context_at(&self, _: &ropey::Rope, _: usize) -> SyntaxContext {
                self.0.set(self.0.get() + 1);
                SyntaxContext::Code
            }
        }

        let view = InputView::<EditorMode>::new(cx);
        let input = &view.input;
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let queries = Rc::new(Cell::new(0));
        input.update_in(&mut cx, |state, window, cx| {
            // Disable match_brackets so only bracket_pair_colors could query the provider.
            state.set_match_brackets(false, window, cx);
            assert!(matches!(
                state.mode,
                LayoutMode::CodeEditor {
                    bracket_pair_colors: false,
                    bracket_pair_color_state: None,
                    ..
                }
            ));
            let builder_on = cx.new(|cx| EditorState::new(window, cx).bracket_pair_colors(true));
            assert!(matches!(
                builder_on.read(cx).mode,
                LayoutMode::CodeEditor {
                    bracket_pair_colors: true,
                    ..
                }
            ));
            set_test_syntax_provider(Rc::new(Counter(queries.clone())), cx);
            window.activate_window();
            state.focus(window, cx);
        });

        setup_cursors(&mut cx, input, "([{}])|");
        input.update_in(&mut cx, |state, window, cx| {
            state.replace_text_in_range(None, "()", window, cx);
            state.apply_highlighter_fold_candidates(Vec::new(), cx);
        });
        assert!(colored_brackets(input, &mut cx).is_empty());
        assert_eq!(queries.get(), 0, "no provider queries while off");
        input.read_with(&cx, |state, _| {
            assert!(matches!(
                state.mode,
                LayoutMode::CodeEditor {
                    bracket_pair_color_state: None,
                    ..
                }
            ));
        });

        // Turning it on at runtime colors without needing another edit.
        input.update_in(&mut cx, |state, window, cx| {
            state.set_bracket_pair_colors(true, window, cx);
        });
        cx.run_until_parked();
        let got = input.read_with(&cx, |state, _| {
            state
                .colored_brackets(0..state.text.len())
                .into_iter()
                .map(|b| (b.range, b.color))
                .collect::<Vec<_>>()
        });
        assert_eq!(
            got,
            vec![
                (0..1, BracketColor::Nested(0)),
                (1..2, BracketColor::Nested(1)),
                (2..3, BracketColor::Nested(2)),
                (3..4, BracketColor::Nested(2)),
                (4..5, BracketColor::Nested(1)),
                (5..6, BracketColor::Nested(0)),
                (6..7, BracketColor::Nested(0)),
                (7..8, BracketColor::Nested(0)),
            ]
        );
        assert_ne!(queries.get(), 0);

        // Turning it off clears state immediately and drops any pending task.
        input.update_in(&mut cx, |state, window, cx| {
            state.replace_text_in_range(None, "(", window, cx);
        });
        cx.run_until_parked();
        queries.set(0);
        input.update_in(&mut cx, |state, window, cx| {
            state.set_bracket_pair_colors(false, window, cx);
            assert!(state.colored_brackets(0..state.text.len()).is_empty());
            assert!(matches!(
                state.mode,
                LayoutMode::CodeEditor {
                    bracket_pair_color_state: None,
                    ..
                }
            ));
        });
        assert!(colored_brackets(input, &mut cx).is_empty());
        assert_eq!(queries.get(), 0, "turning off cancelled pending task");
    }

    #[gpui::test]
    fn test_bracket_pair_colors_strings_comments_unmatched_and_highlighter(
        cx: &mut TestAppContext,
    ) {
        use crate::input::{
            BracketPair, HighlightStyleResolver, InputEdit, InputHighlighter, SyntaxContext,
            SyntaxContextProvider, bracket_pair_colors::BracketColor, set_language_config,
        };
        use std::cell::RefCell;

        struct DynamicTree(Rc<RefCell<Option<Vec<(Range<usize>, SyntaxContext)>>>>);
        impl InputHighlighter for DynamicTree {
            fn language(&self) -> SharedString {
                "dynamic".into()
            }

            fn update(
                &mut self,
                _: Option<InputEdit>,
                _: &Rope,
                _: bool,
                _: &mut Window,
                _: &mut Context<EditorState>,
            ) {
            }

            fn styles(
                &self,
                range: &Range<usize>,
                _: &dyn HighlightStyleResolver,
            ) -> Vec<(Range<usize>, gpui::HighlightStyle)> {
                vec![(range.clone(), gpui::HighlightStyle::default())]
            }

            fn fold_ranges(&self, _: &Rope) -> Vec<crate::input::FoldRange> {
                Vec::new()
            }

            fn syntax_contexts(
                &self,
                range: &Range<usize>,
            ) -> Option<Vec<(Range<usize>, SyntaxContext)>> {
                let contexts = self.0.borrow();
                let contexts = contexts.as_ref()?;
                Some(
                    contexts
                        .iter()
                        .filter_map(|(r, ctx)| {
                            let clipped = r.start.max(range.start)..r.end.min(range.end);
                            (!clipped.is_empty()).then_some((clipped, *ctx))
                        })
                        .collect(),
                )
            }
        }

        struct CountingCode(Rc<Cell<usize>>);
        impl SyntaxContextProvider for CountingCode {
            fn context_at(&self, _: &ropey::Rope, _: usize) -> SyntaxContext {
                self.0.set(self.0.get() + 1);
                SyntaxContext::Code
            }
        }

        let view = InputView::<EditorMode>::new(cx);
        let input = &view.input;
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let tree: Rc<RefCell<Option<Vec<(Range<usize>, SyntaxContext)>>>> =
            Rc::new(RefCell::new(None));
        let queries = Rc::new(Cell::new(0));

        let install = |state: &mut EditorState,
                       tree: &Rc<RefCell<Option<Vec<(Range<usize>, SyntaxContext)>>>>,
                       cx: &mut Context<EditorState>| {
            let tree = tree.clone();
            state.set_highlighter_factory(
                Rc::new(move |_| Some(Box::new(DynamicTree(tree.clone())))),
                cx,
            );
        };

        input.update_in(&mut cx, |state, window, cx| {
            state.set_match_brackets(false, window, cx);
            state.set_bracket_pair_colors(true, window, cx);
            set_test_syntax_provider(Rc::new(CountingCode(queries.clone())), cx);
            install(state, &tree, cx);
        });

        // `("(" /* ) */ )]` — byte indices:
        // 0:`(`, 1..4:`"("`, 5..12:`/* ) */`, 13:`)`, 14:`]`
        setup_cursors(&mut cx, input, r#"("(" /* ) */ )]|"#);
        // Before the highlighter tree arrives, fallback provider says everything is Code.
        let before_tree = colored_brackets(input, &mut cx);
        assert_eq!(before_tree.len(), 5);
        assert_ne!(queries.take(), 0);

        // Background parse completes with string at 1..4 and comment at 5..12.
        *tree.borrow_mut() = Some(vec![
            (1..4, SyntaxContext::String),
            (5..12, SyntaxContext::Comment),
        ]);
        input.update_in(&mut cx, |state, _, cx| {
            state.apply_highlighter_fold_candidates(Vec::new(), cx);
        });
        cx.run_until_parked();
        assert_eq!(
            colored_brackets(input, &mut cx),
            vec![
                (0..1, BracketColor::Nested(0)),
                (13..14, BracketColor::Nested(0)),
                (14..15, BracketColor::Unmatched),
            ]
        );
        assert_eq!(queries.get(), 0, "highlighter answered without provider");

        // Changing language config updates rules on next sync.
        input.update_in(&mut cx, |state, window, cx| {
            set_language_config(
                "words",
                LanguageConfig::default().brackets([BracketPair::new("begin", "end")]),
                cx,
            );
            state.set_highlighter("words", cx);
            state.set_value("begin begin end end", window, cx);
        });
        *tree.borrow_mut() = Some(Vec::new());
        assert_eq!(
            colored_brackets(input, &mut cx),
            vec![
                (0..5, BracketColor::Nested(0)),
                (6..11, BracketColor::Nested(1)),
                (12..15, BracketColor::Nested(1)),
                (16..19, BracketColor::Nested(0)),
            ]
        );

        // Empty brackets config yields nothing.
        input.update_in(&mut cx, |_, _, cx| {
            set_language_config("words", LanguageConfig::default().brackets([]), cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(colored_brackets(input, &mut cx).is_empty());
    }

    #[gpui::test]
    fn test_bracket_pair_colors_invalidates_cache_when_language_provider_changes(
        cx: &mut TestAppContext,
    ) {
        use crate::input::{
            SyntaxContext, SyntaxContextProvider, bracket_pair_colors::BracketColor,
        };

        struct AllCode;
        impl SyntaxContextProvider for AllCode {
            fn context_at(&self, _: &ropey::Rope, _: usize) -> SyntaxContext {
                SyntaxContext::Code
            }
        }

        struct FirstByteComment;
        impl SyntaxContextProvider for FirstByteComment {
            fn context_at(&self, _: &ropey::Rope, offset: usize) -> SyntaxContext {
                if offset == 0 {
                    SyntaxContext::Comment
                } else {
                    SyntaxContext::Code
                }
            }
        }

        let view = InputView::<EditorMode>::new(cx);
        let input = &view.input;
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        input.update_in(&mut cx, |state, window, cx| {
            state.set_match_brackets(false, window, cx);
            state.set_bracket_pair_colors(true, window, cx);
            set_test_syntax_provider(Rc::new(AllCode), cx);
            state.set_value("()", window, cx);
        });
        assert_eq!(
            colored_brackets(input, &mut cx),
            vec![
                (0..1, BracketColor::Nested(0)),
                (1..2, BracketColor::Nested(0)),
            ]
        );

        // Replacing the provider with one that keeps the exact same brackets
        // configuration but classifies byte 0 as a comment must invalidate
        // the cached tokens.
        input.update_in(&mut cx, |_, _, cx| {
            set_test_syntax_provider(Rc::new(FirstByteComment), cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            colored_brackets(input, &mut cx),
            vec![(1..2, BracketColor::Unmatched)]
        );
    }

    #[gpui::test]
    fn test_bracket_pair_colors_edits_above_visible_rows_debounce_and_limits(
        cx: &mut TestAppContext,
    ) {
        use crate::input::bracket_pair_colors::{BracketColor, UPDATE_DELAY};

        let view = InputView::<EditorMode>::new(cx);
        let input = &view.input;
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        input.update_in(&mut cx, |state, window, cx| {
            state.set_match_brackets(false, window, cx);
            state.set_bracket_pair_colors(true, window, cx);
            window.activate_window();
            state.focus(window, cx);
        });

        // Build a multi-chunk document (> 8 KB) so line 0 sits in chunk 0 and the
        // tail sits in a later chunk strictly below it.
        let filler = "let x = 1;\n".repeat(900); // ~9,900 bytes (> 2 chunks)
        let tail = "fn tail() { let v = [1]; }\n";
        let doc = format!("// top\n{filler}{tail}");
        let tail_start = doc.len() - tail.len();
        input.update_in(&mut cx, |state, window, cx| {
            state.set_value(doc, window, cx);
        });
        cx.run_until_parked();

        let tail_colors = |cx: &mut VisualTestContext, offset_shift: isize| {
            let start = (tail_start as isize + offset_shift) as usize;
            input.read_with(cx, |state, _| {
                state
                    .colored_brackets(start..state.text.len())
                    .into_iter()
                    .map(|b| (b.range.start - start, b.color))
                    .collect::<Vec<_>>()
            })
        };

        // Initially top has no open brace, so tail's `()` and `{}` are at depth 0, `[]` at depth 1.
        assert_eq!(
            tail_colors(&mut cx, 0),
            vec![
                (7, BracketColor::Nested(0)),  // `(`
                (8, BracketColor::Nested(0)),  // `)`
                (10, BracketColor::Nested(0)), // `{`
                (20, BracketColor::Nested(1)), // `[`
                (22, BracketColor::Nested(1)), // `]`
                (25, BracketColor::Nested(0)), // `}`
            ]
        );

        // Insert `{` at byte 0 (well above the tail chunk!).
        input.update_in(&mut cx, |state, window, cx| {
            state.set_selected_range(0..0, cx);
            state.replace_text_in_range(None, "{", window, cx);
        });
        cx.run_until_parked();
        // Before UPDATE_DELAY elapses, the cached visible brackets shifted cleanly
        // without re-lexing on the typing path.
        assert_eq!(
            tail_colors(&mut cx, 1),
            vec![
                (7, BracketColor::Nested(0)),
                (8, BracketColor::Nested(0)),
                (10, BracketColor::Nested(0)),
                (20, BracketColor::Nested(1)),
                (22, BracketColor::Nested(1)),
                (25, BracketColor::Nested(0)),
            ]
        );

        // After UPDATE_DELAY, chunk 0 re-lexes and shifts the tail's nesting depth by +1!
        cx.executor().advance_clock(UPDATE_DELAY);
        cx.run_until_parked();
        assert_eq!(
            tail_colors(&mut cx, 1),
            vec![
                (7, BracketColor::Nested(1)),
                (8, BracketColor::Nested(1)),
                (10, BracketColor::Nested(1)),
                (20, BracketColor::Nested(2)),
                (22, BracketColor::Nested(2)),
                (25, BracketColor::Nested(1)),
            ]
        );

        // Deleting that `{` at byte 0 restores the tail's nesting depth back to 0/1.
        input.update_in(&mut cx, |state, window, cx| {
            state.set_selected_range(0..1, cx);
            state.replace_text_in_range(None, "", window, cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(UPDATE_DELAY);
        cx.run_until_parked();
        assert_eq!(
            tail_colors(&mut cx, 0),
            vec![
                (7, BracketColor::Nested(0)),
                (8, BracketColor::Nested(0)),
                (10, BracketColor::Nested(0)),
                (20, BracketColor::Nested(1)),
                (22, BracketColor::Nested(1)),
                (25, BracketColor::Nested(0)),
            ]
        );

        // Masked state suppresses bracket pair styles, and documents above
        // MAX_DOCUMENT_BYTES are skipped cleanly and recover when shrunk.
        input.update_in(&mut cx, |state, _, _| {
            state.masked = true;
            assert!(
                state
                    .bracket_pair_highlight_styles(&[0..state.text.len()])
                    .is_empty()
            );
            state.masked = false;
        });

        let oversized = "()".repeat(crate::input::bracket_pair_colors::MAX_DOCUMENT_BYTES / 2 + 1);
        input.update_in(&mut cx, |state, window, cx| {
            state.set_value(oversized, window, cx);
        });
        assert!(colored_brackets(input, &mut cx).is_empty());
        input.read_with(&cx, |state, _| {
            assert!(matches!(
                state.mode,
                LayoutMode::CodeEditor {
                    bracket_pair_color_state: None,
                    ..
                }
            ));
        });

        input.update_in(&mut cx, |state, window, cx| {
            state.set_value("([])", window, cx);
        });
        assert_eq!(
            colored_brackets(input, &mut cx),
            vec![
                (0..1, BracketColor::Nested(0)),
                (1..2, BracketColor::Nested(1)),
                (2..3, BracketColor::Nested(1)),
                (3..4, BracketColor::Nested(0)),
            ]
        );
    }

    #[gpui::test]
    fn test_bracket_pair_colors_stops_when_provider_is_late(cx: &mut TestAppContext) {
        use crate::input::{SyntaxContext, SyntaxContextProvider};

        struct Slow(gpui::BackgroundExecutor, Rc<Cell<u64>>);
        impl SyntaxContextProvider for Slow {
            fn context_at(&self, _: &ropey::Rope, _: usize) -> SyntaxContext {
                self.0.advance_clock(Duration::from_millis(self.1.get()));
                SyntaxContext::Code
            }
        }

        let view = InputView::<EditorMode>::new(cx);
        let input = &view.input;
        let slow = Slow(cx.executor(), Rc::new(Cell::new(5)));
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        input.update_in(&mut cx, |state, window, cx| {
            state.set_match_brackets(false, window, cx);
            state.set_bracket_pair_colors(true, window, cx);
            set_test_syntax_provider(Rc::new(slow), cx);
        });
        setup_cursors(&mut cx, input, "([{}])|");
        // Provider exceeds LEX_BUDGET (4 ms) on the first chunk; gives up without spinning.
        assert!(colored_brackets(input, &mut cx).is_empty());
        input.read_with(&cx, |state, _| {
            assert!(matches!(
                &state.mode,
                LayoutMode::CodeEditor {
                    bracket_pair_color_state: Some(bp),
                    ..
                } if bp.task.is_none()
            ));
        });
    }

    #[gpui::test]
    fn test_bracket_pair_colors_closing_multiline_comment_in_later_chunk_invalidates_earlier_chunks(
        cx: &mut TestAppContext,
    ) {
        use crate::input::{
            HighlightStyleResolver, InputEdit, InputHighlighter, SyntaxContext,
            bracket_pair_colors::{BracketColor, UPDATE_DELAY},
        };
        use std::cell::RefCell;

        struct DynamicTree(Rc<RefCell<Vec<(Range<usize>, SyntaxContext)>>>);
        impl InputHighlighter for DynamicTree {
            fn language(&self) -> SharedString {
                "rust".into()
            }

            fn update(
                &mut self,
                _: Option<InputEdit>,
                _: &Rope,
                _: bool,
                _: &mut Window,
                _: &mut Context<EditorState>,
            ) {
            }

            fn styles(
                &self,
                range: &Range<usize>,
                _: &dyn HighlightStyleResolver,
            ) -> Vec<(Range<usize>, gpui::HighlightStyle)> {
                vec![(range.clone(), gpui::HighlightStyle::default())]
            }

            fn fold_ranges(&self, _: &Rope) -> Vec<crate::input::FoldRange> {
                Vec::new()
            }

            fn syntax_contexts(
                &self,
                range: &Range<usize>,
            ) -> Option<Vec<(Range<usize>, SyntaxContext)>> {
                let contexts = self.0.borrow();
                Some(
                    contexts
                        .iter()
                        .filter_map(|(r, ctx)| {
                            let clipped = r.start.max(range.start)..r.end.min(range.end);
                            (!clipped.is_empty()).then_some((clipped, *ctx))
                        })
                        .collect(),
                )
            }
        }

        let view = InputView::<EditorMode>::new(cx);
        let input = &view.input;
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let tree: Rc<RefCell<Vec<(Range<usize>, SyntaxContext)>>> = Rc::new(RefCell::new(vec![]));
        let tree_for_factory = tree.clone();

        // Multi-chunk document (> 8 KiB) matching tree-sitter-rust on an unclosed `/*`.
        let header = "fn main() {\n    /*\n    call(123);\n";
        let comment_start = header.find("/*").unwrap();
        let call_open = header.find("(123)").unwrap();
        let call_close = call_open + 4;
        let body = "    let x = 1;\n".repeat(550);
        let doc = format!("{header}{body}");

        input.update_in(&mut cx, |state, window, cx| {
            state.set_match_brackets(false, window, cx);
            state.set_bracket_pair_colors(true, window, cx);
            state.set_highlighter_factory(
                Rc::new(move |_| Some(Box::new(DynamicTree(tree_for_factory.clone())))),
                cx,
            );
            state.set_highlighter("rust", cx);
            state.set_value(doc, window, cx);
        });
        cx.run_until_parked();

        let header_brackets = |cx: &mut VisualTestContext| {
            input.read_with(cx, |state, _| {
                state
                    .colored_brackets(0..header.len())
                    .into_iter()
                    .map(|b| (b.range, b.color))
                    .collect::<Vec<_>>()
            })
        };

        // Before `*/` is typed, `/*` is unclosed so `call(123)` is in Code and colored.
        assert!(
            header_brackets(&mut cx)
                .iter()
                .any(|(r, c)| *r == (call_open..call_open + 1) && *c == BracketColor::Nested(1)),
            "call(123) should be colored before block comment is closed"
        );

        // Append `*/\n}\n` in the last chunk. Advance UPDATE_DELAY first so the
        // edited chunk lexes against the stale tree (clearing `dirty` while
        // keeping `tree_stale = true`), then deliver the background parse tree.
        let eof = input.read_with(&cx, |state, _| state.text.len());
        input.update_in(&mut cx, |state, window, cx| {
            state.set_selected_range(eof..eof, cx);
            state.replace_text_in_range(None, "*/\n}\n", window, cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(UPDATE_DELAY);
        cx.run_until_parked();

        // Background parse finishes: `comment_start..eof + 2` is now a block comment.
        *tree.borrow_mut() = vec![(comment_start..eof + 2, SyntaxContext::Comment)];
        input.update_in(&mut cx, |state, _, cx| {
            state.apply_highlighter_fold_candidates(Vec::new(), cx);
        });
        cx.run_until_parked();

        let after_close = header_brackets(&mut cx);
        assert!(
            !after_close.iter().any(
                |(r, _)| *r == (call_open..call_open + 1) || *r == (call_close..call_close + 1)
            ),
            "call(123) in chunk 0 must not remain colored once `*/` closes the block comment in a later chunk: {after_close:?}"
        );

        // Deleting `*/` in the last chunk (with synchronous tree update) must
        // propagate backward and restore coloring on `call(123)` in chunk 0.
        *tree.borrow_mut() = Vec::new();
        input.update_in(&mut cx, |state, window, cx| {
            state.set_selected_range(eof..eof + 2, cx);
            state.replace_text_in_range(None, "", window, cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(UPDATE_DELAY);
        cx.run_until_parked();

        let after_reopen = header_brackets(&mut cx);
        assert!(
            after_reopen
                .iter()
                .any(|(r, c)| *r == (call_open..call_open + 1) && *c == BracketColor::Nested(1)),
            "call(123) in chunk 0 must regain color once `*/` is deleted in a later chunk: {after_reopen:?}"
        );

        // Multi-line string closing delimiter across chunks behaves symmetrically.
        let str_header = "let s = \"hello (1)\n";
        let str_start = str_header.find('"').unwrap();
        let str_open = str_header.find("(1)").unwrap();
        let str_doc = format!("{str_header}{body}");
        *tree.borrow_mut() = Vec::new();
        input.update_in(&mut cx, |state, window, cx| {
            state.set_value(str_doc, window, cx);
        });
        cx.run_until_parked();
        assert!(
            input
                .read_with(&cx, |state, _| state.colored_brackets(0..str_header.len()))
                .iter()
                .any(|b| b.range == (str_open..str_open + 1)),
            "(1) should be colored while multi-line string is unclosed"
        );

        let str_eof = input.read_with(&cx, |state, _| state.text.len());
        *tree.borrow_mut() = vec![(str_start..str_eof + 1, SyntaxContext::String)];
        input.update_in(&mut cx, |state, window, cx| {
            state.set_selected_range(str_eof..str_eof, cx);
            state.replace_text_in_range(None, "\";\n", window, cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(UPDATE_DELAY);
        cx.run_until_parked();
        assert!(
            input
                .read_with(&cx, |state, _| state.colored_brackets(0..str_header.len()))
                .is_empty(),
            "(1) in chunk 0 must clear once closing quote is typed in a later chunk"
        );

        // Removing the outer closer changes the last boundary to code. The
        // first boundary remains inside the nested comment in both trees.
        let body = "    let x = 1;\n".repeat(300);
        let doc = format!("/* (1) /* inner\n{body}*/\n{body}*/");
        let inner = doc.find("/* inner").unwrap()..doc.find("*/").unwrap() + 2;
        let closer = doc.len() - 2;
        *tree.borrow_mut() = vec![(0..doc.len(), SyntaxContext::Comment)];
        input.update_in(&mut cx, |state, window, cx| {
            state.set_value(doc, window, cx);
        });
        assert!(colored_brackets(input, &mut cx).is_empty());

        *tree.borrow_mut() = vec![(inner, SyntaxContext::Comment)];
        input.update_in(&mut cx, |state, window, cx| {
            state.set_selected_range(closer..closer + 2, cx);
            state.replace_text_in_range(None, "", window, cx);
        });
        assert_eq!(
            colored_brackets(input, &mut cx),
            vec![
                (3..4, BracketColor::Nested(0)),
                (5..6, BracketColor::Nested(0)),
            ]
        );
    }

    #[gpui::test]
    fn test_bracket_pair_colors_defers_chunk_partitioning_out_of_prepaint(cx: &mut TestAppContext) {
        use crate::input::bracket_pair_colors::BracketColor;

        let view = InputView::<EditorMode>::new(cx);
        let input = &view.input;
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let doc = format!("({})\n", "a".repeat(20_000));
        input.update_in(&mut cx, |state, window, cx| {
            state.set_match_brackets(false, window, cx);
            state.set_bracket_pair_colors(true, window, cx);
            state.set_value(doc.clone(), window, cx);
        });

        // Draw once without draining spawned tasks: prepaint schedules the async
        // task instead of partitioning chunks synchronously on the layout path.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        input.read_with(&cx, |state, _| {
            assert!(matches!(
                &state.mode,
                LayoutMode::CodeEditor {
                    bracket_pair_color_state: Some(bp),
                    ..
                } if bp.chunks_is_empty() && bp.task.is_some()
            ));
        });

        // Draining the async task partitions chunks and resolves colors.
        cx.run_until_parked();
        input.read_with(&cx, |state, _| {
            assert!(matches!(
                &state.mode,
                LayoutMode::CodeEditor {
                    bracket_pair_color_state: Some(bp),
                    ..
                } if !bp.chunks_is_empty()
            ));
            let colored: Vec<(Range<usize>, BracketColor)> = state
                .colored_brackets(0..state.text.len())
                .into_iter()
                .map(|b| (b.range, b.color))
                .collect();
            assert_eq!(
                colored,
                vec![
                    (0..1, BracketColor::Nested(0)),
                    (doc.len() - 2..doc.len() - 1, BracketColor::Nested(0)),
                ]
            );
        });
    }

    #[gpui::test]
    fn test_auto_close_before_is_language_configurable(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|word");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "(", window, cx)
            });
        });
        assert_cursors(&mut cx, &view.input, "(|word");
        setup_cursors(&mut cx, &view.input, "|word");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                crate::input::set_language_config(
                    state.language_name(),
                    LanguageConfig::default().auto_close_before("w"),
                    cx,
                );
                state.replace_text_in_range(None, "(", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "(|)word");
    }

    #[gpui::test]
    fn test_pair_context_restrictions_are_per_pair(cx: &mut TestAppContext) {
        use crate::input::{AutoClosingPair, SyntaxContext};
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                set_test_syntax_provider(std::rc::Rc::new(CommentAllProvider), cx);
                crate::input::set_language_config(
                    state.language_name(),
                    LanguageConfig::default().auto_closing_pairs([
                        AutoClosingPair::new("(", ")").not_in([SyntaxContext::String]),
                        AutoClosingPair::new("[", "]").not_in([SyntaxContext::Comment]),
                    ]),
                    cx,
                );
                state.replace_text_in_range(None, "(", window, cx);
                state.replace_text_in_range(None, "[", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "([|)");
    }

    #[gpui::test]
    fn test_multichar_delimiters_insert_delete_and_skip(cx: &mut TestAppContext) {
        use crate::input::{AutoClosingPair, SyntaxContext};
        struct BlockComment;
        impl crate::input::SyntaxContextProvider for BlockComment {
            fn context_at(&self, text: &ropey::Rope, _: usize) -> SyntaxContext {
                if text.to_string().contains("/*") {
                    SyntaxContext::Comment
                } else {
                    SyntaxContext::Code
                }
            }
        }
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                set_test_syntax_provider(std::rc::Rc::new(BlockComment), cx);
                crate::input::set_language_config(
                    state.language_name(),
                    LanguageConfig::default()
                        .auto_closing_pairs([AutoClosingPair::new("/*", "*/")
                            .not_in([SyntaxContext::String, SyntaxContext::Comment])]),
                    cx,
                );
                state.replace_text_in_range(None, "/", window, cx);
                state.replace_text_in_range(None, "*", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "/*|*/");
        cx.update(|window, cx| {
            view.input
                .update(cx, |state, cx| state.backspace(&Backspace, window, cx));
        });
        assert_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.undo(&Undo, window, cx);
                state.replace_text_in_range(None, "*", window, cx);
                state.replace_text_in_range(None, "/", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "/**/|");
    }

    #[gpui::test]
    fn test_auto_closed_pairs_fallback_and_explicit_disable(cx: &mut TestAppContext) {
        use crate::input::BracketPair;
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                let mut rules = LanguageConfig::default().brackets([BracketPair::new("«", "»")]);
                rules.auto_closing_pairs = None;
                crate::input::set_language_config(state.language_name(), rules.clone(), cx);
                state.replace_text_in_range(None, "«", window, cx);
                crate::input::set_language_config(
                    state.language_name(),
                    rules.auto_closing_pairs([]),
                    cx,
                );
                state.replace_text_in_range(None, "«", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "««|»");
    }

    #[gpui::test]
    fn test_undo_open_composition_preserves_generated_pairs(cx: &mut TestAppContext) {
        use crate::input::{AutoClosingPair, SyntaxContext};
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                crate::input::set_language_config(
                    state.language_name(),
                    LanguageConfig::default()
                        .auto_closing_pairs([
                            AutoClosingPair::new("/*", "*/").not_in([SyntaxContext::Comment])
                        ]),
                    cx,
                );
                state.replace_text_in_range(None, "/", window, cx);
                state.replace_text_in_range(None, "*", window, cx);
                set_test_syntax_provider(std::rc::Rc::new(CommentAllProvider), cx);
                state.replace_and_mark_text_in_range(None, "x", Some(1..1), window, cx);
                state.undo(&Undo, window, cx);
                state.replace_text_in_range(None, "*", window, cx);
                state.replace_text_in_range(None, "/", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "/**/|");
    }

    #[gpui::test]
    fn test_undo_does_not_promote_literal_comment_delimiters(cx: &mut TestAppContext) {
        use crate::input::{AutoClosingPair, SyntaxContext};
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "/*|*/");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                set_test_syntax_provider(std::rc::Rc::new(CommentAllProvider), cx);
                crate::input::set_language_config(
                    state.language_name(),
                    LanguageConfig::default()
                        .auto_closing_pairs([
                            AutoClosingPair::new("/*", "*/").not_in([SyntaxContext::Comment])
                        ]),
                    cx,
                );
                state.delete_to_end_of_line(&DeleteToEndOfLine, window, cx);
                state.undo(&Undo, window, cx);
                state.backspace(&Backspace, window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "/|*/");
    }

    #[gpui::test]
    fn test_multiple_generated_pairs_retain_their_identity(cx: &mut TestAppContext) {
        use crate::input::{AutoClosingPair, SyntaxContext};
        struct CommentScope;
        impl crate::input::SyntaxContextProvider for CommentScope {
            fn context_at(&self, text: &ropey::Rope, offset: usize) -> SyntaxContext {
                if text
                    .to_string()
                    .find("*/")
                    .is_some_and(|end| offset < end + 2)
                {
                    SyntaxContext::Comment
                } else {
                    SyntaxContext::Code
                }
            }
        }
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                set_test_syntax_provider(std::rc::Rc::new(CommentScope), cx);
                crate::input::set_language_config(
                    state.language_name(),
                    LanguageConfig::default().auto_closing_pairs([
                        AutoClosingPair::new("/*", "*/").not_in([SyntaxContext::Comment]),
                        AutoClosingPair::new("(", ")").not_in([SyntaxContext::Comment]),
                    ]),
                    cx,
                );
                state.replace_text_in_range(None, "/", window, cx);
                state.replace_text_in_range(None, "*", window, cx);
                state.set_selected_range(4..4, cx);
                state.replace_text_in_range(None, "(", window, cx);
                state.set_selected_range(2..2, cx);
                state.replace_text_in_range(None, "*", window, cx);
                state.replace_text_in_range(None, "/", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "/**/|()");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_selected_range(2..2, cx);
                state.backspace(&Backspace, window, cx);
                state.undo(&Undo, window, cx);
                state.redo(&Redo, window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "|()");
    }

    #[gpui::test]
    fn test_replacing_generated_opener_invalidates_the_pair(cx: &mut TestAppContext) {
        use crate::input::{AutoClosingPair, SyntaxContext};
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                crate::input::set_language_config(
                    state.language_name(),
                    LanguageConfig::default()
                        .auto_closing_pairs([
                            AutoClosingPair::new("/*", "*/").not_in([SyntaxContext::Comment])
                        ]),
                    cx,
                );
                state.replace_text_in_range(None, "/", window, cx);
                state.replace_text_in_range(None, "*", window, cx);
                state.replace_text_in_range(Some(0..2), "//", window, cx);
                set_test_syntax_provider(std::rc::Rc::new(CommentAllProvider), cx);
                state.replace_text_in_range(None, "*", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "//*|*/");
    }

    #[gpui::test]
    fn test_configuration_preserves_compiled_regex_options(cx: &mut TestAppContext) {
        use crate::input::IndentationRules;
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "BEGIN|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                let rules = |insensitive| {
                    LanguageConfig::default().indentation_rules(IndentationRules::new(
                        regex::RegexBuilder::new("begin$")
                            .case_insensitive(insensitive)
                            .build()
                            .unwrap(),
                        regex::Regex::new("^end").unwrap(),
                    ))
                };
                crate::input::set_language_config(state.language_name(), rules(false), cx);
                crate::input::set_language_config(state.language_name(), rules(true), cx);
                state.enter(
                    &Enter {
                        secondary: false,
                        shift: false,
                    },
                    window,
                    cx,
                );
            });
        });
        assert_cursors(&mut cx, &view.input, "BEGIN\n  |");
    }

    #[gpui::test]
    fn test_indent_patterns_are_applied_on_enter(cx: &mut TestAppContext) {
        use crate::input::IndentationRules;
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let rules = LanguageConfig::default().indentation_rules(IndentationRules::new(
            regex::Regex::new(r"\bbegin\s*$").unwrap(),
            regex::Regex::new(r"^\s*end\b").unwrap(),
        ));
        for (before, expected) in [("begin|", "begin\n  |"), ("  |end", "  \n|end")] {
            setup_cursors(&mut cx, &view.input, before);
            cx.update(|window, cx| {
                view.input.update(cx, |state, cx| {
                    crate::input::set_language_config(state.language_name(), rules.clone(), cx);
                    state.enter(
                        &Enter {
                            secondary: false,
                            shift: false,
                        },
                        window,
                        cx,
                    );
                });
            });
            assert_cursors(&mut cx, &view.input, expected);
        }
    }

    /// Enter with the caret inside a line's indentation keeps the line's
    /// indentation instead of adding its whole indent again.
    #[gpui::test]
    fn test_enter_inside_the_indentation_keeps_it(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        for (before, expected) in [
            ("|    foo", "\n|    foo"),
            ("  |  foo", "  \n  |  foo"),
            ("\t|\tfoo", "\t\n\t|\tfoo"),
            ("  |  foo\n      bar", "  \n  |  foo\n      bar"),
            // At the end of the indentation it is copied as before.
            ("    |foo", "    \n    |foo"),
        ] {
            let caret = before.find('|').unwrap();
            cx.update(|window, cx| {
                view.input.update(cx, |state, cx| {
                    state.set_value(before.replace('|', ""), window, cx);
                    state.set_selected_range(caret..caret, cx);
                    state.enter(
                        &Enter {
                            secondary: false,
                            shift: false,
                        },
                        window,
                        cx,
                    );
                });
            });
            let caret = expected.find('|').unwrap();
            view.input.read_with(&cx, |state, _| {
                assert_eq!(state.value(), expected.replace('|', ""), "{before:?}");
                assert_eq!(state.cursor(), caret, "{before:?}");
            });
        }
    }

    #[gpui::test]
    fn test_custom_language_config(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|_window, cx| {
            view.input.update(cx, |state, cx| {
                crate::input::set_language_config(
                    state.language_name(),
                    crate::input::language_config::LanguageConfig::default()
                        .brackets([crate::input::BracketPair::new("«", "»")])
                        .auto_closing_pairs([crate::input::AutoClosingPair::new("«", "»")]),
                    cx,
                );
            });
        });
        // Custom pair closes.
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "«", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "«|»");
        // Default `(` no longer pairs under custom rules.
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_value("\n", window, cx);
                state.set_selected_range(0..0, cx);
                state.replace_text_in_range(None, "(", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "(|");
    }

    #[gpui::test]
    fn test_skip_records_no_history(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "(a|)");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                // Type a normal char (recorded), then skip over `)`.
                state.replace_text_in_range(None, "b", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "(ab|)");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, ")", window, cx);
            });
        });
        // Skip is a pure cursor move: no history entry of its own.
        assert_cursors(&mut cx, &view.input, "(ab)|");
        // Undo removes `b`, never exposing a transient `())`.
        cx.update(|window, cx| {
            view.input
                .update(cx, |state, cx| state.undo(&Undo, window, cx));
        });
        assert_cursors(&mut cx, &view.input, "(a|)");
    }

    #[gpui::test]
    fn test_pair_insert_undo_removes_both(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "(", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "(|)");
        // One undo removes the whole pair (typing coalescing).
        cx.update(|window, cx| {
            view.input
                .update(cx, |state, cx| state.undo(&Undo, window, cx));
        });
        assert_cursors(&mut cx, &view.input, "|");
    }

    #[gpui::test]
    fn test_escaped_quote_does_not_skip(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        // Odd backslashes: the typed quote is escaped, insert literally.
        setup_cursors(&mut cx, &view.input, "\"hello\\|\"");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "\"", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "\"hello\\\"|\"");
    }

    #[gpui::test]
    fn test_even_backslashes_still_skip(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        // Even backslashes: quote is not escaped, skip over the terminator.
        setup_cursors(&mut cx, &view.input, "\"hello\\\\|\"");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "\"", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "\"hello\\\\\"|");
    }

    #[gpui::test]
    fn test_editor_options_survive_configuration_replacement(cx: &mut TestAppContext) {
        use crate::input::{BracketPair, LanguageConfig};

        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                // Language changes update rules without changing editor preferences.
                state.set_smart_indent(false, window, cx);
                crate::input::set_language_config(
                    state.language_name(),
                    LanguageConfig::default().brackets([BracketPair::new("«", "»")]),
                    cx,
                );
            });
        });
        view.input.read_with(&cx, |state, _| {
            assert!(!state.mode.is_smart_indent(), "editor option preserved");
            assert!(state.mode.is_auto_close());
            let pairs = &state.mode.language_config().unwrap().brackets;
            assert_eq!(pairs.len(), 1, "pairs follow configuration");
            assert_eq!(pairs[0].open.as_ref(), "«");
        });
    }

    struct CommentAllProvider;
    impl crate::input::SyntaxContextProvider for CommentAllProvider {
        fn context_at(&self, _text: &ropey::Rope, _offset: usize) -> crate::input::SyntaxContext {
            crate::input::SyntaxContext::Comment
        }
    }

    struct StringAllProvider;
    impl crate::input::SyntaxContextProvider for StringAllProvider {
        fn context_at(&self, _text: &ropey::Rope, _offset: usize) -> crate::input::SyntaxContext {
            crate::input::SyntaxContext::String
        }
    }

    #[gpui::test]
    fn test_smart_indent_suppressed_in_strings(cx: &mut TestAppContext) {
        use std::rc::Rc;

        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|_window, cx| {
            set_test_syntax_provider(Rc::new(StringAllProvider), cx);
        });
        // Trigger `{` inside a string: no extra level, base indent only.
        setup_cursors(&mut cx, &view.input, "  x = {|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.enter(
                    &Enter {
                        secondary: false,
                        shift: false,
                    },
                    window,
                    cx,
                );
            });
        });
        assert_cursors(&mut cx, &view.input, "  x = {\n  |");
    }

    #[gpui::test]
    fn test_split_suppressed_in_strings(cx: &mut TestAppContext) {
        use std::rc::Rc;

        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|_window, cx| {
            set_test_syntax_provider(Rc::new(StringAllProvider), cx);
        });
        // No three-way split inside strings: plain newline instead.
        setup_cursors(&mut cx, &view.input, "{|}");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.enter(
                    &Enter {
                        secondary: false,
                        shift: false,
                    },
                    window,
                    cx,
                );
            });
        });
        assert_cursors(&mut cx, &view.input, "{\n|}");
    }

    #[gpui::test]
    fn test_comment_context_disables_pairing(cx: &mut TestAppContext) {
        use std::rc::Rc;

        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|_window, cx| {
            set_test_syntax_provider(Rc::new(CommentAllProvider), cx);
        });
        setup_cursors(&mut cx, &view.input, "|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "(", window, cx);
            });
        });
        // In comments every character is literal.
        assert_cursors(&mut cx, &view.input, "(|");
    }

    #[gpui::test]
    fn test_backspace_deletes_empty_pair(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "{|}");
        cx.update(|window, cx| {
            view.input
                .update(cx, |state, cx| state.backspace(&Backspace, window, cx));
        });
        assert_cursors(&mut cx, &view.input, "|");
    }

    #[gpui::test]
    fn test_backspace_keeps_closer_with_content(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "{d|}");
        cx.update(|window, cx| {
            view.input
                .update(cx, |state, cx| state.backspace(&Backspace, window, cx));
        });
        // Only `d` is deleted, the closing brace stays.
        assert_cursors(&mut cx, &view.input, "{|}");
    }

    #[gpui::test]
    fn test_enter_splits_brackets(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "{|}");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.enter(
                    &Enter {
                        secondary: false,
                        shift: false,
                    },
                    window,
                    cx,
                );
            });
        });
        assert_cursors(&mut cx, &view.input, "{\n  |\n}");
        // Selection must be collapsed: typing next must insert, not replace.
        view.input.read_with(&cx, |state, _| {
            assert!(state.active_selection().is_empty());
        });
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "x", window, cx);
            });
        });
        assert_cursors(&mut cx, &view.input, "{\n  x|\n}");
    }

    #[gpui::test]
    fn test_enter_splits_brackets_on_a_wrapped_row(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let line = format!("    let value = {}", "word ".repeat(10));
        setup_cursors(&mut cx, &view.input, &format!("{line}{{|}}"));
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.display_map.on_layout_changed(Some(px(60.)), cx);
                assert!(state.display_map.line(0).unwrap().wrapped_lines.len() > 1);
                state.enter(
                    &Enter {
                        secondary: false,
                        shift: false,
                    },
                    window,
                    cx,
                );
            });
        });
        assert_cursors(&mut cx, &view.input, &format!("{line}{{\n      |\n    }}"));
    }

    #[gpui::test]
    fn test_enter_smart_indent_after_brace(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "fn main() {|");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.enter(
                    &Enter {
                        secondary: false,
                        shift: false,
                    },
                    window,
                    cx,
                );
            });
        });
        assert_cursors(&mut cx, &view.input, "fn main() {\n  |");
    }

    #[gpui::test]
    fn test_block_indent_tracks_all_preceding_edits(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "|ab\n|cd\n|ef");
        cx.update(|window, cx| {
            view.input
                .update(cx, |state, cx| state.indent(true, window, cx));
        });
        assert_cursors(&mut cx, &view.input, "  |ab\n  |cd\n  |ef");
        cx.update(|window, cx| {
            view.input
                .update(cx, |state, cx| state.outdent(true, window, cx));
        });
        assert_cursors(&mut cx, &view.input, "|ab\n|cd\n|ef");
    }

    #[gpui::test]
    fn test_block_outdent_clamps_cursor_inside_indent(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "ab\n | cd");
        cx.update(|window, cx| {
            view.input
                .update(cx, |state, cx| state.outdent(true, window, cx));
        });
        assert_cursors(&mut cx, &view.input, "ab\n|cd");
    }

    #[gpui::test]
    fn test_ime_restores_original_selection(cx: &mut TestAppContext) {
        let view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_value("abc", window, cx);
                state.set_selected_range(1..2, cx);
                state.replace_and_mark_text_in_range(None, "ni", None, window, cx);
                state.replace_text_in_range(None, "你", window, cx);
                state.undo(&Undo, window, cx);
                assert_eq!(state.value(), "abc");
                assert_eq!(state.selected_range(), 1..2);
                state.redo(&Redo, window, cx);
                assert_eq!(state.selected_range(), 4..4);
            });
        });
    }

    #[gpui::test]
    fn test_noop_does_not_change_redo_selection(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.set_value("abc", window, cx);
                state.set_selected_range(1..1, cx);
                state.replace_text_in_range(None, "X", window, cx);
                state.set_selected_range(0..0, cx);
                state.replace_text_in_range(None, "", window, cx);
                state.undo(&Undo, window, cx);
                state.redo(&Redo, window, cx);
                assert_eq!(state.value(), "aXbc");
                assert_eq!(state.selected_range(), 2..2);
            });
        });
    }

    #[gpui::test]
    fn test_multi_cursor_insert_text(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|hello |world|");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, ">>>", window, cx);
            });
        });
        assert_cursors(&mut cx, &input, ">>>|hello >>>|world>>>|");
    }

    #[gpui::test]
    fn test_multi_cursor_delete_backward(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|islands| cars|");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.backspace(&Backspace, window, cx);
            });
        });
        // The first cursor has nothing to delete. The others delete an `s`.
        assert_cursors(&mut cx, &input, "|island| car|");
    }

    #[gpui::test]
    fn test_multi_cursor_delete_forward_merges(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "hello| |world");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.delete(&Delete, window, cx);
            });
        });
        // Adjacent deletions merge into a single cursor.
        assert_cursors(&mut cx, &input, "hello|orld");
    }

    #[gpui::test]
    fn test_multi_cursor_multiline_insert_and_delete(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|1\n|2\n|3");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "a|1\na|2\na|3");

        // The whole multi-edit insert is a single undo transaction.
        input.read_with(&cx, |state, _| {
            assert_eq!(state.undo_manager.undo_count(), 1);
        });

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.backspace(&Backspace, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "|1\n|2\n|3");
    }

    #[gpui::test]
    fn test_add_cursor_below_preserves_column(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "ab|cd\nabcd");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.add_cursor_below(&AddCursorBelow, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "ab|cd\nab|cd");
    }

    #[gpui::test]
    fn test_add_cursor_at_rejects_duplicates(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "he|llo");
        cx.update(|_, cx| {
            input.update(cx, |state, cx| {
                // Duplicate of the existing cursor is rejected.
                state.add_cursor_at(2, cx);
                assert_eq!(state.selections.len(), 1);
                // A distinct offset adds a cursor.
                state.add_cursor_at(4, cx);
                assert_eq!(state.selections.len(), 2);
            });
        });
    }

    #[gpui::test]
    fn test_multi_cursor_undo_redo_restores_selections(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|1\n|2\n|3");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "a|1\na|2\na|3");

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.undo(&Undo, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "|1\n|2\n|3");

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.redo(&Redo, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "a|1\na|2\na|3");
    }

    #[gpui::test]
    fn test_multi_cursor_undo_redo_different_line_lengths(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "abc123|\nabc12345|\nabc1234567|");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "abc123a|\nabc12345a|\nabc1234567a|");

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.undo(&Undo, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "abc123|\nabc12345|\nabc1234567|");

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.redo(&Redo, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "abc123a|\nabc12345a|\nabc1234567a|");
    }

    #[gpui::test]
    fn test_multi_cursor_undo_multiple_inserts(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|1\n|2\n|3");
        for ch in ['a', 'b', 'c'] {
            cx.update(|window, cx| {
                input.update(cx, |state, cx| {
                    state.replace_text_in_range(None, &ch.to_string(), window, cx);
                });
            });
        }
        assert_cursors(&mut cx, &input, "abc|1\nabc|2\nabc|3");

        // The repeated keystrokes form one typing gesture.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                assert_eq!(state.undo_manager.undo_count(), 1);
                state.undo(&Undo, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "|1\n|2\n|3");

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.redo(&Redo, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "abc|1\nabc|2\nabc|3");
    }

    #[gpui::test]
    fn test_multi_cursor_backspace_run_is_one_undo(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "abc|1\nabc|2\nabc|3");
        for _ in 0..3 {
            cx.update(|window, cx| {
                input.update(cx, |state, cx| {
                    state.backspace(&Backspace, window, cx);
                });
            });
        }
        assert_cursors(&mut cx, &input, "|1\n|2\n|3");

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                assert_eq!(state.undo_manager.undo_count(), 1);
                state.undo(&Undo, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "abc|1\nabc|2\nabc|3");
    }

    #[gpui::test]
    fn test_adding_a_cursor_splits_the_typing_gesture(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|1\n2\n3");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "a", window, cx);
                state.add_cursor_below(&AddCursorBelow, window, cx);
                state.replace_text_in_range(None, "b", window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "ab|1\n2b|\n3");

        // The keystroke after the cursor was added is its own undo entry.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.undo(&Undo, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "a|1\n2|\n3");
    }

    #[gpui::test]
    fn test_multi_cursor_indent_is_one_undo(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|1\n|2\n|3");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.indent_inline(&IndentInline, window, cx);
                assert_eq!(state.undo_manager.undo_count(), 1);
                state.undo(&Undo, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "|1\n|2\n|3");
    }

    #[gpui::test]
    fn test_tab_inserts_literal_when_indent_with_tab_is_off(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|abc");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_indent_with_tab(false, cx);
                state.indent_inline(&IndentInline, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "\t|abc");
    }

    #[gpui::test]
    fn test_literal_tab_inserts_at_every_cursor(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|1\n|2");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_indent_with_tab(false, cx);
                state.indent_inline(&IndentInline, window, cx);
            });
        });
        // As when indenting, no cursor is dropped and each gets the tab.
        assert_cursors(&mut cx, &input, "\t|1\n\t|2");
    }

    #[gpui::test]
    fn test_literal_tab_leaves_a_readonly_input_alone(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|1\n|2");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_indent_with_tab(false, cx);
                state.set_readonly(true, cx);
                state.indent_inline(&IndentInline, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "|1\n|2");
    }

    #[gpui::test]
    fn test_accepts_tab_false_propagates_tab_and_shift_tab_for_focus_navigation(
        cx: &mut TestAppContext,
    ) {
        use crate::input::TextareaState;

        struct FormView {
            before: FocusHandle,
            textarea: Entity<TextareaState>,
            after: FocusHandle,
        }

        impl Render for FormView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .tab_group()
                    .size_full()
                    .child(div().id("before").track_focus(&self.before))
                    .child(self.textarea.clone())
                    .child(div().id("after").track_focus(&self.after))
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let textarea = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .default_value("  hello")
                        .accepts_tab(false)
                });
                FormView {
                    before: cx.focus_handle().tab_stop(true),
                    textarea,
                    after: cx.focus_handle().tab_stop(true),
                }
            });
            crate::Root::new(view, window, cx)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let (before, textarea, after) = cx.update(|window, cx| {
            let root = crate::Root::read(window, cx);
            let form = root
                .view()
                .clone()
                .downcast::<FormView>()
                .expect("form view");
            let form = form.read(cx);
            (
                form.before.clone(),
                form.textarea.clone(),
                form.after.clone(),
            )
        });

        // Tab moves focus forward instead of indenting or inserting a literal tab.
        cx.update(|window, cx| {
            textarea.update(cx, |state, cx| {
                state.set_indent_with_tab(false, cx);
                state.focus(window, cx);
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        cx.update(|window, _| assert!(after.is_focused(window)));
        textarea.read_with(cx, |state, _| assert_eq!(state.value(), "  hello"));

        // Shift-Tab moves focus backward instead of outdenting.
        cx.update(|window, cx| {
            textarea.update(cx, |state, cx| state.focus(window, cx));
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("shift-tab");
        cx.run_until_parked();
        cx.update(|window, _| assert!(before.is_focused(window)));
        textarea.read_with(cx, |state, _| assert_eq!(state.value(), "  hello"));

        // Re-enabling accepts_tab restores Tab editing at runtime.
        cx.update(|window, cx| {
            textarea.update(cx, |state, cx| {
                state.set_accepts_tab(true, cx);
                state.set_indent_with_tab(true, cx);
                state.focus(window, cx);
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        textarea.read_with(cx, |state, _| {
            assert_eq!(state.value(), "    hello");
        });
    }

    #[gpui::test]
    fn test_accepts_tab_false_keeps_explicit_block_indent_shortcuts(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|hello");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_accepts_tab(false, cx);
                state.indent_block(&Indent, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "  |hello");

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.outdent_block(&Outdent, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "|hello");
    }

    #[gpui::test]
    fn test_multi_cursor_indent_then_outdent_roundtrips(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        // Cursors at line starts.
        setup_cursors(&mut cx, &input, "|1\n|2\n|3");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.indent(false, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "  |1\n  |2\n  |3");

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.outdent(false, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "|1\n|2\n|3");
    }

    #[gpui::test]
    fn test_inline_outdent_only_removes_line_indentation(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        // A mid-line indent lands at the cursor, and the outdent does not
        // take it back: it only ever removes leading line indentation.
        setup_cursors(&mut cx, &input, "1|2\n1|2");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.indent(false, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "1  |2\n1  |2");

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.outdent(false, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "1  |2\n1  |2");

        // A line with leading indentation loses that, wherever the cursor is.
        setup_cursors(&mut cx, &input, "  1|2\n  1|2");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.outdent(false, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "1|2\n1|2");
    }

    #[gpui::test]
    fn test_readonly_multi_cursor_commands_leave_state_unchanged(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "a|b\nc|d");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                let before: Vec<_> = state.selections.iter().copied().collect();
                state.set_readonly(true, cx);
                state.backspace(&Backspace, window, cx);
                state.indent_inline(&IndentInline, window, cx);

                assert_eq!(state.value(), "ab\ncd\n");
                assert_eq!(state.selections.iter().copied().collect::<Vec<_>>(), before);
            });
        });
    }

    #[gpui::test]
    fn test_multi_cursor_edit_preserves_the_active_cursor(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "x|\n|y");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                let mut selections: Vec<_> = state.selections.iter().copied().collect();
                selections.swap(0, 1);
                state.selections.replace_all(selections);
                let active_id = state.active_selection().id;
                state.replace_text_in_range(None, "!", window, cx);
                assert_eq!(state.active_selection().id, active_id);
            });
        });
    }

    #[gpui::test]
    fn test_block_indent_outdent_with_selection(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("line1\nline2\nline3", window, cx);
                let id = state.selections.generate_id();
                state
                    .selections
                    .replace_all(vec![CursorSelection::new(id, 0, 17)]);
                cx.notify();
            });
        });

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.indent(true, window, cx);
            });
        });
        input.read_with(&cx, |state, _| {
            assert_eq!(state.text.to_string(), "  line1\n  line2\n  line3");
        });

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.outdent(true, window, cx);
            });
        });
        input.read_with(&cx, |state, _| {
            assert_eq!(state.text.to_string(), "line1\nline2\nline3");
        });
    }

    #[gpui::test]
    fn test_multi_cursor_word_movement(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(
            &mut cx,
            &input,
            "on|e two three\none t|wo three\non|e two three",
        );

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.move_to_next_word(&MoveToNextWord, window, cx);
            });
        });
        assert_cursors(
            &mut cx,
            &input,
            "one| two three\none two| three\none| two three",
        );

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.move_to_previous_word(&MoveToPreviousWord, window, cx);
            });
        });
        assert_cursors(
            &mut cx,
            &input,
            "|one two three\none |two three\n|one two three",
        );

        // Move to end/start of document collapses to a single cursor.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.move_to_end(&MoveToEnd, window, cx);
            });
        });
        input.read_with(&cx, |state, _| {
            let cursors: Vec<usize> = state.selections.iter().map(|s| s.cursor_offset()).collect();
            assert_eq!(cursors, vec![state.text.len()]);
        });

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.move_to_start(&MoveToStart, window, cx);
            });
        });
        input.read_with(&cx, |state, _| {
            let cursors: Vec<usize> = state.selections.iter().map(|s| s.cursor_offset()).collect();
            assert_eq!(cursors, vec![0]);
        });
    }

    #[gpui::test]
    fn test_rtl_arrow_keys_move_visually(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;
        // Each Arabic letter is two bytes.
        let text = "مرحبا عالم";
        let place = |cx: &mut VisualTestContext, offset: usize| {
            cx.update(|window, cx| {
                input.update(cx, |state, cx| {
                    state.set_value(text, window, cx);
                    let id = state.selections.generate_id();
                    state
                        .selections
                        .replace_all(vec![CursorSelection::new(id, offset, offset)]);
                });
            });
        };
        let selection = |cx: &mut VisualTestContext| {
            input.read_with(cx, |state, _| {
                let sel = state.active_selection();
                (sel.start, sel.end, sel.cursor_offset())
            })
        };

        cx.update(|_, cx| crate::LayoutDirection::Rtl.set_global(cx));

        // Right moves toward the start of a right-to-left paragraph.
        place(&mut cx, 4);
        cx.update(|window, cx| input.update(cx, |s, cx| s.right(&MoveRight, window, cx)));
        assert_eq!(selection(&mut cx).2, 2);
        cx.update(|window, cx| input.update(cx, |s, cx| s.left(&MoveLeft, window, cx)));
        assert_eq!(selection(&mut cx).2, 4);

        // Shift-arrows extend the selection the same way.
        cx.update(|window, cx| input.update(cx, |s, cx| s.select_right(&SelectRight, window, cx)));
        assert_eq!(selection(&mut cx), (2, 4, 2));
        place(&mut cx, 4);
        cx.update(|window, cx| input.update(cx, |s, cx| s.select_left(&SelectLeft, window, cx)));
        assert_eq!(selection(&mut cx), (4, 6, 6));

        // Word movement: Right goes to the previous word start.
        let second_word = text.find('ع').unwrap();
        place(&mut cx, text.len());
        cx.update(|window, cx| {
            input.update(cx, |s, cx| s.move_to_next_word(&MoveToNextWord, window, cx))
        });
        assert_eq!(selection(&mut cx).2, second_word);
        place(&mut cx, 0);
        cx.update(|window, cx| {
            input.update(cx, |s, cx| {
                s.move_to_previous_word(&MoveToPreviousWord, window, cx)
            })
        });
        assert_eq!(selection(&mut cx).2, text.find(' ').unwrap());

        // Left to right keeps the logical meaning.
        cx.update(|_, cx| crate::LayoutDirection::Ltr.set_global(cx));
        place(&mut cx, 4);
        cx.update(|window, cx| input.update(cx, |s, cx| s.right(&MoveRight, window, cx)));
        assert_eq!(selection(&mut cx).2, 6);
    }

    #[gpui::test]
    fn test_rtl_layout_keeps_arrows_logical_in_ltr_runs(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;
        let place = |cx: &mut VisualTestContext, text: &str, offset: usize| {
            let text = text.to_string();
            cx.update(|window, cx| {
                input.update(cx, |state, cx| {
                    state.set_value(text.clone(), window, cx);
                    let id = state.selections.generate_id();
                    state
                        .selections
                        .replace_all(vec![CursorSelection::new(id, offset, offset)]);
                });
            });
        };
        let selection = |cx: &mut VisualTestContext| {
            input.read_with(cx, |state, _| {
                let sel = state.active_selection();
                (sel.start, sel.end, sel.cursor_offset())
            })
        };
        cx.update(|_, cx| crate::LayoutDirection::Rtl.set_global(cx));

        // Pure left-to-right content: digits.
        place(&mut cx, "1234", 2);
        cx.update(|window, cx| input.update(cx, |s, cx| s.right(&MoveRight, window, cx)));
        assert_eq!(selection(&mut cx).2, 3);
        place(&mut cx, "1234", 4);
        cx.update(|window, cx| input.update(cx, |s, cx| s.left(&MoveLeft, window, cx)));
        assert_eq!(selection(&mut cx).2, 3);
        place(&mut cx, "1234", 2);
        cx.update(|window, cx| input.update(cx, |s, cx| s.select_right(&SelectRight, window, cx)));
        assert_eq!(selection(&mut cx), (2, 3, 3));
        place(&mut cx, "1234", 2);
        cx.update(|window, cx| input.update(cx, |s, cx| s.select_left(&SelectLeft, window, cx)));
        assert_eq!(selection(&mut cx), (1, 2, 1));

        // Pure Latin words: word movement keeps the logical direction.
        place(&mut cx, "hello world", 0);
        cx.update(|window, cx| {
            input.update(cx, |s, cx| s.move_to_next_word(&MoveToNextWord, window, cx))
        });
        assert_eq!(selection(&mut cx).2, 5);

        // Mixed content follows the line's paragraph direction (first strong
        // character), and repeated presses keep crossing run boundaries.
        let latin_first = "abc مرحبا";
        place(&mut cx, latin_first, 0);
        for _ in 0..3 {
            cx.update(|window, cx| {
                input.update(cx, |s, cx| s.select_right(&SelectRight, window, cx))
            });
        }
        assert_eq!(selection(&mut cx), (0, 3, 3));
        place(&mut cx, latin_first, 3);
        for _ in 0..3 {
            cx.update(|window, cx| input.update(cx, |s, cx| s.right(&MoveRight, window, cx)));
        }
        assert_eq!(selection(&mut cx).2, 8);

        // A right-to-left paragraph with a Latin word stays mirrored, and Left
        // walks out of the Latin word without bouncing back.
        let arabic_first = "مرحبا abc";
        let latin = arabic_first.find('a').unwrap();
        place(&mut cx, arabic_first, latin + 1);
        for _ in 0..3 {
            cx.update(|window, cx| input.update(cx, |s, cx| s.left(&MoveLeft, window, cx)));
        }
        assert_eq!(selection(&mut cx).2, arabic_first.len());
        place(&mut cx, arabic_first, latin);
        for _ in 0..3 {
            cx.update(|window, cx| input.update(cx, |s, cx| s.right(&MoveRight, window, cx)));
        }
        assert_eq!(selection(&mut cx).2, latin - 5);
    }

    /// The Input's own row layout maps the logical ends of an RTL line to the
    /// visual edges of its text: the caret before the first character sits on
    /// the right edge of its glyph, and the caret after the last one on the
    /// left edge, instead of collapsing to x = 0 and the line width.
    ///
    /// The headless test text system does not reorder glyphs for bidi text, so
    /// this checks the edges rather than exact positions.
    #[gpui::test]
    fn test_rtl_caret_uses_visual_edges(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;
        cx.update(|_, cx| crate::LayoutDirection::Rtl.set_global(cx));
        let text = "مرحبا";
        cx.update(|window, cx| {
            input.update(cx, |state, cx| state.set_value(text, window, cx));
        });
        cx.run_until_parked();
        input.read_with(&cx, |state, _| {
            let layout = state.last_layout.as_ref().expect("the input is laid out");
            let row = &layout.line(0).expect("the first line").wrapped_lines[0];
            assert!(
                row.x_for_index(0) > px(0.),
                "the start caret is not at the left edge"
            );
            assert!(
                row.x_for_index(text.len()) < row.width,
                "the end caret is not at the right edge"
            );
        });
    }

    /// The caret of an empty field stands at the edge, or in the middle, that its
    /// text is aligned to, whatever the placeholder says, and so do the IME bounds.
    #[gpui::test]
    fn test_empty_caret_ignores_the_placeholder(cx: &mut TestAppContext) {
        use crate::LayoutDirection::{Ltr, Rtl};

        /// How far the caret is from the left of the text, and how wide the field is.
        fn caret<M: InputModeKind>(
            input: &Entity<InputBaseState<M>>,
            placeholder: &str,
            direction: crate::LayoutDirection,
            cx: &mut VisualTestContext,
        ) -> (Pixels, Pixels) {
            cx.update(|window, cx| {
                direction.set_global(cx);
                input.update(cx, |state, cx| {
                    state.set_placeholder(placeholder.to_string(), window, cx);
                    state.focus(window, cx);
                });
                window.draw(cx).clear(cx);
            });
            let click = input.read_with(cx, |state, _| state.input_bounds.center());
            cx.simulate_click(click, gpui::Modifiers::default());
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                input.update(cx, |state, cx| {
                    assert_eq!(state.selected_range(), 0..0);
                    let layout = state.last_layout.as_ref().unwrap();
                    let (origin_x, width) = (layout.text_origin_x, layout.content_width);
                    let drawn = layout.cursor_bounds.unwrap();
                    let bounds = state.last_bounds.unwrap();
                    let ime = state.bounds_for_range(0..0, bounds, window, cx).unwrap();
                    let range = state.range_to_bounds(&(0..0)).unwrap();
                    assert_eq!(range.left(), ime.left());
                    // A caret at the right edge of a field is drawn inside it.
                    let inside = state.input_bounds.right() - CURSOR_WIDTH;
                    let expected = if state.is_single_line() {
                        ime.left().min(inside)
                    } else {
                        ime.left()
                    };
                    assert_eq!(drawn.left(), expected, "{placeholder}");
                    assert_eq!(state.scroll_offset().x, px(0.));
                    (ime.left() - bounds.left() - origin_x, width)
                })
            })
        }

        cx.update(crate::init);
        let long = "بحث ".repeat(400);
        let view = InputView::build(cx, |state| state);
        let mut window = VisualTestContext::from_window(view.window_handle.into(), cx);
        for placeholder in ["", "Search", "بحث", "بحث Search", "Search بحث", &long] {
            for align in [TextAlign::Left, TextAlign::Center, TextAlign::Right] {
                view.input
                    .update(&mut window, |state, cx| state.set_text_align(align, cx));
                for direction in [Ltr, Rtl] {
                    let (x, width) = caret(&view.input, placeholder, direction, &mut window);
                    let expected = match align {
                        TextAlign::Left => px(0.),
                        TextAlign::Center => width / 2.,
                        TextAlign::Right => width,
                    };
                    assert_eq!(x, expected, "{placeholder} {align:?} {direction:?}");
                }
            }
        }

        // Code reads left to right in any layout.
        let view = InputView::build_editor(cx, |state| state);
        let mut window = VisualTestContext::from_window(view.window_handle.into(), cx);
        for direction in [Ltr, Rtl] {
            let (x, _) = caret(&view.input, "بحث\nSearch", direction, &mut window);
            assert_eq!(x, px(0.), "{direction:?}");
        }

        // A text area starts at the edge its paragraph reads from.
        let view = multi_line(cx);
        let mut window = VisualTestContext::from_window(view.window_handle.into(), cx);
        for direction in [Ltr, Rtl] {
            let (x, _) = caret(&view.input, "Search\nبحث", direction, &mut window);
            assert_eq!(x, px(0.), "{direction:?}");
            let (x, width) = caret(&view.input, "بحث\nSearch", direction, &mut window);
            assert_eq!(x, width, "{direction:?}");
        }
    }

    /// A placeholder wider than its field ends in an ellipsis, each line on its
    /// own, and is whole again once there is room. Typed text is never shortened.
    #[gpui::test]
    fn test_long_placeholder_ends_in_an_ellipsis(cx: &mut TestAppContext) {
        use crate::LayoutDirection::{Ltr, Rtl};

        /// The lines drawn in a field `width` wide, and whether they all fit in it.
        fn drawn<M: InputModeKind>(
            input: &Entity<InputBaseState<M>>,
            width: Pixels,
            cx: &mut VisualTestContext,
        ) -> (Vec<String>, bool) {
            cx.simulate_resize(size(width, px(100.)));
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let layout = input.read(cx).last_layout.as_ref().unwrap();
                assert_eq!(layout.content_width, width);
                let line = &layout.lines[0];
                let rows = line.wrapped_lines.iter();
                let fit = rows.clone().enumerate().all(|(ix, row)| {
                    let x = line.row_x(ix, width);
                    x >= px(0.) && x + row.width <= layout.text_width + px(1.)
                });
                (rows.map(|row| row.text.to_string()).collect(), fit)
            })
        }

        fn set_placeholder<M: InputModeKind>(
            input: &Entity<InputBaseState<M>>,
            placeholder: &'static str,
            cx: &mut VisualTestContext,
        ) {
            cx.update(|window, cx| {
                input.update(cx, |state, cx| {
                    state.set_placeholder(placeholder, window, cx);
                });
            });
        }

        cx.update(crate::init);
        let view = InputView::build(cx, |state| state);
        let mut window = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = &view.input;

        // Shortening drops punctuation, so a pattern made of it is cut instead.
        for pattern in ["(___) ___-____", "-- / -- / ----", "********"] {
            set_placeholder(input, pattern, &mut window);
            assert_eq!(drawn(input, px(50.), &mut window).0, [pattern]);
        }

        for (placeholder, direction) in [
            ("Search by name or number", Ltr),
            ("ابحث عن اسم أو رقم هاتف", Ltr),
            ("ابحث عن اسم أو رقم هاتف", Rtl),
        ] {
            window.update(|_, cx| direction.set_global(cx));
            set_placeholder(input, placeholder, &mut window);
            for align in [TextAlign::Left, TextAlign::Center, TextAlign::Right] {
                input.update(&mut window, |state, cx| state.set_text_align(align, cx));

                let (rows, fit) = drawn(input, px(100.), &mut window);
                let start = rows[0].strip_suffix('…').expect("an ellipsis");
                assert!(!start.is_empty() && placeholder.starts_with(start));
                assert!(fit, "{placeholder} {direction:?} {align:?}: {rows:?}");

                // Without room for a letter it is cut, and with room it is whole.
                let whole = (vec![placeholder.to_string()], true);
                assert_eq!(drawn(input, px(0.), &mut window).0, whole.0);
                assert_eq!(drawn(input, px(600.), &mut window), whole);
            }
        }
        input.read_with(&window, |state, _| {
            assert_eq!(
                state.presentation().placeholder().as_ref(),
                "ابحث عن اسم أو رقم هاتف"
            );
        });

        // The pattern of a mask stays whole.
        window.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_mask_pattern("+1 (999) 999-9999", window, cx);
            });
        });
        assert_eq!(drawn(input, px(50.), &mut window).0, ["+1 (___) ___-____"]);

        let typed = "Typed text wider than the field";
        window.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_mask_pattern(MaskPattern::None, window, cx);
                state.set_value(typed, window, cx);
            });
        });
        assert_eq!(drawn(input, px(100.), &mut window).0, [typed]);

        // IME preedit in an empty field is never shortened either, and cancelling
        // it brings back the shortened placeholder.
        let preedit = "Composed text wider than the field";
        window.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("", window, cx);
                state.set_placeholder("Search by name or number", window, cx);
                state.replace_and_mark_text_in_range(None, preedit, None, window, cx);
            });
        });
        assert_eq!(drawn(input, px(100.), &mut window).0, [preedit]);
        window.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(None, "", None, window, cx);
            });
        });
        assert!(drawn(input, px(100.), &mut window).0[0].ends_with('…'));

        // Each line of a text area's placeholder has the width to itself.
        let view = multi_line(cx);
        let mut window = VisualTestContext::from_window(view.window_handle.into(), cx);
        set_placeholder(&view.input, "Notes\n\nWrite them down here", &mut window);
        let (rows, fit) = drawn(&view.input, px(100.), &mut window);
        assert_eq!(rows[..2], ["Notes", ""]);
        assert!(rows[2].starts_with("Write") && rows[2].ends_with('…'));
        assert!(rows.len() == 3 && fit);
        assert_eq!(
            drawn(&view.input, px(600.), &mut window).0,
            ["Notes", "", "Write them down here"]
        );

        // A text area keeps its placeholder's direction even if shortening drops
        // the first strong letter.
        let rtl_after_digits = "12345678901234567890 ابحث عن اسم";
        set_placeholder(&view.input, rtl_after_digits, &mut window);
        let (rows, fit) = drawn(&view.input, px(100.), &mut window);
        assert!(rows[0].starts_with("1234") && rows[0].ends_with('…') && fit);
        view.input.read_with(&window, |state, _| {
            assert_eq!(
                state.last_layout.as_ref().unwrap().lines[0].align,
                TextAlign::Right
            );
        });
    }

    /// A single line draws each line break of its placeholder as one space.
    #[gpui::test]
    fn test_single_line_placeholder_with_line_breaks(cx: &mut TestAppContext) {
        let view = InputView::build(cx, |state| state.placeholder("Name\nor\r\nnumber"));
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let layout = view.input.read(cx).last_layout.as_ref().unwrap();
            assert_eq!(layout.lines[0].wrapped_lines[0].text, "Name or number");
        });
    }

    #[gpui::test]
    fn test_multi_cursor_selection_commands(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(
            &mut cx,
            &input,
            "on|e two three\none t|wo three\non|e two three",
        );
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.select_to_start_of_line(&SelectToStartOfLine, window, cx);
            });
        });
        assert_cursors(
            &mut cx,
            &input,
            "|one two three\n|one two three\n|one two three",
        );

        // Select to document start collapses to the active cursor only.
        setup_cursors(
            &mut cx,
            &input,
            "on|e two three\none t|wo three\non|e two three",
        );
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.select_to_start(&SelectToStart, window, cx);
            });
        });
        input.read_with(&cx, |state, _| {
            let cursors: Vec<usize> = state.selections.iter().map(|s| s.cursor_offset()).collect();
            assert_eq!(cursors, vec![0]);
        });
    }

    #[gpui::test]
    fn test_multi_cursor_replace_selection(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|a\n|b\n|c");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.select_right(&SelectRight, window, cx);
            });
        });
        input.read_with(&cx, |state, _| {
            let ranges: Vec<_> = state.selections.iter().map(|s| (s.start, s.end)).collect();
            assert_eq!(ranges, vec![(0, 1), (2, 3), (4, 5)]);
        });

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "x", window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "x|\nx|\nx|");
    }

    #[gpui::test]
    fn test_multi_cursor_escape_collapses(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|a\n|b\n|c");
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.escape(&Escape, window, cx);
            });
        });
        input.read_with(&cx, |state, _| {
            assert_eq!(state.selections.len(), 1);
        });
    }

    #[gpui::test]
    fn test_build_columnar_selection(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "abcd\nabcd\nabcd");
        cx.update(|_, cx| {
            input.update(cx, |state, cx| {
                // From row 0 col 1 to row 2 col 3.
                state.build_columnar_selection(
                    ColumnarPoint::new(1, 0),
                    ColumnarPoint::new(13, 0),
                    cx,
                );
                let ranges: Vec<_> = state.selections.iter().map(|s| (s.start, s.end)).collect();
                assert_eq!(ranges, vec![(1, 3), (6, 8), (11, 13)]);
            });
        });
    }

    #[gpui::test]
    fn test_columnar_selection_keeps_width_over_short_rows(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "abcdef\nab\nabcdef");
        cx.update(|_, cx| {
            input.update(cx, |state, cx| {
                // Ends on the short row, 3 columns past its end: the block still spans
                // columns 1..5, and only that row is clipped to what it has.
                state.build_columnar_selection(
                    ColumnarPoint::new(1, 0),
                    ColumnarPoint::new(9, 3),
                    cx,
                );
                let ranges: Vec<_> = state.selections.iter().map(|s| (s.start, s.end)).collect();
                assert_eq!(ranges, vec![(1, 5), (8, 9)]);
            });
        });
    }

    #[gpui::test]
    fn test_multi_cursor_paste_distributes_lines(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|1\n|2\n|3");
        cx.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("x\ny\nz".to_string()));
        });
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.paste(&Paste, window, cx);
            });
        });
        // One clipboard line per cursor.
        assert_cursors(&mut cx, &input, "x|1\ny|2\nz|3");
    }

    /// A CRLF clipboard still pastes one line per cursor: the `\r` before each
    /// `\n` belongs to the separator, not to the line inserted at a cursor.
    #[gpui::test]
    fn test_multi_cursor_paste_distributes_crlf_lines(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|1\n|2");
        cx.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("x\r\ny".to_string()));
        });
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.paste(&Paste, window, cx);
            });
        });
        assert_cursors(&mut cx, &input, "x|1\ny|2");
        input.read_with(&cx, |state, _| {
            assert!(!state.value().contains('\r'), "{:?}", state.value());
        });
    }

    /// Copying complete lines ends the clipboard with the newline that
    /// terminates the last one. That newline is a terminator, not another
    /// line, so it must not stop N cursors from taking one line each.
    #[gpui::test]
    fn test_multi_cursor_paste_distributes_lines_ending_with_a_newline(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "|1\n|2");
        cx.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("x\ny\n".to_string()));
        });
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.paste(&Paste, window, cx);
            });
        });
        // One clipboard line per cursor, not the whole clipboard at each.
        assert_cursors(&mut cx, &input, "x|1\ny|2");
    }

    #[gpui::test]
    fn test_paste_without_text_leaves_the_selection_alone(cx: &mut TestAppContext) {
        use gpui::{ClipboardEntry, Image, ImageFormat};

        let input_view = InputView::build(cx, |state| state);
        let mut cx = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        let input = input_view.input;

        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("hello world", window, cx);
                state.select_all(window, cx);
                cx.write_to_clipboard(ClipboardItem {
                    entries: vec![ClipboardEntry::Image(Image::from_bytes(
                        ImageFormat::Png,
                        vec![0x89, b'P', b'N', b'G'],
                    ))],
                });

                // An image-only clipboard must not replace the selection
                // with nothing.
                state.paste(&Paste, window, cx);
                assert_eq!(state.value(), "hello world");
                assert_eq!(state.selected_range(), 0..11);
            });
        });
    }

    #[gpui::test]
    fn test_paste_target_tracks_edits_and_selections(cx: &mut TestAppContext) {
        let view = multi_line(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        let input = view.input;

        setup_cursors(&mut cx, &input, "ab|c");
        let target = input.read_with(&cx, |state, _| state.paste_target());
        // Nothing happened: a paste asked for then still applies.
        assert_eq!(
            input.read_with(&cx, |state, _| state.paste_target()),
            target
        );

        // Moving the caret changes where the paste would go.
        cx.update(|_, cx| {
            input.update(cx, |state, cx| {
                let id = state.selections.generate_id();
                state
                    .selections
                    .replace_all(vec![CursorSelection::new(id, 1, 1)]);
                cx.notify();
            });
        });
        let moved = input.read_with(&cx, |state, _| state.paste_target());
        assert_ne!(moved, target);

        // Editing the text changes it too, even with the caret put back.
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.replace_text_in_range_silent(None, "x", window, cx);
                let id = state.selections.generate_id();
                state
                    .selections
                    .replace_all(vec![CursorSelection::new(id, 1, 1)]);
            });
        });
        assert_ne!(input.read_with(&cx, |state, _| state.paste_target()), moved);
    }

    #[gpui::test]
    fn character_index_for_point_finds_each_letter_where_it_is_drawn(cx: &mut TestAppContext) {
        // With a gutter and without, on the first line and on the lines after it.
        for line_number in [true, false] {
            let input_view = InputView::build_editor(cx, move |state| {
                state
                    .line_number(line_number)
                    .default_value("Teh quick\nbrown fox\njumps")
            });
            let mut visual = VisualTestContext::from_window(input_view.window_handle.into(), cx);
            visual.update(|window, cx| window.draw(cx).clear(cx));

            visual.update(|window, cx| {
                input_view.input.update(cx, |state, cx| {
                    let bounds = state.text_bounds().unwrap();
                    for index in [0, 5, 8, 10, 14, 18, 20, 24] {
                        let middle = state
                            .bounds_for_range(index..index + 1, bounds, window, cx)
                            .unwrap()
                            .center();
                        assert_eq!(
                            state.character_index_for_point(middle, window, cx),
                            Some(index),
                            "line numbers: {line_number}"
                        );
                    }
                });
            });
        }
    }

    #[gpui::test]
    fn test_ime_candidate_bounds_fallback_before_repaint(cx: &mut TestAppContext) {
        let input_view = InputView::build_textarea(cx, |state| {
            state.default_value("这是一段已经输入的中文文字")
        });
        let mut visual = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));

        visual.update(|window, cx| {
            input_view.input.update(cx, |state, cx| {
                state.focus(window, cx);
                let len = state.text.len();
                state.set_cursor_to(len);
            });
        });
        visual.update(|window, cx| window.draw(cx).clear(cx));

        visual.update(|window, cx| {
            input_view.input.update(cx, |state, cx| {
                let bounds = state.text_bounds().unwrap_or_default();
                let before = state.selected_text_range(false, window, cx).unwrap().range;
                let previous = state
                    .bounds_for_range(before.end..before.end, bounds, window, cx)
                    .unwrap();

                state.replace_and_mark_text_in_range(None, "n", None, window, cx);

                let after = state.selected_text_range(false, window, cx).unwrap().range;
                let pending = state
                    .bounds_for_range(after.end..after.end, bounds, window, cx)
                    .unwrap();

                assert!(
                    (pending.origin.x - previous.origin.x).abs() < px(40.0),
                    "pending origin.x {:?} must remain close to previous origin.x {:?}",
                    pending.origin.x,
                    previous.origin.x
                );

                let range_bounds = state
                    .bounds_for_range(before.end..after.end, bounds, window, cx)
                    .unwrap();
                assert!(
                    (range_bounds.origin.x - previous.origin.x).abs() < px(40.0),
                    "range_bounds origin.x {:?} must remain close to previous origin.x {:?}",
                    range_bounds.origin.x,
                    previous.origin.x
                );
                assert!(range_bounds.size.width >= px(0.0));
            });
        });
    }

    #[gpui::test]
    fn test_ime_candidate_bounds_multiline_line_end(cx: &mut TestAppContext) {
        let input_view =
            InputView::build_textarea(cx, |state| state.default_value("First line\nSecond line"));
        let mut visual = VisualTestContext::from_window(input_view.window_handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));

        visual.update(|window, cx| {
            input_view.input.update(cx, |state, cx| {
                state.focus(window, cx);
                // Position at end of first line ("First line".len() == 10)
                state.set_cursor_to(10);
            });
        });
        visual.update(|window, cx| window.draw(cx).clear(cx));

        visual.update(|window, cx| {
            input_view.input.update(cx, |state, cx| {
                let bounds = state.text_bounds().unwrap_or_default();
                let candidate_bounds = state.bounds_for_range(10..10, bounds, window, cx).unwrap();

                // Candidate bounds for end of line 0 must be positioned at the end of line 0,
                // and must not jump to the start of the next line (column 0).
                let line_number_width = state
                    .last_layout
                    .as_ref()
                    .map(|l| l.line_number_width)
                    .unwrap_or_default();
                assert!(
                    candidate_bounds.origin.x > bounds.origin.x + line_number_width,
                    "candidate bounds at line end must be past the line start, got {:?}",
                    candidate_bounds.origin.x
                );

                let (line_idx, sub_line, pos) = state.line_and_position_for_offset(10);
                assert_eq!(line_idx, 0);
                assert_eq!(sub_line, 0);
                assert!(pos.is_some());
                assert!(pos.unwrap().x > line_number_width);
            });
        });
    }

    #[gpui::test]
    fn enter_keeps_a_deeper_next_line_indent(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::new(cx);
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "  foo|\n      bar");
        cx.update(|window, cx| {
            view.input.update(cx, |state, cx| {
                state.enter(
                    &Enter {
                        secondary: false,
                        shift: false,
                    },
                    window,
                    cx,
                );
            });
        });
        assert_cursors(&mut cx, &view.input, "  foo\n      |\n      bar");
    }

    #[gpui::test]
    fn indent_of_next_line_compares_indentation_by_width(cx: &mut TestAppContext) {
        let view = InputView::<EditorMode>::build_editor(cx, |state| {
            state.tab_size(TabSize {
                tab_size: 4,
                hard_tabs: false,
            })
        });
        let mut cx = VisualTestContext::from_window(view.window_handle.into(), cx);
        setup_cursors(&mut cx, &view.input, "  foo|\n\tbar");
        cx.update(|_, cx| {
            view.input.update(cx, |state, _| {
                let offset = state.cursor();
                assert_eq!(state.indent_of_next_line_at(offset), "\t");
            });
        });
    }

    // Android maps Back to Escape and deliberately keeps the input text.
    #[cfg(not(target_os = "android"))]
    #[gpui::test]
    fn escape_propagates_to_dialog_when_input_is_empty(cx: &mut TestAppContext) {
        use crate::{
            dialog::{Dialog, DialogHandle},
            input::InputState,
        };

        struct Harness {
            focus: FocusHandle,
            handle: DialogHandle,
            input: Entity<InputState>,
        }

        impl Render for Harness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                Dialog::new(cx)
                    .handle(self.handle.clone())
                    .focus_handle(self.focus.clone())
                    .popup(self.input.clone())
            }
        }

        cx.update(crate::init);

        let handle = DialogHandle::new(false);
        let (view, vcx) = cx.add_window_view({
            let handle = handle.clone();
            move |window, cx| Harness {
                focus: cx.focus_handle(),
                handle,
                input: cx.new(|cx| {
                    InputState::new(window, cx)
                        .clean_on_escape()
                        .default_value("hello")
                }),
            }
        });
        let input = view.read_with(vcx, |view, _| view.input.clone());
        let open_and_focus_input = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                handle.open(window, cx);
                window.draw(cx).clear(cx);
                input.update(cx, |state, cx| state.focus(window, cx));
                window.draw(cx).clear(cx);
            });
        };
        open_and_focus_input(vcx);

        vcx.simulate_keystrokes("escape");
        assert_eq!(input.read_with(vcx, |state, _| state.value()), "");
        assert!(handle.is_open(), "clearing text should consume Escape");

        vcx.simulate_keystrokes("escape");
        assert!(
            !handle.is_open(),
            "second Escape on the cleared input should close the dialog"
        );

        // Already empty: the first Escape closes the dialog.
        open_and_focus_input(vcx);
        assert!(handle.is_open());

        vcx.simulate_keystrokes("escape");
        assert!(
            !handle.is_open(),
            "first Escape on an empty input should close the dialog"
        );
    }
}

/// Methods that only a single-line input offers.
impl InputBaseState<crate::input::InputMode> {
    /// Create a single-line text input state.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_in_mode(window, cx)
    }

    /// Set a custom step function of the [`super::NumberInput`].
    ///
    /// The `f` receives the current value and the [`StepAction`], and returns
    /// the step to apply, so the step can vary with the value.
    ///
    /// # Example
    ///
    /// ```ignore
    /// // At the boundary 1.0 the step is 0.1 going down and 0.5 going up.
    /// InputState::new(window, cx).step_by(|value, action, _cx| match action {
    ///     StepAction::Increment => if value < 1.0 { 0.1 } else { 0.5 },
    ///     StepAction::Decrement => if value <= 1.0 { 0.1 } else { 0.5 },
    /// })
    /// ```
    pub fn step_by(mut self, f: impl Fn(f64, StepAction, &mut App) -> f64 + 'static) -> Self {
        self.number_step = Some(NumberStep::by_value(f));
        self
    }

    /// Set with password masked state.
    pub fn masked(mut self, masked: bool) -> Self {
        self.masked = masked;
        self
    }

    /// Set the password masked state of the input field.
    pub fn set_masked(&mut self, masked: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.change_masked(masked, cx);
    }

    /// Set the regular expression pattern of the input field.
    pub fn pattern(mut self, pattern: regex::Regex) -> Self {
        self.pattern = Some(pattern);
        self
    }

    /// Set the regular expression pattern of the input field with reference.
    pub fn set_pattern(
        &mut self,
        pattern: regex::Regex,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.pattern = Some(pattern);
    }

    /// Set the validation function of the input field.
    pub fn validate(mut self, f: impl Fn(&str, &mut App) -> bool + 'static) -> Self {
        self.validate = Some(Box::new(f));
        self
    }

    pub fn set_validator(
        &mut self,
        validate: impl Fn(&str, &mut App) -> bool + 'static,
        _cx: &mut Context<Self>,
    ) {
        self.validate = Some(Box::new(validate));
    }

    /// Set the step value of the [`super::NumberInput`] for increment/decrement.
    ///
    /// If any of `step`, `min`, `max` is set, the [`super::NumberInput`] will
    /// update the value internally (step by `step`, default 1, clamp to the
    /// `min`/`max` range and emit [`InputEvent::Change`]) instead of emitting
    /// [`super::NumberInputEvent::Step`].
    ///
    /// See also [`Self::step_by`] to calculate the step value
    /// based on the current value.
    pub fn step(mut self, step: impl Into<NumberStep>) -> Self {
        self.number_step = Some(step.into());
        self
    }

    /// Set the minimum value of the [`super::NumberInput`].
    ///
    /// The value will be clamped to the minimum value on stepping and on
    /// blur (only if the clamped value passes the `pattern`/`validate` check).
    /// See also [`Self::step`].
    pub fn min(mut self, min: f64) -> Self {
        self.number_min = Some(min);
        self
    }

    /// Set the maximum value of the [`super::NumberInput`].
    ///
    /// The value will be clamped to the maximum value on stepping and on
    /// blur (only if the clamped value passes the `pattern`/`validate` check).
    /// See also [`Self::step`].
    pub fn max(mut self, max: f64) -> Self {
        self.number_max = Some(max);
        self
    }

    /// Update the step value after construction, `None` to fall back to
    /// emitting [`super::NumberInputEvent::Step`] (if `min`, `max` are unset).
    ///
    /// See [`Self::step`] and [`Self::step_by`].
    pub fn set_step(
        &mut self,
        step: impl Into<Option<NumberStep>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.number_step = step.into();
        // The step is reported to assistive technology, so re-render it.
        cx.notify();
    }

    /// Update the minimum value after construction. See [`Self::min`].
    pub fn set_min(&mut self, min: Option<f64>, _: &mut Window, cx: &mut Context<Self>) {
        self.number_min = min;
        // The step buttons are disabled at the bound, so re-render them.
        cx.notify();
    }

    /// Update the maximum value after construction. See [`Self::max`].
    pub fn set_max(&mut self, max: Option<f64>, _: &mut Window, cx: &mut Context<Self>) {
        self.number_max = max;
        // The step buttons are disabled at the bound, so re-render them.
        cx.notify();
    }

    /// Set true to show spinner at the input right.
    pub fn set_loading(&mut self, loading: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.loading = loading;
        cx.notify();
    }
}

/// Methods shared by the two multi-line modes, and reachable on neither a
/// single-line input nor anything else.
impl<M: crate::input::MultiLineMode> InputBaseState<M> {
    /// Set whether text taller than the input stretches past its top and
    /// bottom and springs back when precise trackpad or Magic Mouse scrolling
    /// or its momentum runs into an end. Ordinary line-wheel scrolling does
    /// not bounce. The default follows
    /// [`crate::ScrollBounce::enabled_by_default`]: on on iOS, Android and
    /// macOS, off elsewhere. Under reduced motion the text stops at its ends
    /// without stretching.
    pub fn scroll_bounce(mut self, scroll_bounce: bool) -> Self {
        self.scroll_bounce = scroll_bounce;
        self
    }

    /// Update whether the text stretches past its ends, see
    /// [`InputBaseState::scroll_bounce`]. Turning it off drops a stretch in
    /// progress.
    pub fn set_scroll_bounce(&mut self, scroll_bounce: bool, cx: &mut Context<Self>) {
        if self.scroll_bounce != scroll_bounce {
            self.scroll_bounce = scroll_bounce;
            self.overscroll.reset();
            cx.notify();
        }
    }

    /// Whether the built-in search panel and its shortcut are enabled. Off by
    /// default, on for the code editor.
    ///
    /// This only concerns the panel. An input that is not searchable still
    /// answers [`InputBaseState::set_search_query`] and the other search
    /// methods, and lets `Ctrl-F` / `Cmd-F` bubble up to its ancestors, so an
    /// application can put its own search UI on top of the same engine.
    pub fn searchable(mut self, searchable: bool) -> Self {
        self.searchable = searchable;
        self
    }

    /// See [`InputBaseState::searchable`].
    pub fn set_searchable(&mut self, searchable: bool, cx: &mut Context<Self>) {
        self.searchable = searchable;
        cx.notify();
    }

    /// The placement of the scrollbars, default is [`ScrollbarPlacement::BottomRight`].
    ///
    /// On the left, the vertical scrollbar sits on the input's left edge, over
    /// the gutter when that is on the left too; otherwise the text keeps clear
    /// of it. At the top, the horizontal scrollbar overlays the first line, as
    /// at the bottom it overlays the last.
    pub fn scrollbar_placement(mut self, placement: ScrollbarPlacement) -> Self {
        self.scrollbar_placement = placement;
        self
    }

    /// See [`InputBaseState::scrollbar_placement`].
    pub fn set_scrollbar_placement(
        &mut self,
        placement: ScrollbarPlacement,
        cx: &mut Context<Self>,
    ) {
        self.scrollbar_placement = placement;
        cx.notify();
    }

    /// The side of the gutter with the line numbers and fold icons, default is
    /// [`Side::Left`].
    ///
    /// [`Side::Right`] is for the left pane of a side-by-side diff, so that both
    /// gutters face the center and corresponding line numbers sit next to each
    /// other. On the right, the gutter is mirrored: its columns keep their order
    /// from the text outward, see [`InputBaseState::gutter_order`], and the
    /// line numbers are aligned toward the text. A vertical scrollbar on the
    /// same side stays outermost.
    pub fn gutter_side(mut self, side: Side) -> Self {
        self.gutter_side = side;
        self
    }

    /// See [`InputBaseState::gutter_side`].
    pub fn set_gutter_side(&mut self, side: Side, cx: &mut Context<Self>) {
        self.gutter_side = side;
        cx.notify();
    }

    /// The order of the gutter's columns from the text outward, default is
    /// `[GutterColumn::FoldIcons, GutterColumn::LineNumbers, GutterColumn::Icons,
    /// GutterColumn::Decorations]`.
    ///
    /// A column left out follows the listed ones in its default order, and a
    /// repeated one is ignored. The order holds on either side.
    pub fn gutter_order(mut self, columns: impl IntoIterator<Item = GutterColumn>) -> Self {
        self.gutter_order = GutterColumn::order(columns);
        self
    }

    /// See [`InputBaseState::gutter_order`].
    pub fn set_gutter_order(
        &mut self,
        columns: impl IntoIterator<Item = GutterColumn>,
        cx: &mut Context<Self>,
    ) {
        self.gutter_order = GutterColumn::order(columns);
        cx.notify();
    }

    /// Set the soft wrap mode, default is true.
    #[doc(hidden)]
    pub fn soft_wrap(mut self, wrap: bool) -> Self {
        self.soft_wrap = wrap;
        self
    }

    /// Update the soft wrap mode, default is true.
    pub fn set_soft_wrap(&mut self, wrap: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.soft_wrap = wrap;
        if wrap {
            let wrap_width = self
                .last_layout
                .as_ref()
                .and_then(|b| b.wrap_width)
                .unwrap_or(self.input_bounds.size.width);

            self.display_map.on_layout_changed(Some(wrap_width), cx);

            // Reset scroll to left 0
            let mut offset = self.scroll_handle.offset();
            offset.x = px(0.);
            self.scroll_handle.set_offset(offset);
        } else {
            self.display_map.on_layout_changed(None, cx);
        }
        cx.notify();
    }

    /// Whether the Tab key inserts a literal tab instead of indenting.
    ///
    /// CotEditor exposes this as *Indent with Tab key*; when off, Tab is a plain
    /// character and Shift-Tab still outdents. Defaults to `true`.
    pub fn indent_with_tab(mut self, indent_with_tab: bool) -> Self {
        self.indent_with_tab = indent_with_tab;
        self
    }

    /// See [`Self::indent_with_tab`].
    pub fn set_indent_with_tab(&mut self, indent_with_tab: bool, cx: &mut Context<Self>) {
        if self.indent_with_tab != indent_with_tab {
            self.indent_with_tab = indent_with_tab;
            cx.notify();
        }
    }

    /// Whether the Tab and Shift-Tab keys edit text instead of propagating for
    /// focus navigation.
    ///
    /// When `false`, inline `Tab` and `Shift-Tab` propagate to ancestor focus
    /// handlers (such as [`crate::Root`]) instead of indenting, outdenting, or
    /// inserting a literal tab, while explicit block-indent shortcuts continue
    /// to work. Defaults to `true`.
    pub fn accepts_tab(mut self, accepts_tab: bool) -> Self {
        self.accepts_tab = accepts_tab;
        self
    }

    /// See [`Self::accepts_tab`].
    pub fn set_accepts_tab(&mut self, accepts_tab: bool, cx: &mut Context<Self>) {
        if self.accepts_tab != accepts_tab {
            self.accepts_tab = accepts_tab;
            cx.notify();
        }
    }

    /// Set how soft-wrapped continuation lines are indented, default is [`WrappingIndent::Same`]
    #[doc(hidden)]
    pub fn wrapping_indent(mut self, wrapping_indent: WrappingIndent) -> Self {
        self.wrapping_indent = wrapping_indent;
        self
    }

    /// Update how soft-wrapped continuation lines are indented.
    pub fn set_wrapping_indent(
        &mut self,
        wrapping_indent: WrappingIndent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.wrapping_indent = wrapping_indent;
        self.display_map.set_wrapping_indent(wrapping_indent, cx);
        cx.notify();
    }
}

/// Methods that only ordinary multi-line text offers.
impl InputBaseState<crate::input::TextareaMode> {
    /// Create a multi-line text state.
    ///
    /// Being multi-line is carried by the mode, not by the layout, so the
    /// default plain-text layout needs no adjustment here.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_in_mode(window, cx)
    }

    pub fn set_auto_grow(&mut self, min_rows: usize, max_rows: usize, cx: &mut Context<Self>) {
        self.mode = LayoutMode::auto_grow(min_rows, max_rows);
        self.mode.update_auto_grow(&self.display_map);
        cx.notify();
    }

    /// Set the number of rows for the multi-line Textarea.
    ///
    /// This is only used when `multi_line` is set to true. The input is at least
    /// this many lines tall.
    ///
    /// default: 1
    #[doc(hidden)]
    pub fn rows(mut self, rows: usize) -> Self {
        match &mut self.mode {
            LayoutMode::PlainText { rows: r, .. } | LayoutMode::CodeEditor { rows: r, .. } => {
                *r = rows
            }
            LayoutMode::AutoGrow {
                min_rows: min_r,
                max_rows: max_r,
                rows: r,
            } => {
                *r = rows;
                *min_r = rows.min(*min_r);
                *max_r = rows;
            }
        }
        self
    }

    pub fn set_rows(&mut self, rows: usize, cx: &mut Context<Self>) {
        match &mut self.mode {
            LayoutMode::PlainText { rows: value, .. }
            | LayoutMode::CodeEditor { rows: value, .. } => *value = rows,
            LayoutMode::AutoGrow {
                rows: value,
                min_rows,
                max_rows,
            } => {
                *value = rows;
                *min_rows = rows.min(*min_rows);
                *max_rows = rows;
            }
        }
        cx.notify();
    }

    /// Grow with the content from `min_rows` through `max_rows`.
    pub fn auto_grow(mut self, min_rows: usize, max_rows: usize) -> Self {
        self.mode = LayoutMode::auto_grow(min_rows, max_rows);
        self
    }
}

/// Methods that only a source-code editor offers.
impl InputBaseState<crate::input::EditorMode> {
    /// Create a source-code editor state.
    ///
    /// Default options: line numbers on, tab size 2 with soft tabs, indent
    /// guides on, multi-line, and search enabled. Set the language for syntax
    /// highlighting with [`Self::language`]; without one the text is shown
    /// unhighlighted.
    ///
    /// The editor aims at simple code editing or display, not at being a
    /// full-featured code editor. It offers syntax highlighting, auto indent,
    /// line numbers, and handles large text up to about 50K lines.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut state = Self::new_in_mode(window, cx);
        state.mode = LayoutMode::code_editor(super::EditorLanguage::new(cx));
        state.searchable = true;
        state
    }

    /// Replace disjoint UTF-8 byte ranges in the current text as one undo step.
    ///
    /// Each edit's range is interpreted against the pre-edit document in any
    /// order, clipped to UTF-8 character boundaries like
    /// [`Self::set_selected_range`]. An empty list or a batch with overlapping
    /// ranges leaves the document unchanged.
    pub fn replace_ranges<T: AsRef<str>>(
        &mut self,
        edits: impl IntoIterator<Item = (Range<usize>, T)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut normalized: Vec<(Range<usize>, String)> = edits
            .into_iter()
            .map(|(range, text)| {
                let range = if range.is_empty() {
                    let offset = self.text.clip_offset(range.start, Bias::Left);
                    offset..offset
                } else {
                    self.text.clip_offset(range.start, Bias::Left)
                        ..self.text.clip_offset(range.end, Bias::Right)
                };
                (range, text.as_ref().to_string())
            })
            .collect();
        if normalized.is_empty() {
            return;
        }

        // Reverse before stable-sorting so multiple empty insertions at the
        // same offset are applied back-to-front and end up in input order.
        normalized.reverse();
        normalized.sort_by_key(|(range, _)| {
            (std::cmp::Reverse(range.start), std::cmp::Reverse(range.end))
        });
        if normalized
            .windows(2)
            .any(|pair| pair[1].0.end > pair[0].0.start)
        {
            return;
        }

        if self.ime_marked_range.take().is_some() {
            self.undo_manager.commit_transaction();
        }
        self.pause_blink_cursor(cx);
        self.with_edits_allowed(|this| {
            this.undo_manager.set_pending_intent(EditIntent::Atomic);
            this.replace_text_in_ranges(&normalized, window, cx);
        });
    }

    /// Set the language to highlight, e.g. `"rust"`.
    ///
    /// See [`Self::set_highlighter`] to change it after construction.
    pub fn language(mut self, language: impl Into<SharedString>) -> Self {
        if let LayoutMode::CodeEditor {
            language: l,
            highlighter,
            ..
        } = &mut self.mode
        {
            l.set_name(language.into());
            *highlighter.borrow_mut() = None;
        }
        self
    }

    /// The current language name, e.g. `"rust"`.
    pub fn language_name(&self) -> SharedString {
        match &self.mode {
            LayoutMode::CodeEditor { language, .. } => language.name(),
            _ => SharedString::default(),
        }
    }

    /// Set enable/disable code folding.
    ///
    /// Default: true
    #[doc(hidden)]
    pub fn folding(mut self, folding: bool) -> Self {
        if let LayoutMode::CodeEditor { folding: f, .. } = &mut self.mode {
            *f = folding;
        }
        self
    }

    /// Set code folding at runtime.
    ///
    /// When disabling, all existing folds are cleared.
    pub fn set_folding(&mut self, folding: bool, _: &mut Window, cx: &mut Context<Self>) {
        if let LayoutMode::CodeEditor { folding: f, .. } = &mut self.mode {
            *f = folding;
        }
        if !folding {
            self.display_map.clear_folds();
        }
        cx.notify();
    }

    /// Fold the candidates starting on these zero-based buffer lines once they are available.
    ///
    /// Call after loading the document with [`Self::set_value`]. Known candidates
    /// fold immediately. Each remaining request is consumed when its candidate
    /// arrives, so a later parse respects manual unfolding. Calling again replaces
    /// the outstanding requests and preserves existing folds. Out-of-bounds lines
    /// are ignored. Editing or replacing the text, disabling folding, or issuing
    /// a bulk folding command cancels outstanding requests.
    pub fn set_initial_folded_lines(
        &mut self,
        lines: impl IntoIterator<Item = usize>,
        cx: &mut Context<Self>,
    ) {
        if self.mode.is_folding() {
            let line_count = self.text.lines_len();
            self.display_map
                .set_initial_folded_lines(lines.into_iter().filter(|line| *line < line_count));
            cx.notify();
        }
    }

    /// Fold or unfold the fold candidate that starts at `start_line`
    /// (a 0-based buffer line). Returns false when no candidate starts there
    /// or folding is disabled.
    pub fn set_folded(&mut self, start_line: usize, folded: bool, cx: &mut Context<Self>) -> bool {
        if !self.mode.is_folding() || !self.display_map.is_fold_candidate(start_line) {
            return false;
        }
        self.display_map.set_folded(start_line, folded);
        cx.notify();
        true
    }

    /// Fold every fold candidate.
    pub fn fold_all(&mut self, cx: &mut Context<Self>) {
        if !self.mode.is_folding() {
            return;
        }
        let lines: Vec<usize> = self
            .display_map
            .fold_candidates()
            .iter()
            .map(|c| c.start_line)
            .collect();
        self.display_map.set_folded_lines(lines);
        cx.notify();
    }

    /// Unfold every folded range. Fold candidates are kept.
    pub fn unfold_all(&mut self, cx: &mut Context<Self>) {
        if !self.mode.is_folding() {
            return;
        }
        self.display_map.clear_folds();
        cx.notify();
    }

    /// Fold the candidates at one nesting level and unfold all others, as
    /// Zed's `editor::FoldAtLevel`. Level 1 is a candidate that no other
    /// candidate contains; level 2 is one inside a level-1 candidate, and so on.
    pub fn fold_at_level(&mut self, level: usize, cx: &mut Context<Self>) {
        if !self.mode.is_folding() {
            return;
        }
        // One pass: the candidates are sorted by start line with unique starts,
        // so the stack holds the end lines of the candidates that contain the
        // current one, and its length is the depth.
        let mut open: Vec<usize> = Vec::new();
        let mut lines = Vec::new();
        for c in self.display_map.fold_candidates() {
            while open.last().is_some_and(|&end| end < c.end_line) {
                open.pop();
            }
            if open.len() + 1 == level {
                lines.push(c.start_line);
            }
            open.push(c.end_line);
        }
        self.display_map.set_folded_lines(lines);
        cx.notify();
    }

    /// The fold candidates, as reported by the highlighter.
    pub fn fold_candidates(&self) -> &[crate::input::FoldRange] {
        self.display_map.fold_candidates()
    }

    /// Unfold any folded ranges that hide the given position.
    ///
    /// Use this to reveal a position before acting on it (e.g. before
    /// [`Self::set_cursor_position`], which stops at a fold boundary),
    /// without touching folds elsewhere in the buffer. Fold candidates are
    /// kept, so the opened ranges can be folded again from the gutter.
    ///
    /// A fold keeps its own first and last line visible, so a position on
    /// either of them opens nothing. Nested folds all open, since opening
    /// only the outermost would leave the position hidden.
    ///
    /// Returns whether any fold was opened.
    pub fn unfold_at(&mut self, position: impl Into<Position>, cx: &mut Context<Self>) -> bool {
        let offset = self.text.position_to_offset(&position.into());
        let line = self.text.offset_to_point(offset).row;
        // A fold hides start_line + 1 ..= end_line - 1, so a line is hidden
        // exactly when some folded range strictly contains it.
        let covering: Vec<usize> = self
            .display_map
            .folded_ranges()
            .iter()
            .filter(|fold| line > fold.start_line && line < fold.end_line)
            .map(|fold| fold.start_line)
            .collect();
        if covering.is_empty() {
            return false;
        }

        for start_line in covering {
            self.display_map.set_folded(start_line, false);
        }
        cx.notify();
        true
    }

    /// Horizontal offset from the content area's left edge to unscrolled source text.
    ///
    /// With the gutter on the left, includes the laid-out gap, line numbers,
    /// folding controls, and gutter decorations; with it on the right, only the
    /// clearance kept from a scrollbar on the left. Excludes input-frame padding,
    /// horizontal scrolling, and text alignment. For left-aligned text, add this
    /// to the content area's origin and the horizontal scroll offset to recover
    /// the text origin.
    ///
    /// Returns `None` before the first layout. Like [`Self::range_to_bounds`],
    /// this describes the most recent layout; render again after changing
    /// gutter settings or typography before using it to align a static view.
    pub fn text_origin_offset(&self) -> Option<Pixels> {
        self.last_layout.as_ref().map(|layout| layout.text_origin_x)
    }

    /// Set enable/disable line number.
    #[doc(hidden)]
    pub fn line_number(mut self, line_number: bool) -> Self {
        if let LayoutMode::CodeEditor { line_number: l, .. } = &mut self.mode {
            *l = line_number;
        }
        self
    }

    /// Set line number.
    pub fn set_line_number(&mut self, line_number: bool, _: &mut Window, cx: &mut Context<Self>) {
        if let LayoutMode::CodeEditor { line_number: l, .. } = &mut self.mode {
            if *l == line_number {
                return;
            }
            *l = line_number;
        }
        cx.notify();
    }

    /// Set enable/disable showing the active line only while focused.
    ///
    /// Default: false
    #[doc(hidden)]
    pub fn active_line_only_when_focused(mut self, active_line_only_when_focused: bool) -> Self {
        if let LayoutMode::CodeEditor {
            active_line_only_when_focused: a,
            ..
        } = &mut self.mode
        {
            *a = active_line_only_when_focused;
        }
        self
    }

    /// Set showing the active line only while focused.
    pub fn set_active_line_only_when_focused(
        &mut self,
        active_line_only_when_focused: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let LayoutMode::CodeEditor {
            active_line_only_when_focused: a,
            ..
        } = &mut self.mode
        {
            if *a == active_line_only_when_focused {
                return;
            }
            *a = active_line_only_when_focused;
        }
        cx.notify();
    }

    /// Set enable/disable automatic closing brackets and quotes.
    ///
    /// When enabled, typing an opener from [`LanguageConfig::auto_closing_pairs`](crate::input::language_config::LanguageConfig::auto_closing_pairs) inserts the
    /// matching closer and places the cursor inside. Typing a closer that is
    /// already present just moves past it. Default: true
    #[doc(hidden)]
    pub fn auto_close(mut self, auto_close: bool) -> Self {
        self.mode.set_auto_close(auto_close);
        self
    }

    /// Set automatic closing brackets and quotes at runtime.
    pub fn set_auto_close(&mut self, auto_close: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.mode.set_auto_close(auto_close);
        cx.notify();
    }

    /// Set enable/disable smart indent on Enter.
    ///
    /// When enabled, Enter uses structural brackets and
    /// [`LanguageConfig::indentation_rules`](crate::input::language_config::LanguageConfig::indentation_rules) to choose indentation.
    /// Default: true
    #[doc(hidden)]
    pub fn smart_indent(mut self, smart_indent: bool) -> Self {
        self.mode.set_smart_indent(smart_indent);
        self
    }

    /// Set smart indent on Enter at runtime.
    pub fn set_smart_indent(&mut self, smart_indent: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.mode.set_smart_indent(smart_indent);
        cx.notify();
    }
}

#[cfg(test)]
mod key_binding_tests {
    use super::*;
    use gpui::{OperatingSystem, PlatformInfo, PlatformTarget, TestAppContext};

    #[gpui::test]
    fn a_browser_takes_the_visitors_keys(cx: &mut TestAppContext) {
        for (os, key) in [
            (OperatingSystem::Mac, "cmd-a"),
            (OperatingSystem::Windows, "ctrl-a"),
            (OperatingSystem::Linux, "ctrl-a"),
        ] {
            cx.set_platform_info(PlatformInfo {
                os,
                target: PlatformTarget::Web,
            });
            cx.update(|cx| {
                cx.clear_key_bindings();
                init(cx);
                let expected = gpui::Keystroke::parse(key).unwrap();
                let keymap = cx.key_bindings();
                let keymap = keymap.borrow();
                let bound = keymap.bindings_for_action(&SelectAll).last().unwrap();
                let stroke = gpui::AsKeystroke::as_keystroke(&bound.keystrokes()[0]);
                assert_eq!(stroke.key, expected.key, "{os:?}");
                assert_eq!(stroke.modifiers, expected.modifiers, "{os:?}");
            });
        }
    }
}
