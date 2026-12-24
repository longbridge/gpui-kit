use std::rc::Rc;

#[cfg(feature = "tree-sitter")]
use gpui_base::input::Rope;
use gpui_base::input::SyntaxContextProvider;

/// A syntax-context provider for `language`, or `None` when no grammar is
/// compiled in (unknown language, plain text, or feature disabled).
#[cfg(feature = "tree-sitter")]
pub(crate) fn syntax_context_provider(language: &str) -> Option<Rc<dyn SyntaxContextProvider>> {
    use crate::highlighter::LanguageRegistry;

    let grammar = LanguageRegistry::singleton().grammar(language).ok()?;
    TreeSitterSyntaxContext::new(grammar)
        .map(|provider| Rc::new(provider) as Rc<dyn SyntaxContextProvider>)
}

/// No tree-sitter support: no provider, engine falls back to heuristics.
#[cfg(not(feature = "tree-sitter"))]
pub(crate) fn syntax_context_provider(_language: &str) -> Option<Rc<dyn SyntaxContextProvider>> {
    None
}

/// Tree-sitter backed syntax context for editing decisions.
///
/// Caches the tree for unchanged text and classifies an offset by
/// walking the named node and its ancestors for `string` / `comment` kinds.
/// Generic across grammars: no per-language queries needed for this coarse
/// classification.
#[cfg(feature = "tree-sitter")]
pub(crate) struct TreeSitterSyntaxContext {
    parser: std::cell::RefCell<tree_sitter::Parser>,
    /// The last queried text and its tree, or `None` when that text's parse
    /// ran out of budget. Cloning a `Rope` shares its storage, so the cache
    /// holds no second copy of the document.
    tree: std::cell::RefCell<Option<(Rope, Option<tree_sitter::Tree>)>>,
}

#[cfg(feature = "tree-sitter")]
impl TreeSitterSyntaxContext {
    /// Synchronous parse budget per query; mirrors the highlighter's sync path.
    const PARSE_BUDGET: std::time::Duration = std::time::Duration::from_millis(5);

    fn new(language: tree_sitter::Language) -> Option<Self> {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&language).ok()?;
        Some(Self {
            parser: std::cell::RefCell::new(parser),
            tree: std::cell::RefCell::new(None),
        })
    }

    /// Whether the comment starting at `start` opens with `#` or `//`.
    fn starts_line_comment(text: &Rope, start: usize) -> bool {
        match text.get_byte(start) {
            Some(b'#') => true,
            Some(b'/') => text.get_byte(start + 1) == Some(b'/'),
            _ => false,
        }
    }

    /// The strings and comments in `range`, clipped to it, in order and without
    /// overlaps. The code in a string, such as an interpolation, is not a part of
    /// them. Character literals and regular expressions count as strings.
    ///
    /// One walk over the nodes in `range`, without recursion, because they can be
    /// nested thousands deep.
    pub(crate) fn contexts_in(
        tree: &tree_sitter::Tree,
        range: &std::ops::Range<usize>,
    ) -> Vec<(std::ops::Range<usize>, gpui_base::input::SyntaxContext)> {
        use gpui_base::input::SyntaxContext;

        let classify = |kind: &str| match kind {
            "char_literal" | "character_literal" | "rune_literal" | "character" | "charlist"
            | "regex" | "quoted_argument" | "bracket_argument" => Some(SyntaxContext::String),
            "interpolated_expression" | "string_interpolation" | "bitstring" => {
                Some(SyntaxContext::Code)
            }
            _ => Self::classify(kind),
        };
        let mut contexts: Vec<(std::ops::Range<usize>, SyntaxContext)> = Vec::new();
        // The nodes that the walk is in and that change the context: depth, end and context.
        let mut enclosing: Vec<(usize, usize, SyntaxContext)> = Vec::new();
        // The names of the kinds are read once each.
        let mut kinds = vec![None; tree.language().node_kind_count()];
        let mut cursor = tree.walk();
        // `TreeCursor::depth` counts all the ancestors each time.
        let mut depth = 0;
        'nodes: loop {
            let node = cursor.node();
            // Not in a node before `range`, nor in one that a deletion left empty.
            if node.end_byte() > range.start.max(node.start_byte()) {
                if node.is_named()
                    && let Some(kind) = kinds.get_mut(usize::from(node.kind_id()))
                    && let Some(context) = *kind.get_or_insert_with(|| classify(node.kind()))
                    && enclosing.last().is_none_or(|(.., outer)| *outer != context)
                {
                    if let Some((last, _)) = contexts.last_mut() {
                        last.end = last.end.min(node.start_byte());
                    }
                    contexts.push((node.byte_range(), context));
                    enclosing.push((depth, node.end_byte(), context));
                }
                if Self::goto_first_child_near(&mut cursor, range.start) {
                    if cursor.node().start_byte() < range.end {
                        depth += 1;
                        continue;
                    }
                    cursor.goto_parent();
                }
            }
            loop {
                let end = cursor.node().end_byte();
                if enclosing.pop_if(|(at, ..)| *at == depth).is_some()
                    && let Some(&(_, outer_end, context)) = enclosing.last()
                {
                    contexts.push((end..outer_end, context));
                }
                if end < range.end
                    && cursor.goto_next_sibling()
                    && cursor.node().start_byte() < range.end
                {
                    continue 'nodes;
                }
                if !cursor.goto_parent() {
                    break 'nodes;
                }
                depth -= 1;
            }
        }
        contexts.retain_mut(|(found, context)| {
            *found = found.start.max(range.start)..found.end.min(range.end);
            found.start < found.end && *context != SyntaxContext::Code
        });
        contexts
    }

    /// Move to the child at `offset`, or to one a little before it. A node can have
    /// thousands of children.
    fn goto_first_child_near(cursor: &mut tree_sitter::TreeCursor, offset: usize) -> bool {
        let node = cursor.node();
        if node.child_count() == 0 {
            return false;
        }
        // The seek also finds nothing if `offset` is in a blank that ends a hidden
        // node, as between two Go functions. A seek from further back starts at an
        // earlier child.
        let mut back = 0;
        while offset.saturating_sub(back) > node.start_byte() {
            if cursor.goto_first_child_for_byte(offset - back).is_some() {
                return true;
            }
            back = back * 2 + 1;
        }
        cursor.goto_first_child()
    }

    fn classify(kind: &str) -> Option<gpui_base::input::SyntaxContext> {
        let lower = kind.to_lowercase();
        if lower == "interpolation" || lower == "template_substitution" {
            Some(gpui_base::input::SyntaxContext::Code)
        } else if lower.contains("comment") {
            Some(gpui_base::input::SyntaxContext::Comment)
        } else if lower.contains("string") {
            Some(gpui_base::input::SyntaxContext::String)
        } else {
            None
        }
    }
}

#[cfg(feature = "tree-sitter")]
impl SyntaxContextProvider for TreeSitterSyntaxContext {
    fn context_at(&self, text: &Rope, offset: usize) -> gpui_base::input::SyntaxContext {
        use ropey::extra::esoterica::ropes_are_instances;
        use std::ops::ControlFlow;

        let offset = offset.min(text.len());
        let mut cached = self.tree.borrow_mut();
        let is_cached = cached.as_mut().is_some_and(|(cached_text, _)| {
            // `==` reads both texts whole, and bracket matching asks about many
            // offsets of one text.
            if !ropes_are_instances(cached_text, text) {
                if cached_text != text {
                    return false;
                }
                *cached_text = text.clone();
            }
            true
        });
        if !is_cached {
            let start = web_time::Instant::now();
            let mut progress = |_: &tree_sitter::ParseState| -> ControlFlow<()> {
                if start.elapsed() > Self::PARSE_BUDGET {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            };
            let options = tree_sitter::ParseOptions::new().progress_callback(&mut progress);
            let mut parser = self.parser.borrow_mut();
            // No InputEdit is available here, so an old tree cannot be reused
            // after the source changes.
            let tree = parser.parse_with_options(
                &mut |byte_offset, _| crate::highlighter::parse_input_bytes(text, byte_offset),
                None,
                Some(options),
            );
            if tree.is_none() {
                // A timed-out parse must not resume against a different source.
                parser.reset();
            }
            // Remember a timed-out text too, so repeated queries on it answer
            // `Code` at once instead of spending the budget again.
            *cached = Some((text.clone(), tree));
        }
        let Some((_, Some(tree))) = cached.as_ref() else {
            return gpui_base::input::SyntaxContext::Code;
        };
        let mut node = tree.root_node().descendant_for_byte_range(offset, offset);
        // At the very end the range may match nothing; try the last byte.
        if node.is_none() && offset > 0 {
            node = tree
                .root_node()
                .descendant_for_byte_range(offset - 1, offset - 1);
        }
        let mut current = node;
        while let Some(n) = current {
            if n.is_named() {
                if let Some(context) = Self::classify(n.kind()) {
                    // String delimiters delimit the scope: inserting at its start
                    // is outside, while inserting before its end is inside.
                    if context == gpui_base::input::SyntaxContext::String
                        && offset == n.start_byte()
                        && matches!(
                            n.kind(),
                            "string"
                                | "string_literal"
                                | "raw_string_literal"
                                | "template_string"
                                | "string_start"
                        )
                    {
                        return gpui_base::input::SyntaxContext::Code;
                    }
                    return context;
                }
            }
            current = n.parent();
        }
        // A zero-width query at a line comment's end may select the enclosing
        // node. Insertion there still extends the comment, unlike insertion
        // after a block comment's closing delimiter.
        if offset > 0 && !matches!(text.byte(offset - 1), b'\n' | b'\r') {
            let mut previous = tree
                .root_node()
                .descendant_for_byte_range(offset - 1, offset);
            while let Some(node) = previous {
                if node.end_byte() == offset
                    && Self::classify(node.kind()) == Some(gpui_base::input::SyntaxContext::Comment)
                {
                    if node.kind() == "line_comment"
                        || (node.kind() == "comment"
                            && Self::starts_line_comment(text, node.start_byte()))
                    {
                        return gpui_base::input::SyntaxContext::Comment;
                    }
                }
                previous = node.parent();
            }
        }
        gpui_base::input::SyntaxContext::Code
    }
}

#[cfg(all(test, feature = "tree-sitter"))]
mod tests {
    use super::*;

    fn json_provider() -> Rc<dyn SyntaxContextProvider> {
        syntax_context_provider("json").expect("json grammar must be compiled in")
    }

    #[cfg(all(feature = "tree-sitter-python", feature = "tree-sitter-rust"))]
    #[test]
    fn comment_end_tracks_insertion_context() {
        use gpui_base::input::{Rope, SyntaxContext};
        for (language, source, offset, expected) in [
            ("python", "# note", 6, SyntaxContext::Comment),
            ("python", "# note\n", 6, SyntaxContext::Comment),
            ("python", "# note\n", 7, SyntaxContext::Code),
            ("rust", "// note", 7, SyntaxContext::Comment),
            ("rust", "/// note\n", 8, SyntaxContext::Comment),
            ("rust", "/// note\n", 9, SyntaxContext::Code),
            ("rust", "/* note */", 10, SyntaxContext::Code),
        ] {
            let provider = syntax_context_provider(language).unwrap();
            assert_eq!(
                provider.context_at(&Rope::from_str(source), offset),
                expected,
                "{source:?} at {offset}"
            );
        }
    }

    #[cfg(all(feature = "tree-sitter-cmake", not(target_family = "wasm")))]
    #[test]
    fn closed_bracket_comment_is_not_a_line_comment() {
        use gpui_base::input::{Rope, SyntaxContext};
        let provider = syntax_context_provider("cmake").unwrap();
        let text = Rope::from_str("#[[ note ]]");
        assert_eq!(provider.context_at(&text, text.len()), SyntaxContext::Code);
    }

    #[test]
    fn json_string_content_is_string_context() {
        use gpui_base::input::{Rope, SyntaxContext};

        let provider = json_provider();
        // {"key": "value"} — offset inside "value".
        let text = Rope::from_str(r#"{"key": "value"}"#);
        assert_eq!(
            provider.context_at(&text, 10),
            SyntaxContext::String,
            "inside string literal"
        );
    }

    #[test]
    fn json_punctuation_is_code_context() {
        use gpui_base::input::{Rope, SyntaxContext};

        let provider = json_provider();
        let text = Rope::from_str(r#"{"key": "value"}"#);
        assert_eq!(
            provider.context_at(&text, 0),
            SyntaxContext::Code,
            "opening brace"
        );
        assert_eq!(
            provider.context_at(&text, 7),
            SyntaxContext::Code,
            "colon between pairs"
        );
    }

    #[test]
    fn test_changed_source_matches_fresh_provider() {
        use gpui_base::input::{Rope, SyntaxContext};
        let provider = json_provider();
        let old = Rope::from_str(r#"{"key": "value"}"#);
        assert_eq!(provider.context_at(&old, 10), SyntaxContext::String);
        let new = Rope::from_str(r#"{"key": 1234567}"#);
        let fresh = json_provider().context_at(&new, 10);
        assert_eq!(fresh, SyntaxContext::Code);
        assert_eq!(provider.context_at(&new, 10), fresh);
    }

    /// Ask about every piece of `source`. In `expected`, a string is `s`, a comment
    /// `#` and code a blank.
    fn assert_contexts(language: tree_sitter::Language, source: &str, expected: &str) {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&language).unwrap();
        let tree = parser.parse(source, None).unwrap();
        for start in 0..=source.len() {
            for end in start..=source.len() {
                let mut marks = String::new();
                for (range, context) in
                    super::TreeSitterSyntaxContext::contexts_in(&tree, &(start..end))
                {
                    assert!(start + marks.len() <= range.start && range.start < range.end);
                    marks.push_str(&" ".repeat(range.start - start - marks.len()));
                    let mark = match context {
                        gpui_base::input::SyntaxContext::Comment => "#",
                        _ => "s",
                    };
                    marks.push_str(&mark.repeat(range.len()));
                }
                assert!(marks.len() <= end - start, "{source}: {start}..{end}");
                assert_eq!(
                    marks.trim_end(),
                    expected[start..end].trim_end(),
                    "{source}: {start}..{end}"
                );
            }
        }
    }

    #[cfg(feature = "tree-sitter-python")]
    #[test]
    fn strings_and_comments_are_told_without_the_code_in_them() {
        assert_contexts(
            tree_sitter_python::LANGUAGE.into(),
            "a = f\"x{b['[']}y{c}\" # [\n[1]",
            "    sss   sss  s   s ###    ",
        );
    }

    #[cfg(feature = "tree-sitter-go")]
    #[test]
    fn a_blank_before_a_function_does_not_hide_its_strings() {
        assert_contexts(
            tree_sitter_go::LANGUAGE.into(),
            "package p\n\n\nfunc f() { g(\"}\", '}') }",
            "                         sss  sss    ",
        );
    }

    #[cfg(feature = "tree-sitter-javascript")]
    #[test]
    fn a_regular_expression_is_told_as_a_string() {
        assert_contexts(
            tree_sitter_javascript::LANGUAGE.into(),
            "f(/[(]/, `(${g()}`)",
            "  sssss  ss      s ",
        );
    }

    #[test]
    fn strings_are_told_in_brackets_nested_thousands_deep() {
        let deep = 20_000;
        let source = format!("{}\"[\"{}", "[".repeat(deep), "]".repeat(deep));
        let mut parser = tree_sitter::Parser::new();
        let language = tree_sitter_json::LANGUAGE.into();
        parser.set_language(&language).unwrap();
        let tree = parser.parse(&source, None).unwrap();
        let contexts =
            super::TreeSitterSyntaxContext::contexts_in(&tree, &(deep - 100..deep + 100));
        let marked = contexts.iter().map(|(range, _)| range.len()).sum::<usize>();
        assert_eq!((contexts[0].0.start, marked), (deep, 3));
    }

    #[test]
    fn a_copy_of_the_text_is_compared_once() {
        use gpui_base::input::{Rope, SyntaxContext};
        use ropey::extra::esoterica::ropes_are_instances;
        let provider =
            super::TreeSitterSyntaxContext::new(tree_sitter_json::LANGUAGE.into()).unwrap();
        // As after an edit and its undo: another rope with the same text.
        for text in ["[\"a\"]", "[\"a\"]"].map(Rope::from_str) {
            assert_eq!(provider.context_at(&text, 2), SyntaxContext::String);
            let cached = provider.tree.borrow();
            assert!(ropes_are_instances(&cached.as_ref().unwrap().0, &text));
        }
    }

    #[test]
    fn unknown_language_has_no_provider() {
        assert!(syntax_context_provider("not-a-language").is_none());
    }
}
