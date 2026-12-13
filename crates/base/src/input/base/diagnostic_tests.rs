use super::*;
use crate::input::{
    Diagnostic, DiagnosticColors, DiagnosticSeverity, DiagnosticTag, Editor, EditorMode,
    EditorState, HighlightStyleResolver, InputEdit, InputHighlighter, Position,
};
use gpui::{
    AppContext as _, Context, FontStyle, FontWeight, Render, StrikethroughStyle, TestAppContext,
    VisualTestContext, WindowHandle, div,
};

fn syntax_style() -> HighlightStyle {
    HighlightStyle {
        color: Some(gpui::blue()),
        font_weight: Some(FontWeight::BOLD),
        font_style: Some(FontStyle::Italic),
        ..Default::default()
    }
}

struct DiagnosticHighlighter;

impl InputHighlighter for DiagnosticHighlighter {
    fn language(&self) -> SharedString {
        "diagnostic-test".into()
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
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        vec![(range.clone(), syntax_style())]
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

struct DiagnosticHarness(Entity<EditorState>);

impl Render for DiagnosticHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().child(Editor::new(&self.0))
    }
}

fn diagnostic_editor(
    cx: &mut TestAppContext,
    text: &str,
) -> (Entity<EditorState>, WindowHandle<DiagnosticHarness>) {
    cx.update(crate::init);
    let mut editor = None;
    let window = cx.open_window(size(px(240.), px(140.)), |window, cx| {
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx).default_value(text);
            *state.mode.highlighter().unwrap().borrow_mut() = Some(Box::new(DiagnosticHighlighter));
            let mut style = state.editor_style.clone();
            style.diagnostics = DiagnosticColors {
                error: gpui::red(),
                warning: gpui::yellow(),
                info: gpui::blue(),
                hint: gpui::green(),
            };
            state.set_editor_style(style);
            state
        });
        editor = Some(state.clone());
        DiagnosticHarness(state)
    });
    (editor.unwrap(), window)
}

#[gpui::test]
fn diagnostic_tags_preserve_syntax_and_severity(cx: &mut TestAppContext) {
    let text = "let unused = 1;";
    let (editor, window) = diagnostic_editor(cx, text);
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let unknown = serde_json::from_value::<DiagnosticTag>(serde_json::json!(99)).unwrap();
    let cases = [
        ("untagged", None, false, false),
        ("empty", Some(vec![]), false, false),
        ("unknown", Some(vec![unknown]), false, false),
        (
            "unnecessary",
            Some(vec![DiagnosticTag::UNNECESSARY]),
            true,
            false,
        ),
        (
            "deprecated",
            Some(vec![DiagnosticTag::DEPRECATED]),
            false,
            true,
        ),
        (
            "both",
            Some(vec![DiagnosticTag::UNNECESSARY, DiagnosticTag::DEPRECATED]),
            true,
            true,
        ),
        (
            "repeated",
            Some(vec![
                DiagnosticTag::DEPRECATED,
                DiagnosticTag::UNNECESSARY,
                DiagnosticTag::DEPRECATED,
                DiagnosticTag::UNNECESSARY,
            ]),
            true,
            true,
        ),
    ];

    cx.update(|_, cx| {
        for (severity, color) in [
            (DiagnosticSeverity::Error, gpui::red()),
            (DiagnosticSeverity::Warning, gpui::yellow()),
            (DiagnosticSeverity::Info, gpui::blue()),
            (DiagnosticSeverity::Hint, gpui::green()),
        ] {
            for (name, tags, unnecessary, deprecated) in &cases {
                editor.update(cx, |state, _| {
                    let mut diagnostic = Diagnostic::new(
                        Position::new(0, 4)..Position::new(0, 10),
                        "Diagnostic under test",
                    )
                    .with_severity(severity);
                    diagnostic.tags = tags.clone();
                    let diagnostics = state.diagnostics_mut().unwrap();
                    diagnostics.clear();
                    diagnostics.push(diagnostic);
                });

                let styles = TextElement::<EditorMode>::new(editor.clone())
                    .highlight_lines(&[0], px(0.), 0..text.len(), cx)
                    .unwrap();
                assert_eq!(
                    styles
                        .iter()
                        .map(|(range, _)| range.clone())
                        .collect::<Vec<_>>(),
                    vec![0..4, 4..10, 10..text.len()],
                    "{severity:?}: {name}",
                );
                assert_eq!(styles[0].1, syntax_style());
                assert_eq!(styles[2].1, syntax_style());

                let run = TextStyle::default().highlight(styles[1].1).to_run(6);
                let mut expected_color = gpui::blue();
                expected_color.a = if *unnecessary { 0.5 } else { 1. };
                assert_eq!(run.color, expected_color, "{severity:?}: {name}");
                assert_eq!(run.font.weight, FontWeight::BOLD);
                assert_eq!(run.font.style, FontStyle::Italic);
                let underline = (!(severity == DiagnosticSeverity::Hint
                    && (*unnecessary || *deprecated)))
                    .then_some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(color),
                        wavy: true,
                    });
                assert_eq!(run.underline, underline, "{severity:?}: {name}");
                assert_eq!(
                    run.strikethrough,
                    deprecated.then_some(StrikethroughStyle {
                        thickness: px(1.),
                        color: None,
                    }),
                    "{severity:?}: {name}",
                );
            }
        }
    });
}

#[gpui::test]
fn overlapping_diagnostic_tags_fade_once_and_keep_other_underlines(cx: &mut TestAppContext) {
    let text = "let 旧unused = 1;";
    let (editor, window) = diagnostic_editor(cx, text);
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let application_underline = UnderlineStyle {
        thickness: px(2.),
        color: Some(gpui::green()),
        wavy: false,
    };

    cx.update(|_, cx| {
        editor.update(cx, |state, cx| {
            let diagnostics = state.diagnostics_mut().unwrap();
            for _ in 0..3 {
                let mut diagnostic =
                    Diagnostic::new(Position::new(0, 4)..Position::new(0, 11), "Unused name")
                        .with_severity(DiagnosticSeverity::Hint);
                diagnostic.tags = Some(vec![DiagnosticTag::UNNECESSARY]);
                diagnostics.push(diagnostic);
            }
            diagnostics.push(
                Diagnostic::new(Position::new(0, 5)..Position::new(0, 11), "Invalid name")
                    .with_severity(DiagnosticSeverity::Error),
            );
            state.create_decorations_collection(
                vec![
                    TextDecoration::new(
                        4..13,
                        HighlightStyle {
                            color: Some(gpui::green()),
                            underline: Some(application_underline),
                            ..Default::default()
                        },
                    ),
                    TextDecoration::new(
                        4..7,
                        HighlightStyle {
                            fade_out: Some(0.2),
                            ..Default::default()
                        },
                    ),
                ],
                cx,
            );
        });

        let styles = TextElement::<EditorMode>::new(editor.clone())
            .highlight_lines(&[0], px(0.), 0..text.len(), cx)
            .unwrap();
        assert_eq!(
            styles
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![0..4, 4..7, 7..13, 13..text.len()],
        );
        assert_eq!(styles[0].1, syntax_style());
        assert_eq!(styles[3].1, syntax_style());

        let first = TextStyle::default().highlight(styles[1].1).to_run(3);
        let second = TextStyle::default().highlight(styles[2].1).to_run(6);
        let mut expected_color = gpui::green();
        // GPUI combines the application's fade with one diagnostic fade.
        expected_color.a = 0.7;
        assert_eq!(first.color, expected_color);
        expected_color.a = 0.5;
        assert_eq!(second.color, expected_color);
        assert_eq!(first.underline, Some(application_underline));
        assert_eq!(
            second.underline,
            Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(gpui::red()),
                wavy: true,
            }),
        );
        for run in [first, second] {
            assert_eq!(run.font.weight, FontWeight::BOLD);
            assert_eq!(run.font.style, FontStyle::Italic);
        }
    });
}
