//! Rename: a field at the symbol takes the new name, which replaces every use
//! in one undo step.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use gpui_kit::{
    App, AppContext, ClipboardItem, Context, ElementInputHandler, Entity, KeyBinding, Result,
    ScrollDelta, Task, TestAppContext, VisualTestContext, Window, WindowHandle,
    base::test_support::texts,
    component::input::{
        Editor, EditorState, FoldRange, Input, InputEvent, InputState, Redo, Rename,
        RenameProvider, Rope, RopeExt as _, Undo,
    },
    div, point,
    prelude::*,
    px, size,
    test::{TestInput, TestWindowExt},
};
use lsp_types::{PrepareRenameResponse, Range, TextEdit};

use crate::common;

const NAME: &str = "größe";
const TEXT: &str = "let größe = \"📏\" + größe\r\nlet x = größe";
/// Right after the last use, at the end of the text.
const CARET: usize = TEXT.len();
const LAST_USE: usize = CARET - NAME.len();
const DELAY: Duration = Duration::from_secs(1);

/// Renames every [`NAME`] of the text, but not to `let`, and to `none` without
/// any edit. Refuses the symbol at the start of the text.
#[derive(Default)]
struct Names {
    /// Answers after [`DELAY`] instead of at once.
    slow: Cell<bool>,
    /// How many slow answers were not dropped before they were ready.
    answered: Rc<Cell<usize>>,
    requests: RefCell<Vec<(usize, String)>>,
}

impl Names {
    fn answer<T: 'static>(&self, answer: Result<T>, cx: &mut App) -> Task<Result<T>> {
        if !self.slow.get() {
            return Task::ready(answer);
        }
        let delay = cx.background_executor().timer(DELAY);
        let answered = self.answered.clone();
        cx.spawn(async move |_| {
            delay.await;
            answered.set(answered.get() + 1);
            answer
        })
    }
}

impl RenameProvider for Names {
    fn rename(
        &self,
        text: &Rope,
        offset: usize,
        new_name: &str,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<TextEdit>>> {
        self.requests.borrow_mut().push((offset, new_name.into()));
        if new_name == "let" {
            return self.answer(Err(std::io::Error::other("`let` is a keyword.").into()), cx);
        }
        let position = |offset| text.offset_to_position(offset);
        let edits = (text.to_string().match_indices(NAME))
            .filter(|_| new_name != "none")
            .map(|(start, name)| Range::new(position(start), position(start + name.len())))
            .map(|range| TextEdit::new(range, new_name.into()))
            .collect();
        self.answer(Ok(edits), cx)
    }

    fn prepare_rename(
        &self,
        _: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<PrepareRenameResponse>>> {
        let word = PrepareRenameResponse::DefaultBehavior {
            default_behavior: true,
        };
        self.answer(Ok((offset > 0).then_some(word)), cx)
    }
}

struct RenameEditor {
    state: Entity<EditorState>,
    other: Entity<InputState>,
    readonly: bool,
}

impl Render for RenameEditor {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The editor takes every paste into it, and none into the field.
        let editor = Editor::new(&self.state).on_paste(|_, _, _| true);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(Input::new(&self.other).id("other"))
            .child(editor.readonly(self.readonly).flex_1())
    }
}

struct Fixture {
    handle: WindowHandle<gpui_kit::base::Root>,
    view: Entity<RenameEditor>,
    state: Entity<EditorState>,
    names: Rc<Names>,
}

impl Fixture {
    fn new(cx: &mut TestAppContext) -> Self {
        cx.update(gpui_kit::init);
        let context = Some("Input && mode == editor");
        cx.update(|cx| cx.bind_keys([KeyBinding::new("f2", Rename, context)]));
        let window_size = Some(size(px(800.), px(480.)));
        let (handle, view) = common::open_window(cx, window_size, |window, cx| {
            cx.new(|cx| RenameEditor {
                state: cx.new(|cx| EditorState::new(window, cx)),
                other: cx.new(|cx| InputState::new(window, cx)),
                readonly: false,
            })
        });
        let fixture = Self {
            handle,
            state: cx.update(|cx| view.read(cx).state.clone()),
            view,
            names: Rc::default(),
        };
        fixture.reset(TEXT, CARET, cx);
        fixture
    }

    /// Runs `update` in the window, then draws what came of it.
    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        update: impl FnOnce(&mut Window, &mut App) -> R,
    ) -> R {
        let window = self.handle.into();
        let result = cx.update_window(window, |_, window, cx| update(window, cx));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
        result.unwrap()
    }

    /// Changes the editor as an application does.
    fn edit(
        &self,
        cx: &mut TestAppContext,
        change: impl FnOnce(&mut EditorState, &mut Window, &mut Context<EditorState>),
    ) {
        self.update(cx, |window, cx| {
            (self.state).update(cx, |state, cx| change(state, window, cx))
        })
    }

    /// The editor with `text`, its provider and the focus, in an active window.
    fn reset(&self, text: &str, caret: usize, cx: &mut TestAppContext) {
        self.view.update(cx, |view, _| view.readonly = false);
        self.edit(cx, |state, window, cx| {
            window.activate_window();
            state.lsp_mut().rename_provider = Some(self.names.clone());
            state.set_value(text, window, cx);
            state.set_selected_range(caret..caret, cx);
            state.focus(window, cx);
        });
    }

    fn press(&self, key: &str, cx: &mut TestAppContext) {
        self.update(cx, |window, cx| window.press(key, cx));
    }

    /// Lets the answers of a slow provider arrive.
    fn wait(&self, cx: &mut TestAppContext) {
        cx.executor().advance_clock(DELAY);
        cx.run_until_parked();
        self.update(cx, |_, _| {});
    }

    /// Opens the field and types `new_name` over the old one.
    fn type_name(&self, new_name: &str, cx: &mut TestAppContext) {
        self.press("f2", cx);
        if self.names.slow.get() {
            self.wait(cx);
        }
        assert!(self.field(cx).is_some());
        self.update(cx, |window, cx| window.input(new_name, cx));
    }

    /// The field, when it is open and has the focus.
    fn field(&self, cx: &mut TestAppContext) -> Option<Entity<InputState>> {
        self.update(cx, |window, cx| {
            let field = self.state.read(cx).rename_session()?.input()?.clone();
            let input = window.find(("input", field.entity_id()));
            (input.focused() == Some(true)).then_some(field)
        })
    }

    /// Whether `text` is drawn, as the messages under the field are.
    fn shows(&self, text: &str, cx: &mut TestAppContext) -> bool {
        self.update(cx, |window, cx| {
            window.render_frame(cx);
            (texts(window).iter()).any(|shown| shown.visible() && shown.text() == text)
        })
    }

    /// The rename is over, with nothing drawn.
    #[track_caller]
    fn assert_over(&self, value: &str, cx: &mut TestAppContext) {
        self.update(cx, |window, cx| {
            assert!(window.try_find("rename-popover").is_none());
            assert!(self.state.read(cx).rename_session().is_none());
            assert_eq!(self.state.read(cx).value(), value);
        });
    }

    /// The rename is over, and the editor has the focus with one caret.
    #[track_caller]
    fn assert_closed(&self, value: &str, caret: usize, cx: &mut TestAppContext) {
        self.assert_over(value, cx);
        self.update(cx, |window, cx| {
            let editor = window.find(("input", self.state.entity_id()));
            assert_eq!(editor.focused(), Some(true));
            assert_eq!(self.state.read(cx).selections(), [(caret..caret, false)]);
        });
    }
}

#[gpui_kit::test]
fn a_new_name_replaces_every_use_in_one_undo_step(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    fixture.press("f2", cx);

    // The field starts where the name does, not at the caret after it.
    let field = fixture.field(cx).expect("the field has the focus");
    fixture.update(cx, |window, cx| {
        let input = window.find(("input", field.entity_id()));
        assert_eq!(input.label(), Some("New name"));
        assert_eq!(input.value(), Some(NAME));
        assert_eq!(field.read(cx).selected_range(), 0..NAME.len());
        let state = fixture.state.read(cx);
        let name = state.range_to_bounds(&(LAST_USE..LAST_USE)).unwrap();
        let popover = window.find("rename-popover").bounds();
        assert!((popover.left() - name.left()).abs() < px(8.));
        assert!(popover.top() >= name.bottom());
        cx.write_to_clipboard(ClipboardItem::new_string("尺寸".into()));
    });
    fixture.press("secondary-v", cx);
    fixture.press("enter", cx);

    let renamed = TEXT.replace(NAME, "尺寸");
    fixture.assert_closed(&renamed, renamed.len(), cx);
    let requests = fixture.names.requests.take();
    assert_eq!(requests, [(LAST_USE, "尺寸".to_string())]);

    fixture.update(cx, |window, cx| window.dispatch_action(Box::new(Undo), cx));
    fixture.assert_closed(TEXT, CARET, cx);
    fixture.update(cx, |window, cx| window.dispatch_action(Box::new(Redo), cx));
    fixture.assert_closed(&renamed, renamed.len(), cx);
}

#[gpui_kit::test]
fn the_field_opens_after_find_was_closed(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    fixture.press("secondary-f", cx);
    fixture.update(cx, |window, _| {
        assert!(window.within("search-panel").find("next").visible())
    });
    fixture.press("escape", cx);
    fixture.assert_closed(TEXT, CARET, cx);
    fixture.press("f2", cx);
    assert!(fixture.field(cx).is_some());
}

#[gpui_kit::test]
fn undo_brings_back_every_cursor_and_redo_a_single_one(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    // One use is one edit, which history records on its own path.
    let text = "größe = 0\n123456789";
    fixture.reset(text, 0, cx);
    let cursors = vec![(2..2, false), (12..12, false)];
    fixture.edit(cx, |state, _, cx| state.set_selections(cursors.clone(), cx));

    // As many bytes as before, but more characters.
    fixture.type_name("letters", cx);
    fixture.press("enter", cx);
    let renamed = "letters = 0\n123456789";
    fixture.assert_closed(renamed, 7, cx);
    // Down keeps the column of the new name.
    fixture.press("down", cx);
    fixture.assert_closed(renamed, "letters = 0\n1234567".len(), cx);

    fixture.update(cx, |window, cx| window.dispatch_action(Box::new(Undo), cx));
    fixture.state.read_with(cx, |state, _| {
        assert_eq!(state.value(), text);
        assert_eq!(state.selections(), cursors);
    });
    fixture.update(cx, |window, cx| window.dispatch_action(Box::new(Redo), cx));
    fixture.assert_closed(renamed, 7, cx);
}

#[gpui_kit::test]
fn a_message_says_why_nothing_was_renamed(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    fixture.reset(TEXT, 0, cx);
    fixture.press("f2", cx);
    assert!(fixture.shows("This can’t be renamed.", cx));
    assert!(fixture.field(cx).is_none());
    fixture.press("escape", cx);
    fixture.assert_closed(TEXT, 0, cx);

    // The field stays open to correct the name.
    fixture.reset(TEXT, CARET, cx);
    for (name, message) in [
        ("let", "`let` is a keyword."),
        ("none", "Nothing was renamed here."),
    ] {
        fixture.type_name(name, cx);
        fixture.press("enter", cx);
        assert!(fixture.shows(message, cx), "{message}");
        assert!(fixture.field(cx).is_some());
        fixture.update(cx, |window, cx| window.input("s", cx));
        assert!(!fixture.shows(message, cx), "{message}");
        fixture.press("enter", cx);
        let renamed = TEXT.replace(NAME, &format!("{name}s"));
        fixture.assert_closed(&renamed, renamed.len(), cx);

        // The refused answer left nothing to undo.
        fixture.update(cx, |window, cx| window.dispatch_action(Box::new(Undo), cx));
        fixture.assert_closed(TEXT, CARET, cx);
    }
}

#[gpui_kit::test]
fn giving_up_leaves_everything_as_it_was(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    fixture.names.slow.set(true);
    for (typed, keys) in [
        ("size", &["escape"][..]),
        ("size", &["enter", "escape"]),
        (NAME, &["enter"]),
        ("  ", &["enter"]),
    ] {
        fixture.type_name(typed, cx);
        for key in keys {
            fixture.press(key, cx);
        }
        fixture.assert_closed(TEXT, CARET, cx);
        fixture.wait(cx);
        fixture.assert_closed(TEXT, CARET, cx);
    }
    assert_eq!(fixture.names.requests.borrow().len(), 1);
    // The four about the symbol: Escape dropped the request for the edits.
    assert_eq!(fixture.names.answered.get(), 4);

    fixture.type_name("size", cx);
    fixture.press("enter", cx);
    fixture.update(cx, |window, cx| window.click("other", cx));
    // At once, not when the answer finds the field without the focus.
    fixture.assert_over(TEXT, cx);
    let focused = fixture.update(cx, |window, _| window.find("other").focused());
    assert_eq!(focused, Some(true));
}

#[gpui_kit::test]
fn a_late_answer_is_dropped(cx: &mut TestAppContext) {
    type Change = fn(&Fixture, &mut TestAppContext);
    // An inactive window reports no blur of the field.
    let focus_other: Change = |fixture, cx| {
        VisualTestContext::from_window(fixture.handle.into(), cx).deactivate_window();
        fixture.update(cx, |window, cx| {
            let other = fixture.view.read(cx).other.clone();
            other.update(cx, |other, cx| other.focus(window, cx));
        });
    };
    let changes: [Change; 5] = [
        focus_other,
        |fixture, cx| {
            fixture.edit(cx, |state, _, _| {
                state.lsp_mut().rename_provider = Some(Rc::new(Names::default()));
            })
        },
        // The same text and caret, but another revision.
        |fixture, cx| {
            fixture.edit(cx, |state, window, cx| {
                state.replace_ranges([(0..3, "let")], window, cx);
                state.set_selected_range(CARET..CARET, cx);
            })
        },
        |fixture, cx| fixture.edit(cx, |state, _, cx| state.set_selected_range(0..0, cx)),
        |fixture, cx| {
            fixture.view.update(cx, |view, cx| {
                view.readonly = true;
                cx.notify();
            })
        },
    ];
    let fixture = Fixture::new(cx);
    fixture.names.slow.set(true);
    for change in changes {
        // While the provider finds the symbol, then while it computes the edits.
        for submitted in [false, true] {
            fixture.reset(TEXT, CARET, cx);
            if submitted {
                fixture.type_name("size", cx);
                fixture.press("enter", cx);
            } else {
                fixture.press("f2", cx);
            }
            change(&fixture, cx);
            fixture.wait(cx);
            fixture.assert_over(TEXT, cx);
            assert_eq!(fixture.names.requests.take().len(), submitted as usize);
        }
    }

    // A frame that refreshes the same text makes no answer late.
    fixture.reset(TEXT, CARET, cx);
    fixture.press("f2", cx);
    fixture.edit(cx, |state, _, cx| state.refresh(cx));
    fixture.wait(cx);
    assert!(fixture.field(cx).is_some());
    // Without an answer to wait for, the field closes when its window is back.
    focus_other(&fixture, cx);
    fixture.update(cx, |window, _| window.activate_window());
    fixture.assert_over(TEXT, cx);
}

#[gpui_kit::test]
fn the_answer_is_only_for_the_name_that_was_confirmed(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    fixture.names.slow.set(true);
    fixture.type_name("size", cx);
    fixture.press("enter", cx);
    // Enter again, as a held key repeats it, asks once.
    fixture.press("enter", cx);
    assert_eq!(fixture.names.requests.borrow().len(), 1);

    let field = fixture.field(cx).expect("it waits for the answer");
    let is_loading = |cx: &mut TestAppContext| {
        fixture.update(cx, |_, cx| field.read(cx).presentation().is_loading())
    };
    let compose = |ends: bool, cx: &mut TestAppContext| {
        fixture.update(cx, |window, cx| {
            let bounds = window.find(("input", field.entity_id())).bounds();
            let handler = ElementInputHandler::new(bounds, field.clone());
            let mut input = TestInput::new(handler, window);
            input.compose_text(Some(0..4), "s", None, cx);
            input.compose_text(None, "size", None, cx);
            if ends {
                input.unmark_text(cx);
            }
        })
    };
    // A composition that ends in the same name emits no change event.
    compose(true, cx);
    assert!(is_loading(cx));
    fixture.wait(cx);
    assert!(fixture.field(cx).is_some() && !is_loading(cx));
    assert_eq!(fixture.state.read_with(cx, |state, _| state.value()), TEXT);

    // One that goes on is no name to confirm.
    compose(false, cx);
    fixture.press("enter", cx);
    assert_eq!(fixture.names.requests.borrow().len(), 1);
}

#[gpui_kit::test]
fn enter_renames_when_another_window_reads_the_editor(cx: &mut TestAppContext) {
    struct Reader(Entity<EditorState>);

    impl Render for Reader {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let _ = self.0.read(cx).cursor();
            div()
        }
    }

    let fixture = Fixture::new(cx);
    let state = fixture.state.clone();
    let (reader, _) = common::open_window(cx, None, |_, cx| cx.new(|_| Reader(state)));
    fixture.update(cx, |window, _| window.activate_window());
    fixture.names.slow.set(true);
    fixture.type_name("size", cx);
    let field = fixture.field(cx).expect("the field has the focus");
    // The window drawn last is the editor's current one.
    let draw_reader = |cx: &mut TestAppContext| {
        cx.update_window(reader.into(), |_, window, cx| window.render_frame(cx))
            .unwrap()
    };
    draw_reader(cx);
    field.update(cx, |_, cx| {
        cx.emit(InputEvent::PressEnter {
            secondary: false,
            shift: false,
        })
    });
    cx.run_until_parked();
    // Confirming the name drew the field again.
    draw_reader(cx);
    fixture.wait(cx);

    let renamed = TEXT.replace(NAME, "size");
    fixture.assert_closed(&renamed, renamed.len(), cx);
}

#[gpui_kit::test]
fn the_field_opens_beside_a_folded_or_wrapped_symbol(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    let state = fixture.state.clone();
    // The second fold is longer than the view.
    for row in [1, 200] {
        let text = format!("{{{}  größe\n}}\n", "\n".repeat(row));
        fixture.reset(&text, row + 3, cx);
        fixture.edit(cx, |state, _, cx| {
            state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, row + 1)], cx);
            assert!(state.set_folded(0, true, cx));
            assert!(state.display_map().is_buffer_line_hidden(row));
        });
        fixture.press("f2", cx);
        assert!(fixture.field(cx).is_some(), "row {row}");
        state.read_with(cx, |state, _| {
            assert!(!state.display_map().is_buffer_line_hidden(row));
        });
    }

    // The start of the name is on another row, or scrolled out of the editor.
    let end = 200;
    for wraps in [true, false] {
        fixture.reset(&"x".repeat(end), end, cx);
        fixture.edit(cx, |state, window, cx| {
            state.set_soft_wrap(wraps, window, cx)
        });
        fixture.press("f2", cx);
        fixture.update(cx, |window, cx| {
            let start = state.read(cx).range_to_bounds(&(0..0)).unwrap();
            let caret = state.read(cx).range_to_bounds(&(end..end)).unwrap();
            if wraps {
                assert!(start.bottom() <= caret.top());
            } else {
                assert!(start.left() < px(0.));
            }
            let popover = window.find("rename-popover").bounds();
            assert!(popover.top() >= caret.bottom());
            let left = caret.left().min(px(800.) - popover.size.width);
            assert!((popover.left() - left).abs() < px(8.));
        });
    }
}

#[gpui_kit::test]
fn the_field_opens_at_a_caret_that_was_scrolled_away(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    // The caret is far down, and far right in its line.
    let text = "\n".repeat(200) + &"x".repeat(200);
    let caret = text.len();
    // Also with everything selected, which no layout scrolls to by itself.
    for start in [caret, 0] {
        fixture.reset(&text, caret, cx);
        fixture.edit(cx, |state, window, cx| {
            state.set_soft_wrap(false, window, cx);
            state.set_selected_range(start..caret, cx);
            state.set_scroll_offset(point(px(0.), px(0.)), cx);
        });
        fixture.state.read_with(cx, |state, _| {
            assert!(state.range_to_bounds(&(caret..caret)).is_none());
        });
        fixture.press("f2", cx);
        assert!(fixture.field(cx).is_some(), "selected from {start}");
    }
}

#[gpui_kit::test]
fn the_field_closes_when_its_symbol_is_out_of_view(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    let line = format!("größe{}\n", " x".repeat(200));
    let text = line.repeat(60);
    let caret = line.len() * 5 + 1;
    fixture.reset(&text, caret, cx);
    fixture.edit(cx, |state, window, cx| {
        state.set_soft_wrap(false, window, cx)
    });

    // The last one takes the caret behind the line numbers.
    for (x, y, stays) in [(0., -5., true), (0., -900., false), (-30., 0., false)] {
        fixture.press("f2", cx);
        assert!(fixture.field(cx).is_some());
        fixture.update(cx, |window, cx| {
            let delta = ScrollDelta::Pixels(point(px(x), px(y)));
            window.scroll(("input", fixture.state.entity_id()), delta, cx);
        });
        assert_eq!(fixture.field(cx).is_some(), stays, "{x}, {y}");
        fixture.press("escape", cx);
        fixture.assert_closed(&text, caret, cx);
    }

    // Nor does it follow the caret to other text of the same line.
    let moved = caret + 10;
    fixture.press("f2", cx);
    fixture.edit(cx, |state, _, cx| {
        state.set_selected_range(moved..moved, cx)
    });
    fixture.assert_closed(&text, moved, cx);

    // Nor does it stay beside the fold that hides its symbol.
    let text = "{\n  größe\n}";
    fixture.reset(text, 4, cx);
    fixture.press("f2", cx);
    assert!(fixture.field(cx).is_some());
    fixture.edit(cx, |state, _, cx| {
        state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 2)], cx);
        assert!(state.set_folded(0, true, cx));
    });
    fixture.assert_closed(text, 4, cx);
}
