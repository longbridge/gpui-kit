//! Runs syntect's syntax definitions over a line of text.
//!
//! This is the line parser of syntect 5.3.0 (`ParseState::parse_line`) over
//! syntect's own contexts and patterns, with one rule added: a line always
//! ends. A syntax can switch between contexts on matches that take no text, and
//! syntect notices only the simplest way that repeats. In the others, such as
//! `i++ /* next */` in JavaScript, its parser never returns.
//!
//! Syntect has the same kind of limit on its main branch. Once a release with
//! it is out, `ParseState` can take this module's place again.
//!
//! Adapted from syntect, MIT License, Copyright (c) 2017 Tristan Hume, Keith
//! Hall, Google Inc and other contributors:
//! <https://github.com/trishume/syntect/blob/v5.3.0/LICENSE.txt>

use std::{
    collections::{HashMap, hash_map::Entry},
    hash::{BuildHasherDefault, Hasher},
    ptr,
    rc::Rc,
    sync::{LazyLock, Mutex, PoisonError},
};

use serde_json::json;
use syntect::parsing::{
    Region, ScopeStackOp, SyntaxReference, SyntaxSet,
    syntax_definition::{
        Context, ContextId, ContextReference, MatchOperation, MatchPattern, Pattern,
    },
};

/// How many times a line may change context at one position without reading any
/// text. Real code stays below 20; Sublime Text also stops at 33.
const MAX_IDLE_CHANGES: usize = 33;

/// How many times a line may move on to leave such a loop. A line that needs
/// more keeps the rest of its text unparsed.
const MAX_LOOP_STEPS: usize = 16;

/// The deepest stack a line may push to, as in syntect.
const MAX_DEPTH: usize = 100;

/// Where each pattern matches next in the current line, if it does.
type Matches = HashMap<*const MatchPattern, Option<Rc<Region>>, BuildHasherDefault<PointerHasher>>;

/// Parses a document line by line, keeping the open contexts between lines.
pub(super) struct LineParser {
    syntaxes: &'static SyntaxSet,
    stack: Vec<Frame>,
    /// The depths at which a pattern of a `with_prototype` pushed a context;
    /// the `with_prototype`s below the last of them do not apply.
    prototype_starts: Vec<usize>,
    first_line: bool,
    matches: Matches,
    region: Region,
}

struct Frame {
    context: &'static Context,
    prototype: Option<&'static Context>,
    with_prototypes: Vec<&'static Context>,
    /// What the pattern that opened this context captured, and in which line,
    /// for patterns that refer back to it.
    captures: Option<(Rc<Region>, Rc<str>)>,
}

/// The pattern that applies next.
struct Match {
    region: Rc<Region>,
    pattern: &'static MatchPattern,
    from_with_prototype: bool,
    /// Whether this pop would only undo a push at the same position.
    would_loop: bool,
}

/// The progress within one line.
#[derive(Default)]
struct Line {
    position: usize,
    /// The position and the stack depth after the last push that read no text.
    idle_push: (usize, usize),
    /// The context changes at `position` that read no text.
    idle_changes: usize,
    loop_steps: usize,
    operations: Vec<(usize, ScopeStackOp)>,
}

impl LineParser {
    /// A parser at the start of a document, or `None` for a syntax that is not
    /// part of `syntaxes`.
    pub(super) fn new(
        syntaxes: &'static SyntaxSet,
        syntax: &'static SyntaxReference,
    ) -> Option<Self> {
        let start = start_context(syntaxes, syntax)?;
        Some(Self {
            syntaxes,
            stack: vec![Frame {
                context: start,
                prototype: None,
                with_prototypes: Vec::new(),
                captures: None,
            }],
            prototype_starts: Vec::new(),
            first_line: true,
            matches: HashMap::with_capacity_and_hasher(128, BuildHasherDefault::default()),
            region: Region::new(),
        })
    }

    /// The scope changes in `line`, ordered by position, or `None` if the
    /// syntax refers to a context that does not exist.
    pub(super) fn parse_line(&mut self, line: &str) -> Option<Vec<(usize, ScopeStackOp)>> {
        self.matches.clear();
        let mut state = Line::default();
        if self.first_line {
            if let Some(scope) = self.stack.last()?.context.meta_content_scope.first() {
                state.operations.push((0, ScopeStackOp::Push(*scope)));
            }
            self.first_line = false;
        }
        while self.parse_token(line, &mut state)? {}
        Some(state.operations)
    }

    /// Applies the next match; `false` at the end of the line.
    fn parse_token(&mut self, line: &str, state: &mut Line) -> Option<bool> {
        let depth = self.stack.len();
        while self
            .prototype_starts
            .last()
            .is_some_and(|start| *start >= depth)
        {
            self.prototype_starts.pop();
        }

        let after_idle_push = state.idle_push == (state.position, depth);
        let Some(found) = self.next_match(line, state.position, after_idle_push)? else {
            return Some(false);
        };
        if found.would_loop {
            return Some(state.step(line));
        }

        let (_, end) = found.region.pos(0)?;
        if end > state.position {
            state.advance(end - state.position);
        } else if let MatchOperation::Push(_) | MatchOperation::Set(_) = found.pattern.operation {
            state.idle_changes += 1;
            if state.idle_changes > MAX_IDLE_CHANGES {
                state.loop_steps += 1;
                return Some(state.loop_steps <= MAX_LOOP_STEPS && state.leave_loop(line));
            }
            if let MatchOperation::Push(_) = found.pattern.operation {
                state.idle_push = (end, depth + 1);
            }
        }

        if found.from_with_prototype {
            self.prototype_starts.push(depth);
        }
        self.apply(line, &found, &mut state.operations)?;
        Some(true)
    }

    /// The first match at or after `position`; the earlier pattern wins a tie.
    fn next_match(
        &mut self,
        line: &str,
        position: usize,
        after_idle_push: bool,
    ) -> Option<Option<Match>> {
        let Self {
            syntaxes,
            stack,
            prototype_starts,
            matches,
            region,
            ..
        } = self;
        let depth = stack.len();
        let current = stack.last()?;
        let first = prototype_starts.last().copied().unwrap_or(0);
        let with_prototypes = stack[first..].iter().flat_map(|frame| {
            let captures = frame.captures.as_ref();
            frame
                .with_prototypes
                .iter()
                .map(move |context| (true, *context, captures))
        });
        let contexts = with_prototypes
            .chain(current.prototype.map(|context| (false, context, None)))
            .chain([(false, current.context, current.captures.as_ref())]);

        let mut best: Option<(usize, Match)> = None;
        for (from_with_prototype, context, captures) in contexts {
            for pattern in Patterns::new(syntaxes, context) {
                let Some(found) = search(line, position, pattern, captures, depth, matches, region)
                else {
                    continue;
                };
                let (start, end) = found.pos(0)?;
                let better = best.as_ref().is_none_or(|(best_start, best)| {
                    start < *best_start || (start == *best_start && best.would_loop)
                });
                if !better {
                    continue;
                }
                if depth >= MAX_DEPTH && matches!(pattern.operation, MatchOperation::Push(_)) {
                    // Found while the stack was lower. The line ends here.
                    return Some(None);
                }

                let would_loop = after_idle_push
                    && end <= position
                    && matches!(pattern.operation, MatchOperation::Pop);
                let found = Match {
                    region: found,
                    pattern,
                    from_with_prototype,
                    would_loop,
                };
                if start == position && !would_loop {
                    // Nothing can match earlier.
                    return Some(Some(found));
                }
                best = Some((start, found));
            }
        }
        Some(best.map(|(_, found)| found))
    }

    /// Records the scopes of a match and changes the stack as it asks.
    fn apply(
        &mut self,
        line: &str,
        found: &Match,
        operations: &mut Vec<(usize, ScopeStackOp)>,
    ) -> Option<()> {
        let (start, end) = found.region.pos(0)?;
        let pattern = found.pattern;
        let current = self.stack.last()?.context;

        self.meta_scopes_before(start, current, &pattern.operation, operations)?;
        for scope in &pattern.scope {
            operations.push((start, ScopeStackOp::Push(*scope)));
        }
        if let Some(captures) = &pattern.captures {
            // Outer captures push first, and what ends pops before what starts.
            let mut ordered = Vec::new();
            for (index, scopes) in captures {
                if let Some((start, end)) = found.region.pos(*index)
                    && start != end
                {
                    let length = (end - start) as i32;
                    ordered.extend(
                        scopes
                            .iter()
                            .map(|scope| ((start, -length), ScopeStackOp::Push(*scope))),
                    );
                    ordered.push(((end, i32::MIN), ScopeStackOp::Pop(scopes.len())));
                }
            }
            ordered.sort_by_key(|(order, _)| *order);
            operations.extend(ordered.into_iter().map(|((index, _), op)| (index, op)));
        }
        if !pattern.scope.is_empty() {
            operations.push((end, ScopeStackOp::Pop(pattern.scope.len())));
        }
        self.meta_scopes_after(end, current, &pattern.operation, operations)?;
        self.change_stack(line, &found.region, pattern)
    }

    fn meta_scopes_before(
        &self,
        index: usize,
        current: &Context,
        operation: &MatchOperation,
        operations: &mut Vec<(usize, ScopeStackOp)>,
    ) -> Option<()> {
        match operation {
            MatchOperation::Pop => {
                let count = current.meta_content_scope.len();
                if count > 0 {
                    operations.push((index, ScopeStackOp::Pop(count)));
                }
            }
            MatchOperation::Push(references) | MatchOperation::Set(references) => {
                let is_set = matches!(operation, MatchOperation::Set(_));
                if is_set && current.clear_scopes.is_some() {
                    operations.push((index, ScopeStackOp::Restore));
                }
                for reference in references {
                    let context = reference.resolve(self.syntaxes).ok()?;
                    if let Some(amount) = context.clear_scopes
                        && !is_set
                    {
                        operations.push((index, ScopeStackOp::Clear(amount)));
                    }
                    for scope in &context.meta_scope {
                        operations.push((index, ScopeStackOp::Push(*scope)));
                    }
                }
            }
            MatchOperation::None => {}
        }
        Some(())
    }

    fn meta_scopes_after(
        &self,
        index: usize,
        current: &Context,
        operation: &MatchOperation,
        operations: &mut Vec<(usize, ScopeStackOp)>,
    ) -> Option<()> {
        let (references, is_set) = match operation {
            MatchOperation::Pop => {
                let count = current.meta_scope.len();
                if count > 0 {
                    operations.push((index, ScopeStackOp::Pop(count)));
                }
                if current.clear_scopes.is_some() {
                    operations.push((index, ScopeStackOp::Restore));
                }
                return Some(());
            }
            MatchOperation::Push(references) => (references, false),
            MatchOperation::Set(references) => (references, true),
            MatchOperation::None => return Some(()),
        };

        let mut pushed = 0;
        let mut repush =
            is_set && !(current.meta_scope.is_empty() && current.meta_content_scope.is_empty());
        for reference in references {
            let context = reference.resolve(self.syntaxes).ok()?;
            pushed += context.meta_scope.len();
            repush |= !context.meta_content_scope.is_empty()
                || (is_set && context.clear_scopes.is_some());
        }
        if !repush {
            return Some(());
        }

        // The meta scopes come off again so that the content scopes land in
        // the right order.
        if is_set {
            pushed += current.meta_content_scope.len() + current.meta_scope.len();
        }
        if pushed > 0 {
            operations.push((index, ScopeStackOp::Pop(pushed)));
        }
        for reference in references {
            let context = reference.resolve(self.syntaxes).ok()?;
            if let Some(amount) = context.clear_scopes
                && is_set
            {
                operations.push((index, ScopeStackOp::Clear(amount)));
            }
            for scope in context.meta_scope.iter().chain(&context.meta_content_scope) {
                operations.push((index, ScopeStackOp::Push(*scope)));
            }
        }
        Some(())
    }

    fn change_stack(
        &mut self,
        line: &str,
        region: &Rc<Region>,
        pattern: &'static MatchPattern,
    ) -> Option<()> {
        let (references, mut kept) = match &pattern.operation {
            MatchOperation::Push(references) => (references, Vec::new()),
            // A `with_prototype` stays until the frame it was put on is popped.
            MatchOperation::Set(references) => (references, self.stack.pop()?.with_prototypes),
            MatchOperation::Pop => {
                self.stack.pop();
                return Some(());
            }
            MatchOperation::None => return Some(()),
        };
        let mut captures = None;
        for (index, reference) in references.iter().enumerate() {
            let mut with_prototypes = std::mem::take(&mut kept);
            if index + 1 == references.len()
                && let Some(prototype) = &pattern.with_prototype
            {
                with_prototypes.push(prototype.resolve(self.syntaxes).ok()?);
            }
            let context = reference.resolve(self.syntaxes).ok()?;
            let refers_back = context.uses_backrefs
                || with_prototypes.iter().any(|context| context.uses_backrefs);
            self.stack.push(Frame {
                context,
                prototype: context
                    .prototype
                    .and_then(|id| context_by_id(self.syntaxes, id)),
                with_prototypes,
                captures: refers_back.then(|| {
                    captures
                        .get_or_insert_with(|| (region.clone(), Rc::from(line)))
                        .clone()
                }),
            });
        }
        Some(())
    }
}

impl Line {
    /// Moves on one character; `false` at the end of the line.
    fn step(&mut self, line: &str) -> bool {
        let Some((offset, _)) = line[self.position..].char_indices().nth(1) else {
            return false;
        };
        self.advance(offset);
        true
    }

    /// Moves on one character, or past all the blanks in a row, which would
    /// start the same loop again one by one.
    fn leave_loop(&mut self, line: &str) -> bool {
        let rest = &line[self.position..];
        let blanks = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        if blanks == 0 {
            return self.step(line);
        }
        self.advance(blanks);
        true
    }

    fn advance(&mut self, bytes: usize) {
        self.position += bytes;
        self.idle_changes = 0;
    }
}

/// Where `pattern` matches at or after `position`.
fn search(
    line: &str,
    position: usize,
    pattern: &'static MatchPattern,
    captures: Option<&(Rc<Region>, Rc<str>)>,
    depth: usize,
    matches: &mut Matches,
    region: &mut Region,
) -> Option<Rc<Region>> {
    let useful = |region: &Region| match pattern.operation {
        MatchOperation::None => region.pos(0).is_some_and(|(start, end)| start != end),
        MatchOperation::Push(_) => depth < MAX_DEPTH,
        _ => true,
    };

    // What such a pattern matches depends on the frame, not on the line alone.
    if pattern.has_captures
        && let Some((captured, text)) = captures
    {
        let regex = pattern.regex_with_refs(captured, text);
        return (regex.search(line, position, line.len(), Some(region)) && useful(region))
            .then(|| Rc::new(region.clone()));
    }

    let entry = matches.entry(ptr::from_ref(pattern));
    if let Entry::Occupied(known) = &entry {
        match known.get() {
            Some(found) if found.pos(0)?.0 >= position => return Some(found.clone()),
            Some(_) => {}
            // It did not match from an earlier position either.
            None => return None,
        }
    }
    if !pattern
        .regex()
        .search(line, position, line.len(), Some(region))
    {
        entry.insert_entry(None);
        return None;
    }
    useful(region).then(|| {
        let found = Rc::new(region.clone());
        entry.insert_entry(Some(found.clone()));
        found
    })
}

/// The patterns of a context in order, with the contexts it includes.
struct Patterns {
    syntaxes: &'static SyntaxSet,
    open: Vec<(&'static Context, usize)>,
}

impl Patterns {
    fn new(syntaxes: &'static SyntaxSet, context: &'static Context) -> Self {
        Self {
            syntaxes,
            open: vec![(context, 0)],
        }
    }
}

impl Iterator for Patterns {
    type Item = &'static MatchPattern;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let (context, index) = self.open.last_mut()?;
            let pattern = context.patterns.get(*index);
            *index += 1;
            match pattern {
                Some(Pattern::Match(pattern)) => return Some(pattern),
                Some(Pattern::Include(reference)) => {
                    // A context that includes itself adds nothing new.
                    if let Ok(context) = reference.resolve(self.syntaxes)
                        && !self.open.iter().any(|(open, _)| ptr::eq(*open, context))
                    {
                        self.open.push((context, 0));
                    }
                }
                None => {
                    self.open.pop();
                }
            }
        }
    }
}

/// The context a document of `syntax` starts in.
///
/// Syntect names it `__start` and keeps the names to itself, but no other
/// context looks like it: all it does is open the main context at once.
fn start_context(
    syntaxes: &'static SyntaxSet,
    syntax: &'static SyntaxReference,
) -> Option<&'static Context> {
    // By the address of the syntax, which stays where it is.
    static STARTS: LazyLock<Mutex<HashMap<usize, &'static Context>>> =
        LazyLock::new(Mutex::default);

    let key = ptr::from_ref(syntax).addr();
    let mut starts = STARTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(start) = starts.get(&key) {
        return Some(start);
    }
    let syntax_index = syntaxes
        .syntaxes()
        .iter()
        .position(|known| ptr::eq(known, syntax))?;
    let start = (0..)
        .map_while(|context_index| {
            let id = json!({ "syntax_index": syntax_index, "context_index": context_index });
            context_by_id(syntaxes, serde_json::from_value(id).ok()?)
        })
        .find(|context| {
            !context.meta_include_prototype
                && context.meta_content_scope == [syntax.scope]
                && matches!(
                    context.patterns.as_slice(),
                    [Pattern::Match(MatchPattern { regex, operation: MatchOperation::Push(_), .. })]
                        if regex.regex_str().is_empty()
                )
        })?;
    starts.insert(key, start);
    Some(start)
}

/// Syntect resolves references only, and has no public way to make one from an
/// ID other than reading it back from its serialized form.
fn context_by_id(syntaxes: &'static SyntaxSet, id: ContextId) -> Option<&'static Context> {
    serde_json::from_value::<ContextReference>(json!({ "Direct": id }))
        .ok()?
        .resolve(syntaxes)
        .ok()
}

/// Hashes a pointer by its address, which is unique already.
#[derive(Default)]
struct PointerHasher(u64);

impl Hasher for PointerHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 << 8) | u64::from(*byte);
        }
    }

    fn write_usize(&mut self, address: usize) {
        // The table picks the bucket by the low bits and compares the high ones.
        self.0 = (address as u64 >> 3)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .rotate_left(26);
    }
}

#[cfg(test)]
mod tests {
    use syntect::{parsing::ParseState, util::LinesWithEndings};

    use super::*;

    #[test]
    fn lines_syntect_finishes_parse_the_same() {
        static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

        for (language, code) in [
            (
                "rs",
                "/// A \"doc\".\nfn main() { let s = r#\"a\"#; s.len(); } // end\n",
            ),
            (
                "js",
                "const f = async (a) => `x ${a + 1} y`; /* b\n */ f(/re+/g)\n",
            ),
            (
                "html",
                "<p class=\"a\">x</p><style>a { b: 1px }</style><script>let a = 1;</script>\n",
            ),
            ("md", "# A *b*\n\n- `c` [d](e)\n\n```rust\nfn f() {}\n```\n"),
            // These refer back to what an earlier line captured.
            ("sh", "cat <<EOF | grep \"$a\"\nb $(c)\nEOF\necho d\n"),
            ("rb", "a = <<~X\n  b #{c}\nX\nputs %q(d) if e\n"),
            ("yaml", "a: |\n  b\nc: [1, \"é\"]\n"),
            // A push and a pop that take no text, at more places than one may have.
            ("pl", &format!("format STDOUT =\n\t{}\n.\n", "@".repeat(64))),
            // Deeper than the stack may grow.
            ("js", &format!("{}\n1\n", "(".repeat(200))),
        ] {
            let syntax = SYNTAXES.find_syntax_by_token(language).unwrap();
            let mut expected = ParseState::new(syntax);
            let mut parser = LineParser::new(&SYNTAXES, syntax).unwrap();
            for line in LinesWithEndings::from(code) {
                assert_eq!(
                    parser.parse_line(line),
                    expected.parse_line(line, &SYNTAXES).ok(),
                    "{language}: {line:?}"
                );
            }
        }
    }

    #[test]
    fn every_syntax_has_a_start() {
        static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

        for syntax in SYNTAXES.syntaxes() {
            assert!(
                LineParser::new(&SYNTAXES, syntax).is_some(),
                "{}",
                syntax.name
            );
        }
    }
}
