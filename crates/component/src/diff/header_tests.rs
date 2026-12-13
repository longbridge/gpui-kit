use std::{cell::RefCell, rc::Rc};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, px,
};

use gpui_base::TestTextExt as _;

use super::{
    Diff, DiffAnnotation, DiffFile, DiffLinePosition, DiffSide, DiffState, document::fixture,
};

#[gpui::test]
fn test_diff_builder(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let document = fixture::document(
        Some(("before.rs", "let value = 1;\n")),
        Some(("after.rs", "let value = 2;\n")),
    );
    let state = cx.new(|cx| DiffState::new([document.clone()], cx));
    let defaults = Diff::new(&state);
    assert_eq!(defaults.state.entity_id(), state.entity_id());
    assert!(defaults.header_visible && defaults.line_number);
    assert!(defaults.syntax_highlight);
    assert!(defaults.annotations.items.is_empty());
    assert!(defaults.header.content.is_none());
    assert!(defaults.notice.is_none());
    assert!(defaults.annotation_content.is_none());

    let header_calls = Rc::new(RefCell::new(Vec::new()));
    let position = DiffLinePosition::new("after.rs", DiffSide::Modified, 1);
    let annotation = DiffAnnotation::line("review-comment", position.clone());
    let annotation_calls = Rc::new(RefCell::new(Vec::new()));
    let diff = Diff::new(&state)
        .header_visible(false)
        .line_number(false)
        .syntax_highlight(false)
        .annotations([annotation.clone()])
        .render_header({
            let header_calls = header_calls.clone();
            move |document: &DiffFile, _, _| {
                header_calls.borrow_mut().push((
                    document.original_path().cloned(),
                    document.modified_path().cloned(),
                ));
                div().child("header")
            }
        })
        .render_annotation({
            let annotation_calls = annotation_calls.clone();
            move |annotation, _, _| {
                assert_eq!(annotation.id(), &"review-comment".into());
                annotation_calls
                    .borrow_mut()
                    .push(annotation.position().cloned().unwrap());
                div().child("Review comment")
            }
        });

    assert_eq!(diff.state.entity_id(), state.entity_id());
    assert!(!diff.header_visible && !diff.line_number);
    assert!(!diff.syntax_highlight);
    assert_eq!(diff.annotations.items.len(), 1);
    assert_eq!(diff.annotations.items[0].id(), annotation.id());
    assert_eq!(diff.annotations.items[0].position(), Some(&position));
    assert_eq!(diff.annotations.lines[&position], [0]);

    // Existing consumers keep the original builder spellings.
    let compatibility = Diff::new(&state)
        .header(|_, _, _| div().child("header"))
        .header_prefix(|_, _, _| div().child("prefix"))
        .header_title_suffix(|_, _, _| div().child("title suffix"))
        .header_suffix(|_, _, _| div().child("suffix"))
        .notice(|_, _, _| Some(div().child("notice")))
        .annotation_content(|_, _, _| div().child("annotation"));
    assert!(compatibility.header.content.is_some());
    assert!(compatibility.header.prefix.is_some());
    assert!(compatibility.header.title_suffix.is_some());
    assert!(compatibility.header.suffix.is_some());
    assert!(compatibility.notice.is_some());
    assert!(compatibility.annotation_content.is_some());

    let window = cx.add_empty_window();
    window.update(|window, cx| {
        let render = diff.header.content.as_ref().unwrap();
        let _ = render(&document, window, cx);
        let render = diff.annotation_content.as_ref().unwrap();
        let _ = render(&diff.annotations.items[0], window, cx);
    });
    assert_eq!(
        header_calls.borrow().as_slice(),
        &[(Some("before.rs".into()), Some("after.rs".into()))]
    );
    assert_eq!(annotation_calls.borrow().as_slice(), &[position]);
}

fn single_file(patch: &str) -> DiffFile {
    let mut files = DiffFile::parse(patch).unwrap();
    assert_eq!(files.len(), 1, "the patch describes one file");
    files.remove(0)
}

struct Host {
    state: Entity<DiffState>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(600.))
            .h(px(400.))
            .child(Diff::new(&self.state).size_full())
    }
}

/// The text painted into a window showing the diff.
fn painted_texts(cx: &mut TestAppContext, state: Entity<DiffState>) -> Vec<String> {
    let (_, cx): (_, &mut VisualTestContext) = cx.add_window_view({
        let state = state.clone();
        move |_, _| Host { state }
    });
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }
    cx.update(|window, _| {
        gpui_base::test_support::texts(window)
            .iter()
            .map(|text| text.text().to_owned())
            .collect()
    })
}

#[gpui::test]
fn a_file_without_rows_hides_its_change_statistics(cx: &mut TestAppContext) {
    cx.update(crate::init);

    // A mode-only change has no source rows, so a `+0 −0` in the header
    // would only repeat the notice that says there is no text change.
    let metadata_only =
        single_file("diff --git a/mode.txt b/mode.txt\nold mode 100644\nnew mode 100755\n");
    let state = cx.new(|cx| DiffState::new([metadata_only], cx));
    let texts = painted_texts(cx, state);
    assert!(
        !texts.iter().any(|text| text.starts_with('+')),
        "a file without rows shows no statistics: {texts:?}"
    );

    // A binary file has no rows either, only the marker that says so.
    let binary = single_file(
        "diff --git a/image.png b/image.png\nBinary files a/image.png and b/image.png differ\n",
    );
    let state = cx.new(|cx| DiffState::new([binary], cx));
    let texts = painted_texts(cx, state);
    assert!(
        !texts.iter().any(|text| text.starts_with('+')),
        "a binary file shows no statistics: {texts:?}"
    );

    // A file with rows keeps its statistics.
    let changed = single_file("--- a/file.txt\n+++ b/file.txt\n@@ -1 +1 @@\n-old\n+new\n");
    let state = cx.new(|cx| DiffState::new([changed], cx));
    let texts = painted_texts(cx, state);
    assert!(
        texts.iter().any(|text| text == "+1 −1"),
        "a changed file shows its statistics: {texts:?}"
    );
}

type NoticeRenderer = Rc<dyn Fn(&DiffFile, &mut Window, &mut App) -> Option<AnyElement>>;

struct NoticeHost {
    state: Entity<DiffState>,
    notice: NoticeRenderer,
}

impl Render for NoticeHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let notice = self.notice.clone();
        div().w(px(600.)).h(px(400.)).child(
            Diff::new(&self.state)
                .size_full()
                .notice(move |file, window, cx| notice(file, window, cx)),
        )
    }
}

fn painted_texts_with_notice(
    cx: &mut TestAppContext,
    state: Entity<DiffState>,
    notice: NoticeRenderer,
) -> Vec<String> {
    let (_, cx): (_, &mut VisualTestContext) =
        cx.add_window_view(move |_, _| NoticeHost { state, notice });
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }
    cx.update(|window, _| {
        gpui_base::test_support::texts(window)
            .iter()
            .map(|text| text.text().to_owned())
            .collect()
    })
}

#[gpui::test]
fn a_file_notice_can_replace_the_default_message(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let metadata_only =
        || single_file("diff --git a/mode.txt b/mode.txt\nold mode 100644\nnew mode 100755\n");
    let default = rust_i18n::t!("Diff.NoTextChanges").to_string();

    let seen = Rc::new(RefCell::new(Vec::new()));
    let notice: NoticeRenderer = {
        let seen = seen.clone();
        Rc::new(move |file, _, _| {
            seen.borrow_mut().push(file.path().clone());
            Some(
                div()
                    .child("Too large to show here")
                    .test_text("Too large to show here")
                    .into_any_element(),
            )
        })
    };
    let state = cx.new(|cx| DiffState::new([metadata_only()], cx));
    let texts = painted_texts_with_notice(cx, state, notice);
    assert!(
        texts.iter().any(|text| text == "Too large to show here"),
        "the custom notice is painted: {texts:?}"
    );
    assert!(
        !texts.iter().any(|text| text == &default),
        "the custom notice replaces the default: {texts:?}"
    );
    assert!(
        !seen.borrow().is_empty() && seen.borrow().iter().all(|path| path.ends_with("mode.txt")),
        "the callback receives the file: {:?}",
        seen.borrow()
    );

    // Returning `None` keeps the default message.
    let fallback: NoticeRenderer = Rc::new(|_, _, _| None);
    let state = cx.new(|cx| DiffState::new([metadata_only()], cx));
    let texts = painted_texts_with_notice(cx, state, fallback);
    assert!(
        texts.iter().any(|text| text == &default),
        "returning None keeps the default notice: {texts:?}"
    );
}
