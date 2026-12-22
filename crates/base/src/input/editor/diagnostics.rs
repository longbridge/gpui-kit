use std::{
    cmp::Ordering,
    ops::{Deref, Range},
};

use gpui::SharedString;
use ropey::Rope;
use sum_tree::{Bias, SeekTarget, SumTree};

use crate::input::{Position, RopeExt as _};

pub type DiagnosticRelatedInformation = lsp_types::DiagnosticRelatedInformation;
pub(super) type CodeDescription = lsp_types::CodeDescription;
pub type RelatedInformation = lsp_types::DiagnosticRelatedInformation;
pub type DiagnosticTag = lsp_types::DiagnosticTag;

#[derive(Debug, Eq, PartialEq, Clone, Default)]
pub struct Diagnostic {
    /// The range [`Position`] at which the message applies.
    ///
    /// This is the column, character range within a single line.
    pub range: Range<Position>,

    /// The diagnostic's severity. Can be omitted. If omitted it is up to the
    /// client to interpret diagnostics as error, warning, info or hint.
    pub severity: DiagnosticSeverity,

    /// The diagnostic's code. Can be omitted.
    pub code: Option<SharedString>,

    pub code_description: Option<CodeDescription>,

    /// A human-readable string describing the source of this
    /// diagnostic, e.g. 'typescript' or 'super lint'.
    pub source: Option<SharedString>,

    /// The diagnostic's message.
    pub message: SharedString,

    /// An array of related diagnostic information, e.g. when symbol-names within
    /// a scope collide all definitions can be marked via this property.
    pub related_information: Option<Vec<DiagnosticRelatedInformation>>,

    /// Additional metadata about the diagnostic.
    pub tags: Option<Vec<DiagnosticTag>>,

    /// A data entry field that is preserved between a `textDocument/publishDiagnostics`
    /// notification and `textDocument/codeAction` request.
    ///
    /// @since 3.16.0
    pub data: Option<serde_json::Value>,
}

impl From<lsp_types::Diagnostic> for Diagnostic {
    fn from(value: lsp_types::Diagnostic) -> Self {
        Self {
            range: value.range.start..value.range.end,
            severity: value
                .severity
                .map(Into::into)
                .unwrap_or(DiagnosticSeverity::Info),
            code: value.code.map(|c| match c {
                lsp_types::NumberOrString::Number(n) => SharedString::from(n.to_string()),
                lsp_types::NumberOrString::String(s) => SharedString::from(s),
            }),
            code_description: value.code_description,
            source: value.source.map(|s| s.into()),
            message: value.message.into(),
            related_information: value.related_information,
            tags: value.tags,
            data: value.data,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiagnosticSeverity {
    #[default]
    Hint,
    Error,
    Warning,
    Info,
}

impl From<lsp_types::DiagnosticSeverity> for DiagnosticSeverity {
    fn from(value: lsp_types::DiagnosticSeverity) -> Self {
        match value {
            lsp_types::DiagnosticSeverity::ERROR => Self::Error,
            lsp_types::DiagnosticSeverity::WARNING => Self::Warning,
            lsp_types::DiagnosticSeverity::INFORMATION => Self::Info,
            lsp_types::DiagnosticSeverity::HINT => Self::Hint,
            _ => Self::Info, // Default to Info if unknown
        }
    }
}

impl Diagnostic {
    pub fn new(range: Range<impl Into<Position>>, message: impl Into<SharedString>) -> Self {
        Self {
            range: range.start.into()..range.end.into(),
            message: message.into(),
            ..Default::default()
        }
    }

    pub fn with_severity(mut self, severity: impl Into<DiagnosticSeverity>) -> Self {
        self.severity = severity.into();
        self
    }

    pub fn with_code(mut self, code: impl Into<SharedString>) -> Self {
        self.code = Some(code.into());
        self
    }

    pub fn with_source(mut self, source: impl Into<SharedString>) -> Self {
        self.source = Some(source.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiagnosticEntry {
    /// The byte range of the diagnostic in the rope.
    pub range: Range<usize>,
    pub diagnostic: Diagnostic,
}

impl Deref for DiagnosticEntry {
    type Target = Diagnostic;

    fn deref(&self) -> &Self::Target {
        &self.diagnostic
    }
}

#[derive(Debug, Default, Clone)]
pub struct DiagnosticSummary {
    count: usize,
    start: usize,
    end: usize,
}

impl sum_tree::Item for DiagnosticEntry {
    type Summary = DiagnosticSummary;
    fn summary(&self, _cx: &()) -> Self::Summary {
        DiagnosticSummary {
            count: 1,
            start: self.range.start,
            end: self.range.end,
        }
    }
}

impl sum_tree::Summary for DiagnosticSummary {
    type Context<'a> = &'a ();
    fn zero(_: Self::Context<'_>) -> Self {
        DiagnosticSummary {
            count: 0,
            start: usize::MIN,
            end: usize::MIN,
        }
    }

    fn add_summary(&mut self, other: &Self, _: Self::Context<'_>) {
        self.start = other.start;
        // An entry may end before an earlier one that it lies inside.
        self.end = self.end.max(other.end);
        self.count += other.count;
    }
}

/// For seeking by byte range.
impl SeekTarget<'_, DiagnosticSummary, DiagnosticSummary> for usize {
    fn cmp(&self, other: &DiagnosticSummary, _: &()) -> Ordering {
        if *self < other.start {
            Ordering::Less
        } else if *self > other.end {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    }
}

#[derive(Debug, Clone)]
pub struct DiagnosticSet {
    text: Rope,
    diagnostics: SumTree<DiagnosticEntry>,
}

impl DiagnosticSet {
    pub fn new(text: &Rope) -> Self {
        Self {
            text: text.clone(),
            diagnostics: SumTree::new(&()),
        }
    }

    pub fn reset(&mut self, text: &Rope) {
        self.text = text.clone();
        self.clear();
    }

    pub fn push(&mut self, diagnostic: impl Into<Diagnostic>) {
        let diagnostic = diagnostic.into();
        let start = self.text.position_to_offset(&diagnostic.range.start);
        let end = self.text.position_to_offset(&diagnostic.range.end);

        let entry = DiagnosticEntry {
            range: start..end,
            diagnostic,
        };
        // A lookup seeks by offset, so the entries stay in document order,
        // which a language server does not promise to report them in.
        let mut cursor = self.diagnostics.cursor::<DiagnosticSummary>(&());
        let mut diagnostics = cursor.slice(&start, Bias::Right);
        diagnostics.push(entry, &());
        diagnostics.append(cursor.suffix(), &());
        drop(cursor);
        self.diagnostics = diagnostics;
    }

    pub fn extend<D, I>(&mut self, diagnostics: D)
    where
        D: IntoIterator<Item = I>,
        I: Into<Diagnostic>,
    {
        for diagnostic in diagnostics {
            self.push(diagnostic.into());
        }
    }

    pub fn len(&self) -> usize {
        self.diagnostics.summary().count
    }

    pub fn clear(&mut self) {
        self.diagnostics = SumTree::new(&());
    }

    pub fn is_empty(&self) -> bool {
        self.diagnostics.is_empty()
    }

    pub fn range(&self, range: Range<usize>) -> impl Iterator<Item = &DiagnosticEntry> {
        let mut cursor = self.diagnostics.cursor::<DiagnosticSummary>(&());
        cursor.seek(&range.start, Bias::Left);
        std::iter::from_fn(move || {
            while let Some(entry) = cursor.item() {
                if entry.range.start >= range.end {
                    break;
                }
                cursor.next();
                // Entries inside an earlier one may end before the range.
                if entry.range.end >= range.start {
                    return Some(entry);
                }
            }
            None
        })
    }

    pub fn for_offset(&self, offset: usize) -> Option<&DiagnosticEntry> {
        self.range(offset..offset + 1).next()
    }

    #[allow(unused)]
    pub fn iter(&self) -> impl Iterator<Item = &DiagnosticEntry> {
        self.diagnostics.iter()
    }
}

#[cfg(test)]
mod tests {
    use crate::input::Position;

    #[test]
    fn test_diagnostic() {
        use ropey::Rope;

        use super::{Diagnostic, DiagnosticSet, DiagnosticSeverity};

        let text = Rope::from("Hello, 你好warld!\nThis is a test.\nGoodbye, world!");
        let mut diagnostics = DiagnosticSet::new(&text);

        diagnostics.push(
            Diagnostic::new(
                Position::new(0, 7)..Position::new(0, 17),
                "Spelling mistake",
            )
            .with_severity(DiagnosticSeverity::Warning),
        );
        diagnostics.push(
            Diagnostic::new(Position::new(2, 9)..Position::new(2, 14), "Syntax error")
                .with_severity(DiagnosticSeverity::Error),
        );

        assert_eq!(diagnostics.len(), 2);
        let items = diagnostics.iter().collect::<Vec<_>>();

        assert_eq!(items[0].message.as_str(), "Spelling mistake");
        assert_eq!(items[0].range, 7..19);

        assert_eq!(items[1].message.as_str(), "Syntax error");
        assert_eq!(items[1].range, 45..50);

        let items = diagnostics.range(6..48).collect::<Vec<_>>();
        assert_eq!(items.len(), 2);

        let item = diagnostics.for_offset(10).unwrap();
        assert_eq!(item.message.as_str(), "Spelling mistake");

        let item = diagnostics.for_offset(30);
        assert!(item.is_none());

        let item = diagnostics.for_offset(46).unwrap();
        assert_eq!(item.message.as_str(), "Syntax error");

        diagnostics.push(
            Diagnostic::new(Position::new(1, 5)..Position::new(1, 7), "Info message")
                .with_severity(DiagnosticSeverity::Info),
        );
        assert_eq!(diagnostics.len(), 3);

        // Pushed last, but found where it stands in the text.
        let item = diagnostics.for_offset(26).unwrap();
        assert_eq!(item.message.as_str(), "Info message");
        let messages = |range| {
            diagnostics
                .range(range)
                .map(|entry| entry.message.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(messages(20..44), ["Info message"]);
        assert_eq!(
            messages(0..text.len()),
            ["Spelling mistake", "Info message", "Syntax error"]
        );

        // Pushed backwards, in a set too large for one leaf of the tree.
        let text = Rope::from("abcdefgh\n".repeat(200));
        let mut diagnostics = DiagnosticSet::new(&text);
        for line in (0..200).rev() {
            diagnostics.push(Diagnostic::new(
                Position::new(line, 2)..Position::new(line, 5),
                format!("{line}"),
            ));
        }
        for line in 0..200 {
            let item = diagnostics.for_offset(line * 9 + 3).unwrap();
            assert_eq!(item.message.as_str(), format!("{line}"));
            assert!(diagnostics.for_offset(line * 9 + 7).is_none());
        }
        diagnostics.clear();
        assert_eq!(diagnostics.len(), 0);
    }

    /// A long diagnostic is found below the short ones inside it, also when
    /// they fill a leaf of the tree.
    #[test]
    fn test_diagnostic_around_others() {
        use ropey::Rope;

        use super::{Diagnostic, DiagnosticSet};

        let text = Rope::from("abcdefgh\n".repeat(200));
        let mut diagnostics = DiagnosticSet::new(&text);
        diagnostics.push(Diagnostic::new(
            Position::new(0, 0)..Position::new(150, 0),
            "outer",
        ));
        for line in 0..40 {
            diagnostics.push(Diagnostic::new(
                Position::new(line, 2)..Position::new(line, 5),
                format!("{line}"),
            ));
        }
        diagnostics.push(Diagnostic::new(
            Position::new(100, 2)..Position::new(100, 5),
            "100",
        ));

        let messages = |range| {
            diagnostics
                .range(range)
                .map(|entry| entry.message.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            diagnostics.for_offset(90 * 9 + 3).unwrap().message.as_str(),
            "outer"
        );
        assert_eq!(messages(90 * 9..95 * 9), ["outer"]);
        assert_eq!(messages(99 * 9..101 * 9), ["outer", "100"]);
        assert_eq!(messages(0..9), ["outer", "0"]);
        assert!(diagnostics.for_offset(160 * 9).is_none());
    }
}
