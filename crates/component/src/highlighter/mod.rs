mod language_name;
pub use gpui_base::input::{
    Diagnostic, DiagnosticEntry, DiagnosticRelatedInformation, DiagnosticSet, DiagnosticSeverity,
    DiagnosticSummary, DiagnosticTag, RelatedInformation,
};
pub(crate) use language_name::language_name;

mod diagnostic_styles;
pub(crate) use diagnostic_styles::*;

#[cfg(feature = "tree-sitter")]
mod input_adapter;
#[cfg(feature = "tree-sitter")]
pub(crate) use input_adapter::input_highlighter_factory;

// The lighter highlighter, used when tree-sitter is not enabled.
#[cfg(all(feature = "syntect", not(feature = "tree-sitter")))]
mod syntect_backend;
#[cfg(all(feature = "syntect", not(feature = "tree-sitter")))]
mod syntect_parser;
#[cfg(all(feature = "syntect", not(feature = "tree-sitter")))]
pub(crate) use syntect_backend::{highlight_code, input_highlighter_factory};

#[cfg(not(any(feature = "tree-sitter", feature = "syntect")))]
pub(crate) fn input_highlighter_factory() -> gpui_base::input::InputHighlighterFactory {
    std::rc::Rc::new(|_| None)
}

// Native implementation with full tree-sitter support
#[cfg(feature = "tree-sitter")]
mod highlighter;
#[cfg(feature = "tree-sitter")]
mod languages;
#[cfg(feature = "tree-sitter")]
mod registry;

#[cfg(feature = "tree-sitter")]
pub(crate) use highlighter::parse_input_bytes;
#[cfg(feature = "tree-sitter")]
pub use highlighter::*;
#[cfg(feature = "tree-sitter")]
pub use languages::*;
#[cfg(feature = "tree-sitter")]
pub use registry::*;

// WASM stub implementation (no tree-sitter support or disabled)
#[cfg(not(feature = "tree-sitter"))]
mod wasm_stub;
#[cfg(not(feature = "tree-sitter"))]
pub use wasm_stub::*;

fn deserialize_syntax<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<SyntaxColors, D::Error> {
    use serde::Deserialize;

    let mut syntax = serde_json::Value::deserialize(deserializer)?;
    // Existing themes can contain both keys. A serde alias would reject the
    // entire theme set, so only use the dotted key when comment_doc is absent.
    if let Some(fields) = syntax.as_object_mut()
        && let Some(style) = fields.remove("comment.doc")
    {
        fields.entry("comment_doc").or_insert(style);
    }
    SyntaxColors::deserialize(syntax).map_err(serde::de::Error::custom)
}

#[cfg(test)]
mod tests {
    use crate::ThemeSet;

    #[test]
    fn doc_comment_style_accepts_both_theme_keys() {
        let set: ThemeSet = serde_json::from_str(
            r##"{
                "themes": [
                    {"highlight": {"syntax": {"comment.doc": {"color": "#445566"}}}},
                    {"highlight": {"syntax": {"comment_doc": {"color": "#445566"}}}},
                    {"highlight": {"syntax": {
                        "comment.doc": {"color": "#112233"},
                        "comment_doc": {"color": "#445566"}
                    }}},
                    {"highlight": {"syntax": {
                        "comment_doc": {"color": "#445566"},
                        "comment.doc": {"color": "#112233"}
                    }}}
                ]
            }"##,
        )
        .unwrap();
        assert_eq!(set.themes.len(), 4);
        let expected = set.themes[1].highlight.as_ref().unwrap().syntax.comment_doc;
        assert!(expected.is_some());
        for theme in set.themes {
            let colors = theme.highlight.unwrap().syntax;
            assert_eq!(colors.comment_doc, expected);
            let serialized = serde_json::to_value(colors).unwrap();
            assert!(serialized["comment_doc"].is_object());
            assert!(serialized.get("comment.doc").is_none());
        }
    }
}
