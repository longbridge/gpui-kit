use std::{cell::Cell, ops::Range, rc::Rc};

use gpui_kit::{
    App, AppContext as _, Context, Entity, HighlightStyle, IntoElement, ParentElement, Pixels,
    Render, SharedString, Styled, Task, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
    rems,
};

use gpui_kit::component::{
    ActiveTheme, IconName, IconNamed as _, button::Button, h_flex, input::*, label::Label,
    menu::PopupMenuItem, tab::TabBar, v_flex,
};

use crate::story_toolbar_group;

pub fn init(cx: &mut App) {
    cx.bind_keys([gpui_kit::KeyBinding::new(
        "f2",
        Rename,
        Some("Input && mode == editor"),
    )]);
}

const EXAMPLE_CODE: &str = include_str!("./editor_preview.rs");

/// Words chosen so `fl` and `log` light up different spans under each highlighter.
const COMPLETION_WORDS: [&str; 6] = [
    "flag",
    "profile",
    "file_loader",
    "fallback",
    "dialog_log",
    "catalog",
];

/// Snippets, offered next to the words: their label and what they insert.
const COMPLETION_SNIPPETS: [(&str, &str); 2] = [
    ("clamp", "clamp(${1:value}, ${2:min}, ${3:max})"),
    (
        "for",
        "for ${1:item} in ${2:items} {\n\tprintln!(\"{$1}\");$0\n}",
    ),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum StoryCompletionHighlight {
    Prefix,
    Contains,
    Characters,
}

impl StoryCompletionHighlight {
    fn highlighter(self) -> Rc<CompletionHighlighter> {
        match self {
            Self::Prefix => Rc::new(highlight_prefix),
            Self::Contains => Rc::new(highlight_contains),
            Self::Characters => Rc::new(highlight_characters),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Prefix => "Prefix",
            Self::Contains => "Contains",
            Self::Characters => "Characters",
        }
    }

    /// Whether `label` should stay in the menu for this highlighter.
    ///
    /// An empty query keeps every word. Prefix checks the start of the label;
    /// the other two keep a word only when their highlighter finds a match.
    fn matches(self, query: &str, label: &str) -> bool {
        if query.is_empty() {
            return true;
        }

        match self {
            Self::Prefix => starts_with_ignore_case(label, query),
            Self::Contains => !highlight_contains(query, &completion_item(label)).is_empty(),
            Self::Characters => !highlight_characters(query, &completion_item(label)).is_empty(),
        }
    }
}

fn starts_with_ignore_case(label: &str, query: &str) -> bool {
    let mut label = label.chars();
    query.chars().all(|query_char| {
        label.next().is_some_and(|label_char| {
            query_char == label_char
                || query_char.eq_ignore_ascii_case(&label_char)
                || query_char.to_lowercase().eq(label_char.to_lowercase())
        })
    })
}

fn completion_item(label: &str) -> lsp_types::CompletionItem {
    lsp_types::CompletionItem {
        label: label.to_string(),
        ..Default::default()
    }
}

fn completion_items(mode: StoryCompletionHighlight, query: &str) -> Vec<lsp_types::CompletionItem> {
    COMPLETION_WORDS
        .into_iter()
        .filter(|label| mode.matches(query, label))
        .map(completion_item)
        .collect()
}

const COMPLETION_HIGHLIGHTS: [StoryCompletionHighlight; 3] = [
    StoryCompletionHighlight::Prefix,
    StoryCompletionHighlight::Contains,
    StoryCompletionHighlight::Characters,
];

pub struct EditorStory {
    editor_state: Entity<EditorState>,
    decorations_state: Entity<EditorState>,
    completions_state: Entity<EditorState>,
    signature_help_state: Entity<EditorState>,
    _decorations: TextDecorationCollection,
    _range_decorations: RangeDecorationCollection,
    _gutter_decorations: GutterDecorationCollection,
    _overview_ruler_decorations: OverviewRulerDecorationCollection,
    _line_decorations: LineDecorationCollection,
    active_tab: usize,
    readonly: bool,
    font_family: Option<SharedString>,
    font_size: Pixels,
    completion_highlight: Rc<Cell<StoryCompletionHighlight>>,
}
impl super::Story for EditorStory {
    fn title() -> &'static str {
        "Editor"
    }

    fn description() -> &'static str {
        "Code editor with theme-aware syntax highlighting and folding. Press F2 to rename a word."
    }

    fn closable() -> bool {
        false
    }

    fn new_view(window: &mut Window, cx: &mut App) -> Entity<impl Render> {
        Self::view(window, cx)
    }
}

impl EditorStory {
    pub fn view(window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self::new(window, cx))
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor_state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("rust")
                .folding(true)
                .tab_size(TabSize {
                    tab_size: 4,
                    ..Default::default()
                })
                .default_value(EXAMPLE_CODE);
            state.lsp_mut().rename_provider = Some(Rc::new(StoryNames));
            state
        });
        editor_state.update(cx, |state, _| {
            state.lsp_mut().document_highlight_provider = Some(Rc::new(StoryHighlights));
        });

        // WASM ships without tree-sitter grammars, so it swaps in the `syntect`
        // adapter below. Native keeps the built-in tree-sitter highlighter,
        // which parses incrementally on a background thread.
        #[cfg(all(target_family = "wasm", not(feature = "tree-sitter")))]
        {
            editor_state.update(cx, |state, cx| {
                state.set_highlighter_factory(
                    std::rc::Rc::new(|language| {
                        syntect_highlighter::SyntectHighlighter::new(language)
                            .map(|highlighter| Box::new(highlighter) as Box<_>)
                    }),
                    cx,
                );
            });
        }

        let decoration_text = "Decoration styles\nColor highlights important text.\nItalic adds emphasis.\nUnderline marks review text.\n\nFill: marks a tracked range.\n\nFrame: outlines a tracked range.\n\nAdded: a line background and a gutter icon.\nRemoved: asked again on every frame.\nBookmark: a gutter icon alone.";
        let decorations_state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("text")
                .default_value(decoration_text)
        });

        let marker = "Decoration styles";
        let color_range = "Color";
        let italic_range = "Italic";
        let underline_range = "Underline";
        let fill_range = "marks a tracked range.";
        let frame_range = "outlines a tracked range.";
        let marker_start = decoration_text.find(marker).unwrap_or_default();
        let color_start = decoration_text.find(color_range).unwrap_or_default();
        let italic_start = decoration_text.find(italic_range).unwrap_or_default();
        let underline_start = decoration_text.find(underline_range).unwrap_or_default();
        let fill_start = decoration_text.find(fill_range).unwrap_or_default();
        let frame_start = decoration_text.find(frame_range).unwrap_or_default();
        let decorations = decorations_state.update(cx, |state, cx| {
            state.create_decorations_collection(
                vec![
                    TextDecoration::new(
                        marker_start..marker_start + marker.len(),
                        HighlightStyle {
                            background_color: Some(cx.theme().warning.opacity(0.2)),
                            font_weight: Some(gpui_kit::FontWeight::BOLD),
                            color: Some(cx.theme().danger),
                            ..Default::default()
                        },
                    ),
                    TextDecoration::new(
                        color_start..color_start + color_range.len(),
                        HighlightStyle {
                            color: Some(cx.theme().success),
                            font_weight: Some(gpui_kit::FontWeight::BOLD),
                            font_style: Some(gpui_kit::FontStyle::Italic),
                            ..Default::default()
                        },
                    ),
                    TextDecoration::new(
                        italic_start..italic_start + italic_range.len(),
                        HighlightStyle {
                            color: Some(cx.theme().info),
                            font_style: Some(gpui_kit::FontStyle::Italic),
                            ..Default::default()
                        },
                    ),
                    TextDecoration::new(
                        underline_start..underline_start + underline_range.len(),
                        HighlightStyle {
                            underline: Some(gpui_kit::UnderlineStyle {
                                color: Some(cx.theme().warning),
                                thickness: gpui_kit::px(2.),
                                wavy: true,
                            }),
                            ..Default::default()
                        },
                    ),
                ],
                cx,
            )
        });

        // Geometry is a separate owner from text styling. Both follow edits,
        // including newlines inserted before these ranges.
        let range_decorations = decorations_state.update(cx, |state, cx| {
            state.create_range_decorations_collection(
                vec![
                    RangeDecoration::new(fill_start..fill_start + fill_range.len())
                        .with_style(RangeDecorationStyle::Fill),
                    RangeDecoration::new(frame_start..frame_start + frame_range.len()),
                ],
                cx,
            )
        });

        // Version-control marks: the Italic line modified, the Underline line
        // added, and lines deleted before the Fill line. The gutter strip and the
        // scrollbar track are separate owners of the same ranges.
        let italic_line = italic_start..underline_start;
        let underline_line =
            underline_start..underline_start + "Underline marks review text.\n".len();
        let deleted = fill_start - "Fill: ".len();
        let style = &cx.theme().highlight_theme.style;
        let (added, modified, removed) = (
            style.status.created(cx),
            style.status.modified(cx),
            style.status.deleted(cx),
        );
        let gutter_decorations = decorations_state.update(cx, |state, cx| {
            state.create_gutter_decorations_collection(
                vec![
                    GutterDecoration::new(italic_line.clone()).with_color(modified),
                    GutterDecoration::new(underline_line.clone()).with_color(added),
                    GutterDecoration::new(deleted..deleted).with_color(removed),
                ],
                cx,
            )
        });
        let overview_ruler_decorations = decorations_state.update(cx, |state, cx| {
            let mark = |range, color: gpui_kit::Hsla| {
                OverviewRulerDecoration::new(range)
                    .with_lane(OverviewRulerLane::Left)
                    .with_color(color.opacity(0.6))
            };
            state.create_overview_ruler_decorations_collection(
                vec![
                    mark(italic_line, modified),
                    mark(underline_line, added),
                    mark(deleted..deleted, removed),
                ],
                cx,
            )
        });
        let line_decorations = decorations_state.update(cx, |state, cx| {
            state
                .create_line_decorations_collection(Rc::new(LineIcons(cx.entity().downgrade())), cx)
        });

        let completion_highlight = Rc::new(Cell::new(StoryCompletionHighlight::Prefix));
        let provider_highlight = completion_highlight.clone();
        let completions_state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx).language("text");
            state.lsp_mut().completion_provider = Some(Rc::new(StoryCompletions {
                highlight: provider_highlight,
            }));
            state
        });

        let signature_help_state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("text")
                .default_value(SIGNATURE_HELP_TEXT);
            state.lsp_mut().signature_help_provider = Some(Rc::new(StorySignatures));
            state
        });

        Self {
            editor_state,
            decorations_state,
            completions_state,
            signature_help_state,
            _decorations: decorations,
            _range_decorations: range_decorations,
            _gutter_decorations: gutter_decorations,
            _overview_ruler_decorations: overview_ruler_decorations,
            _line_decorations: line_decorations,
            active_tab: 0,
            readonly: false,
            font_family: None,
            font_size: cx.theme().mono_font_size,
            completion_highlight,
        }
    }
}

/// Marks the rows of the Decorations tab that start with `Added:`, `Removed:`
/// or `Bookmark:`, reading the text as it is when the editor asks.
struct LineIcons(WeakEntity<EditorState>);

impl LineDecorationProvider for LineIcons {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let Some(editor) = self.0.upgrade() else {
            return Vec::new();
        };
        let text = editor.read(cx).text();
        let theme = cx.theme();
        rows.filter_map(|row| {
            let line = text.slice_line(row).to_string();
            let decoration = LineDecoration::new(row);
            if line.starts_with("Added:") {
                Some(
                    decoration
                        .with_background(theme.success.opacity(0.12))
                        .with_gutter_icon(IconName::Plus.path(), theme.success),
                )
            } else if line.starts_with("Removed:") {
                Some(
                    decoration
                        .with_background(theme.danger.opacity(0.12))
                        .with_gutter_icon(IconName::Minus.path(), theme.danger),
                )
            } else if line.starts_with("Bookmark:") {
                Some(decoration.with_gutter_icon(IconName::StarFill.path(), theme.info))
            } else {
                None
            }
        })
        .collect()
    }

    fn has_gutter_icons(&self) -> bool {
        true
    }
}

impl EditorStory {
    /// The font families to offer beside the theme's own monospace one.
    const FONT_FAMILIES: [&'static str; 3] = ["Menlo", "Consolas", "Monaco"];

    /// The font sizes to switch the editor between.
    const FONT_SIZES: [Pixels; 4] = [px(11.), px(13.), px(16.), px(20.)];

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let story = cx.entity();
        let readonly = self.readonly;
        let family = self.font_family.clone();
        let size = self.font_size;
        let highlight = self.completion_highlight.get();

        story_toolbar_group().dropdown_child(
            Button::new("editor-options").label("Options"),
            move |menu, window, _| {
                let menu = menu.item(PopupMenuItem::new("Readonly").checked(readonly).on_click(
                    window.listener_for(&story, |this, _, _, cx| {
                        this.readonly = !this.readonly;
                        cx.notify();
                    }),
                ));

                let menu = std::iter::once(None)
                    .chain(Self::FONT_FAMILIES.map(|name| Some(SharedString::from(name))))
                    .fold(menu.separator().label("Font family"), |menu, item| {
                        let label = item.clone().unwrap_or_else(|| "Theme default".into());

                        menu.item(PopupMenuItem::new(label).checked(family == item).on_click(
                            window.listener_for(&story, move |this, _, _, cx| {
                                this.font_family = item.clone();
                                cx.notify();
                            }),
                        ))
                    });

                let menu = Self::FONT_SIZES.iter().fold(
                    menu.separator().label("Font size"),
                    |menu, &item| {
                        menu.item(
                            PopupMenuItem::new(item.to_string())
                                .checked(size == item)
                                .on_click(window.listener_for(&story, move |this, _, _, cx| {
                                    this.font_size = item;
                                    cx.notify();
                                })),
                        )
                    },
                );

                COMPLETION_HIGHLIGHTS.into_iter().fold(
                    menu.separator().label("Completion highlight"),
                    |menu, mode| {
                        menu.item(
                            PopupMenuItem::new(mode.label())
                                .checked(highlight == mode)
                                .on_click(window.listener_for(&story, move |this, _, _, cx| {
                                    this.set_completion_highlight(mode, cx);
                                })),
                        )
                    },
                )
            },
        )
    }

    fn set_completion_highlight(&mut self, mode: StoryCompletionHighlight, cx: &mut Context<Self>) {
        self.completion_highlight.set(mode);
        self.completions_state.update(cx, |state, cx| {
            state
                .lsp_mut()
                .set_completion_highlighter(mode.highlighter());
            let (open, query, start) = {
                let menu = state.completion_menu_state();
                (
                    menu.open,
                    menu.query.clone(),
                    menu.trigger_start_offset.unwrap_or(0),
                )
            };
            if open {
                state.present_completion_items(
                    start,
                    query.clone(),
                    completion_items(mode, &query),
                    cx,
                );
            } else {
                cx.notify();
            }
        });
        cx.notify();
    }

    fn styled_editor(&self, state: &Entity<EditorState>) -> Editor {
        Editor::new(state)
            .when_some(self.font_family.clone(), |this, family| {
                this.font_family(family)
            })
            .text_size(self.font_size)
            .readonly(self.readonly)
            .size_full()
    }
}

impl Render for EditorStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        TabBar::new("editor-story-tabs")
                            .w(px(540.))
                            .underline()
                            .selected_index(self.active_tab)
                            .on_click(cx.listener(|this, selected: &usize, _, cx| {
                                this.active_tab = *selected;
                                cx.notify();
                            }))
                            .child("Code")
                            .child("Decorations")
                            .child("Completions")
                            .child("Signature Help"),
                    )
                    .child(self.render_toolbar(cx)),
            )
            .child(
                div().min_h_0().flex_1().child(match self.active_tab {
                    0 => self.styled_editor(&self.editor_state).into_any_element(),
                    1 => self
                        .styled_editor(&self.decorations_state)
                        .gutter_style(
                            GutterStyle::default()
                                .with_gap(rems(0.5))
                                .with_line_number_font_family(cx.theme().font_family.clone())
                                .with_line_number_font_size(rems(0.75))
                                .with_line_number_color(cx.theme().muted_foreground)
                                .with_active_line_number_color(cx.theme().foreground),
                        )
                        .into_any_element(),
                    3 => v_flex()
                        .size_full()
                        .gap_2()
                        .child(
                            Label::new(
                                "Type ( after clamp or format_price, and a comma for the next argument.",
                            )
                            .text_sm()
                            .text_color(cx.theme().muted_foreground),
                        )
                        .child(
                            self.styled_editor(&self.signature_help_state)
                                .flex_1()
                                .min_h_0(),
                        )
                        .into_any_element(),
                    _ => v_flex()
                        .size_full()
                        .gap_2()
                        .child(
                            Label::new(
                                "Type fl or log to compare highlights, or for to insert a snippet.",
                            )
                                .text_sm()
                                .text_color(cx.theme().muted_foreground),
                        )
                        .child(
                            self.styled_editor(&self.completions_state)
                                .flex_1()
                                .min_h_0(),
                        )
                        .into_any_element(),
                }),
            )
    }
}

struct StoryCompletions {
    highlight: Rc<Cell<StoryCompletionHighlight>>,
}

impl CompletionProvider for StoryCompletions {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: lsp_types::CompletionContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<anyhow::Result<lsp_types::CompletionResponse>> {
        let query = trigger.trigger_character.unwrap_or_default();
        let mode = self.highlight.get();
        let mut items = completion_items(mode, &query);
        let word = lsp_types::Range::new(
            text.offset_to_position(offset.saturating_sub(query.len())),
            text.offset_to_position(offset),
        );
        items.extend(
            COMPLETION_SNIPPETS
                .into_iter()
                .filter(|(label, _)| mode.matches(&query, label))
                .map(|(label, snippet)| lsp_types::CompletionItem {
                    insert_text_format: Some(lsp_types::InsertTextFormat::SNIPPET),
                    text_edit: Some(lsp_types::CompletionTextEdit::Edit(
                        lsp_types::TextEdit::new(word, snippet.into()),
                    )),
                    ..completion_item(label)
                }),
        );
        Task::ready(Ok(lsp_types::CompletionResponse::Array(items)))
    }

    fn is_completion_trigger(&self, _offset: usize, _new_text: &str, _cx: &mut App) -> bool {
        true
    }
}

/// Finds every use of the word at the caret. The one after `let`, `mut` or
/// `fn` is where the name is written.
struct StoryHighlights;

impl DocumentHighlightProvider for StoryHighlights {
    fn document_highlights(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<anyhow::Result<Vec<lsp_types::DocumentHighlight>>> {
        // It answers on the main thread, so it leaves long texts alone.
        const MAX_LEN: usize = 8 * 1024;
        if text.len() > MAX_LEN {
            return Task::ready(Ok(Vec::new()));
        }

        // `word_at` finds no word at the end of the text.
        let name = text.word_at(offset.min(text.len().saturating_sub(1)));
        let value = text.to_string();
        let mut examined = 0;
        let highlights = value
            .match_indices(&name)
            .filter_map(|(ix, name)| {
                // Read a longer word once: it can contain the name many times.
                if ix < examined {
                    return None;
                }
                let range = text.word_range(ix)?;
                examined = range.end;
                (range.len() == name.len()).then_some(range)
            })
            .map(|range| {
                let is_write = ["let ", "mut ", "fn "]
                    .iter()
                    .any(|keyword| value[..range.start].ends_with(keyword));
                lsp_types::DocumentHighlight {
                    range: lsp_types::Range::new(
                        text.offset_to_position(range.start),
                        text.offset_to_position(range.end),
                    ),
                    kind: is_write.then_some(lsp_types::DocumentHighlightKind::WRITE),
                }
            })
            .collect();
        Task::ready(Ok(highlights))
    }
}

const SIGNATURE_HELP_TEXT: &str = "let value = clamp\nlet price = format_price\n";

/// The functions the Signature Help tab knows: a label and its parameters,
/// each with a line of documentation.
const STORY_SIGNATURES: [(&str, &str, &[(&str, &str)]); 2] = [
    (
        "clamp",
        "fn clamp(value: f32, min: f32, max: f32) -> f32",
        &[
            ("value: f32", "The number to restrict."),
            ("min: f32", "The lower bound."),
            ("max: f32", "The upper bound, at least `min`."),
        ],
    ),
    (
        "format_price",
        "fn format_price(amount: f64, currency: &str, decimals: usize) -> String",
        &[
            ("amount: f64", "The price in the currency's major unit."),
            ("currency: &str", "An ISO 4217 code, such as `USD`."),
            ("decimals: usize", "Digits after the decimal point."),
        ],
    ),
];

/// Answers for the caret inside the parentheses of a known function, with
/// the argument the caret is in as the active parameter.
struct StorySignatures;

impl SignatureHelpProvider for StorySignatures {
    fn signature_help(
        &self,
        text: &Rope,
        offset: usize,
        _context: lsp_types::SignatureHelpContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<anyhow::Result<Option<lsp_types::SignatureHelp>>> {
        let before = text.slice(..offset).to_string();
        let mut depth = 0;
        let mut commas = 0;
        for (ix, ch) in before.char_indices().rev() {
            match ch {
                ')' => depth += 1,
                '(' if depth > 0 => depth -= 1,
                '(' => {
                    let name = before[..ix]
                        .rsplit(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                        .next()
                        .unwrap_or_default();
                    let help = STORY_SIGNATURES
                        .iter()
                        .find(|(known, _, _)| *known == name)
                        .map(|(_, label, parameters)| lsp_types::SignatureHelp {
                            signatures: vec![lsp_types::SignatureInformation {
                                label: (*label).into(),
                                documentation: None,
                                parameters: Some(
                                    parameters
                                        .iter()
                                        .map(|(label, documentation)| {
                                            lsp_types::ParameterInformation {
                                                label: lsp_types::ParameterLabel::Simple(
                                                    (*label).into(),
                                                ),
                                                documentation: Some(
                                                    lsp_types::Documentation::String(
                                                        (*documentation).into(),
                                                    ),
                                                ),
                                            }
                                        })
                                        .collect(),
                                ),
                                active_parameter: None,
                            }],
                            active_signature: None,
                            active_parameter: Some(commas),
                        });
                    return Task::ready(Ok(help));
                }
                ',' if depth == 0 => commas += 1,
                _ => {}
            }
        }
        Task::ready(Ok(None))
    }

    fn is_signature_help_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        new_text == "(" || new_text == ","
    }
}

/// Renames every word of the text that is the same as the one at the caret.
struct StoryNames;

impl RenameProvider for StoryNames {
    fn rename(
        &self,
        text: &Rope,
        offset: usize,
        new_name: &str,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<anyhow::Result<Vec<lsp_types::TextEdit>>> {
        // It looks for the name on the UI thread, unlike a language server.
        if text.len() > 10_000 {
            return Task::ready(Err(anyhow::anyhow!("This text is too long to search.")));
        }
        if Rope::from(new_name).word_range(0) != Some(0..new_name.len()) {
            return Task::ready(Err(anyhow::anyhow!("A name has no spaces or symbols.")));
        }
        let name = text.word_at(offset);
        let edits = (text.to_string().match_indices(&name))
            .map(|(start, name)| start..start + name.len())
            .filter(|word| text.word_range(word.start).as_ref() == Some(word))
            .map(|word| {
                let start = text.offset_to_position(word.start);
                let range = lsp_types::Range::new(start, text.offset_to_position(word.end));
                lsp_types::TextEdit::new(range, new_name.into())
            })
            .collect();
        Task::ready(Ok(edits))
    }
}

/// A minimal [`InputHighlighter`] built on `syntect`, for WASM builds, which
/// ship without tree-sitter grammars.
#[cfg(all(target_family = "wasm", not(feature = "tree-sitter")))]
mod syntect_highlighter {
    use std::{collections::HashMap, ops::Range, sync::LazyLock};

    use gpui_kit::component::input::*;
    use gpui_kit::{Context, HighlightStyle, SharedString, Window};
    use syntect::{
        parsing::{ParseState, Scope, ScopeStack, SyntaxSet},
        util::LinesWithEndings,
    };

    /// Loading the default syntax definitions deserializes a few megabytes, so
    /// share one set across every highlighter instance.
    static SYNTAX_SET: LazyLock<SyntaxSet> = LazyLock::new(SyntaxSet::load_defaults_newlines);

    pub(super) struct SyntectHighlighter {
        language: SharedString,
        /// Non-overlapping highlights, ordered by start offset.
        highlights: Vec<(Range<usize>, &'static str)>,
        fold_ranges: Vec<FoldRange>,
        /// Scope ids are cheap to compare but expensive to stringify, so
        /// remember the semantic name each one maps to.
        semantic_names: HashMap<Scope, Option<&'static str>>,
    }

    impl SyntectHighlighter {
        pub(super) fn new(language: &str) -> Option<Self> {
            find_syntax(language)?;

            Some(Self {
                language: language.to_owned().into(),
                highlights: Vec::new(),
                fold_ranges: Vec::new(),
                semantic_names: HashMap::new(),
            })
        }

        fn push_highlight(&mut self, range: Range<usize>, scopes: &ScopeStack) {
            if range.is_empty() {
                return;
            }

            let name = scopes.scopes.iter().rev().find_map(|scope| {
                *self
                    .semantic_names
                    .entry(*scope)
                    .or_insert_with(|| semantic_name(*scope))
            });
            if let Some(name) = name {
                self.highlights.push((range, name));
            }
        }
    }

    impl InputHighlighter for SyntectHighlighter {
        fn language(&self) -> SharedString {
            self.language.clone()
        }

        fn update(
            &mut self,
            _edit: Option<InputEdit>,
            text: &Rope,
            folding: bool,
            _window: &mut Window,
            _cx: &mut Context<EditorState>,
        ) {
            // `syntect` has no incremental mode, so the whole document is
            // reparsed. Read the rope once and reuse it for folding too.
            let text = text.to_string();
            let syntax = find_syntax(self.language.as_ref())
                .unwrap_or_else(|| SYNTAX_SET.find_syntax_plain_text());
            let mut parser = ParseState::new(syntax);
            let mut scopes = ScopeStack::new();
            let mut offset = 0;
            self.highlights.clear();

            for line in LinesWithEndings::from(&text) {
                if let Ok(operations) = parser.parse_line(line, &SYNTAX_SET) {
                    let mut cursor = 0;
                    for (index, operation) in operations {
                        self.push_highlight(offset + cursor..offset + index, &scopes);
                        let _ = scopes.apply(&operation);
                        cursor = index;
                    }
                    self.push_highlight(offset + cursor..offset + line.len(), &scopes);
                }
                offset += line.len();
            }

            self.fold_ranges = if folding {
                brace_fold_ranges(&text)
            } else {
                Vec::new()
            };
        }

        fn styles(
            &self,
            range: &Range<usize>,
            resolver: &dyn HighlightStyleResolver,
        ) -> Vec<(Range<usize>, HighlightStyle)> {
            resolve_styles(&self.highlights, range, resolver)
        }

        fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
            self.fold_ranges.clone()
        }

        fn fold_ranges_for_edit(&self, _: Range<usize>, _: &Rope) -> Vec<FoldRange> {
            self.fold_ranges.clone()
        }
    }

    fn find_syntax(language: &str) -> Option<&'static syntect::parsing::SyntaxReference> {
        SYNTAX_SET
            .find_syntax_by_token(language)
            .or_else(|| SYNTAX_SET.find_syntax_by_extension(language))
    }

    /// Turn the highlights overlapping `range` into gap-free style runs.
    ///
    /// `highlights` is ordered and non-overlapping, so the first candidate is
    /// found by binary search instead of scanning the whole document on every
    /// frame.
    fn resolve_styles(
        highlights: &[(Range<usize>, &'static str)],
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let first = highlights.partition_point(|(highlight, _)| highlight.end <= range.start);
        let mut runs = Vec::new();
        let mut cursor = range.start;

        for (highlight_range, name) in &highlights[first..] {
            if highlight_range.start >= range.end {
                break;
            }

            let start = highlight_range.start.max(range.start);
            let end = highlight_range.end.min(range.end);
            if start >= end || end <= cursor {
                continue;
            }
            if cursor < start {
                runs.push((cursor..start, HighlightStyle::default()));
            }
            runs.push((start..end, resolver.style(name).unwrap_or_default()));
            cursor = end;
        }

        if cursor < range.end {
            runs.push((cursor..range.end, HighlightStyle::default()));
        }
        runs
    }

    fn semantic_name(scope: Scope) -> Option<&'static str> {
        let scope = scope.build_string();
        let name = if scope.starts_with("comment") {
            "comment"
        } else if scope.starts_with("constant.character.escape") {
            "string.escape"
        } else if scope.starts_with("string") {
            "string"
        } else if scope.starts_with("constant.numeric") {
            "number"
        } else if scope.starts_with("constant.language.boolean") {
            "boolean"
        } else if scope.starts_with("keyword.operator") {
            "operator"
        } else if scope.starts_with("keyword") || scope.starts_with("storage") {
            "keyword"
        } else if scope.starts_with("entity.name.function") || scope.starts_with("support.function")
        {
            "function"
        } else if scope.starts_with("entity.name.type")
            || scope.starts_with("entity.name.class")
            || scope.starts_with("support.type")
        {
            "type"
        } else if scope.starts_with("variable") {
            "variable"
        } else if scope.starts_with("constant") {
            "constant"
        } else if scope.starts_with("punctuation") {
            "punctuation"
        } else {
            return None;
        };
        Some(name)
    }

    fn brace_fold_ranges(text: &str) -> Vec<FoldRange> {
        let mut starts = Vec::new();
        let mut ranges = Vec::new();
        for (line_number, line) in text.lines().enumerate() {
            let mut chars = line.chars().peekable();
            let mut quoted = false;
            let mut escaped = false;
            while let Some(character) = chars.next() {
                if !quoted && character == '/' && chars.peek() == Some(&'/') {
                    break;
                }
                if character == '"' && !escaped {
                    quoted = !quoted;
                } else if !quoted && character == '{' {
                    starts.push(line_number);
                } else if !quoted && character == '}' {
                    if let Some(start_line) = starts.pop() {
                        if start_line < line_number {
                            ranges.push(FoldRange::new(start_line, line_number));
                        }
                    }
                }
                escaped = quoted && character == '\\' && !escaped;
                if character != '\\' {
                    escaped = false;
                }
            }
        }
        ranges
    }
}
