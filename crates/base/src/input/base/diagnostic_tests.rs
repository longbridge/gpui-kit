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
        div().size_full().child(Editor::new(&self.0))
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

struct TestHighlightTheme;

impl HighlightStyleResolver for TestHighlightTheme {
    fn style(&self, name: &str) -> Option<HighlightStyle> {
        match name {
            "keyword" => Some(HighlightStyle {
                color: Some(gpui::blue()),
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            }),
            "variable" => Some(HighlightStyle {
                color: Some(gpui::green()),
                ..Default::default()
            }),
            "link_text" => Some(HighlightStyle {
                color: Some(gpui::blue()),
                ..Default::default()
            }),
            _ => None,
        }
    }
}

fn editor_without_highlighter(
    cx: &mut TestAppContext,
    text: &str,
) -> (Entity<EditorState>, WindowHandle<DiagnosticHarness>) {
    cx.update(crate::init);
    let mut editor = None;
    let window = cx.open_window(size(px(320.), px(180.)), |window, cx| {
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx).default_value(text);
            let mut style = state.editor_style.clone();
            style.diagnostics = DiagnosticColors {
                error: gpui::red(),
                warning: gpui::yellow(),
                info: gpui::blue(),
                hint: gpui::green(),
            };
            style.highlight_styles = std::sync::Arc::new(TestHighlightTheme);
            state.set_editor_style(style);
            state
        });
        editor = Some(state.clone());
        DiagnosticHarness(state)
    });
    (editor.unwrap(), window)
}

#[gpui::test]
fn diagnostics_without_highlighter_are_painted(cx: &mut TestAppContext) {
    let text = "let 旧unused = 1;\nlet dep = 2;";
    let (editor, window) = editor_without_highlighter(cx, text);
    let mut cx = VisualTestContext::from_window(window.into(), cx);

    cx.update(|window, cx| {
        editor.update(cx, |state, cx| {
            assert!(state.mode.highlighter().unwrap().borrow().is_none());
            let diagnostics = state.diagnostics_mut().unwrap();
            diagnostics.push(
                Diagnostic::new(Position::new(0, 4)..Position::new(0, 11), "Error")
                    .with_severity(DiagnosticSeverity::Error),
            );
            let mut unnecessary =
                Diagnostic::new(Position::new(0, 14)..Position::new(0, 15), "Unused")
                    .with_severity(DiagnosticSeverity::Hint);
            unnecessary.tags = Some(vec![DiagnosticTag::UNNECESSARY]);
            diagnostics.push(unnecessary);
            let mut deprecated =
                Diagnostic::new(Position::new(1, 4)..Position::new(1, 7), "Deprecated")
                    .with_severity(DiagnosticSeverity::Warning);
            deprecated.tags = Some(vec![DiagnosticTag::DEPRECATED]);
            diagnostics.push(deprecated);
            cx.notify();
        });

        let styles = TextElement::<EditorMode>::new(editor.clone())
            .highlight_lines(&[0, 1], px(0.), 0..text.len(), cx)
            .unwrap();
        let line1 = "let 旧unused = 1;\n".len();
        assert_eq!(
            styles
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![
                0..4,
                4..13,
                13..16,
                16..17,
                17..line1 + 4,
                line1 + 4..line1 + 7,
                line1 + 7..text.len(),
            ],
        );
        assert_eq!(styles[0].1, HighlightStyle::default());
        assert_eq!(styles[2].1, HighlightStyle::default());
        assert_eq!(styles[4].1, HighlightStyle::default());
        assert_eq!(styles[6].1, HighlightStyle::default());

        let error_run = TextStyle::default().highlight(styles[1].1).to_run(9);
        assert_eq!(
            error_run.underline,
            Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(gpui::red()),
                wavy: true,
            }),
        );

        let unused_run = TextStyle::default().highlight(styles[3].1).to_run(1);
        assert_eq!(unused_run.underline, None);
        assert_eq!(unused_run.color.a, 0.5);

        let deprecated_run = TextStyle::default().highlight(styles[5].1).to_run(3);
        assert_eq!(
            deprecated_run.underline,
            Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(gpui::yellow()),
                wavy: true,
            }),
        );
        assert_eq!(
            deprecated_run.strikethrough,
            Some(StrikethroughStyle {
                thickness: px(1.),
                color: None,
            }),
        );

        window.draw(cx).clear(cx);
        let underlines = window.painted_underlines();
        assert!(
            underlines
                .iter()
                .any(|u| u.wavy.as_bool() && u.color == gpui::red()),
            "expected red wavy error underline to be painted without a highlighter, got: {underlines:?}",
        );
        assert!(
            underlines
                .iter()
                .any(|u| u.wavy.as_bool() && u.color == gpui::yellow()),
            "expected yellow wavy warning underline to be painted without a highlighter, got: {underlines:?}",
        );
    });
}

#[gpui::test]
fn semantic_tokens_without_highlighter_are_styled(cx: &mut TestAppContext) {
    let text = "let value = 1;";
    let (editor, window) = editor_without_highlighter(cx, text);
    let mut cx = VisualTestContext::from_window(window.into(), cx);

    cx.update(|window, cx| {
        editor.update(cx, |state, cx| {
            assert!(state.mode.highlighter().unwrap().borrow().is_none());
            state.extras.lsp.semantic_tokens = vec![
                (
                    lsp_types::Range {
                        start: Position::new(0, 0),
                        end: Position::new(0, 3),
                    },
                    SharedString::from("keyword"),
                ),
                (
                    lsp_types::Range {
                        start: Position::new(0, 4),
                        end: Position::new(0, 9),
                    },
                    SharedString::from("variable"),
                ),
            ];
            state.diagnostics_mut().unwrap().push(
                Diagnostic::new(Position::new(0, 4)..Position::new(0, 9), "Bad variable")
                    .with_severity(DiagnosticSeverity::Error),
            );
            cx.notify();
        });

        let styles = TextElement::<EditorMode>::new(editor.clone())
            .highlight_lines(&[0], px(0.), 0..text.len(), cx)
            .unwrap();
        assert_eq!(
            styles
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![0..3, 3..4, 4..9, 9..text.len()],
        );

        let keyword_run = TextStyle::default().highlight(styles[0].1).to_run(3);
        assert_eq!(keyword_run.color, gpui::blue());
        assert_eq!(keyword_run.font.weight, FontWeight::BOLD);

        assert_eq!(styles[1].1, HighlightStyle::default());

        let variable_run = TextStyle::default().highlight(styles[2].1).to_run(5);
        assert_eq!(variable_run.color, gpui::green());
        assert_eq!(
            variable_run.underline,
            Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(gpui::red()),
                wavy: true,
            }),
        );

        assert_eq!(styles[3].1, HighlightStyle::default());

        window.draw(cx).clear(cx);
        assert!(
            window
                .painted_underlines()
                .iter()
                .any(|u| u.wavy.as_bool() && u.color == gpui::red()),
        );
    });
}

#[gpui::test]
fn hover_definition_underline_without_highlighter_is_painted(cx: &mut TestAppContext) {
    let text = "call target();";
    let (editor, window) = editor_without_highlighter(cx, text);
    let mut cx = VisualTestContext::from_window(window.into(), cx);

    cx.update(|window, cx| {
        editor.update(cx, |state, cx| {
            assert!(state.mode.highlighter().unwrap().borrow().is_none());
            state.extras.hover_definition.update(
                5..11,
                vec![lsp_types::LocationLink {
                    origin_selection_range: None,
                    target_uri: "file:///tmp/target.txt".parse().unwrap(),
                    target_range: Default::default(),
                    target_selection_range: Default::default(),
                }],
            );
            cx.notify();
        });

        let styles = TextElement::<EditorMode>::new(editor.clone())
            .highlight_lines(&[0], px(0.), 0..text.len(), cx)
            .unwrap();
        assert_eq!(
            styles
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![0..5, 5..11, 11..text.len()],
        );
        assert_eq!(styles[0].1, HighlightStyle::default());
        assert_eq!(styles[2].1, HighlightStyle::default());

        let hovered_run = TextStyle::default().highlight(styles[1].1).to_run(6);
        assert_eq!(hovered_run.color, gpui::blue());
        assert_eq!(
            hovered_run.underline,
            Some(UnderlineStyle {
                thickness: px(1.),
                ..UnderlineStyle::default()
            }),
        );

        window.draw(cx).clear(cx);
        let underlines = window.painted_underlines();
        assert!(
            underlines
                .iter()
                .any(|u| !u.wavy.as_bool() && u.color == gpui::blue()),
            "expected non-wavy hover-definition underline to be painted without a highlighter, got: {underlines:?}",
        );
    });
}

#[gpui::test]
fn overlays_without_highlighter_clip_folded_lines_and_preserve_decorations(
    cx: &mut TestAppContext,
) {
    let text = "fn a() {\n  hidden1\n  hidden2\nlet ok = 1;";
    let (editor, window) = editor_without_highlighter(cx, text);
    let mut cx = VisualTestContext::from_window(window.into(), cx);

    cx.update(|_, cx| {
        let line0_end = "fn a() {\n".len();
        let line3_start = "fn a() {\n  hidden1\n  hidden2\n".len();

        editor.update(cx, |state, cx| {
            state.diagnostics_mut().unwrap().push(
                Diagnostic::new(Position::new(0, 3)..Position::new(3, 6), "Cross-fold")
                    .with_severity(DiagnosticSeverity::Error),
            );
            state.create_decorations_collection(
                vec![TextDecoration::new(
                    line3_start + 4..line3_start + 6,
                    HighlightStyle {
                        color: Some(gpui::green()),
                        ..Default::default()
                    },
                )],
                cx,
            );
        });

        let styles = TextElement::<EditorMode>::new(editor.clone())
            .highlight_lines(&[0, 3], px(0.), 0..text.len(), cx)
            .unwrap();
        assert_eq!(
            styles
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![
                0..3,
                3..line0_end,
                line3_start..line3_start + 4,
                line3_start + 4..line3_start + 6,
                line3_start + 6..text.len(),
            ],
        );
        assert_eq!(styles[0].1, HighlightStyle::default());
        assert_eq!(
            styles[1].1.underline.map(|u| u.color),
            Some(Some(gpui::red()))
        );
        assert_eq!(
            styles[2].1.underline.map(|u| u.color),
            Some(Some(gpui::red()))
        );
        assert_eq!(styles[3].1.color, Some(gpui::green()));
        assert_eq!(
            styles[3].1.underline.map(|u| u.color),
            Some(Some(gpui::red()))
        );
        assert_eq!(styles[4].1, HighlightStyle::default());
    });
}

#[gpui::test]
fn editor_without_highlighter_or_overlays_uses_none_fast_path(cx: &mut TestAppContext) {
    let text = "plain line 1\nplain line 2";
    let (editor, window) = editor_without_highlighter(cx, text);
    let mut cx = VisualTestContext::from_window(window.into(), cx);

    cx.update(|window, cx| {
        assert!(
            TextElement::<EditorMode>::new(editor.clone())
                .highlight_lines(&[0, 1], px(0.), 0..text.len(), cx)
                .is_none(),
        );

        // Decorations outside the visible byte range keep the None fast path.
        editor.update(cx, |state, cx| {
            state.create_decorations_collection(
                vec![TextDecoration::new(
                    13..text.len(),
                    HighlightStyle {
                        color: Some(gpui::green()),
                        ..Default::default()
                    },
                )],
                cx,
            );
        });
        assert!(
            TextElement::<EditorMode>::new(editor.clone())
                .highlight_lines(&[0], px(0.), 0..12, cx)
                .is_none(),
        );

        // Empty text without a highlighter stays None and paints cleanly.
        editor.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        assert!(
            TextElement::<EditorMode>::new(editor.clone())
                .highlight_lines(&[0], px(0.), 0..0, cx)
                .is_none(),
        );
        window.draw(cx).clear(cx);
    });
}
