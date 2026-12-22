//! Language editing configuration. Grammar resources live in `highlighter`.

pub use gpui_base::input::language_config::LanguageConfig;

use gpui_base::input::{AutoClosingPair, BracketPair, IndentationRules, SyntaxContext};
use regex::Regex;
use std::sync::LazyLock;

struct ComponentLanguages {
    defaults: std::collections::HashMap<&'static str, std::rc::Rc<LanguageConfig>>,
    fallback: std::rc::Rc<LanguageConfig>,
}

impl gpui_base::input::LanguageProvider for ComponentLanguages {
    fn language_name(&self, name: &str) -> gpui::SharedString {
        crate::highlighter::LanguageRegistry::singleton().editing_language_name(name)
    }

    fn config(&self, name: &str) -> std::rc::Rc<LanguageConfig> {
        self.defaults.get(name).unwrap_or(&self.fallback).clone()
    }

    fn syntax_context_provider(
        &self,
        name: &str,
    ) -> Option<std::rc::Rc<dyn gpui_base::input::SyntaxContextProvider>> {
        super::syntax_context::syntax_context_provider(name)
    }
}

pub(crate) fn init(cx: &mut gpui::App) {
    gpui_base::input::set_language_provider(
        std::rc::Rc::new(ComponentLanguages {
            defaults: std::iter::once("text")
                .chain(
                    COMMENTS
                        .iter()
                        .flat_map(|(_, languages)| *languages)
                        .copied(),
                )
                .map(|name| (name, std::rc::Rc::new(default_language_config(name))))
                .collect(),
            fallback: std::rc::Rc::new(LanguageConfig::default()),
        }),
        cx,
    );
}

/// How a language comments a line out.
enum Comment {
    Line(&'static str),
    /// The pair to wrap the line in, for a language without line comments.
    Block(&'static str, &'static str),
}

/// The comment syntax of the built-in languages. JSON has it for JSONC, which
/// shares its name.
const COMMENTS: &[(Comment, &[&str])] = &[
    (
        Comment::Line("//"),
        &[
            "c",
            "cpp",
            "csharp",
            "go",
            "java",
            "javascript",
            "json",
            "kotlin",
            "php",
            "proto",
            "rust",
            "scala",
            "swift",
            "tsx",
            "typescript",
            "zig",
        ],
    ),
    (
        Comment::Line("#"),
        &[
            "bash", "cmake", "elixir", "graphql", "make", "python", "ruby", "toml", "yaml",
        ],
    ),
    (Comment::Line("--"), &["lua", "sql"]),
    (Comment::Block("/*", "*/"), &["css"]),
    (
        Comment::Block("<!--", "-->"),
        &["astro", "ejs", "erb", "html", "markdown", "svelte"],
    ),
];

/// Language editing defaults. Editor preferences are stored separately on EditorState.
/// Unknown languages use structural bracket indentation; only Python treats a colon
/// as a block opener. Plain text has no structural or automatic pairs.
fn default_language_config(language: &str) -> LanguageConfig {
    static PYTHON_INDENT: LazyLock<IndentationRules> = LazyLock::new(|| {
        IndentationRules::new(
            Regex::new(r"[\{\(\[:]\s*$").unwrap(),
            Regex::new(r"^\s*[\}\)\]]").unwrap(),
        )
    });
    let language = language.to_lowercase();
    let config = match language.as_str() {
        "text" => LanguageConfig::default()
            .brackets([])
            .auto_closing_pairs([]),
        "json" => LanguageConfig::default()
            .brackets([BracketPair::new("{", "}"), BracketPair::new("[", "]")])
            .auto_closing_pairs(
                [
                    AutoClosingPair::new("{", "}"),
                    AutoClosingPair::new("[", "]"),
                    AutoClosingPair::new("\"", "\""),
                ]
                .into_iter()
                .map(|p| p.not_in([SyntaxContext::String, SyntaxContext::Comment])),
            ),
        "python" => LanguageConfig::default().indentation_rules(PYTHON_INDENT.clone()),
        _ => LanguageConfig::default(),
    };
    let comment = COMMENTS
        .iter()
        .find(|(_, languages)| languages.contains(&language.as_str()));
    match comment {
        Some((Comment::Line(start), _)) => config.line_comment(*start),
        Some((Comment::Block(open, close), _)) => config.block_comment(*open, *close),
        None => config,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_has_no_editing_rules() {
        let rules = default_language_config("text");
        assert!(rules.brackets.is_empty());
        assert!(rules.auto_closing_pairs.unwrap().is_empty());
        assert!(rules.indentation_rules.is_none());
    }

    #[test]
    fn json_only_closes_json_delimiters() {
        let rules = default_language_config("json");
        let pairs = rules.auto_closing_pairs.unwrap();
        assert_eq!(pairs.len(), 3);
        assert!(
            pairs
                .iter()
                .all(|p| p.open.as_ref() != "'" && p.open.as_ref() != "(")
        );
    }

    #[test]
    fn comments_follow_the_language() {
        for (name, start) in [("rust", "//"), ("jsonc", "//"), ("py", "#"), ("sql", "--")] {
            let config = default_language_config(&crate::highlighter::language_name(name));
            assert_eq!(config.line_comment.as_deref(), Some(start), "{name}");
        }
        for (name, open) in [("css", "/*"), ("html", "<!--"), ("md", "<!--")] {
            let config = default_language_config(&crate::highlighter::language_name(name));
            assert_eq!(config.line_comment, None, "{name}");
            assert_eq!(config.block_comment.unwrap().open, open, "{name}");
        }
        for name in ["text", "diff", "unknown"] {
            let config = default_language_config(name);
            assert_eq!(config.line_comment, None, "{name}");
            assert_eq!(config.block_comment, None, "{name}");
        }
    }

    #[test]
    fn colon_indentation_is_language_specific() {
        assert!(
            default_language_config("python")
                .indentation_rules
                .unwrap()
                .increase_indent_pattern
                .unwrap()
                .is_match("if enabled:")
        );
        for language in ["rust", "javascript", "json", "unknown"] {
            assert!(
                default_language_config(language)
                    .indentation_rules
                    .is_none()
            );
        }
    }
}
