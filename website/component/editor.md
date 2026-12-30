---
title: Editor
description: Source-code editor with syntax highlighting, gutter, folding, and decorations.
---

# Editor

`Editor` is the styled source-code control. Use [`Input`](./input.md) for
single-line values and [`Textarea`](./textarea.md) for ordinary multi-line text.

## Import

```rust
use gpui_kit::component::input::{Editor, EditorState, TabSize};
```

## Language editing rules

`LanguageConfig` describes a language; `.auto_close(bool)` and `.smart_indent(bool)`
are independent editor preferences. Changing languages or replacing rules does
not reset either preference. Automatic closing, skip-over, and paired Backspace
use `auto_closing_pairs`. Enter uses `brackets` and `indentation_rules`, so it
can still split an existing pair when automatic closing is disabled.

```rust
use gpui_kit::component::input::{
    AutoClosingPair, BracketPair, language_config::LanguageConfig, SyntaxContext, set_language_config,
};

let rules = LanguageConfig::default()
    .brackets([BracketPair::new("{", "}"), BracketPair::new("(", ")")])
    .auto_closing_pairs([
        AutoClosingPair::new("{", "}")
            .not_in([SyntaxContext::String, SyntaxContext::Comment]),
        AutoClosingPair::new("(", ")")
            .not_in([SyntaxContext::String, SyntaxContext::Comment]),
    ])
    .auto_close_before(";:.,=}])>");

set_language_config("rust", rules, cx);

let editor = cx.new(|cx| {
    EditorState::new(window, cx)
        .language("rust")
        .auto_close(true)
        .smart_indent(true)
});
```

`set_language_config` replaces the configuration for a language in the current
application. Existing editors use the replacement on their next edit, including
within the same event handler. Aliases share configurations: `python`, `py`, and
`pyi` refer to the same language even without its grammar feature. Custom
configurations survive component initialization. Exact custom grammar registrations
take precedence over built-in aliases and retain their original case. Unknown languages use
`LanguageConfig::default()`.

Component installs a `LanguageProvider` for language names, editing defaults,
and editor-owned syntax providers. Syntax selection follows the language on the
first edit and after language changes, independently of rendering. Base clients
can install their own service with `set_language_provider`; ordinary Component
clients only need `set_language_config`. Grammar resources are available as
`highlighter::GrammarConfig`; its existing `highlighter::LanguageConfig` name
remains compatible.

Pairs use strings, including multi-character delimiters. `auto_closing_pairs`
is optional: `None` uses the structural `brackets`, while `Some(vec![])` disables
all automatic pairs. Its builder sets `Some`. Whitespace and end-of-document
always allow automatic insertion; `auto_close_before` lists other allowed
following characters. `not_in` requires a syntax-context provider; without one,
the Base editor reports `Code`. The styled editor supplies a provider when the
language's Tree-sitter grammar is enabled.

`IndentationRules::new(increase, decrease)` accepts two compiled `regex::Regex`
patterns. On Enter, the increase pattern tests text before the cursor and the
decrease pattern tests text after it. Without an increase pattern, structural
opening brackets provide the default indentation. These rules do not reformat
existing lines or pasted text. Python's language defaults additionally recognize
a trailing colon; unknown languages use structural brackets only.

While the editor or its context menu has focus in the active window, it outlines
the bracket at each cursor and its partner, once the text and the cursors rest
for 50 ms. Until then the outlines move with the text. Between two brackets it
takes the one after the cursor, or the one before it when that one has no
partner. Where two cursors read the same characters as parts of different pairs,
only the pair of the first cursor in the text has an outline. A cursor with a
selection, a disabled editor and a bracket without a partner have none.

The pairs are the language's `brackets`, and only delimiters in code count. What
is code comes from `InputHighlighter::syntax_contexts`, which the styled editor
answers from the tree of its syntax highlighting, or else from the
syntax-context provider. Without either, delimiters in strings and comments count
too. A word such as `begin` counts only as a whole word, in any ASCII letter
case. Pairs can share a closing delimiter, such as `if`/`end` and `do`/`end`. A
pair with two equal delimiters is not outlined, and a delimiter that closes one
pair and opens another counts as an opening one. A partner is found with fewer
than 100,000 bytes between the two, a limit that several cursors divide. A search
that takes longer than 4 ms outlines nothing.

The outlines are on by default. `.match_brackets(false)` turns them off, and
`set_match_brackets` changes that at runtime. Neither changes `brackets` or
automatic closing.

`.bracket_pair_colors(true)` colors matching bracket pairs by their nesting
depth, cycling through the active theme's palette and marking unmatched brackets
with the error color, while `set_bracket_pair_colors` toggles it at runtime. It
is off by default, uses the same language `brackets` and code-context rules as
`match_brackets`, and updates incrementally off the typing path (skipping
documents larger than 2 MiB and lines longer than 10,000 bytes).

This is the supported subset of Monaco-style language configuration, not a
loader for Monaco JSON or Tree-sitter `.scm` files. Selection-surrounding and
custom `onEnterRules` are not part of this interface yet.

### Comments

`ToggleComments` comments out the lines the selections cover, or brings them back
when all of them are comments. The comments of a selection line up at its
smallest indentation, and its blank lines stay blank. Each selection is toggled
on its own, and one undo takes them all back.

The editor knows the comment syntax of the built-in languages. One with only a
block comment, such as CSS or HTML, wraps the lines in one.

The action has **no default shortcut**. Bind it for the editor alone, or dispatch
it to the focused editor from a menu:

```rust
use gpui_kit::component::input::ToggleComments;

const EDITOR: Option<&str> = Some("Input && mode == editor");

cx.bind_keys([
    #[cfg(target_os = "macos")]
    KeyBinding::new("cmd-/", ToggleComments, EDITOR),
    #[cfg(not(target_os = "macos"))]
    KeyBinding::new("ctrl-/", ToggleComments, EDITOR),
]);
```

A readonly editor, and a language without comments, leave the action to the
views around the editor. Code embedded in another language, such as a script in
HTML, is commented with the syntax of the outer one.

## Basic usage

```rust
let editor = cx.new(|cx| {
    EditorState::new(window, cx)
        .language("rust")
        .line_number(true)
        .folding(true)
        .tab_size(TabSize {
            tab_size: 4,
            hard_tabs: false,
        })
        .default_value("fn main() {\n    println!(\"Hello\");\n}")
});

Editor::new(&editor).h(px(320.))
```

The language set via `.language()` selects syntax highlighting. Enable the
matching Cargo feature, such as `tree-sitter-rust` or `tree-sitter-markdown`;
use `tree-sitter-languages` to bundle all built-in grammars.

Highlighting comes from one of two engines, chosen with a Cargo feature of
`gpui-kit`. Neither is enabled by default.

- `tree-sitter` parses a syntax tree, which also drives folding and
  syntax-aware editing. Each language is a grammar feature as above; all of
  them together add tens of megabytes to an application.
- `syntect` highlights about 200 languages with regular expressions for a few
  megabytes. It builds no syntax tree, so folding follows braces and editing
  has no syntax context. Use it when an application needs highlighted code
  rather than a structural editor:

```toml
gpui-kit = { version = "{{gpui_kit_version}}", features = ["syntect"] }
```

With both enabled, `tree-sitter` is used.

Both build for WebAssembly. There the `tree-sitter` grammars need a C toolchain
that targets wasm32, and eight of them are not available yet; see
[WebAssembly](../docs/webassembly.md#syntax-highlighting).

## Editor options

```rust
let editor = cx.new(|cx| {
    EditorState::new(window, cx)
        .language("json")
        .line_number(true)
        .folding(true)
        .show_whitespaces(true)
        .scroll_bounce(true)
        .active_line_only_when_focused(true)
        .default_value(source)
});
```

`scroll_bounce(true)` lets code longer than the editor stretch past its top or
bottom and spring back with precise trackpad or Magic Mouse scrolling, as in the
[Textarea](./textarea.md#scroll-bounce). The gutter moves with the code; the
frame and scrollbar stay put. Ordinary mouse-wheel line scrolling does not bounce.

`active_line_only_when_focused(true)` shows the active line number, the
active-line background and the caret's fold control only while the editor or
its context menu has focus, so that of several editors on screen only the
focused one shows an active line.

The scrollbars sit on the right and bottom edges by default. Use
`scrollbar_placement` to move them; a vertical scrollbar on the left sits on
the editor's left edge, over the line numbers, or clear of the text when the
gutter is on the right. Like the bottom scrollbar over the last line, a top
scrollbar overlays the first line rather than reserving space for itself.
`set_scrollbar_placement` replaces the placement at runtime.

In a mirrored pane with a right gutter and left scrollbar, the horizontal track stops before the gutter while the vertical track stays at the outer edge.

```rust
EditorState::new(window, cx).scrollbar_placement(ScrollbarPlacement::BottomLeft)
```

The gutter with the line numbers and fold icons sits on the left by default.
In a side-by-side diff, both gutters can face the center, so the line numbers
of corresponding lines sit next to each other across the divider. The left pane
puts its gutter on its right with `gutter_side` — mirrored, the fold icons next
to the text — and its scrollbar on its outer edge:

```rust
EditorState::new(window, cx)
    .scrollbar_placement(ScrollbarPlacement::BottomLeft)
    .gutter_side(Side::Right)
```

On either side, the fold icons sit next to the text, then the line numbers,
then the [gutter icons](#line-decorations), then the strip of the
[gutter decorations](#gutter-and-overview-ruler-decorations).
`set_gutter_side` changes the side at runtime. Use `gutter_order` to list the
columns from the text outward; a column left out follows the listed ones, and a
repeated one is ignored. In a diff, this puts the change strip between the text
and the line numbers:

```rust
EditorState::new(window, cx).gutter_order([GutterColumn::FoldIcons, GutterColumn::Decorations])
```

`set_gutter_order` changes the order at runtime.

The Editor Diff story shows both layouts, with the two panes scrolling together.

## Manual completions

`ShowCompletions` requests suggestions without editing text. It has **no default
shortcut**, so applications can choose bindings that fit the platform and avoid
input-method shortcuts such as Ctrl+Space. Editor bindings can use the context
expression `Input && mode == editor`; existing `Input` bindings continue to work.

```rust
use gpui_kit::component::input::ShowCompletions;

// Dispatch to the focused editor from an application command.
window.dispatch_action(Box::new(ShowCompletions), cx);

// Or address a specific editor; this also focuses it.
editor.update(cx, |state, cx| state.show_completions(window, cx));
```

The menu refines against the identifier prefix before the caret, using the same
letter, digit, and underscore boundaries as the editor's word helpers. An empty
prefix still requests suggestions. Manual requests use the LSP `INVOKED` trigger
kind without a trigger character. Disabled/readonly editors, editors without a
provider, and IME preedit do not issue a request. After committing IME text, the
command is available again.

If the completion menu is already open, the command preserves its selection.
Otherwise it cancels the previous overlay request and inline suggestion and
closes code actions before requesting completions. Late results cannot reopen
suggestions after editing, moving the caret, dismissing, or losing focus.

## Snippets in completions

A completion item with `insert_text_format` set to `InsertTextFormat::SNIPPET`
is inserted as an [LSP snippet](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#snippet_syntax):

```rust
CompletionItem {
    label: "clamp".into(),
    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
        range, // The word before the caret.
        new_text: "clamp(${1:min}, ${2:max})$0".into(),
    })),
    insert_text_format: Some(InsertTextFormat::SNIPPET),
    ..Default::default()
}
```

Accepting it inserts `clamp(min, max)` with `min` selected. Tab goes to the next
stop and Shift+Tab back to the previous one, `$0` is the last, and a number used
in several places is edited in all of them at once. Reaching the last stop,
pressing Escape, or moving the caret out of the stops ends the snippet, and Tab
indents again. An open completion menu takes Tab first, and inline suggestions
wait until the snippet has ended.

A snippet accepted inside a stop goes back to the outer one when it is done.
Further lines take the indent of the current line, unless `insert_text_mode` is
`AS_IS`. `${1|one,two|}` inserts its first choice without a menu, and transforms
are not applied. In such an item, write `\$` for a plain dollar sign.

## Hover from the keyboard

`ShowHover` asks the `HoverProvider` about the caret and opens the same hover
popover that resting the mouse on the text shows, so keyboard and screen-reader
users can reach it. Like `ShowCompletions`, it has **no default shortcut**.

```rust
use gpui_kit::component::input::ShowHover;

// Dispatch to the focused editor from an application command.
window.dispatch_action(Box::new(ShowHover), cx);

// Or address a specific editor; this also focuses it.
editor.update(cx, |state, cx| state.show_hover(window, cx));
```

The popover opens without the mouse delay and is anchored to the word at the
caret, or to the range the provider returns. Escape, editing, moving the caret
and losing focus close it; a late answer is dropped once any of those happened.
Disabled editors, editors without a provider, and IME preedit issue no request.

## Signature help

A `SignatureHelpProvider` on `Lsp::signature_help_provider` shows the signature
of the call the caret is in, above the caret, with the parameter being typed
highlighted. It is the editor's counterpart of the LSP
`textDocument/signatureHelp` request.

```rust
use gpui_kit::component::input::SignatureHelpProvider;

struct Signatures;

impl SignatureHelpProvider for Signatures {
    fn signature_help(
        &self,
        text: &Rope,
        offset: usize,
        context: lsp_types::SignatureHelpContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<lsp_types::SignatureHelp>>> {
        // Ask the language server about the call around `offset`.
    }

    // Opt in to opening it while typing, with the server's trigger and
    // retrigger characters.
    fn is_signature_help_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        new_text == "(" || new_text == ","
    }
}

editor.update(cx, |state, _| {
    state.lsp_mut().signature_help_provider = Some(Rc::new(Signatures));
});
```

Typing opens it only when `is_signature_help_trigger` says so, and the default
says no. `ShowSignatureHelp`, or `show_signature_help`, opens it from the
keyboard; like `ShowHover`, it has **no default shortcut**.

While it is open, every edit and caret move asks the provider again, with
`is_retrigger` set and the answer on screen as `active_signature_help`. An
answer of `None`, or one with no signatures, closes it, so the provider decides
when the caret has left the call. Escape and losing focus close it too; with a
completion menu open, Escape closes the menu first. Disabled editors, editors
without a provider, and IME preedit issue no request.

The answer's active signature is shown, with its active parameter highlighted
for both simple and offset labels, and the parameter's and the signature's
documentation drawn as Markdown, as hover content is. An active parameter past
the last parameter highlights nothing. When an answer has several signatures,
Up/Down while the help is open switch between them, as do Alt+Up/Alt+Down or the
`SignatureHelpPrevious` / `SignatureHelpNext` actions that the
popover arrows dispatch. Switching is local and does not ask the provider
again.

## Rename

A `RenameProvider` on `Lsp::rename_provider` renames the symbol at the caret. It
is the editor's counterpart of the LSP `textDocument/rename` request.

```rust
use gpui_kit::component::input::{Rename, RenameProvider};

struct Names;

impl RenameProvider for Names {
    fn rename(
        &self,
        text: &Rope,
        offset: usize,
        new_name: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::TextEdit>>> {
        // Ask the language server to rename the symbol at `offset`.
    }
}

editor.update(cx, |state, _| {
    state.lsp_mut().rename_provider = Some(Rc::new(Names));
});

// Like `ShowHover`, it has no default shortcut.
cx.bind_keys([KeyBinding::new("f2", Rename, Some("Input && mode == editor"))]);
```

`Rename`, or `rename` on the editor state, opens a field at the symbol with its
name selected. Enter applies the edits in one undo step and leaves the caret
after the new name, or after the whole replacement when an edit rewrites more.
Escape and an empty or unchanged name close the field and leave this document
unchanged. So do moving the focus away, scrolling or folding the caret out of
view, and moving it off the symbol.

The symbol is the word at the caret. Implement `prepare_rename`, the LSP
`textDocument/prepareRename` request, to answer with another range or another
name to start from. `None`, an error, or a range that is empty or does not touch
the caret shows a message instead of the field.

An error from `rename` is shown under the field, which stays open to correct the
name. Edits that overlap, or none of which touches the symbol, are refused in
the same way. An answer that arrives after the text, the name or the provider
changed is dropped.

Offsets are UTF-8 bytes and the columns of a position count characters, so
convert the UTF-16 columns of a language server. The editor is being updated
when it calls a provider: read or update it only from the returned task.

The edits are of the editor's own text. A language server answers with a
`WorkspaceEdit`: check its URI, its version and the confirmations it asks for,
and return the edits of this document. If the rename changes other files, the
provider applies those edits itself, from the returned task, or returns an error
if it does not support them.

Change the other files as the last step before the task returns, after
everything that can fail or wait. The task is dropped when the text or the typed
name changes and when the field closes, so a provider that awaits between files
can stop halfway. When `set_value` or an IME that is still composing changes the
name, the task goes on and its answer is discarded. The two parts are not atomic:
if the text or the name changes or the field closes right then, or the returned
edits are refused, the other files have changed and this document has not. Undo
in the editor restores only its own document.

Disabled and readonly editors, editors without a provider, and IME preedit issue
no request. Neither does an editor without `set_overlay_action_handler`, as the
unstyled `Editor` of `gpui_base` by itself.

## Document highlights

A `DocumentHighlightProvider` on `Lsp::document_highlight_provider` finds the
uses of the name at the caret, and the editor gives them a faint background. It
is the editor's counterpart of the LSP `textDocument/documentHighlight` request.
This one finds the same word in the rest of the text:

```rust
use std::rc::Rc;

use gpui_kit::{App, Result, Task, Window};
use gpui_kit::component::input::{DocumentHighlightProvider, Rope, RopeExt as _};
use lsp_types::{DocumentHighlight, Range};

struct SameWord;

impl DocumentHighlightProvider for SameWord {
    fn document_highlights(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<DocumentHighlight>>> {
        // A long text takes a while to search, so it leaves the main thread.
        let text = text.clone();
        cx.background_executor().spawn(async move {
            // At the end of the text, the word is the one before the caret.
            let word = text.word_at(offset.min(text.len().saturating_sub(1)));
            let mut examined = 0;
            let highlights = text
                .to_string()
                .match_indices(&word)
                .filter_map(|(start, word)| {
                    // Read a longer word once: it can contain this one many times.
                    if start < examined {
                        return None;
                    }
                    let range = text.word_range(start)?;
                    examined = range.end;
                    (range.len() == word.len()).then_some(range)
                })
                .map(|range| DocumentHighlight {
                    range: Range::new(
                        text.offset_to_position(range.start),
                        text.offset_to_position(range.end),
                    ),
                    kind: None,
                })
                .collect();
            Ok(highlights)
        })
    }
}

editor.update(cx, |state, _| {
    state.lsp_mut().document_highlight_provider = Some(Rc::new(SameWord));
});
```

The editor asks when the caret has rested for a moment on or beside a word, or a
selection inside one word has. `offset` is the byte offset of the caret, or of
the start of that selection. The background is a tint of the editor's foreground
color, stronger for a range of kind `WRITE`, below the selection and the search
matches. It shows while the editor, or a popup that keeps its selection such as
the context menu, has focus in the active window.

Moving the caret to another highlighted range keeps them all. Moving it
elsewhere or editing the text removes them, and the editor asks again once the
caret is at a word. Late answers are dropped. Disabled editors and IME preedit
issue no request.

The columns of the ranges count characters, so convert them from a language
server that counts UTF-16 code units. An empty answer or an error highlights
nothing. After replacing the provider of an editor, call `refresh` to ask the new
one.

## Keyboard shortcuts and column selection

These defaults apply while the editor is focused. On macOS, Option is the Alt
modifier. Linux uses no Super/Win bindings for these operations.

| Operation | macOS | Linux | Windows |
| --- | --- | --- | --- |
| Add a cursor above / below | Cmd+Option+Up / Down | Alt+Shift+Up / Down | Ctrl+Alt+Up / Down |
| Extend every selection by one character | Shift+Left / Right | Shift+Left / Right | Shift+Left / Right |
| Extend every selection by one word | Option+Shift+Left / Right | Ctrl+Shift+Left / Right | Ctrl+Shift+Left / Right |
| Add a cursor with the mouse | Option+left click | Alt+left click | Alt+left click |
| Select a rectangular block | Option+Shift+left drag | Alt+Shift+left drag | Alt+Shift+left drag |
| Keep only the active cursor | Escape | Escape | Escape |

Linux also accepts Ctrl+Alt+left drag for rectangular selection, matching
Ghostty, and Alt+Shift+Left / Right for word selection. Windows additionally
accepts Alt+Shift+Left / Right for character selection. Alt/Option+left drag
works as a column-selection shortcut on all three platforms: a click adds a
cursor, while dragging builds a new block from the mouse-down position.

Holding Alt/Option over the editor shows a `+` crosshair. Selection gestures
that include Alt take priority over Ctrl/Cmd-click go-to-definition. A block
creates one selection per display row, clipped to the available text on short
rows. Typing or deleting edits all selections. Releasing the mouse ends the
drag; Escape keeps the active cursor (an open context menu handles Escape
first).

Adding cursors with Up / Down is additive: reversing direction does not shrink
the block's height. This is multi-cursor editing with mouse column selection,
not a persistent Vim Visual Block mode. During keyboard input, carets remain
visible; blinking resumes after 300 ms without input.

Linux desktop shortcuts can intercept key combinations before the editor sees
them. In particular, Ctrl+Alt+Up / Down is not bound by default on Linux because
some desktops use it to switch workspaces. The shortcuts above refer to logical
modifiers after any keyboard remapping.

## Line commands

These actions work on whole lines, on the ones that the selections cover:

| Action | Effect |
| --- | --- |
| `MoveLineUp`, `MoveLineDown` | Swaps the lines with the line above or below |
| `CopyLineUp`, `CopyLineDown` | Repeats the lines, and selects the upper or the lower copy |
| `DeleteLine` | Deletes the lines; the caret keeps its column |

With several cursors, each one works on its own lines, and lines next to each
other move together. A line is never edited twice, and one undo takes everything
back. A folded range counts as one line: it moves, and is copied and deleted, as
a whole. Readonly editors leave the actions to the views around them.

The actions have **no default shortcuts**. Bind them for the editor alone, or
dispatch them to the focused editor from a menu:

```rust
use gpui_kit::component::input::{MoveLineDown, MoveLineUp};

const EDITOR: Option<&str> = Some("Input && mode == editor");

cx.bind_keys([
    KeyBinding::new("alt-up", MoveLineUp, EDITOR),
    KeyBinding::new("alt-down", MoveLineDown, EDITOR),
]);
```

Alt+Up / Alt+Down also switch between the signatures of an open signature help.
These bindings take that over; plain Up / Down still do it.

## Search

The editor has a built-in search panel. Press `Ctrl-F` (Windows/Linux) or
`Cmd-F` (macOS) while the editor is focused to open it. `Enter` jumps to the
next match, `Shift+Enter` to the previous one, `Escape` closes the panel.

`Alt-R` (Windows/Linux) or `Cmd-Option-R` (macOS), like the last toggle in the
search field, reads the query as a regular expression in the syntax of the
[`regex`](https://docs.rs/regex) crate. This is off by default. `^` and `$`
match at every line unless the pattern sets other flags, and matches of no characters are left out. A pattern that
is not valid matches nothing and marks the field.

With this on, the replacement can refer to the capture groups of the match:
`$1` or `${1}`, `$name`, `$0` for the whole match, and `$$` for a dollar sign.
A group that is not in the match inserts nothing. `$1st` is group 1 and then
`st`; a number ends at the last digit that still names a group, so in a pattern
with two groups `$12` is group 1 and then `2`. A literal search inserts the
replacement exactly as typed.

```rust
// Open the find panel programmatically
editor.update(cx, |state, cx| {
    state.open_search(false, cx);
});

// Close it
editor.update(cx, |state, cx| {
    state.close_search(cx);
});
```

Search is enabled by default for `Editor`. To disable it:

```rust
editor.update(cx, |state, cx| {
    state.set_searchable(false, cx);
});
```

A read-only editor can still be searched — the replace UI is hidden
automatically.

### Custom search UI

The search engine is usable without the panel, so an application can draw
its own search bar on top of the editor's matching, highlighting, scrolling
and replacing. `set_search_query` starts a search; the editor highlights the
matches until `close_search`. An editor that is not `searchable` never opens
the built-in panel and leaves `Ctrl-F` / `Cmd-F` to its ancestors, so the
application can bind the shortcut to its own search field.

```rust
let editor = cx.new(|cx| EditorState::new(window, cx).searchable(false));

// Search from the application's own field
editor.update(cx, |state, cx| {
    state.set_search_query("needle", true, cx);
});

// Navigate; each call scrolls the match into view
editor.update(cx, |state, cx| {
    state.next_search_match(cx);
    state.previous_search_match(cx);
});

// Describe the matches: "2/5"
let matcher = &editor.read(cx).search_session().matcher;
let label = matcher.label();
let count = matcher.len();
let current = matcher.current(); // None without matches

// Search for a regular expression instead
editor.update(cx, |state, cx| {
    state.set_search_regex(true, cx);
    state.set_search_query(r"fn \w+\(", true, cx);
});

// True while the pattern is not valid, for example half typed
let invalid = editor.read(cx).search_session().matcher.is_invalid();

// Replace, when the editor is editable
editor.update(cx, |state, cx| {
    state.replace_current_search_match("replacement", window, cx);
    state.replace_all_search_matches("replacement", window, cx);
});

// End the search and its highlights
editor.update(cx, |state, cx| {
    state.close_search(cx);
});
```

Take the shortcut on the view that owns the search field:

```rust
use gpui_kit::component::input::Search;

div()
    .on_action(cx.listener(|this: &mut Self, _: &Search, window, cx| {
        this.search.update(cx, |search, cx| search.focus(window, cx));
    }))
    .child(Editor::new(&this.editor))
```

## Selecting occurrences

`SelectNextOccurrence` selects the word at the caret. Each further one adds the
next match of the selected text as another selection, and goes on from the top
after the last match. `SelectAllOccurrences` selects every match at once. Typing
then edits all of them, and Escape goes back to the first selection.

Matches have the same case. A search that starts from a caret takes whole words
only, while text you selected yourself matches anywhere. A match inside a fold
opens it. Both actions work in readonly editors too, and neither changes what the
search panel looks for.

The actions have **no default shortcuts**. Bind them for the editor alone, or
dispatch them to the focused editor from a menu:

```rust
use gpui_kit::component::input::{SelectAllOccurrences, SelectNextOccurrence};

const EDITOR: Option<&str> = Some("Input && mode == editor");

cx.bind_keys([
    #[cfg(target_os = "macos")]
    KeyBinding::new("cmd-d", SelectNextOccurrence, EDITOR),
    #[cfg(target_os = "macos")]
    KeyBinding::new("cmd-shift-l", SelectAllOccurrences, EDITOR),
    #[cfg(not(target_os = "macos"))]
    KeyBinding::new("ctrl-d", SelectNextOccurrence, EDITOR),
    #[cfg(not(target_os = "macos"))]
    KeyBinding::new("ctrl-shift-l", SelectAllOccurrences, EDITOR),
]);
```

## Inlay hints

An `InlayHintProvider` on `Lsp::inlay_hint_provider` shows short labels between
the characters, such as an inferred type or a value while the program runs. It is
the editor's counterpart of the LSP `textDocument/inlayHint` request. The labels
aren't part of the text. This one shows if `ready` is on, in the success color:

```rust
use std::{ops::Range, rc::Rc};

use gpui_kit::{App, Hsla, Result, Task, Window};
use gpui_kit::component::{
    ActiveTheme as _,
    input::{InlayHintProvider, Rope, RopeExt as _},
};
use lsp_types::{InlayHint, InlayHintLabel};

struct Values {
    ready: bool,
}

impl InlayHintProvider for Values {
    fn inlay_hints(
        &self,
        text: &Rope,
        _: Range<usize>,
        _: &mut Window,
        _: &mut App,
    ) -> Task<Result<Vec<InlayHint>>> {
        let hints = text
            .to_string()
            .match_indices("ready")
            .map(|(start, name)| InlayHint {
                position: text.offset_to_position(start + name.len()),
                label: InlayHintLabel::String(self.ready.to_string()),
                kind: None,
                text_edits: None,
                tooltip: None,
                padding_left: Some(true),
                padding_right: None,
                data: Some(self.ready.into()),
            })
            .collect();
        Task::ready(Ok(hints))
    }

    fn inlay_hint_color(&self, hint: &InlayHint, cx: &App) -> Option<Hsla> {
        (hint.data == Some(true.into())).then(|| cx.theme().success)
    }
}

editor.update(cx, |state, _| {
    state.lsp_mut().inlay_hint_provider = Some(Rc::new(Values { ready: true }));
});
```

The editor asks for the hints after an edit and when you call `refresh`. The
columns of their positions count characters, so convert them from a language
server that counts UTF-16 code units.

`inlay_hint_color` is optional. Without it, or when it returns `None`, a hint has
the muted foreground color. A disabled editor dims any color. The editor calls it
while it draws, for every hint of the lines in view, so a redraw is enough to
change a color and the method has to be cheap. It gets the hint as the provider
returned it: the position doesn't follow later edits, and `data` can hold what the
provider needs to tell its hints apart.

## Decorations

```rust
let decorations = editor.update(cx, |state, cx| {
    state.create_decorations_collection(initial_decorations, cx)
});
```

Keep the returned `TextDecorationCollection` to update or clear that owner's
text styles. Ranges follow edits; dropping the handle does not remove decorations.

### Geometric range decorations

Use a separate `RangeDecorationCollection` for continuous fills or one-logical-pixel
frames. These are paint-only annotations: they do not reserve inline space, add
widgets, intercept pointer events, or change keyboard focus.

```rust
use gpui_kit::component::input::{RangeDecoration, RangeDecorationStyle};

let review_ranges = editor.update(cx, |state, cx| {
    state.create_range_decorations_collection(
        vec![
            RangeDecoration::new(0..8).with_style(RangeDecorationStyle::Fill),
            RangeDecoration::new(12..24), // Frame is the default.
        ],
        cx,
    )
});

review_ranges.set(vec![RangeDecoration::new(4..16)], cx);
review_ranges.append(vec![RangeDecoration::new(20..28)], cx);
let tracked_ranges = review_ranges.get_ranges(cx);
review_ranges.clear(cx);   // Keep the collection available for reuse.
review_ranges.dispose(cx); // Invalidate this handle and all its clones.
```

Each collection owns only its own entries, so separate extensions cannot overwrite
one another. Dropping a handle leaves its collection in the editor; `dispose`
releases it permanently. Calls on disposed collections or a dropped editor are
no-ops. Individual decorations do not require an ID.

Ranges are half-open UTF-8 **byte offsets**, not character indices or line numbers.
Start/end offsets are clipped outward to valid character boundaries; empty,
reversed, and entirely out-of-document ranges are discarded. Both text and
geometric decorations share these tracking rules:

- Inserting at either edge does not grow the range; inserting inside it does.
- Replacements clip overlapping anchors to the replaced span; deleting an entire
  range removes the decoration.
- Undo/redo, `set_value`, and `replace_all` (including formatting) apply the same
  edit transforms. Annotations are **not** snapshots in undo history: undoing a
  deletion does not resurrect a removed decoration, and undoing a replacement
  does not recover its former interior anchors. Reset the collection from your
  semantic source when that distinction matters.
- Folding changes only visual projection. Hidden-only ranges are not painted;
  visible portions remain clipped to the viewport and follow soft-wrapped glyphs.

Fills paint behind frames, and both sit below the selection and glyphs. Within
one style, later collections/items paint over earlier ones. Without `with_color`,
frames use the editor foreground and fills use that color at 12% opacity, so the
fallback follows theme changes. An explicit color is owned by the application.

Visible-range queries use an interval index and skip folded buffer spans; they
do not scan every decoration per frame. Setting/appending entries rebuilds that
collection's index; edits update affected collections linearly without re-sorting.
The Editor showcase's **Decorations** tab demonstrates both collection types.

### Gutter and overview ruler decorations

Use these collections to mark whole lines outside the text, such as lines that a
version-control diff added, modified, or deleted. A `GutterDecorationCollection`
draws in a strip at the outer edge of the gutter, before the line numbers;
`gutter_order` can move it, as `GutterColumn::Decorations`. An
`OverviewRulerDecorationCollection`
draws on the vertical scrollbar track. Monaco calls this track the overview ruler.
Create one collection for each surface you want to use.

```rust
use gpui_kit::component::input::{
    GutterDecoration, OverviewRulerDecoration, OverviewRulerLane,
};

let style = &cx.theme().highlight_theme.style;
let (added, deleted) = (style.status.created(cx), style.status.deleted(cx));

let gutter = editor.update(cx, |state, cx| {
    state.create_gutter_decorations_collection(
        vec![
            GutterDecoration::new(10..42).with_color(added), // Marks every line touched by the range.
            GutterDecoration::new(60..60).with_color(deleted), // Marks the boundary above the line that starts at 60.
        ],
        cx,
    )
});
let ruler = editor.update(cx, |state, cx| {
    state.create_overview_ruler_decorations_collection(
        vec![
            OverviewRulerDecoration::new(10..42)
                .with_lane(OverviewRulerLane::Left)
                .with_color(added.opacity(0.6)),
        ],
        cx,
    )
});
```

- Use a non-empty range to mark every line it touches, like Monaco's
  `isWholeLine`. A range that ends at a line start does not mark that line. Use an
  **empty** range to mark a line boundary, such as where lines were deleted. When
  the range is at the start of a line, the mark appears above that line. Otherwise
  it appears below the line. In a document without a final newline, `text.len()`
  marks below the last line. The gutter draws a bar for a non-empty range and a
  pill for a boundary.
- These collections keep empty ranges; text and geometric collections discard them.
  Text inserted at an empty range goes after the range. If an edit empties a range,
  the collection keeps it as a boundary. Use the same handles and
  `set`/`append`/`clear`/`dispose` methods as the other decoration collections.
  Recompute the decorations and call `set` on the whole collection. Edit tracking
  keeps the marks on their lines between updates.
- The gutter reserves its strip while any gutter collection exists, including an
  empty collection. This keeps the text from shifting as marks change. The strip is
  3 px wide by default. Set its width with `gutter_decorations_width` or
  `set_gutter_decorations_width`. If a range starts inside a fold, the gutter draws
  a bar on the fold's row and marks the rest of the range after the fold as usual.
  `with_folded_color` sets the color of the bar on the fold's row.
- The overview ruler has four lanes. `Left`, `Center` (the default), and `Right`
  each use one third of the track. `Full` uses the whole track. By convention, use
  `Left` for version-control changes, `Center` for search results, and `Right` for
  diagnostics. A mark's position on the track is proportional to its lines' position
  in the document, and each mark is at least 6 px tall. Touching marks with the same color in the same lane merge.
- The marks draw under the scrollbar, whether it is Base's scrollbar or one supplied
  with `set_scrollbar_renderer`. They remain visible while the thumb fades.
  With `scrollbar_placement` on the left, the track and its marks move to the left
  edge; a supplied scrollbar reads the placement from `EditorScrollbarContext::placement`.
- Without `with_color`, both collections use the editor foreground color. For
  version-control colors, read the highlight theme's Zed status keys `created`,
  `modified`, and `deleted` with `status.created(cx)`, `status.modified(cx)`, and
  `status.deleted(cx)`. If a key is missing, these methods use `success`,
  `warning`, and `error`.

### Line decorations

A `LineDecorationCollection` paints whole rows: a background band across a row, an
icon in its gutter, or both. Its entries come from a `LineDecorationProvider`, which
the editor asks about the visible buffer rows on every frame it paints.

```rust
use std::{ops::Range, rc::Rc};

use gpui_kit::App;
use gpui_kit::component::{
    ActiveTheme as _, IconName, IconNamed as _,
    input::{LineDecoration, LineDecorationProvider},
};

/// Zero-based buffer rows, sorted.
struct AddedRows(Vec<usize>);

impl LineDecorationProvider for AddedRows {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let start = self.0.partition_point(|&row| row < rows.start);
        let end = self.0.partition_point(|&row| row < rows.end);
        self.0[start..end]
            .iter()
            .map(|&row| {
                LineDecoration::new(row)
                    .with_background(cx.theme().success.opacity(0.16))
                    .with_gutter_icon(IconName::Plus.path(), cx.theme().success)
            })
            .collect()
    }

    fn has_gutter_icons(&self) -> bool {
        true
    }
}

let added = editor.update(cx, |state, cx| {
    state.create_line_decorations_collection(Rc::new(AddedRows(vec![2, 3, 7])), cx)
});

added.set_provider(Rc::new(AddedRows(vec![4])), cx); // The next frame asks this one.
added.clear(cx);   // Stop painting, keep the collection available for reuse.
added.dispose(cx); // Invalidate this handle and all its clones.
```

Because the provider is asked again on every frame, it owns its rows: the editor does
not move them across edits or clear them when the text is replaced, and it ignores
decorations outside the rows it asked about. Keep the answer cheap by indexing your
data by row, and read colors from `cx` when asked so they follow theme changes.
Collections are independent, like the other decoration collections; later ones paint
over earlier ones.

A background spans the whole row, gutter included, across all of its soft-wrapped
lines, under the active line, indent guides, selection and text.

A gutter icon is the SVG asset at the path given to `with_gutter_icon`, painted in
the given color in a square of 60% of the line height, centred on its row, so icons
follow both interface zoom and an editor-specific `.text_size(...)`. It stands in a
column of its own, `GutterColumn::Icons`, shown only while line numbers are, with a
gap of 20% of the line height toward them. In the default order the column is on
the outer side of the line numbers; `gutter_order` can move it nearer the text, as
IntelliJ IDEA places its markers. The column is reserved only for a provider that
returns `true` from `has_gutter_icons`, and then on every row, so the gutter keeps
its width as rows with an icon scroll in and out of view and an editor that uses
only backgrounds lays out as one without line decorations. The gutter icons of
other providers are not painted.

Neither a background nor a gutter icon affects hit testing or focus, and neither
has a pointer or keyboard action.

`EditorState::row_bounds(row)` returns the band a row occupies in window coordinates,
where it is painted: below a multi-line inline completion, rows move down with the
text. It returns `None` while the row is not laid out. The **Decorations** tab of the Editor showcase
tints its last two rows with a provider.

`EditorState::hit_test(position)` tells what a point in window coordinates is over, as
last painted: the text, at the offset a click there places the caret at, or the gutter,
in one of its `GutterColumn`s or, in its margin, in none. Either way `row` is the buffer
row beside the point and `spacer` whether the point is on one of that row's spacer rows.
In the gutter `row` is `None` above the first row and below the last. It returns `None`
before the first paint and outside the editor, and does not change what the editor does
with a click, so an application can act on a press on a gutter icon or a line number
itself.

```rust
use gpui_kit::component::input::{GutterColumn, InputHitArea};

if let Some(hit) = editor.read(cx).hit_test(event.position) {
    match hit.area {
        InputHitArea::Gutter { column: Some(GutterColumn::Icons), .. } if !hit.spacer => {
            // The gutter icon of buffer row `hit.row`.
        }
        InputHitArea::Text { offset, .. } => { /* the text, at `offset` */ }
        _ => {}
    }
}
```

A custom context menu reads `context_menu_hit()`, what `hit_test` told at the
right-click that opened it, to offer items for a line number, and
`default_context_menu` adds the built-in items after its own.

```rust
use gpui_kit::component::input::{GutterColumn, InputHit, InputHitArea, default_context_menu};

let state = editor.clone();
Editor::new(&editor).context_menu(move |menu, _, cx| {
    let state = state.read(cx);
    let menu = match state.context_menu_hit() {
        Some(InputHit {
            area: InputHitArea::Gutter { column: Some(GutterColumn::LineNumbers), .. },
            row: Some(row),
            ..
        }) => menu.menu(format!("Copy line {}", row + 1), Box::new(CopyLine)).separator(),
        _ => menu,
    };
    default_context_menu(menu, state.context_menu_capabilities())
})
```

`EditorState::display_map()` returns `&DisplayMap`, a read-only reference to the
editor-owned text projection. `DisplayMap`, `BufferPoint`, and `DisplayPoint` are
available from both `gpui_kit::base::input` and `gpui_kit::component::input`.
The editor state owns updates; applications can query the map to build custom
minimaps, synchronized views, or buffer/display coordinate conversions.

```rust
use gpui_kit::base::input::BufferPoint;

let state = editor.read(cx);
let map = state.display_map();
let count = map.display_row_count();
let rows = map.buffer_line_to_display_row_range(0); // None for a folded line
let display = map.buffer_pos_to_display_pos(BufferPoint::new(0, 0));
let buffer = map.display_pos_to_buffer_pos(display);
let version = map.version();
```

The map covers the whole prepared text, including lines outside the viewport.
Wrapping follows the latest prepared layout parameters; before text preparation,
the map has no display rows. `map.version()` changes on edits, rewrapping,
fold and spacer changes. Compare versions on the same map to invalidate cached queries;
scrolling does not change the version.

The map excludes inline completion ghost lines. Display row indices multiplied
by the line height describe text projection positions, not necessarily painted
positions: multi-line inline completion shifts later text down without changing
the map or its version. Use `row_bounds` for actual geometry of visible lines.

Buffer and display indices are zero-based. A buffer line hidden by a fold has
no display-row range (`None`); use the coordinate conversion methods for
buffer/display positions.

### Spacers

A `Spacer` is a run of blank rows above or below a buffer line. It holds no text: it has
no line number, the caret steps over it, a click on it lands on the row of text beside
it, and line decorations, selections, search matches and inline colors pass it by. Its
rows are display rows like any other, so the scroll height, scrolling to a line and
`row_bounds` count them. Two editors shown side by side pad their shorter lines with
spacers, so that lines paired across them start level however each one wraps, as a
side-by-side diff does.

```rust
use std::{ops::Range, rc::Rc};

use gpui_kit::{App, WeakEntity};
use gpui_kit::component::input::{EditorState, Spacer, SpacerProvider};

/// Pads each line with the rows by which the same line of `other` wraps taller.
struct Level {
    this: WeakEntity<EditorState>,
    other: WeakEntity<EditorState>,
}

impl SpacerProvider for Level {
    fn spacers(&self, lines: Range<usize>, cx: &App) -> Vec<Spacer> {
        let (Some(this), Some(other)) = (self.this.upgrade(), self.other.upgrade()) else {
            return Vec::new();
        };
        let rows = |editor: &EditorState, line| {
            editor
                .display_map()
                .buffer_line_to_display_row_range(line)
                .map_or(0, |rows| rows.len())
        };
        let (this, other) = (this.read(cx), other.read(cx));
        lines
            .filter_map(|line| {
                let (own, theirs) = (rows(this, line), rows(other, line));
                (theirs > own).then(|| Spacer::below(line, theirs - own))
            })
            .collect()
    }
}

let level = Rc::new(Level {
    this: left.downgrade(),
    other: right.downgrade(),
});
left.update(cx, |state, cx| state.set_spacer_provider(Some(level), cx));
```

Unlike line decorations, spacers move every row below them, so the editor asks for those
of every line at once and keeps the answer: when the provider is set, after an edit,
after the text is wrapped again or a fold changes, and when `refresh_spacers` is called.
It asks during layout, once the text is wrapped to the editor's width, and outside any
update of the editor, so the provider may read this editor and others. When the answer
depends on another editor's rows, call `refresh_spacers` when that editor's
`display_map().version()` changes. `Spacer::above(0, rows)` pads the top of the text, and
`with_background` fills the rows, gutter included. A spacer on a line hidden by a fold,
or past the last line, is not shown.

In the display map, spacer rows are display rows: `display_row_count()` counts them,
`buffer_line_to_display_row_range(line)` holds only the rows of the line's text,
`display_row_to_buffer_line(row)` reads a spacer row as the line it stands beside, and
`is_spacer_row(row)` tells a spacer row from a row of text. `version()` changes when the
spacers do, so a cache of rows stays valid; a provider answering with the spacers already
shown leaves it unchanged, so refreshing on a version change settles.

## Value and events

```rust
let source = editor.read(cx).value();

editor.update(cx, |state, cx| {
    state.set_value(new_source, window, cx);
});

cx.subscribe(&editor, |this, state, event: &InputEvent, cx| {
    if matches!(event, InputEvent::Change) {
        this.source = state.read(cx).value();
        cx.notify();
    }
});
```

For incremental synchronization, subscribe to `InputEditsEvent`. Each event
carries its own ordered edits and the document after each edit, even when several changes are
queued together. `set_value` is silent and does not emit either event.

To preserve selection direction across editor views, save `selected_range()`
and `is_selection_reversed()` together. Restore them with
`set_selected_range_with_direction(range, reversed, cx)`. The range uses UTF-8
byte offsets; `set_selected_range` continues to treat an empty range as a caret.

With multiple cursors, save `selections()` instead and restore it with
`set_selections(selections, cx)`. Each entry pairs a range with whether it is
reversed, and the active selection comes first.

## Sizing to content

`display_map().wrap_row_count()` is the number of rows the text takes once soft
wrapped, so a read-only editor can be sized to its content. Layout counts them
on the first frame. To know the count before that, call `prewrap` with the font,
font size and text-area width after setting the value:

```rust
use gpui_kit::component::ActiveTheme as _;

let editor = cx.new(|cx| {
    let mut state = EditorState::new(window, cx)
        .line_number(false)
        .default_value(snippet);
    let mut font = window.text_style().font();
    font.family = cx.theme().mono_font_family.clone();
    state.prewrap(font, cx.theme().mono_font_size, width, cx);
    state
});
let rows = editor.read(cx).display_map().wrap_row_count();
```

`width` is the editor's width less its padding, and less the line-number gutter
when line numbers are shown. Folded rows are still counted.
The font and font size must match the editor's actual text style. This example
uses its theme defaults; if you customize the editor's font or font size, pass
the same values to `prewrap`.

## Font

The editor paints its code in the theme's monospace font — `mono_font_family` at
`mono_font_size` — with rows 1.5 times the font size. That is only the default:
a text style set on the editor refines over it, and the row height follows the
size. Unless gutter typography is specified separately, line numbers follow
the body font and size too. The theme's platform default (`Menlo`, `Consolas`, `DejaVu Sans
Mono`) is checked against the installed fonts when the theme loads and swapped
for an installed monospace font, or `.SystemUIFont`, when it is missing; a
family you set yourself is used as-is.

```rust
Editor::new(&editor).text_sm()

Editor::new(&editor)
    .font_family("JetBrains Mono")
    .text_size(px(15.))
```

These are the ordinary [`Styled`](https://docs.rs/gpui/latest/gpui/trait.Styled.html)
methods every element has, so `font_weight` and `line_height` work the same way.

### Line-number style

Set line-number presentation on each `Editor`, specifying only the properties
that need to differ from its inherited defaults:

```rust
use gpui_kit::{px, rems, component::{ActiveTheme as _, input::{Editor, GutterStyle}}};

// Use rems so spacing and typography scale together with interface zoom.
Editor::new(&editor).gutter_style(
    GutterStyle::default()
        .with_gap(rems(0.75))
        .with_line_number_color(cx.theme().muted_foreground)
        .with_active_line_number_color(cx.theme().foreground)
        .with_line_number_font_family("JetBrains Mono")
        .with_line_number_font_size(rems(0.875)),
);

// Use pixels when the gutter must keep fixed logical-pixel dimensions.
// These values do not scale with UI zoom.
// GPUI resolves AbsoluteLength directly; the gutter adds no scaling logic.
Editor::new(&editor).gutter_style(
    GutterStyle::default()
        .with_gap(px(12.))
        .with_line_number_font_size(px(14.)),
)
```

Unspecified properties use the existing editor defaults: a fixed 6px gap,
the editor's muted/normal foreground for
normal/current line numbers, and the body font and size. Explicit transparent
colors are preserved. The gap separates the number/folding lane from the body,
but remains part of the gutter: `editor.gutter.background` covers the gap too.
Line-number typography controls both measurement and painting without changing
body typography or row height.

`with_gap` and `with_line_number_font_size` accept `impl Into<AbsoluteLength>`,
the same GPUI length type used for font sizes. `rems(...)` follows the window's
current rem size; `px(...)` stays fixed. `rems(0.75)` matches `gap_3()` and resolves
to 18px when the window's rem size is 24px. Readers return the configured
`AbsoluteLength`, preserving its unit. Unspecified line-number typography
inherits the body style directly. Use `text_size(rems(...))` or helpers such as
`text_sm()` for body text that follows interface zoom.

`GutterStyle` readers use property names, such as `gap()` and `line_number_color()`.
Omitting `gutter_style` on a later render restores the inherited defaults.
`GutterStyle` belongs to Component and is never stored in Base's editor state.
Component measures the lane and shapes visible line numbers for each frame;
Base uses those results for placement, wrapping, scrolling, and pointer mapping.
Base-only applications can supply computed geometry and shaped labels through
`Editor::with_line_number_renderer` and `EditorLineNumberRenderer`.

Line numbers are right-aligned before the folding controls. Their lane reserves
the widest digit in the configured font for each supported
position, with a minimum of three positions and a maximum of seven.

## Sizes

When an Editor shares a form with Input and Textarea, apply the same `Sizable`
size tier to coordinate their padding and density. This keeps their presentation
consistent while the editor retains its independently configured code font.

```rust
Editor::new(&editor).large()
Editor::new(&editor) // medium (default)
Editor::new(&editor).xsmall()
```

Unlike `Textarea`, the size changes only the padding around the code, not the
font size (see [Font](#font)). `xsmall` leaves no padding above and below the
code.

## Appearance

```rust
Editor::new(&editor)
    .h(px(480.))
    .bordered(true)
    .disabled(false)
    .readonly(false)
    .aria_label("Rust source")
```

Use `readonly` to preview a file without allowing changes. Unlike `disabled`,
a read-only editor keeps the normal appearance and still can be focused,
selected, copied and searched, it only rejects the changes made by the user.
The programmatic APIs such as `set_value` keep working.

```rust
Editor::new(&editor).readonly(true)
```

Editor focus does not add the single-line Input focus-border treatment. The
gutter, current-line background, and scrollbars are painted as one aligned
editor surface.

Input-only adornments such as `prefix`, `suffix`, mask toggle, and clear button
are intentionally absent. Compose toolbars and actions around `Editor`.
