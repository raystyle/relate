//! The one walk over a pattern: it tracks the class depth and the
//! inline flags, hands each escape to [`escape::read`], re-spells the
//! constructs the engines read differently, and classifies the engine
//! the pattern needs — lexing the pattern once.

use std::borrow::Cow;

use super::class::{doubled_operator, skip_trivia, ClassStack};
use super::escape::{self, Position, Replacement};
use super::flags::{FlagScope, Flags};
use super::group::{group_open, GroupOpen};
use super::literal::{fold_spelling, push_literal, SpanContext};
use super::sets::{ascii_boundary, JAVA_DOT};
use super::{Dialect, Engine, JavaRefusal, Mode, MAX_REWRITTEN_PATTERN_BYTES};

/// One deferred ASCII word boundary site (`\b` / `\B` outside `(?U)`),
/// recorded during the single walk and spelled once the final [`Engine`]
/// is known.
struct BoundarySite {
    /// Byte offset in `Emission::out` where the boundary spelling inserts.
    out_at: usize,
    negated: bool,
}

/// Cumulative deferred-boundary byte totals per [`Engine`], indexed
/// through [`Engine::index`] so the cap projection reads one table.
#[derive(Default)]
struct BoundaryBytes([usize; Engine::ALL.len()]);

impl BoundaryBytes {
    fn get(&self, engine: Engine) -> usize {
        self.0[engine.index()]
    }

    fn record(&mut self, negated: bool) {
        for engine in Engine::ALL {
            let slot = &mut self.0[engine.index()];
            *slot = slot.saturating_add(ascii_boundary(negated, engine).len());
        }
    }
}

struct Rewriting {
    out: String,
    copied: usize,
    boundaries: Vec<BoundarySite>,
    boundary_bytes: BoundaryBytes,
}

enum EmissionState {
    Borrowed,
    Rewriting(Rewriting),
}

struct Emission {
    mode: Mode,
    state: EmissionState,
}

impl Emission {
    fn new(mode: Mode) -> Self {
        Self {
            mode,
            state: EmissionState::Borrowed,
        }
    }

    fn check_budget(&self, engine: Engine, additional: usize) -> Result<usize, JavaRefusal> {
        let (prefix, suffix) = self.mode.wrapper();
        let projected = match &self.state {
            EmissionState::Borrowed => prefix
                .len()
                .saturating_add(suffix.len())
                .saturating_add(additional),
            EmissionState::Rewriting(rw) => rw
                .out
                .len()
                .saturating_add(rw.boundary_bytes.get(engine))
                .saturating_add(suffix.len())
                .saturating_add(additional),
        };
        if projected > MAX_REWRITTEN_PATTERN_BYTES {
            return Err(JavaRefusal::PatternTooLarge);
        }
        Ok(projected)
    }

    fn splice(
        &mut self,
        pattern: &str,
        at: usize,
        len: usize,
        engine: Engine,
        next_bytes: usize,
    ) -> Result<&mut Rewriting, JavaRefusal> {
        debug_assert!(len > 0, "every rewrite consumes at least one pattern byte");
        let copied = match &self.state {
            EmissionState::Borrowed => 0,
            EmissionState::Rewriting(rw) => rw.copied,
        };
        let flush = &pattern[copied..at];
        self.check_budget(engine, flush.len().saturating_add(next_bytes))?;
        let rw = match &mut self.state {
            EmissionState::Rewriting(rw) => rw,
            slot @ EmissionState::Borrowed => {
                *slot = EmissionState::Rewriting(Rewriting {
                    out: String::from(self.mode.wrapper().0),
                    copied: 0,
                    boundaries: Vec::new(),
                    boundary_bytes: BoundaryBytes::default(),
                });
                match slot {
                    EmissionState::Rewriting(rw) => rw,
                    EmissionState::Borrowed => unreachable!("Rewriting assigned above"),
                }
            }
        };
        rw.out.push_str(flush);
        rw.copied = at + len;
        Ok(rw)
    }

    fn replace(
        &mut self,
        pattern: &str,
        at: usize,
        len: usize,
        engine: Engine,
        spelling: &str,
    ) -> Result<(), JavaRefusal> {
        if pattern[at..at + len] == *spelling {
            return Ok(());
        }
        let rw = self.splice(pattern, at, len, engine, spelling.len())?;
        rw.out.push_str(spelling);
        Ok(())
    }

    fn record_boundary(
        &mut self,
        pattern: &str,
        at: usize,
        len: usize,
        engine: Engine,
        negated: bool,
    ) -> Result<(), JavaRefusal> {
        let added = ascii_boundary(negated, engine).len();
        let rw = self.splice(pattern, at, len, engine, added)?;
        rw.boundary_bytes.record(negated);
        rw.boundaries.push(BoundarySite {
            out_at: rw.out.len(),
            negated,
        });
        Ok(())
    }

    fn finish<'p>(self, pattern: &'p str, engine: Engine) -> Result<Cow<'p, str>, JavaRefusal> {
        let tail = match &self.state {
            EmissionState::Borrowed => pattern,
            EmissionState::Rewriting(rw) => &pattern[rw.copied..],
        };
        let total = self.check_budget(engine, tail.len())?;
        let (prefix, suffix) = self.mode.wrapper();
        match self.state {
            EmissionState::Borrowed => Ok(match self.mode {
                Mode::Search => Cow::Borrowed(pattern),
                Mode::Anchored => {
                    let mut anchored = String::with_capacity(total);
                    anchored.push_str(prefix);
                    anchored.push_str(pattern);
                    anchored.push_str(suffix);
                    Cow::Owned(anchored)
                }
            }),
            EmissionState::Rewriting(mut rw) => {
                if rw.boundaries.is_empty() {
                    rw.out.push_str(tail);
                    rw.out.push_str(suffix);
                    Ok(Cow::Owned(rw.out))
                } else {
                    Ok(Cow::Owned(splice_boundaries(
                        &rw.out,
                        &rw.boundaries,
                        tail,
                        suffix,
                        engine,
                        total,
                    )))
                }
            }
        }
    }
}

fn splice_boundaries(
    out: &str,
    boundaries: &[BoundarySite],
    tail: &str,
    suffix: &str,
    engine: Engine,
    total: usize,
) -> String {
    let mut resolved = String::with_capacity(total);
    let mut cursor = 0;
    for site in boundaries {
        resolved.push_str(&out[cursor..site.out_at]);
        resolved.push_str(ascii_boundary(site.negated, engine));
        cursor = site.out_at;
    }
    resolved.push_str(&out[cursor..]);
    resolved.push_str(tail);
    resolved.push_str(suffix);
    resolved
}

/// The walk's state over one pattern.
pub(super) struct Walk<'p> {
    pattern: &'p str,
    emission: Emission,
    /// Character-class nesting, in-class quote, and range state.
    classes: ClassStack,
    scope: FlagScope,
    /// The engine the walk's classification settles on — sticky, one
    /// such construct routes the whole pattern.
    engine: Engine,
}

impl<'p> Walk<'p> {
    /// Walks `pattern` once under `mode`, re-spelling Java constructs
    /// and classifying the engine the pattern needs.
    pub(super) fn run(pattern: &'p str, mode: Mode) -> Result<Walk<'p>, JavaRefusal> {
        let mut walk = Walk {
            pattern,
            emission: Emission::new(mode),
            classes: ClassStack::default(),
            scope: FlagScope::default(),
            engine: Engine::Automata,
        };
        let mut at = 0;
        while at < pattern.len() {
            at += walk.step(at)?;
        }
        Ok(walk)
    }

    /// Marks the pattern as requiring the backtracking engine and
    /// re-checks the budget against the wider backtracking boundary
    /// expansion.
    fn require_backtrack(&mut self) -> Result<(), JavaRefusal> {
        self.engine = Engine::Backtrack;
        self.emission.check_budget(self.engine, 0)?;
        Ok(())
    }

    pub(super) fn into_dialect(self) -> Result<Dialect<'p>, JavaRefusal> {
        let source = self.emission.finish(self.pattern, self.engine)?;
        Ok(Dialect {
            source,
            engine: self.engine,
        })
    }

    fn replace(&mut self, at: usize, len: usize, spelling: &str) -> Result<(), JavaRefusal> {
        self.emission
            .replace(self.pattern, at, len, self.engine, spelling)
    }

    /// Applies one backslash escape starting at `at`, where `after` is
    /// the slice immediately past the backslash.
    fn apply_escape(
        &mut self,
        at: usize,
        after: &str,
        context: SpanContext,
        flags: Flags,
    ) -> Result<usize, JavaRefusal> {
        let position = Position {
            context,
            flags,
            ends_range: self.classes.ends_range(),
        };
        let read = escape::read(after, position)?;
        if read.engine == Engine::Backtrack {
            self.require_backtrack()?;
        }
        let len = 1 + read.len;
        match read.replacement {
            Replacement::Verbatim => {}
            Replacement::Spelled(spelling) => self.replace(at, len, &spelling)?,
            Replacement::AsciiBoundary { negated } => {
                self.emission
                    .record_boundary(self.pattern, at, len, self.engine, negated)?;
            }
        }
        self.classes.apply_atom(read.class_atom);
        Ok(len)
    }

    /// Steps one token inside an in-class `\Q…\E` quoted span: exits on
    /// `\E`, folds ASCII letters/ranges under `(?i)`, and otherwise emits
    /// one quoted class member through [`push_literal`].
    fn step_in_class_quote(
        &mut self,
        at: usize,
        rest: &str,
        flags: Flags,
    ) -> Result<usize, JavaRefusal> {
        if rest.starts_with(r"\E") {
            self.replace(at, r"\E".len(), "")?;
            self.classes.leave_quote();
            return Ok(r"\E".len());
        }
        if flags.ascii_case() {
            if let Some((spelling, len)) = self.classes.fold_member(rest, flags)? {
                self.replace(at, len, &spelling)?;
                return Ok(len);
            }
        }
        let c = rest
            .chars()
            .next()
            .expect("the walk stands inside the pattern");
        let mut spelled = String::new();
        push_literal(&mut spelled, c, SpanContext::InClass, Flags::default());
        self.replace(at, c.len_utf8(), &spelled)?;
        self.classes.note_member();
        Ok(c.len_utf8())
    }

    /// Reads the construct at `at`, returning the bytes it covers.
    fn step(&mut self, at: usize) -> Result<usize, JavaRefusal> {
        let rest = &self.pattern[at..];
        let flags = self.scope.current();
        if self.classes.in_quote() {
            return self.step_in_class_quote(at, rest, flags);
        }
        let skipped = skip_trivia(rest, flags);
        if skipped > 0 {
            self.replace(at, skipped, "")?;
            self.classes.note_trivia();
            return Ok(skipped);
        }
        let context = self.classes.context();
        if context == SpanContext::InClass && rest.starts_with(r"\Q") {
            self.replace(at, r"\Q".len(), "")?;
            self.classes.enter_quote();
            return Ok(r"\Q".len());
        }
        if context == SpanContext::InClass && flags.ascii_case() {
            if let Some((spelling, len)) = self.classes.fold_member(rest, flags)? {
                self.replace(at, len, &spelling)?;
                return Ok(len);
            }
        }
        if context == SpanContext::InClass {
            if let Some(len) = doubled_operator(rest) {
                self.classes.reset();
                return Ok(len);
            }
        }
        let c = rest
            .chars()
            .next()
            .expect("the walk stands inside the pattern");
        match c {
            '\\' => self.apply_escape(at, &rest[1..], context, flags),
            // Every colon inside a character class is escaped as `\:` so
            // the engines never read Java's nested `[[:alpha:]]` as a
            // POSIX bracket class; `\:` is a literal colon on both
            // engines (including as a range endpoint).
            ':' if context == SpanContext::InClass => {
                self.replace(at, 1, r"\:")?;
                self.classes.note_member();
                Ok(1)
            }
            // A `^` right after `[` separated by skipped `(?x)` trivia is
            // a literal member in Java, not class negation.
            '^' if self.classes.escapes_leading_caret() => {
                self.replace(at, 1, r"\^")?;
                self.classes.note_member();
                Ok(1)
            }
            // A `^` right after `[` (including after an empty `\Q\E`)
            // negates the class rather than starting a member range.
            '^' if self.classes.is_leading_negation() => {
                self.classes.reset();
                Ok(1)
            }
            '[' => {
                let negated = rest[1..].starts_with('^');
                self.classes.open(negated);
                Ok(if negated { 2 } else { 1 })
            }
            ']' => {
                self.classes.close();
                Ok(1)
            }
            '-' if context == SpanContext::InClass => {
                self.classes.note_dash();
                Ok(1)
            }
            '(' if context == SpanContext::TopLevel => self.group(at, rest),
            ')' if context == SpanContext::TopLevel => {
                self.scope.leave();
                Ok(1)
            }
            '.' if context == SpanContext::TopLevel && !flags.dot_all => {
                self.replace(at, 1, JAVA_DOT)?;
                Ok(1)
            }
            _ => {
                if context == SpanContext::TopLevel && flags.ascii_case() {
                    if let Some(folded) = fold_spelling(c, context) {
                        self.replace(at, c.len_utf8(), &folded)?;
                    }
                }
                self.classes.note_member();
                Ok(c.len_utf8())
            }
        }
    }

    /// A `(` outside classes: a lookaround or an atomic group routes to
    /// the backtracking engine, a flag group is re-spelled through the
    /// flag scope, and every other group opens a scope of its own.
    fn group(&mut self, at: usize, rest: &str) -> Result<usize, JavaRefusal> {
        match group_open(rest) {
            GroupOpen::Flags(group) => {
                let spelling = self.scope.apply(&group);
                self.replace(at, group.len(), &spelling)?;
                Ok(group.len())
            }
            GroupOpen::Backtracking(len) => {
                self.require_backtrack()?;
                self.scope.enter();
                Ok(len)
            }
            GroupOpen::Scope(len) => {
                self.scope.enter();
                Ok(len)
            }
        }
    }
}
