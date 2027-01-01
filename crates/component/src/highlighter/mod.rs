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

#[cfg(test)]
mod tests {
    use super::SyntaxColors;

    #[test]
    fn doc_comment_style_accepts_both_theme_keys() {
        for key in ["comment.doc", "comment_doc"] {
            let colors: SyntaxColors = serde_json::from_value(serde_json::json!({
                "comment": { "color": "#112233" },
                (key): { "color": "#445566" },
            }))
            .unwrap();
            assert_ne!(
                colors.style("comment.doc").unwrap().color,
                colors.style("comment").unwrap().color,
                "{key}"
            );
            let serialized = serde_json::to_value(colors).unwrap();
            assert!(serialized["comment_doc"].is_object());
        }
    }
}
