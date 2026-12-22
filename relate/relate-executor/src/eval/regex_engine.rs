//! The dual-engine regex seam (ADR-0763): compiles a Java-dialect pattern
//! onto either the `regex` crate's linear-time automata or `fancy-regex`'s
//! bounded backtracking engine, and wraps both behind one [`Program`],
//! [`EngineCaptures`], [`MatchIter`], and [`UseError`] surface.
//!
//! The cache beside this module (`regex_cache`) owns admission, recency,
//! and the cached-program budget; this module owns engine routing,
//! compilation limits, and match-time refusal mapping.

use std::fmt;

use regex::{Regex, RegexBuilder};
use relate_core::{Error, Result};

use crate::eval::regex_dialect::{Dialect, Engine, JavaRefusal};

/// The backtracking engine's budget, on every compile it serves —
/// cached or not, a refusal is a property of the match, never of the
/// cache. One million is the engine's own default: its worst-case
/// single attempt is roughly 20–80 ms of release work, so the
/// per-match cancellation sample in the replace loop bounds a
/// statement's overshoot past its deadline to one negligible attempt
/// (ADR-0763) — a smaller budget would refuse workaday patterns, a
/// larger one would hold a worker past the deadline between samples.
const BACKTRACK_LIMIT: usize = 1_000_000;

/// The one authored rejection an invalid `=~` pattern reports — 22N11, an
/// invalid-argument data exception — spelled once so the crates' own error
/// types never cross this module's seam.
fn invalid_regex() -> Error {
    Error::argument_error("invalid regular expression")
}

/// The one authored refusal for a match the backtracking engine's budget
/// will not finish (ADR-0763): the pattern is valid — this is an
/// execution refusal, never the invalid-pattern error.
fn backtrack_refused(error: fancy_regex::Error) -> Error {
    match &error {
        fancy_regex::Error::RuntimeError(fancy_regex::RuntimeError::BacktrackLimitExceeded) => {
            Error::execution(format!(
                "regex backtracking limit exceeded: limit={BACKTRACK_LIMIT}"
            ))
        }
        fancy_regex::Error::RuntimeError(fancy_regex::RuntimeError::StackOverflow) => {
            Error::execution("regex backtracking stack exceeded")
        }
        // The engine's error enum is open; a future runtime refusal keeps
        // this channel and carries its own text.
        _ => Error::execution(format!("regex backtracking engine refused: {error}")),
    }
}

/// One compiled pattern, on whichever engine its constructs need
/// (ADR-0763). Both engines serve both modes from this one type; the
/// choice is a pure function of the pattern text, so the cache key
/// never changes.
pub(in crate::eval) enum Program {
    /// The `regex` crate: linear-time automata, the engine every
    /// pattern without lookaround or backreferences keeps.
    Automata(Regex),
    /// The bounded backtracking engine: the same dialect, the
    /// constructs the automata cannot express, and a backtracking
    /// budget whose refusal is a typed error.
    Backtrack(fancy_regex::Regex),
}

impl Program {
    /// Whether `text` matches, the one match question `=~` asks — the
    /// seam that owns the refusal mapping (a mid-match budget refusal
    /// is an execution error here, never the invalid-pattern error the
    /// compile channel reports). The automata engine cannot fail
    /// mid-match; the backtracking engine can.
    pub(in crate::eval) fn is_match(&self, text: &str) -> Result<bool> {
        match self {
            Program::Automata(re) => Ok(re.is_match(text)),
            Program::Backtrack(re) => re.is_match(text).map_err(backtrack_refused),
        }
    }

    /// Every match's captures over `input`, in match order — the seam
    /// that owns the engines' iteration difference (ADR-0763): the
    /// automata engine's iteration cannot fail, the backtracking
    /// engine's can refuse at its budget mid-stream, and that refusal
    /// reaches the caller as the authored execution error, never a
    /// silent stop.
    pub(in crate::eval) fn captures<'t>(&self, input: &'t str) -> MatchIter<'_, 't> {
        match self {
            Program::Automata(re) => MatchIter::Automata(re.captures_iter(input)),
            Program::Backtrack(re) => MatchIter::Backtrack(re.captures_iter(input)),
        }
    }

    /// Whether the pattern declared a group under `name` — the one
    /// match over the engine union, the replacement grammar's name
    /// table.
    pub(in crate::eval) fn declares(&self, name: &str) -> bool {
        match self {
            Program::Automata(re) => re.capture_names().any(|declared| declared == Some(name)),
            Program::Backtrack(re) => re.capture_names().any(|declared| declared == Some(name)),
        }
    }

    /// The pattern's group count, group 0 included.
    pub(in crate::eval) fn group_count(&self) -> usize {
        match self {
            Program::Automata(re) => re.captures_len(),
            Program::Backtrack(re) => re.captures_len(),
        }
    }
}

/// The two engines' capture sets behind one type, the item
/// [`MatchIter`] yields — and the one match over that union: the
/// whole-match span and group text are answered here, never re-split
/// at the grammar's side.
pub(in crate::eval) enum EngineCaptures<'t> {
    /// The automata engine's captures.
    Automata(regex::Captures<'t>),
    /// The backtracking engine's captures.
    Backtrack(fancy_regex::Captures<'t, str>),
}

impl<'t> EngineCaptures<'t> {
    /// The whole match's byte span — the emission cursor advances on
    /// it.
    pub(in crate::eval) fn whole_span(&self) -> (usize, usize) {
        let span = match self {
            EngineCaptures::Automata(captures) => captures
                .get(0)
                .map(|matched| (matched.start(), matched.end())),
            EngineCaptures::Backtrack(captures) => captures
                .get(0)
                .map(|matched| (matched.start(), matched.end())),
        };
        span.expect("a match always has capture group 0")
    }

    /// The text of group `index`, `None` when it did not participate.
    pub(in crate::eval) fn group(&self, index: usize) -> Option<&'t str> {
        match self {
            EngineCaptures::Automata(captures) => {
                captures.get(index).map(|matched| matched.as_str())
            }
            EngineCaptures::Backtrack(captures) => {
                captures.get(index).map(|matched| matched.as_str())
            }
        }
    }

    /// The text of the group declared under `name`, `None` when it did
    /// not participate.
    pub(in crate::eval) fn named(&self, name: &str) -> Option<&'t str> {
        match self {
            EngineCaptures::Automata(captures) => {
                captures.name(name).map(|matched| matched.as_str())
            }
            EngineCaptures::Backtrack(captures) => {
                captures.name(name).map(|matched| matched.as_str())
            }
        }
    }
}

/// The two engines' capture iterators behind one item type: the
/// match's captures, or the backtracking engine's mid-stream refusal —
/// already the authored execution error.
pub(in crate::eval) enum MatchIter<'p, 't> {
    /// The automata engine's iterator.
    Automata(regex::CaptureMatches<'p, 't>),
    /// The backtracking engine's iterator.
    Backtrack(fancy_regex::CaptureMatches<'p, 't, str>),
}

impl<'p, 't> Iterator for MatchIter<'p, 't> {
    type Item = Result<EngineCaptures<'t>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            MatchIter::Automata(iter) => iter
                .next()
                .map(|captures| Ok(EngineCaptures::Automata(captures))),
            MatchIter::Backtrack(iter) => iter.next().map(|captures| {
                captures
                    .map(EngineCaptures::Backtrack)
                    .map_err(backtrack_refused)
            }),
        }
    }
}

/// Why a pattern cannot compile: the dialect rejected a spelling Java
/// refuses, or an engine refused the build. The display text keeps the
/// callers' existing messages their shape — `InvalidRegex: <engine's
/// own text>` for the replace path.
#[derive(Debug)]
pub(in crate::eval) enum PatternError {
    /// A spelling the Java dialect itself refuses (ADR-0763): an
    /// escape that is legal at the top of a pattern but not inside a
    /// character class.
    Dialect(JavaRefusal),
    /// The automata engine refused the build.
    Automata(regex::Error),
    /// The backtracking engine refused the build.
    Backtrack(fancy_regex::Error),
}

impl PatternError {
    /// Whether this build error is a retryable size refusal under a
    /// cached-program budget rather than an invalid pattern.
    fn is_past_limits(&self) -> bool {
        match self {
            PatternError::Dialect(_) => false,
            PatternError::Automata(error) => compiled_too_big(error),
            PatternError::Backtrack(error) => over_budget(error),
        }
    }
}

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PatternError::Dialect(escape) => escape.fmt(f),
            PatternError::Automata(error) => error.fmt(f),
            PatternError::Backtrack(error) => error.fmt(f),
        }
    }
}

/// What running a program can fail with, one channel so each caller
/// unwraps once and maps by variant: the pattern never compiled, or
/// the use refused at match time.
#[derive(Debug)]
pub(in crate::eval) enum UseError {
    /// The pattern is invalid — the callers' invalid-regex class, the
    /// reason carried for the caller that names it.
    Invalid(PatternError),
    /// The use refused at runtime: a backtracking budget refusal or a
    /// cancellation, already the authored execution error.
    Use(Error),
}

impl UseError {
    /// The one invalid-pattern mapping (ADR-0763): the 22N11 class
    /// every caller reports, the runtime refusal passing through
    /// untouched.
    pub(in crate::eval) fn into_error(self) -> Error {
        match self {
            UseError::Invalid(_) => invalid_regex(),
            UseError::Use(error) => error,
        }
    }

    /// The `string.regexReplace` error mapping (REL8-618): surfaces the
    /// pattern error's reason under the `InvalidRegex:` execution channel
    /// while passing runtime refusals through untouched — kept beside
    /// [`Self::into_error`] so the two spellings stay in one home.
    pub(in crate::eval) fn into_replace_error(self) -> Error {
        match self {
            UseError::Invalid(error) => Error::execution(format!("InvalidRegex: {error}")),
            UseError::Use(error) => error,
        }
    }
}

/// Why a budgeted build refused: the pattern is invalid (never cached),
/// or its program is past the budget it ran under — retryable at the
/// engines' default limits, where the pattern may still be valid.
pub(in crate::eval) enum Refusal {
    Invalid(PatternError),
    PastLimits,
}

/// Whether a backtracking-engine build error is a size refusal the
/// default limits could recover from — one half of the ladder's one
/// size question, the automata half spelled by
/// [`compiled_too_big`]. The engine's error type does not separate a
/// delegate size refusal from its other build refusals (the inner
/// build error's kind is private to `regex-automata`), so this
/// predicate takes the broader class — safe, because a budgeted
/// build's retry at the default limits is what decides: a non-size
/// refusal fails there the same way and is reported invalid, never
/// cached. A parse error never reaches either predicate — it is an
/// invalid pattern whatever the budget.
fn over_budget(error: &fancy_regex::Error) -> bool {
    matches!(
        error,
        fancy_regex::Error::CompileError(compiled)
            if matches!(
                &**compiled,
                fancy_regex::CompileError::InnerError(_)
                    | fancy_regex::CompileError::PatternTooComplex
            )
    )
}

/// Whether an automata-engine build error is a size refusal: the exact
/// `CompiledTooBig` variant — this engine's error type does separate
/// the size refusal, so the predicate takes exactly it.
fn compiled_too_big(error: &regex::Error) -> bool {
    matches!(error, regex::Error::CompiledTooBig(_))
}

/// The one compile ladder (ADR-0763): route on the dialect's engine,
/// build on it under `budget` — the cached program budget bounding
/// what a cached pattern retains, or `None` for the engines' own
/// defaults. The routing and both builders exist exactly here — the
/// callers choose [`build_budgeted`] or [`build_default`], never
/// engines. The backtracking budget applies to every build it serves,
/// cached or not: a refusal is a property of the match, never of the
/// cache.
fn build_with(
    dialect: &Dialect<'_>,
    budget: Option<usize>,
) -> std::result::Result<Program, PatternError> {
    match dialect.engine {
        Engine::Backtrack => {
            let mut builder = fancy_regex::RegexBuilder::new(&dialect.source);
            builder.backtrack_limit(BACKTRACK_LIMIT);
            if let Some(budget) = budget {
                builder
                    .delegate_size_limit(budget)
                    .delegate_dfa_size_limit(budget);
            }
            builder
                .build()
                .map(Program::Backtrack)
                .map_err(PatternError::Backtrack)
        }
        Engine::Automata => {
            let mut builder = RegexBuilder::new(&dialect.source);
            if let Some(budget) = budget {
                // The matcher's lazy-DFA cache would otherwise default to
                // 2 MiB per cached pattern; bounded here so a cached program's
                // total retention matches the budget above. A cache that
                // outgrows it falls back to the slower NFA engine — never a
                // wrong answer, never a build failure.
                builder.size_limit(budget).dfa_size_limit(budget);
            }
            builder
                .build()
                .map(Program::Automata)
                .map_err(PatternError::Automata)
        }
    }
}

/// Compiles `dialect` at the engines' own default limits — the last word
/// on validity, so every failure is a [`PatternError`].
pub(in crate::eval) fn build_default(
    dialect: &Dialect<'_>,
) -> std::result::Result<Program, PatternError> {
    build_with(dialect, None)
}

/// Compiles `dialect` under `budget` (the cached-program retention cap),
/// separating a retryable size refusal ([`Refusal::PastLimits`]) from an
/// invalid pattern ([`Refusal::Invalid`]).
pub(in crate::eval) fn build_budgeted(
    dialect: &Dialect<'_>,
    budget: usize,
) -> std::result::Result<Program, Refusal> {
    build_with(dialect, Some(budget)).map_err(|error| {
        if error.is_past_limits() {
            Refusal::PastLimits
        } else {
            Refusal::Invalid(error)
        }
    })
}
