//! The Java-dialect rewrite behind `=~` and `string.regexReplace`.
//!
//! The Cypher manual documents `=~` as the Java regular-expression
//! dialect, and the reference engine compiles each pattern with
//! `java.util.regex.Pattern.compile` and no flags. Where the engines
//! below differ from Java's reading, this module is the one place that
//! reconciles them — the cache beside it owns admission, recency and
//! the program budget, never the dialect.
//!
//! One walk ([`walk`]) reads a pattern once (ADR-0763): it
//! rewrites the constructs the engines read differently from Java or
//! lack — the class escapes, `\b`, the POSIX and Java property names
//! and case-insensitivity in Java's ASCII-default reading with its
//! `(?u)` and `(?U)` flags, `\R`, `\h`, `\v`, `\X`, `\Z`, Java's dot,
//! `\Q…\E` spans, the octal and control escapes, blocks, and `(?x)`
//! comments — and, in the same pass, it classifies the constructs no
//! automata engine can compile (lookaround, atomic groups,
//! backreferences, `\G`), which route the pattern to the bounded
//! backtracking engine. A spelling Java refuses is a typed rejection,
//! so no engine accepts what Java does not.

use std::borrow::Cow;
use std::fmt;

mod blocks;
mod class;
mod escape;
mod flags;
mod group;
mod literal;
mod property;
mod sets;
mod walk;

/// Hard cap on the rewritten engine pattern source (bytes): prevents
/// multi-hundred-fold rewrite amplification (e.g. repeated `\X` or
/// backtracking `\b` lookaround) from allocating hundreds of MiB before
/// the engines' own size limits ever see the pattern.
const MAX_REWRITTEN_PATTERN_BYTES: usize = 1024 * 1024;

/// A spelling the Java dialect itself refuses (ADR-0763): an escape
/// that is legal at the top of a pattern but not inside a character
/// class, a malformed octal or control escape, a property name Java
/// does not know, or a rewritten pattern past the amplification cap —
/// each an error reported at compile time. All map to the one
/// invalid-regex error at the cache's seam; the variants exist so each
/// rejection is testable per rule, and each renders its own reason for
/// the replace path's message.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum JavaRefusal {
    /// An escape that is legal at top level (`\R`, `\1`..=`\9`, `\k`,
    /// `\b`, `\B`, `\A`, `\z`, `\Z`, `\G`, `\X`) inside a character
    /// class.
    InClass(char),
    /// `\0` followed by no octal digit.
    Octal,
    /// `\c` at the end of the pattern.
    Control,
    /// A `\p{…}` or `\P{…}` name Java does not know.
    Property,
    /// The rewritten pattern exceeds [`MAX_REWRITTEN_PATTERN_BYTES`].
    PatternTooLarge,
}

impl fmt::Display for JavaRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JavaRefusal::InClass(escape) => write!(f, r"\{escape} inside a character class"),
            JavaRefusal::Octal => f.write_str("illegal octal escape sequence"),
            JavaRefusal::Control => f.write_str(r"\c at the end of the pattern"),
            JavaRefusal::Property => f.write_str("unknown character property name"),
            JavaRefusal::PatternTooLarge => f.write_str("rewritten pattern exceeds maximum size"),
        }
    }
}

/// How a compiled pattern is spelled to its engine: the same pattern
/// text compiles to two different programs, so the mode is part of the
/// cache key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    /// `=~`: a whole-string match, the pattern wrapped in anchors.
    Anchored,
    /// `string.regexReplace`: the pattern as written, searched anywhere.
    Search,
}

impl Mode {
    /// Every mode, beside the declaration so a new variant grows the
    /// table here rather than leaving a test quietly sampling a subset.
    #[cfg(test)]
    pub(super) const ALL: [Mode; 2] = [Mode::Anchored, Mode::Search];

    /// The `(prefix, suffix)` pair `mode` wraps around the rewritten
    /// pattern: `=~` is a whole-string match (the reference engine's
    /// `Pattern.matches`), not a substring search — `'21_val' =~ '1_.*'`
    /// is false — and the non-capturing group keeps an alternation
    /// (`a|b`) inside the anchors.
    fn wrapper(self) -> (&'static str, &'static str) {
        match self {
            Mode::Anchored => ("^(?:", ")$"),
            Mode::Search => ("", ""),
        }
    }
}

/// Which engine a pattern compiles on (ADR-0763).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Engine {
    /// The `regex` crate's automata: linear-time, the engine every
    /// pattern without a backtracking-only construct keeps.
    Automata,
    /// The bounded backtracking engine: the same dialect, the
    /// constructs the automata cannot express, and a backtracking
    /// budget whose refusal is a typed error.
    Backtrack,
}

impl Engine {
    /// Every engine, beside the declaration so per-engine tables size
    /// and index from one home.
    pub(super) const ALL: [Engine; 2] = [Engine::Automata, Engine::Backtrack];

    pub(super) const fn index(self) -> usize {
        match self {
            Engine::Automata => 0,
            Engine::Backtrack => 1,
        }
    }
}

/// A pattern's Java-dialect reading (ADR-0763): the rewritten source
/// both engines compile, and the engine its constructs need — one
/// walk's two findings, taken together because they are one reading of
/// one text.
#[derive(Debug)]
pub(super) struct Dialect<'a> {
    /// The rewritten source.
    pub(super) source: Cow<'a, str>,
    /// The engine the pattern's constructs need.
    pub(super) engine: Engine,
}

impl<'a> Dialect<'a> {
    /// Reads `pattern` so the engines follow Java's dialect under `mode`,
    /// and routes it to the engine its constructs need — or returns the
    /// typed rejection for a spelling Java refuses. A search-mode pattern
    /// needing no rewrite is borrowed through; an anchored pattern is
    /// wrapped in `^(?:…)$` in the same buffer without a second copy.
    ///
    /// Java's ASCII word boundary is spelled per engine, recorded during
    /// the single walk and resolved once the walk settles on the final
    /// engine — the choice stays a function of the text alone.
    pub(super) fn read(pattern: &'a str, mode: Mode) -> Result<Self, JavaRefusal> {
        walk::Walk::run(pattern, mode)?.into_dialect()
    }
}

#[cfg(test)]
mod tests;
