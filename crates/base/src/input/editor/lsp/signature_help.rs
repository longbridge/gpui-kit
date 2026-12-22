use std::rc::Rc;

use anyhow::Result;
use gpui::{AnyWindowHandle, App, AppContext as _, Context, Task, Window};
use lsp_types::{SignatureHelp, SignatureHelpContext, SignatureHelpTriggerKind};
use ropey::Rope;

use crate::input::{
    EditorMode, InputBaseState, SelectNextSignatureHelp, SelectPreviousSignatureHelp,
    ShowSignatureHelp,
};

/// A provider of signature help: the signature of the call the caret is in,
/// shown while its arguments are typed, with the parameter being typed
/// highlighted.
///
/// This is the editor counterpart of the LSP `textDocument/signatureHelp`
/// request. Signature help opens on [`ShowSignatureHelp`], or when text is
/// typed for which [`Self::is_signature_help_trigger`] returns true. While it
/// is open, edits and caret moves ask the provider again, with
/// [`SignatureHelpContext::is_retrigger`] set and the answer on screen in
/// [`SignatureHelpContext::active_signature_help`]. An answer of `None`, or one
/// without signatures, closes it, and so do Escape and losing focus.
///
/// The active signature is shown with its active parameter highlighted. When
/// an answer has several signatures, Down/Up while the help is open or
/// [`SelectNextSignatureHelp`] / [`SelectPreviousSignatureHelp`] switch
/// between them without asking the provider again.
pub trait SignatureHelpProvider {
    /// Fetches the signatures of the call around the byte `offset`.
    ///
    /// textDocument/signatureHelp
    ///
    /// <https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_signatureHelp>
    fn signature_help(
        &self,
        text: &Rope,
        offset: usize,
        context: SignatureHelpContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<SignatureHelp>>>;

    /// Whether typing `new_text` at the byte `offset` should open signature
    /// help, or ask again while it is open, for example `(` or `,`. This is
    /// where a server's `triggerCharacters` and `retriggerCharacters` go.
    ///
    /// This is called on the main thread. The default returns `false`: until a
    /// provider opts in, signature help opens only from [`ShowSignatureHelp`].
    fn is_signature_help_trigger(&self, _offset: usize, _new_text: &str, _cx: &mut App) -> bool {
        false
    }
}

/// The signature help of an editor: the answer on screen, and the requests
/// that keep it in step with the call being typed.
pub(crate) struct SignatureHelpSession {
    /// The provider's last answer, shown while it is `Some`.
    help: Option<Rc<SignatureHelp>>,
    /// The window the session was opened in, while it is open or opening.
    ///
    /// Edits and caret moves refresh the session from paths that have no
    /// window at hand; they reach it through this.
    window: Option<AnyWindowHandle>,
    /// Asks again once the edit or caret move that scheduled it is done.
    refresh_task: Task<()>,
    /// The request whose answer replaces `help`.
    request_task: Task<()>,
}

impl Default for SignatureHelpSession {
    fn default() -> Self {
        Self {
            help: None,
            window: None,
            refresh_task: Task::ready(()),
            request_task: Task::ready(()),
        }
    }
}

impl InputBaseState<EditorMode> {
    pub(crate) fn on_action_show_signature_help(
        &mut self,
        _: &ShowSignatureHelp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_signature_help(window, cx);
    }

    /// Ask the [`SignatureHelpProvider`] about the call around the caret and
    /// open signature help there. Focuses the editor.
    ///
    /// There is no default keybinding; applications can dispatch
    /// [`ShowSignatureHelp`] in the `Input && mode == editor` context or call
    /// this method from a command.
    ///
    /// The request uses the LSP `INVOKED` trigger kind; while signature help is
    /// open it is a retrigger. Disabled editors, editors without a provider and
    /// IME preedit issue no request.
    pub fn show_signature_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled || self.ime_marked_range.is_some() {
            return;
        }
        let Some(provider) = self.extras.lsp.signature_help_provider.clone() else {
            return;
        };

        self.focus(window, cx);
        self.request_signature_help(
            provider,
            SignatureHelpTriggerKind::INVOKED,
            None,
            window,
            cx,
        );
    }

    /// The signature help on screen: the provider's last answer, or `None`
    /// while signature help is closed.
    ///
    /// Each answer is a new `Rc`, so pointer identity tells whether the answer
    /// changed.
    pub fn signature_help(&self) -> Option<Rc<SignatureHelp>> {
        self.extras.signature_help.help.clone()
    }

    /// Select the next signature of the open signature help answer, wrapping
    /// to the first after the last.
    ///
    /// Returns `false` while no help is open or when the answer has fewer than
    /// two signatures.
    pub(crate) fn select_next_signature_help(&mut self, cx: &mut Context<Self>) -> bool {
        self.cycle_signature_help(true, cx)
    }

    /// Select the previous signature of the open signature help answer,
    /// wrapping to the last before the first.
    ///
    /// Returns `false` while no help is open or when the answer has fewer than
    /// two signatures.
    pub(crate) fn select_previous_signature_help(&mut self, cx: &mut Context<Self>) -> bool {
        self.cycle_signature_help(false, cx)
    }

    fn cycle_signature_help(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        let Some(help) = self.extras.signature_help.help.clone() else {
            return false;
        };
        let count = help.signatures.len();
        if count < 2 {
            return false;
        }
        let requested = help.active_signature.unwrap_or(0) as usize;
        let current = if requested < count { requested } else { 0 };
        let next = if forward {
            (current + 1) % count
        } else {
            (current + count - 1) % count
        };
        let mut updated = (*help).clone();
        updated.active_signature = Some(next as u32);
        self.extras.signature_help.help = Some(Rc::new(updated));
        cx.notify();
        true
    }

    pub(crate) fn on_action_select_next_signature_help(
        &mut self,
        _: &SelectNextSignatureHelp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.select_next_signature_help(cx) {
            cx.propagate();
        }
    }

    pub(crate) fn on_action_select_previous_signature_help(
        &mut self,
        _: &SelectPreviousSignatureHelp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.select_previous_signature_help(cx) {
            cx.propagate();
        }
    }

    /// Opens signature help, or asks again while it is open, when the provider
    /// takes the just typed `new_text` for a trigger.
    pub(crate) fn handle_signature_help_trigger(
        &mut self,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(provider) = self.extras.lsp.signature_help_provider.clone() else {
            return;
        };
        // The active caret ends right after the typed text, as for completion.
        let Some(start) = self.cursor().checked_sub(new_text.len()) else {
            return;
        };
        if !provider.is_signature_help_trigger(start, new_text, cx) {
            return;
        }

        // The character right before the caret, which servers match against
        // their trigger characters.
        let trigger_character = new_text.chars().last().map(String::from);
        self.request_signature_help(
            provider,
            SignatureHelpTriggerKind::TRIGGER_CHARACTER,
            trigger_character,
            window,
            cx,
        );
    }

    /// Asks again about the call around the caret, once the edit or caret move
    /// in progress is done. Does nothing while signature help is closed.
    ///
    /// The engine calls this before it applies a change, from paths that have
    /// no window, so the request waits for the next turn of the event loop.
    pub(crate) fn schedule_signature_help_refresh(&mut self, cx: &mut Context<Self>) {
        let Some(window) = self.extras.signature_help.window else {
            return;
        };
        // An answer in flight is about the text and caret before this change.
        self.extras.signature_help.request_task = Task::ready(());
        self.extras.signature_help.refresh_task = cx.spawn(async move |editor, cx| {
            _ = cx.update_window(window, |_, window, cx| {
                editor.update(cx, |editor, cx| editor.refresh_signature_help(window, cx))
            });
        });
    }

    /// Lets Escape close signature help. Returns true when it was on screen,
    /// so the Escape is consumed; a request whose answer has not arrived is
    /// cancelled without consuming it.
    pub(crate) fn escape_signature_help(&mut self, cx: &mut Context<Self>) -> bool {
        let shown = self.extras.signature_help.help.is_some();
        self.dismiss_signature_help(cx);
        shown
    }

    /// Close signature help and cancel its requests.
    pub(crate) fn dismiss_signature_help(&mut self, cx: &mut Context<Self>) {
        self.extras.signature_help.refresh_task = Task::ready(());
        self.extras.signature_help.request_task = Task::ready(());
        self.close_signature_help(cx);
    }

    /// Forget the session without repainting, when the text is replaced wholesale.
    pub(crate) fn reset_signature_help(&mut self) {
        self.extras.signature_help = SignatureHelpSession::default();
    }

    /// A request made now supersedes one scheduled for after the current change.
    fn request_signature_help(
        &mut self,
        provider: Rc<dyn SignatureHelpProvider>,
        trigger_kind: SignatureHelpTriggerKind,
        trigger_character: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extras.signature_help.refresh_task = Task::ready(());
        self.ask_signature_help(provider, trigger_kind, trigger_character, window, cx);
    }

    /// Runs inside the refresh task, so it must leave that task alone.
    fn refresh_signature_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.extras.signature_help.window.is_none() {
            return;
        }
        if !self.focus_handle.is_focused(window) || self.disabled {
            self.close_signature_help(cx);
            return;
        }
        // The preedit is not text yet; committing it is an edit that asks again.
        if self.ime_marked_range.is_some() {
            return;
        }
        let Some(provider) = self.extras.lsp.signature_help_provider.clone() else {
            self.close_signature_help(cx);
            return;
        };
        self.ask_signature_help(
            provider,
            SignatureHelpTriggerKind::CONTENT_CHANGE,
            None,
            window,
            cx,
        );
    }

    fn ask_signature_help(
        &mut self,
        provider: Rc<dyn SignatureHelpProvider>,
        trigger_kind: SignatureHelpTriggerKind,
        trigger_character: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.extras.signature_help.help.as_deref().cloned();
        let context = SignatureHelpContext {
            trigger_kind,
            trigger_character,
            is_retrigger: active.is_some(),
            active_signature_help: active,
        };
        self.extras.signature_help.window = Some(window.window_handle());

        let offset = self.cursor();
        let revision = self.document_revision;
        let task = provider.signature_help(&self.text, offset, context, window, cx);
        self.extras.signature_help.request_task = cx.spawn_in(window, async move |editor, cx| {
            // A failed request answers nothing, which closes signature help.
            let help = task.await.ok().flatten();
            _ = crate::input::update_in_task_window(&editor, cx, |editor, window, cx| {
                if !editor.focus_handle.is_focused(window) || editor.disabled {
                    editor.close_signature_help(cx);
                    return;
                }
                // The change that made this answer stale has asked again.
                if editor.document_revision != revision
                    || editor.cursor() != offset
                    || editor.ime_marked_range.is_some()
                {
                    return;
                }
                editor.apply_signature_help(help, cx);
            });
        });
    }

    /// Runs inside the request task, so it must leave that task alone.
    fn apply_signature_help(&mut self, help: Option<SignatureHelp>, cx: &mut Context<Self>) {
        match help.filter(|help| !help.signatures.is_empty()) {
            Some(help) => {
                self.extras.signature_help.help = Some(Rc::new(help));
                cx.notify();
            }
            None => self.close_signature_help(cx),
        }
    }

    /// Closes signature help but leaves its tasks alone, for the tasks
    /// themselves to call.
    fn close_signature_help(&mut self, cx: &mut Context<Self>) {
        self.extras.signature_help.window = None;
        if self.extras.signature_help.help.take().is_some() {
            cx.notify();
        }
    }
}
