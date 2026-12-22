//! Signature help: the signature of the call being typed, opened by a trigger
//! the provider opts into or by `ShowSignatureHelp`, kept in step with edits
//! and caret moves, and closed by Escape, blur and an empty answer.

use std::{
    cell::RefCell,
    future::poll_fn,
    rc::Rc,
    task::{Poll, Waker},
};

use gpui_kit::{
    App, AppContext, Context, Entity, Result, Task, TestAppContext, Window, WindowHandle,
    component::input::{
        CompletionProvider, Editor, EditorState, Input, InputState, Rope, ShowSignatureHelp,
        SignatureHelpProvider,
    },
    div,
    prelude::*,
    px, size,
    test::TestWindowExt,
};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionResponse, ParameterInformation, ParameterLabel,
    SignatureHelp, SignatureHelpContext, SignatureHelpTriggerKind, SignatureInformation,
};

use crate::common;

/// One request the editor made: the caret, why it asked, and what it said
/// about the answer on screen.
#[derive(Debug, Clone, PartialEq)]
struct Request {
    offset: usize,
    kind: SignatureHelpTriggerKind,
    character: Option<String>,
    retrigger: bool,
    active: Option<u32>,
}

impl Request {
    fn new(offset: usize, kind: SignatureHelpTriggerKind) -> Self {
        Self {
            offset,
            kind,
            character: None,
            retrigger: false,
            active: None,
        }
    }

    fn character(mut self, character: &str) -> Self {
        self.character = Some(character.into());
        self
    }

    /// A retrigger, while the answer for `active` is on screen.
    fn retrigger(mut self, active: u32) -> Self {
        self.retrigger = true;
        self.active = Some(active);
        self
    }
}

/// Knows one function, `draw(x: i32, y: i32)`, and answers for the caret
/// inside its parentheses.
#[derive(Default)]
struct Signatures {
    /// Whether `(` and `,` open it; off is the trait's default.
    triggers: bool,
    deferred: bool,
    /// Add a second signature to every answer, for overload navigation.
    overloads: bool,
    requests: RefCell<Vec<Request>>,
    pending: RefCell<Vec<Rc<RefCell<Pending>>>>,
}

struct Pending {
    answer: Option<SignatureHelp>,
    released: bool,
    waker: Option<Waker>,
}

impl Signatures {
    fn release(&self, index: usize) {
        let pending = self.pending.borrow()[index].clone();
        let mut pending = pending.borrow_mut();
        pending.released = true;
        if let Some(waker) = pending.waker.take() {
            waker.wake();
        }
    }

    fn take_requests(&self) -> Vec<Request> {
        self.requests.take()
    }
}

/// The signature of `draw` when `offset` is inside its parentheses, with the
/// argument the caret is in as the active parameter.
fn draw_signature(text: &str, offset: usize) -> Option<SignatureHelp> {
    let mut depth = 0;
    let mut commas = 0;
    for (ix, ch) in text[..offset].char_indices().rev() {
        match ch {
            ')' => depth += 1,
            '(' if depth > 0 => depth -= 1,
            '(' => {
                if !text[..ix].ends_with("draw") {
                    return None;
                }
                let parameter = |label: &str| ParameterInformation {
                    label: ParameterLabel::Simple(label.into()),
                    documentation: None,
                };
                return Some(SignatureHelp {
                    signatures: vec![SignatureInformation {
                        label: "draw(x: i32, y: i32)".into(),
                        documentation: None,
                        parameters: Some(vec![parameter("x: i32"), parameter("y: i32")]),
                        active_parameter: None,
                    }],
                    active_signature: None,
                    active_parameter: Some(commas),
                });
            }
            ',' if depth == 0 => commas += 1,
            _ => {}
        }
    }
    None
}

impl SignatureHelpProvider for Signatures {
    fn signature_help(
        &self,
        text: &Rope,
        offset: usize,
        context: SignatureHelpContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<SignatureHelp>>> {
        self.requests.borrow_mut().push(Request {
            offset,
            kind: context.trigger_kind,
            character: context.trigger_character,
            retrigger: context.is_retrigger,
            active: context
                .active_signature_help
                .and_then(|help| help.active_parameter),
        });
        let answer = draw_signature(&text.to_string(), offset).map(|mut help| {
            if self.overloads {
                let mut second = help.signatures[0].clone();
                second.label = "draw(x: i32, y: i32, z: i32)".into();
                if let Some(parameters) = second.parameters.as_mut() {
                    parameters.push(ParameterInformation {
                        label: ParameterLabel::Simple("z: i32".into()),
                        documentation: None,
                    });
                }
                help.signatures.push(second);
            }
            help
        });
        if !self.deferred {
            return Task::ready(Ok(answer));
        }
        let pending = Rc::new(RefCell::new(Pending {
            answer,
            released: false,
            waker: None,
        }));
        self.pending.borrow_mut().push(pending.clone());
        cx.spawn(async move |_| {
            poll_fn(move |cx| {
                let mut pending = pending.borrow_mut();
                if pending.released {
                    Poll::Ready(Ok(pending.answer.take()))
                } else {
                    pending.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            })
            .await
        })
    }

    fn is_signature_help_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        self.triggers && (new_text == "(" || new_text == ",")
    }
}

/// Suggests `width` for any letter typed, to put a menu over signature help.
struct Words;

impl CompletionProvider for Words {
    fn completions(
        &self,
        _: &Rope,
        _: usize,
        _: CompletionContext,
        _: &mut Window,
        _: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        Task::ready(Ok(CompletionResponse::Array(vec![CompletionItem {
            label: "width".into(),
            ..Default::default()
        }])))
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        new_text.chars().all(char::is_alphabetic)
    }
}

struct SignatureEditor {
    state: Entity<EditorState>,
    other: Entity<InputState>,
}

impl Render for SignatureEditor {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .flex()
            .flex_col()
            .child(Input::new(&self.other).id("other"))
            .child(Editor::new(&self.state).flex_1())
    }
}

struct Fixture {
    handle: WindowHandle<gpui_kit::base::Root>,
    state: Entity<EditorState>,
    provider: Rc<Signatures>,
}

/// The call is on the third line, so there is room above it.
const TEXT: &str = "one\ntwo\ndraw";
const END: usize = TEXT.len();

impl Fixture {
    fn new(cx: &mut TestAppContext, provider: Signatures, completions: bool) -> Self {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            cx.bind_keys([gpui_kit::KeyBinding::new(
                "ctrl-alt-s",
                ShowSignatureHelp,
                Some("Input && mode == editor"),
            )])
        });
        let provider = Rc::new(provider);
        let (handle, view) = common::open_window(cx, Some(size(px(800.), px(480.))), {
            let provider = provider.clone();
            move |window, cx| {
                cx.new(|cx| SignatureEditor {
                    other: cx.new(|cx| InputState::new(window, cx)),
                    state: cx.new(|cx| {
                        let mut state = EditorState::new(window, cx).language("plaintext");
                        state.set_value(TEXT, window, cx);
                        state.lsp_mut().signature_help_provider = Some(provider);
                        if completions {
                            state.lsp_mut().completion_provider = Some(Rc::new(Words));
                        }
                        state
                    }),
                })
            }
        });
        let state = cx.update(|cx| view.read(cx).state.clone());
        cx.update_window(handle.into(), |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
        let fixture = Self {
            handle,
            state,
            provider,
        };
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(("input", fixture.state.entity_id()), cx);
        })
        .unwrap();
        fixture.settle(cx);
        fixture
            .state
            .update(cx, |state, cx| state.set_selected_range(END..END, cx));
        fixture.settle(cx);
        fixture.provider.take_requests();
        fixture
    }

    fn settle(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update_window(self.handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
    }

    fn press(&self, key: &str, cx: &mut TestAppContext) {
        cx.update_window(self.handle.into(), |_, window, cx| window.press(key, cx))
            .unwrap();
        self.settle(cx);
    }

    fn input(&self, text: &str, cx: &mut TestAppContext) {
        cx.update_window(self.handle.into(), |_, window, cx| window.input(text, cx))
            .unwrap();
        self.settle(cx);
    }

    /// The active parameter of the answer on screen, or `None` when closed.
    fn shown(&self, cx: &mut TestAppContext) -> Option<Option<u32>> {
        self.state.read_with(cx, |state, _| {
            state.signature_help().map(|help| help.active_parameter)
        })
    }

    /// The active signature index of the answer on screen, or `None` when closed.
    fn shown_signature(&self, cx: &mut TestAppContext) -> Option<Option<u32>> {
        self.state.read_with(cx, |state, _| {
            state.signature_help().map(|help| help.active_signature)
        })
    }

    fn popover_painted(&self, cx: &mut TestAppContext) -> bool {
        cx.update_window(self.handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("signature-help-popover").is_some()
        })
        .unwrap()
    }

    fn completion_open(&self, cx: &mut TestAppContext) -> bool {
        self.state
            .read_with(cx, |state, _| state.completion_menu_state().open)
    }

    fn value(&self, cx: &mut TestAppContext) -> String {
        self.state
            .read_with(cx, |state, _| state.value().to_string())
    }

    fn cursor(&self, cx: &mut TestAppContext) -> usize {
        self.state.read_with(cx, |state, _| state.cursor())
    }

    fn assert_focused(&self, cx: &mut TestAppContext) {
        cx.update_window(self.handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let input = window.find(("input", self.state.entity_id()));
            assert_eq!(input.focused(), Some(true));
        })
        .unwrap();
    }
}

fn triggers() -> Signatures {
    Signatures {
        triggers: true,
        ..Default::default()
    }
}

#[gpui_kit::test]
fn a_trigger_opens_signature_help_and_edits_keep_it_in_step(cx: &mut TestAppContext) {
    use SignatureHelpTriggerKind as Kind;
    let fixture = Fixture::new(cx, triggers(), false);
    assert_eq!(fixture.shown(cx), None);

    fixture.input("(", cx);
    assert_eq!(
        fixture.provider.take_requests(),
        vec![Request::new(END + 1, Kind::TRIGGER_CHARACTER).character("(")]
    );
    assert_eq!(fixture.shown(cx), Some(Some(0)));
    assert!(fixture.popover_painted(cx));

    // Typing inside the call asks again, as a retrigger with the answer shown.
    fixture.input("1", cx);
    assert_eq!(
        fixture.provider.take_requests(),
        vec![Request::new(END + 2, Kind::CONTENT_CHANGE).retrigger(0)]
    );
    assert_eq!(fixture.shown(cx), Some(Some(0)));

    // A retrigger character moves on to the next parameter.
    fixture.input(",", cx);
    assert_eq!(
        fixture.provider.take_requests(),
        vec![
            Request::new(END + 3, Kind::TRIGGER_CHARACTER)
                .character(",")
                .retrigger(0)
        ]
    );
    assert_eq!(fixture.shown(cx), Some(Some(1)));

    // Deleting back over the comma follows the caret too.
    fixture.press("backspace", cx);
    assert_eq!(
        fixture.provider.take_requests(),
        vec![Request::new(END + 2, Kind::CONTENT_CHANGE).retrigger(1)]
    );
    assert_eq!(fixture.shown(cx), Some(Some(0)));
    fixture.assert_focused(cx);
}

#[gpui_kit::test]
fn typing_opens_nothing_until_the_provider_opts_in(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, Signatures::default(), false);

    fixture.input("(", cx);
    assert_eq!(fixture.provider.take_requests(), vec![]);
    assert_eq!(fixture.shown(cx), None);
    assert!(!fixture.popover_painted(cx));

    // The command asks for the caret as it is.
    fixture.press("ctrl-alt-s", cx);
    assert_eq!(
        fixture.provider.take_requests(),
        vec![Request::new(END + 1, SignatureHelpTriggerKind::INVOKED)]
    );
    assert_eq!(fixture.shown(cx), Some(Some(0)));
    assert!(fixture.popover_painted(cx));
}

#[gpui_kit::test]
fn show_signature_help_from_a_command_focuses_the_editor(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, Signatures::default(), false);
    fixture.input("(", cx);
    cx.update_window(fixture.handle.into(), |_, window, cx| {
        window.click("other", cx);
    })
    .unwrap();
    fixture.settle(cx);

    cx.update_window(fixture.handle.into(), |_, window, cx| {
        fixture
            .state
            .update(cx, |state, cx| state.show_signature_help(window, cx));
    })
    .unwrap();
    fixture.settle(cx);

    assert_eq!(fixture.shown(cx), Some(Some(0)));
    fixture.assert_focused(cx);
}

#[gpui_kit::test]
fn moving_the_caret_out_of_the_call_closes_signature_help(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, triggers(), false);
    fixture.input("(", cx);
    assert_eq!(fixture.shown(cx), Some(Some(0)));
    fixture.provider.take_requests();

    // The provider has no signature before the parenthesis, which closes it.
    fixture.press("left", cx);
    assert_eq!(
        fixture.provider.take_requests(),
        vec![Request::new(END, SignatureHelpTriggerKind::CONTENT_CHANGE).retrigger(0)]
    );
    assert_eq!(fixture.shown(cx), None);
    assert!(!fixture.popover_painted(cx));

    // Once closed, moving back into the call does not ask again.
    fixture.press("right", cx);
    assert_eq!(fixture.provider.take_requests(), vec![]);
    assert_eq!(fixture.shown(cx), None);
}

#[gpui_kit::test]
fn escape_closes_signature_help_and_keeps_text_and_focus(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, triggers(), false);
    fixture.input("(", cx);
    let typed = fixture.value(cx);
    assert_eq!(fixture.shown(cx), Some(Some(0)));

    fixture.press("escape", cx);

    assert_eq!(fixture.shown(cx), None);
    assert!(!fixture.popover_painted(cx));
    assert_eq!(fixture.value(cx), typed);
    fixture.assert_focused(cx);

    // Closed by Escape, it stays closed while typing on in the call.
    fixture.provider.take_requests();
    fixture.input("1", cx);
    assert_eq!(fixture.provider.take_requests(), vec![]);
    assert_eq!(fixture.shown(cx), None);
}

#[gpui_kit::test]
fn escape_closes_the_completion_menu_before_signature_help(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, triggers(), true);
    fixture.input("(", cx);
    fixture.input("w", cx);
    assert!(fixture.completion_open(cx));
    assert_eq!(fixture.shown(cx), Some(Some(0)));

    fixture.press("escape", cx);
    assert!(!fixture.completion_open(cx));
    assert_eq!(fixture.shown(cx), Some(Some(0)));

    fixture.press("escape", cx);
    assert_eq!(fixture.shown(cx), None);
    fixture.assert_focused(cx);
}

#[gpui_kit::test]
fn losing_focus_closes_signature_help(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, triggers(), false);
    fixture.input("(", cx);
    assert_eq!(fixture.shown(cx), Some(Some(0)));

    cx.update_window(fixture.handle.into(), |_, window, cx| {
        window.click("other", cx);
    })
    .unwrap();
    fixture.settle(cx);

    assert_eq!(fixture.shown(cx), None);
    assert!(!fixture.popover_painted(cx));
}

#[gpui_kit::test]
fn a_late_answer_for_an_old_caret_is_dropped(cx: &mut TestAppContext) {
    let fixture = Fixture::new(
        cx,
        Signatures {
            deferred: true,
            ..Default::default()
        },
        false,
    );
    fixture.input("(1, 2", cx);
    fixture.press("ctrl-alt-s", cx);
    assert_eq!(fixture.provider.take_requests().len(), 1);

    // Moving the caret asks again and cancels the first request.
    fixture.press("left", cx);
    assert_eq!(fixture.provider.take_requests().len(), 1);
    fixture.provider.release(0);
    fixture.settle(cx);
    assert_eq!(fixture.shown(cx), None);

    fixture.provider.release(1);
    fixture.settle(cx);
    assert_eq!(fixture.shown(cx), Some(Some(1)));
}

#[gpui_kit::test]
fn signature_help_opens_above_the_caret(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, triggers(), false);
    fixture.input("(", cx);

    cx.update_window(fixture.handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let popover = window.find("signature-help-popover").bounds();
        let caret = fixture
            .state
            .read(cx)
            .prepaint_caret_geometry()
            .expect("the caret was laid out");
        let caret_top = caret.cursor_bounds().origin.y + caret.scroll_offset().y;
        assert!(
            popover.bottom() <= caret_top,
            "popover {popover:?} caret top {caret_top:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn overload_signatures_can_be_switched_without_asking_again(cx: &mut TestAppContext) {
    let fixture = Fixture::new(
        cx,
        Signatures {
            triggers: true,
            overloads: true,
            ..Default::default()
        },
        false,
    );
    fixture.input("(", cx);
    fixture.provider.take_requests();
    assert_eq!(fixture.shown_signature(cx), Some(None));
    assert!(fixture.popover_painted(cx));
    let cursor = fixture.cursor(cx);

    // Cycling wraps at both ends, locally, without moving the caret.
    fixture.press("up", cx);
    assert_eq!(fixture.shown_signature(cx), Some(Some(1)));
    assert_eq!(fixture.cursor(cx), cursor);
    fixture.press("down", cx);
    assert_eq!(fixture.shown_signature(cx), Some(Some(0)));
    assert_eq!(fixture.cursor(cx), cursor);
    assert!(fixture.provider.take_requests().is_empty());

    // Down/Up switch locally without moving the caret or asking the provider.
    fixture.press("down", cx);
    assert_eq!(fixture.shown_signature(cx), Some(Some(1)));
    assert_eq!(fixture.cursor(cx), cursor);
    assert!(fixture.provider.take_requests().is_empty());
    assert!(fixture.popover_painted(cx));

    fixture.press("up", cx);
    assert_eq!(fixture.shown_signature(cx), Some(Some(0)));
    assert_eq!(fixture.cursor(cx), cursor);
    assert!(fixture.provider.take_requests().is_empty());

    // Alt+Up/Alt+Down dispatch the same actions and also wrap at both ends.
    fixture.press("alt-up", cx);
    assert_eq!(fixture.shown_signature(cx), Some(Some(1)));
    fixture.press("alt-down", cx);
    assert_eq!(fixture.shown_signature(cx), Some(Some(0)));
    fixture.press("alt-down", cx);
    assert_eq!(fixture.shown_signature(cx), Some(Some(1)));
    fixture.press("alt-up", cx);
    assert_eq!(fixture.shown_signature(cx), Some(Some(0)));
    assert_eq!(fixture.cursor(cx), cursor);

    // The popover chevrons dispatch those actions too, wrap around the
    // answers, and keep focus in the editor for the call being typed.
    cx.update_window(fixture.handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("signature-help-next", cx);
    })
    .unwrap();
    fixture.settle(cx);
    assert_eq!(fixture.shown_signature(cx), Some(Some(1)));
    assert!(fixture.provider.take_requests().is_empty());
    fixture.assert_focused(cx);

    cx.update_window(fixture.handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("signature-help-previous", cx);
    })
    .unwrap();
    fixture.settle(cx);
    assert_eq!(fixture.shown_signature(cx), Some(Some(0)));
    fixture.assert_focused(cx);

    cx.update_window(fixture.handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("signature-help-previous", cx);
    })
    .unwrap();
    fixture.settle(cx);
    assert_eq!(fixture.shown_signature(cx), Some(Some(1)));
    fixture.assert_focused(cx);

    // Once closed, Up/Down no longer switch signatures and move the caret.
    fixture.press("escape", cx);
    assert_eq!(fixture.shown_signature(cx), None);
    fixture.press("alt-down", cx);
    assert_eq!(fixture.shown_signature(cx), None);
    fixture.press("up", cx);
    assert_ne!(fixture.cursor(cx), cursor);
    assert_eq!(fixture.shown_signature(cx), None);
}

#[gpui_kit::test]
fn single_signature_leaves_up_and_down_to_caret_movement(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, triggers(), false);
    fixture.input("(", cx);
    assert_eq!(fixture.shown_signature(cx), Some(None));
    let cursor = fixture.cursor(cx);

    fixture.press("up", cx);
    assert_ne!(fixture.cursor(cx), cursor);
    assert_eq!(fixture.shown_signature(cx), None);
    assert!(!fixture.popover_painted(cx));
}

#[gpui_kit::test]
fn show_signature_help_without_a_provider_does_nothing(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, Signatures::default(), false);
    fixture.state.update(cx, |state, _| {
        state.lsp_mut().signature_help_provider = None;
    });
    fixture.input("(", cx);
    fixture.press("ctrl-alt-s", cx);
    assert_eq!(fixture.provider.take_requests(), vec![]);
    assert_eq!(fixture.shown(cx), None);
}
