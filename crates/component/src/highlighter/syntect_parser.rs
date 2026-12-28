//! Runs syntect's syntax definitions over a line of text.
//!
//! This is the line parser of syntect 5.3.0 (`ParseState::parse_line`) over
//! syntect's own contexts and patterns, with two rules added.
//!
//! A line always ends. A syntax can switch between contexts on matches that
//! take no text, and syntect notices only the simplest way that repeats. In the
//! others, such as `i++ /* next */` in JavaScript, its parser never returns.
//!
//! The patterns see only the ends of a very long run of blanks or letters, about
//! [`MAX_RUN`] of them. Many try every length of such a run from every place in it,
//! so the time for a line grew much faster than the line.
//!
//! Syntect has the same kind of limit on its main branch. Once a release with
//! it is out, `ParseState` can take this module's place again.
//!
//! Adapted from syntect, MIT License, Copyright (c) 2017 Tristan Hume, Keith
//! Hall, Google Inc and other contributors:
//! <https://github.com/trishume/syntect/blob/v5.3.0/LICENSE.txt>

use std::{
    borrow::Cow,
    collections::{HashMap, hash_map::Entry},
    hash::{BuildHasherDefault, Hasher},
    ops::Range,
    ptr,
    rc::Rc,
    sync::{Arc, LazyLock, Mutex, PoisonError},
};

use serde_json::json;
use smallvec::{SmallVec, smallvec};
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

/// About the longest ASCII word, gap, or row of `~` or `$` that patterns see in full.
/// Of a longer one they see both ends, and what they find is put back in place.
/// No syntax counts further than 70 characters. For words of other letters, see
/// [`LONG_WIDE_RUN`].
const MAX_RUN: usize = 128;

/// Only whole steps of this many characters are left out, so that whatever
/// takes turns within a run, such as the columns of a table between tabs, goes
/// on where it would have.
const RUN_STEP: usize = 16;

/// The fewest characters, and so also bytes, of such a run that is shortened.
const LONG_RUN: usize = MAX_RUN + RUN_STEP;

/// The fewest bytes of a run of [`Kind::OtherWord`] that is shortened, also to about
/// [`MAX_RUN`] characters. The patterns are quicker with these, so the look for
/// shorter ones would cost more than it saves.
const LONG_WIDE_RUN: usize = 4096;

/// How many bytes of a word or a gap to look at together.
const BLOCK: usize = 16;

/// Room for the patterns that most lines try. What one line needs beyond that
/// does not stay for the next.
const USUAL_MATCHES: usize = 128;

/// Where each pattern matches next in the current line, if it does.
///
/// A parse has one for all of its lines, so that they share the room. Nothing in
/// it goes from one line to the next.
pub(super) type Matches =
    HashMap<*const MatchPattern, Option<Rc<Region>>, BuildHasherDefault<PointerHasher>>;

pub(super) fn usual_matches() -> Matches {
    HashMap::with_capacity_and_hasher(USUAL_MATCHES, BuildHasherDefault::default())
}

/// Parses a document line by line, keeping the open contexts between lines.
///
/// Two that are equal parse the same text the same way from here on.
#[derive(Clone)]
pub(super) struct LineParser {
    syntaxes: &'static SyntaxSet,
    stack: Vec<Frame>,
    /// The depths at which a pattern of a `with_prototype` pushed a context;
    /// the `with_prototype`s below the last of them do not apply.
    prototype_starts: Vec<usize>,
    first_line: bool,
}

impl PartialEq for LineParser {
    fn eq(&self, other: &Self) -> bool {
        ptr::eq(self.syntaxes, other.syntaxes)
            && self.first_line == other.first_line
            && self.prototype_starts == other.prototype_starts
            && self.stack == other.stack
    }
}

impl Eq for LineParser {}

#[derive(Clone)]
struct Frame {
    context: &'static Context,
    prototype: Option<&'static Context>,
    with_prototypes: Vec<&'static Context>,
    /// What the pattern that opened this context captured, and in which line,
    /// for patterns that refer back to it.
    captures: Option<Arc<(Region, String)>>,
}

impl PartialEq for Frame {
    fn eq(&self, other: &Self) -> bool {
        // Contexts stay where the syntax set has them. The prototype is that of
        // the context.
        let same = |(a, b): (&&'static Context, &&'static Context)| ptr::eq(*a, *b);
        ptr::eq(self.context, other.context)
            && self.with_prototypes.len() == other.with_prototypes.len()
            && self
                .with_prototypes
                .iter()
                .zip(&other.with_prototypes)
                .all(same)
            && self.captures == other.captures
    }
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
struct Line {
    position: usize,
    /// The position and the stack depth after the last push that read no text.
    idle_push: (usize, usize),
    /// The context changes at `position` that read no text.
    idle_changes: usize,
    loop_steps: usize,
    operations: Vec<(usize, ScopeStackOp)>,
    /// Takes what each search captures. It grows to the most captures of any.
    captured: Region,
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
        })
    }

    /// The scope changes in `line`, ordered by position, or `None` if the
    /// syntax refers to a context that does not exist.
    ///
    /// A line with a very long run is copied to shorten it, unless it is passed as a
    /// `String`, which is shortened in place.
    pub(super) fn parse_line<'a>(
        &mut self,
        line: impl Into<Cow<'a, str>>,
        matches: &mut Matches,
    ) -> Option<Vec<(usize, ScopeStackOp)>> {
        let (line, cuts) = shorten_runs(line.into());
        matches.clear();
        matches.shrink_to(USUAL_MATCHES);
        let mut state = Line::new();
        if self.first_line {
            if let Some(scope) = self.stack.last()?.context.meta_content_scope.first() {
                state.operations.push((0, ScopeStackOp::Push(*scope)));
            }
            self.first_line = false;
        }
        while self.parse_token(&line, &mut state, matches)? {}
        if !cuts.is_empty() {
            for (position, _) in &mut state.operations {
                let passed = cuts.partition_point(|(at, _)| at < position);
                if passed > 0 {
                    *position += cuts[passed - 1].1;
                }
            }
        }
        Some(state.operations)
    }

    /// Applies the next match; `false` at the end of the line.
    fn parse_token(&mut self, line: &str, state: &mut Line, matches: &mut Matches) -> Option<bool> {
        let depth = self.stack.len();
        while self
            .prototype_starts
            .last()
            .is_some_and(|start| *start >= depth)
        {
            self.prototype_starts.pop();
        }

        let after_idle_push = state.idle_push == (state.position, depth);
        let Some(found) = self.next_match(line, state, matches, after_idle_push)? else {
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

    /// The first match from the position of `state` on; the earlier pattern wins a tie.
    fn next_match(
        &self,
        line: &str,
        state: &mut Line,
        matches: &mut Matches,
        after_idle_push: bool,
    ) -> Option<Option<Match>> {
        let (position, region) = (state.position, &mut state.captured);
        let Self {
            syntaxes,
            stack,
            prototype_starts,
            ..
        } = self;
        let depth = stack.len();
        let current = stack.last()?;
        let first = prototype_starts.last().copied().unwrap_or(0);
        let with_prototypes = stack[first..].iter().flat_map(|frame| {
            let captures = frame.captures.as_deref();
            frame
                .with_prototypes
                .iter()
                .map(move |context| (true, *context, captures))
        });
        let contexts = with_prototypes
            .chain(current.prototype.map(|context| (false, context, None)))
            .chain([(false, current.context, current.captures.as_deref())]);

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
                        .get_or_insert_with(|| Arc::new((Region::clone(region), line.to_owned())))
                        .clone()
                }),
            });
        }
        Some(())
    }
}

impl Line {
    fn new() -> Self {
        Self {
            position: 0,
            idle_push: (0, 0),
            idle_changes: 0,
            loop_steps: 0,
            operations: Vec::new(),
            captured: Region::new(),
        }
    }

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

/// What a character can be part of a run of.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Blank,
    Word,
    /// Apart from the others, as many patterns know only ASCII words.
    OtherWord,
    /// Characters that some patterns read as part of a word or a fence. Only
    /// with themselves, as `$` also starts the next name in `$a$b`.
    Tilde,
    Dollar,
    Other,
}

impl Kind {
    /// The kinds of the ASCII characters.
    const ASCII: [Kind; 128] = {
        let mut kinds = [Kind::Other; 128];
        let mut byte = 0;
        while byte < 128 {
            kinds[byte] = match byte as u8 {
                b'~' => Kind::Tilde,
                b'$' => Kind::Dollar,
                b'_' | b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => Kind::Word,
                b'\t'..=b'\r' | b' ' => Kind::Blank,
                _ => Kind::Other,
            };
            byte += 1;
        }
        kinds
    };

    fn of(character: char) -> Self {
        match character {
            '\0'..='\x7f' => Self::ASCII[character as usize],
            // The common ideographs, kana, Hangul and Cyrillic, and the punctuation of the
            // first two, which are slower to look up.
            '\u{4e00}'..='\u{9fff}'
            | '\u{3041}'..='\u{3096}'
            | '\u{30a1}'..='\u{30fa}'
            | '\u{ac00}'..='\u{d7a3}'
            | '\u{400}'..='\u{481}' => Self::OtherWord,
            '\u{3001}' | '\u{3002}' | '\u{ff0c}' => Self::Other,
            _ if character.is_whitespace() => Self::Blank,
            _ if character.is_alphanumeric() => Self::OtherWord,
            _ => Self::Other,
        }
    }

    /// The kind of the last character of `line` before `end`.
    fn before(line: &str, end: usize) -> Self {
        line[..end]
            .chars()
            .next_back()
            .map_or(Self::Other, Self::of)
    }

    /// Where the run of this kind that ends at `end` in `line` begins, but not before
    /// `start`. Not for [`Self::OtherWord`]. For blanks, `start` is not in a character.
    #[inline]
    fn start_of_run(self, line: &str, start: usize, end: usize) -> usize {
        if self == Self::Other {
            return end;
        }
        let bytes = line.as_bytes();
        let mut from = end;
        while from > start {
            let before = bytes[from - 1];
            if !before.is_ascii() && self == Self::Blank {
                // This may be one of the blanks that are not ASCII.
                let rest =
                    line[start..from].trim_end_matches(|character| Self::of(character) == self);
                return start + rest.len();
            }
            if Self::ASCII.get(usize::from(before)) != Some(&self) {
                break;
            }
            from -= 1;
            // Most words end before that.
            if end - from >= BLOCK {
                while let Some(block) = bytes[start..from].last_chunk()
                    && self.fills(block)
                {
                    from -= BLOCK;
                }
            }
        }
        from
    }

    /// Whether `block` has only ASCII characters of this kind.
    fn fills(self, block: &[u8; BLOCK]) -> bool {
        // Without a way out in between, which is quicker.
        fn all(block: &[u8; BLOCK], is: impl Fn(u8) -> bool) -> bool {
            block.iter().fold(true, |all, byte| all & is(*byte))
        }
        match self {
            Self::Blank => all(block, |byte| {
                (byte == b' ') | (byte.wrapping_sub(b'\t') < 5)
            }),
            Self::Word => all(block, |byte| byte.is_ascii_alphanumeric() | (byte == b'_')),
            Self::Tilde => all(block, |byte| byte == b'~'),
            Self::Dollar => all(block, |byte| byte == b'$'),
            Self::OtherWord | Self::Other => false,
        }
    }

    /// The kind of the run that is all of `window`, and 0. Without such a run, a place
    /// that no run of [`Self::OtherWord`] reaches across from the start of the window.
    ///
    /// A comment in such letters takes the patterns so little time that a look at every
    /// character would show. So this first looks at 32 bytes at a time for ASCII and
    /// for how `\u{2000}`, `\u{3000}` and `\u{ff00}`, the usual punctuation, begin.
    fn wide_run(window: &str) -> (Self, usize) {
        let may_end = |bytes: &[u8]| {
            // As signed numbers, ASCII and what is from `0xef` on are the highest.
            (bytes[1] as i8 >= 0xef_u8 as i8) | ((bytes[0] & 0xfe == 0xe2) & (bytes[1] == 0x80))
        };
        let mut end = window.len();
        loop {
            while let Some(block) = window.as_bytes()[..end].last_chunk::<33>()
                && !(0..32).fold(false, |any, at| any | may_end(&block[at..at + 2]))
            {
                end -= 32;
            }
            let Some(at) = window.as_bytes()[..end].windows(2).rposition(may_end) else {
                break;
            };
            let after = window.ceil_char_boundary(at + 2);
            if after == window.len() {
                break;
            }
            if Self::before(window, after) != Self::OtherWord {
                return (Self::OtherWord, after);
            }
            end = at + 1;
        }
        let kind = Self::before(window, window.len());
        if kind == Self::Other {
            return (kind, window.len());
        }
        let rest = window.trim_end_matches(|character| Self::of(character) == kind);
        (kind, rest.len())
    }
}

/// Whether two bytes that follow each other can be within a row of `\u{3000}` or
/// `\u{a0}`, the usual blanks that are not ASCII.
#[inline]
fn may_be_blank(first: u8, second: u8) -> bool {
    matches!(
        [first, second],
        [0xe3 | 0x80, 0x80] | [0x80, 0xe3] | [0xc2, 0xa0] | [0xa0, 0xc2]
    )
}

/// Takes the middle out of the runs in `line` that are too long for [`MAX_RUN`].
///
/// Also returns where that was, as positions in the shorter line, each with the
/// number of bytes taken out up to there.
fn shorten_runs(line: Cow<'_, str>) -> (Cow<'_, str>, Vec<(usize, usize)>) {
    let middles = middles_of_long_runs(&line);
    if middles.is_empty() {
        return (line, Vec::new());
    }
    let mut left_out = 0;
    let cuts = middles
        .iter()
        .map(|middle| {
            left_out += middle.len();
            (middle.end - left_out, left_out)
        })
        .collect();

    let length = line.len() - left_out;
    let shorter = match line {
        Cow::Borrowed(line) => {
            let mut shorter = String::with_capacity(length);
            let mut copied = 0;
            for middle in middles {
                shorter.push_str(&line[copied..middle.start]);
                copied = middle.end;
            }
            shorter + &line[copied..]
        }
        // The caller has no more use for the line, so it needs no second one.
        Cow::Owned(line) => {
            let mut bytes = line.into_bytes();
            let ends = middles.iter().skip(1).map(|middle| middle.start);
            let mut to = middles[0].start;
            for (middle, end) in middles.iter().zip(ends.chain([bytes.len()])) {
                bytes.copy_within(middle.end..end, to);
                to += end - middle.end;
            }
            bytes.truncate(length);
            String::from_utf8(bytes).expect("runs begin and end between characters")
        }
    };
    (Cow::Owned(shorter), cuts)
}

/// What [`shorten_runs`] takes out of `line`, in order.
fn middles_of_long_runs(line: &str) -> Vec<Range<usize>> {
    let bytes = line.as_bytes();
    let mut middles = Vec::new();
    // Where the next run may begin. One that is too long takes all of the
    // window after it, so most of a line is never looked at.
    let mut start = 0;
    // The same for a run of `Kind::OtherWord`, which has a longer window.
    // Before it, `start` may be within a character.
    let mut wide_start = 0;
    while let Some(&[before, last]) = bytes.get(start + LONG_RUN - 2..start + LONG_RUN) {
        let (mut kind, mut end) = (Kind::OtherWord, start + LONG_RUN);
        if last.is_ascii() {
            kind = Kind::ASCII[usize::from(last)];
        } else if may_be_blank(before, last) {
            end = line.ceil_char_boundary(end);
            kind = Kind::before(line, end);
        }
        if kind == Kind::Blank {
            start = line.floor_char_boundary(start);
        }
        if kind != Kind::OtherWord {
            let from = kind.start_of_run(line, start, end);
            if from > start {
                start = from;
                continue;
            }
        } else if start < wide_start {
            start += LONG_RUN;
            while start + LONG_RUN <= wide_start
                && let last = bytes[start + LONG_RUN - 1]
                && !last.is_ascii()
                && !may_be_blank(bytes[start + LONG_RUN - 2], last)
            {
                start += LONG_RUN;
            }
            start = start.min(wide_start);
            continue;
        } else if line.len() - start >= LONG_WIDE_RUN {
            end = line.ceil_char_boundary(start + LONG_WIDE_RUN);
            let from;
            (kind, from) = Kind::wide_run(&line[start..end]);
            if from > 0 {
                wide_start = start + from;
                continue;
            }
        } else {
            wide_start = line.len();
            continue;
        }

        // The run is all of the window. Find its end.
        let rest = line[end..].trim_start_matches(|character| Kind::of(character) == kind);
        let run = &line[start..line.len() - rest.len()];
        let is_ascii = run.is_ascii();
        let count = if is_ascii {
            run.len()
        } else {
            run.chars().count()
        };
        let extra = count.saturating_sub(MAX_RUN);
        let left_out = extra - extra % RUN_STEP;
        if left_out > 0 {
            let position = |count| {
                if is_ascii {
                    count
                } else {
                    run.char_indices()
                        .nth(count)
                        .map_or(run.len(), |(at, _)| at)
                }
            };
            let (from, to) = (position(MAX_RUN / 2), position(MAX_RUN / 2 + left_out));
            middles.push(start + from..start + to);
        }
        start += run.len();
    }
    middles
}

/// Where `pattern` matches at or after `position`.
fn search(
    line: &str,
    position: usize,
    pattern: &'static MatchPattern,
    captures: Option<&(Region, String)>,
    depth: usize,
    matches: &mut Matches,
    region: &mut Region,
) -> Option<Rc<Region>> {
    let names_nothing =
        |(start, end)| start == end && matches!(pattern.operation, MatchOperation::None);
    let too_deep = depth >= MAX_DEPTH && matches!(pattern.operation, MatchOperation::Push(_));

    // What such a pattern matches depends on the frame, not on the line alone.
    if pattern.has_captures
        && let Some((captured, text)) = captures
    {
        let regex = pattern.regex_with_refs(captured, text);
        let found = regex.search(line, position, line.len(), Some(region))
            && !too_deep
            && !names_nothing(region.pos(0)?);
        return found.then(|| Rc::new(region.clone()));
    }

    let entry = matches.entry(ptr::from_ref(pattern));
    if let Entry::Occupied(known) = &entry {
        // It did not match from an earlier position either.
        let found = known.get().as_ref()?;
        let range = found.pos(0)?;
        if range.0 >= position {
            return (!names_nothing(range)).then(|| found.clone());
        }
    }
    if !pattern
        .regex()
        .search(line, position, line.len(), Some(region))
    {
        entry.insert_entry(None);
        return None;
    }
    let range = region.pos(0)?;
    // A far match is kept even if it names nothing, or every position on the way
    // would search up to it again.
    if too_deep || (names_nothing(range) && range.0 - position <= MAX_RUN) {
        return None;
    }
    let found = Rc::new(region.clone());
    entry.insert_entry(Some(found.clone()));
    (!names_nothing(range)).then_some(found)
}

/// The patterns of a context in order, with the contexts it includes.
struct Patterns {
    syntaxes: &'static SyntaxSet,
    open: SmallVec<[(&'static Context, usize); 4]>,
}

impl Patterns {
    fn new(syntaxes: &'static SyntaxSet, context: &'static Context) -> Self {
        Self {
            syntaxes,
            open: smallvec![(context, 0)],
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
    static STARTS: LazyLock<
        Mutex<HashMap<usize, &'static Context, BuildHasherDefault<PointerHasher>>>,
    > = LazyLock::new(Mutex::default);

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
pub(super) struct PointerHasher(u64);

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
    use syntect::{
        parsing::{ParseState, ScopeStack},
        util::LinesWithEndings,
    };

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
            // As deep as it may grow, and back, over and over.
            (
                "js",
                &format!("{}{}\n1\n", "(".repeat(97), "(a)".repeat(12)),
            ),
            // Many short words, not a long one.
            ("sh", &format!("PS1=\"{}\"\n", "$LONG_NAME".repeat(40))),
        ] {
            let syntax = SYNTAXES.find_syntax_by_token(language).unwrap();
            let mut expected = ParseState::new(syntax);
            let mut parser = LineParser::new(&SYNTAXES, syntax).unwrap();
            let mut matches = usual_matches();
            for line in LinesWithEndings::from(code) {
                assert_eq!(
                    parser.parse_line(line, &mut matches),
                    expected.parse_line(line, &SYNTAXES).ok(),
                    "{language}: {line:?}"
                );
            }
        }
    }

    #[test]
    fn equal_parsers_have_the_same_open_contexts_and_captures() {
        static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

        let syntax = SYNTAXES.find_syntax_by_token("sh").unwrap();
        let after = |text: &str| {
            let mut parser = LineParser::new(&SYNTAXES, syntax).unwrap();
            for line in LinesWithEndings::from(text) {
                parser.parse_line(line, &mut usual_matches()).unwrap();
            }
            parser
        };
        let open = after("cat <<A\n");
        assert!(open == after("cat <<A\nb\n"));
        assert!(open == open.clone());
        assert!(open != after("cat <<B\n"), "another word ends it");
        assert!(open != after("cat <<A\nA\n"), "it is closed");
        assert!(after("a\n") == after("cat <<A\nA\n"));
        assert!(after("") != after("a\n"), "the first line opens the syntax");
    }

    #[test]
    fn long_runs_keep_the_positions_around_them() {
        static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

        let word = "é".repeat(LONG_WIDE_RUN);
        let blanks = " ".repeat(300);
        let syntax = SYNTAXES.find_syntax_by_token("js").unwrap();
        for line in [
            format!("let {word} = \"{word} b\"; // {word}\n"),
            format!("let a ={blanks}1;{blanks}// b\n"),
            format!(
                "let a = \"{}\"; // 中{}\n",
                "a".repeat(300),
                "\u{3000}".repeat(300)
            ),
        ] {
            assert_eq!(
                LineParser::new(&SYNTAXES, syntax)
                    .unwrap()
                    .parse_line(&line, &mut usual_matches()),
                ParseState::new(syntax).parse_line(&line, &SYNTAXES).ok(),
            );
        }
    }

    #[test]
    fn only_long_runs_are_shortened() {
        let word = "a".repeat(LONG_RUN - 1);
        let whole = format!(
            "{word} {} é{word}。{}、{}。\n",
            "(".repeat(MAX_RUN * 2),
            "中".repeat(LONG_WIDE_RUN / 3),
            "か、".repeat(LONG_WIDE_RUN)
        );
        let (line, cuts) = shorten_runs(Cow::Borrowed(&whole));
        assert!(matches!(line, Cow::Borrowed(_)));
        assert!(cuts.is_empty());

        let half = MAX_RUN / 2;
        let long = format!(
            "({}{})中{}a\n",
            " ".repeat(half),
            "\t".repeat(half + RUN_STEP),
            "é".repeat(LONG_WIDE_RUN)
        );
        let (line, cuts) = shorten_runs(Cow::Borrowed(&long));
        assert_eq!(
            shorten_runs(Cow::Owned(long.clone())),
            (line.clone(), cuts.clone())
        );
        assert_eq!(
            line,
            format!(
                "({}{})中{}a\n",
                " ".repeat(half),
                "\t".repeat(half),
                "é".repeat(MAX_RUN)
            )
        );
        assert_eq!(
            cuts,
            [
                (1 + half, RUN_STEP),
                (
                    2 + MAX_RUN + "中".len() + (half - 1) * "é".len(),
                    RUN_STEP + (LONG_WIDE_RUN - MAX_RUN) * "é".len()
                )
            ]
        );
    }

    #[test]
    fn a_long_run_is_found_wherever_it_begins() {
        let around = [
            "",
            "a",
            "é",
            "é中",
            "中文，",
            "か。き「く」",
            "그 ",
            "— ",
            "🎉",
        ];
        let mixed = (0..40).map(|count| around.map(|text| text.repeat(count)).concat());
        // One of every length in bytes, so that a run begins at every place of a window.
        let aligned = (0..LONG_RUN * 2).map(|length| {
            let last = ["", "a", "é"][length % 3];
            "中".repeat(length / 3) + last
        });
        for before in mixed.chain(aligned) {
            for (run, count) in [
                ("a", LONG_RUN),
                (" ", LONG_RUN),
                ("\u{a0}", LONG_RUN * 2),
                ("\u{3000}", LONG_RUN * 2),
                ("~", LONG_RUN),
                ("$", LONG_RUN),
                ("中", LONG_WIDE_RUN / 3 + 1),
                ("々", LONG_WIDE_RUN / 3 + 1),
                ("ж", LONG_WIDE_RUN / 2),
            ] {
                let line = format!("{before}。{}){before}", run.repeat(count));
                let (shorter, cuts) = shorten_runs(Cow::Borrowed(&line));
                let kept = count - (count - MAX_RUN) / RUN_STEP * RUN_STEP;
                assert_eq!(shorter, format!("{before}。{}){before}", run.repeat(kept)));
                assert_eq!(cuts.len(), 1);
                assert_eq!(shorten_runs(Cow::Owned(line.clone())), (shorter, cuts));
            }
        }
    }

    #[test]
    fn columns_after_many_empty_ones_keep_their_scopes() {
        static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

        let syntax = SYNTAXES.find_syntax_by_token("csv").unwrap();
        for tabs in 300..304 {
            let line = format!("a{}b,c\n", "\t".repeat(tabs));
            let after = |operations: Vec<(usize, ScopeStackOp)>| {
                let mut scopes = ScopeStack::new();
                for (position, operation) in operations {
                    if position <= tabs + 1 {
                        scopes.apply(&operation).unwrap();
                    }
                }
                scopes
            };
            let parsed = LineParser::new(&SYNTAXES, syntax)
                .unwrap()
                .parse_line(&line, &mut usual_matches());
            let expected = ParseState::new(syntax).parse_line(&line, &SYNTAXES);
            assert_eq!(after(parsed.unwrap()), after(expected.unwrap()));
        }
    }

    #[test]
    fn a_far_match_that_names_nothing_is_searched_once() {
        let pattern: &'static MatchPattern = Box::leak(Box::new(MatchPattern::new(
            false,
            "$|=".to_owned(),
            Vec::new(),
            None,
            MatchOperation::None,
            None,
        )));
        let mut matches = Matches::default();
        let mut region = Region::new();
        let line = "a".repeat(MAX_RUN * 2);
        let mut find = |position| {
            let found = search(&line, position, pattern, None, 1, &mut matches, &mut region);
            assert!(found.is_none(), "an empty match changes nothing");
            let kept = matches[&ptr::from_ref(pattern)].as_ref().unwrap();
            assert_eq!(kept.pos(0), Some((line.len(), line.len())));
            Rc::as_ptr(kept)
        };
        assert_eq!(find(0), find(1));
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
