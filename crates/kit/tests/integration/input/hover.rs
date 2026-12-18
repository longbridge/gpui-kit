//! Keyboard hover: `ShowHover` opens the editor's hover popover at the caret,
//! and Escape, editing, caret moves and late answers behave as they do for
//! the other editor overlays.

use std::{
    cell::RefCell,
    future::poll_fn,
    ops::Range,
    rc::Rc,
    task::{Poll, Waker},
};

use gpui_kit::{
    App, AppContext, Context, Entity, Result, Task, TestAppContext, Window, WindowHandle,
    component::input::{Editor, EditorState, HoverProvider, Input, InputState, Rope, ShowHover},
    div,
    prelude::*,
    px, size,
    test::TestWindowExt,
};
use lsp_types::{Hover, HoverContents, MarkedString};

use crate::common;

#[derive(Default)]
struct Docs {
    requests: RefCell<Vec<usize>>,
    deferred: bool,
    text: Option<String>,
    pending: RefCell<Vec<Rc<RefCell<Pending>>>>,
}

#[derive(Default)]
struct Pending {
    response: Option<Result<Option<Hover>>>,
    waker: Option<Waker>,
}

fn docs(text: &str) -> Hover {
    Hover {
        contents: HoverContents::Scalar(MarkedString::String(text.into())),
        range: None,
    }
}

impl Docs {
    fn respond(&self, index: usize) {
        let pending = self.pending.borrow()[index].clone();
        let mut pending = pending.borrow_mut();
        pending.response = Some(Ok(Some(docs("late docs"))));
        if let Some(waker) = pending.waker.take() {
            waker.wake();
        }
    }
}

impl HoverProvider for Docs {
    fn hover(
        &self,
        _: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<Hover>>> {
        self.requests.borrow_mut().push(offset);
        if !self.deferred {
            return Task::ready(Ok(Some(docs(self.text.as_deref().unwrap_or("docs")))));
        }
        let pending = Rc::new(RefCell::new(Pending::default()));
        self.pending.borrow_mut().push(pending.clone());
        cx.spawn(async move |_| {
            poll_fn(move |cx| {
                let mut pending = pending.borrow_mut();
                match pending.response.take() {
                    Some(response) => Poll::Ready(response),
                    None => {
                        pending.waker = Some(cx.waker().clone());
                        Poll::Pending
                    }
                }
            })
            .await
        })
    }
}

struct HoverEditor {
    state: Entity<EditorState>,
    other: Entity<InputState>,
}

impl Render for HoverEditor {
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
    provider: Rc<Docs>,
}

const TEXT: &str = "let value = 1";
/// The caret sits inside `value`, which spans 4..9.
const CARET: usize = 6;
const WORD: Range<usize> = 4..9;

impl Fixture {
    fn new(cx: &mut TestAppContext, provider: Option<Docs>) -> Self {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            cx.bind_keys([gpui_kit::KeyBinding::new(
                "ctrl-alt-h",
                ShowHover,
                Some("Input && mode == editor"),
            )])
        });
        let provider = provider.map(Rc::new);
        let (handle, view) = common::open_window(cx, Some(size(px(800.), px(480.))), {
            let provider = provider.clone();
            move |window, cx| {
                cx.new(|cx| HoverEditor {
                    other: cx.new(|cx| InputState::new(window, cx)),
                    state: cx.new(|cx| {
                        let mut state = EditorState::new(window, cx).language("plaintext");
                        state.set_value(TEXT, window, cx);
                        if let Some(provider) = provider {
                            state.lsp_mut().hover_provider = Some(provider);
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
            provider: provider.unwrap_or_default(),
        };
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(("input", fixture.state.entity_id()), cx);
        })
        .unwrap();
        fixture.settle(cx);
        fixture
            .state
            .update(cx, |state, cx| state.set_selected_range(CARET..CARET, cx));
        fixture.settle(cx);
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

    fn hover_range(&self, cx: &mut TestAppContext) -> Option<Range<usize>> {
        self.state.read_with(cx, |state, _| {
            state
                .hover_popover()
                .map(|popover| popover.symbol_range.clone())
        })
    }

    fn popover_painted(&self, cx: &mut TestAppContext) -> bool {
        cx.update_window(self.handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("hover-popover-content").is_some()
        })
        .unwrap()
    }

    fn assert_editor(&self, value: &str, cx: &mut TestAppContext) {
        cx.update_window(self.handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let input = window.find(("input", self.state.entity_id()));
            assert_eq!(input.value(), Some(value));
            assert_eq!(input.focused(), Some(true));
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn show_hover_opens_the_popover_for_the_word_at_the_caret(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, Some(Docs::default()));
    assert_eq!(fixture.hover_range(cx), None);

    fixture.press("ctrl-alt-h", cx);

    assert_eq!(*fixture.provider.requests.borrow(), vec![CARET]);
    assert_eq!(fixture.hover_range(cx), Some(WORD));
    assert!(fixture.popover_painted(cx));
    fixture.assert_editor(TEXT, cx);

    // Asking again for the same symbol keeps the open popover.
    fixture.press("ctrl-alt-h", cx);
    assert_eq!(fixture.provider.requests.borrow().len(), 1);
    assert_eq!(fixture.hover_range(cx), Some(WORD));
}

#[gpui_kit::test]
fn show_hover_from_a_command_focuses_the_editor(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, Some(Docs::default()));
    cx.update_window(fixture.handle.into(), |_, window, cx| {
        window.click("other", cx);
    })
    .unwrap();
    fixture.settle(cx);

    cx.update_window(fixture.handle.into(), |_, window, cx| {
        fixture
            .state
            .update(cx, |state, cx| state.show_hover(window, cx));
    })
    .unwrap();
    fixture.settle(cx);

    assert_eq!(fixture.hover_range(cx), Some(WORD));
    fixture.assert_editor(TEXT, cx);
}

#[gpui_kit::test]
fn escape_closes_the_hover_and_keeps_text_and_focus(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, Some(Docs::default()));
    fixture.press("ctrl-alt-h", cx);
    assert_eq!(fixture.hover_range(cx), Some(WORD));

    fixture.press("escape", cx);

    assert_eq!(fixture.hover_range(cx), None);
    assert!(!fixture.popover_painted(cx));
    fixture.assert_editor(TEXT, cx);
}

#[gpui_kit::test]
fn typing_or_moving_the_caret_closes_the_hover(cx: &mut TestAppContext) {
    for typing in [true, false] {
        let fixture = Fixture::new(cx, Some(Docs::default()));
        fixture.press("ctrl-alt-h", cx);
        assert_eq!(fixture.hover_range(cx), Some(WORD));

        if typing {
            fixture.input("x", cx);
            fixture.assert_editor("let vaxlue = 1", cx);
        } else {
            fixture.press("left", cx);
            fixture.assert_editor(TEXT, cx);
        }

        assert_eq!(fixture.hover_range(cx), None, "typing: {typing}");
        assert!(!fixture.popover_painted(cx), "typing: {typing}");
    }
}

#[gpui_kit::test]
fn a_late_answer_does_not_open_after_the_caret_moved(cx: &mut TestAppContext) {
    let fixture = Fixture::new(
        cx,
        Some(Docs {
            deferred: true,
            ..Default::default()
        }),
    );
    fixture.press("ctrl-alt-h", cx);
    assert_eq!(*fixture.provider.requests.borrow(), vec![CARET]);
    fixture.press("left", cx);
    fixture.press("right", cx);

    fixture.provider.respond(0);
    fixture.settle(cx);

    assert_eq!(fixture.hover_range(cx), None);
}

#[gpui_kit::test]
fn show_hover_without_a_provider_does_nothing(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, None);
    fixture.press("ctrl-alt-h", cx);
    assert_eq!(fixture.hover_range(cx), None);
    fixture.assert_editor(TEXT, cx);
}

fn popover_width(fixture: &Fixture, cx: &mut TestAppContext) -> f32 {
    fixture.press("ctrl-alt-h", cx);
    cx.update_window(fixture.handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let width = window.find("hover-popover-content").bounds().size.width;
        f32::from(width / window.rem_size())
    })
    .unwrap()
}

#[gpui_kit::test]
fn a_short_hover_shrinks_to_its_text(cx: &mut TestAppContext) {
    let text = "docs";
    let fixture = Fixture::new(
        cx,
        Some(Docs {
            text: Some(text.into()),
            ..Default::default()
        }),
    );
    let width = popover_width(&fixture, cx);
    assert!(width < 16., "short hover is {width}rem wide");
}

#[gpui_kit::test]
fn a_long_hover_wraps_at_the_readable_width(cx: &mut TestAppContext) {
    let text = "word ".repeat(200);
    let fixture = Fixture::new(
        cx,
        Some(Docs {
            text: Some(text.clone()),
            ..Default::default()
        }),
    );
    let width = popover_width(&fixture, cx);
    assert!((width - 32.).abs() < 0.01, "long hover is {width}rem wide");
}

/// An open popover lays out outside the editor row, so the row's gap does not
/// narrow the text area while it is shown (#4858).
#[gpui_kit::test]
fn an_open_hover_keeps_the_text_area_width(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, Some(Docs::default()));
    let width = |cx: &mut TestAppContext| {
        fixture
            .state
            .read_with(cx, |state, _| state.input_bounds().size.width)
    };
    let before = width(cx);

    fixture.press("ctrl-alt-h", cx);
    assert!(fixture.popover_painted(cx));

    assert_eq!(width(cx), before);
}
