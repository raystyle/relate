//! The compiled-pattern cache behind `=~` (LABS-1478) and
//! `string.regexReplace` (REL8-618).
//!
//! A regex compile costs microseconds to tens of microseconds; the match it
//! feeds costs tens of nanoseconds. `WHERE n.name =~ $p` used to compile on
//! every row. Compilation is a pure function of the pattern text — no row,
//! no snapshot, no clock — so the memo needs no stage scope: a small
//! per-thread table of recently used patterns, found by comparing the
//! pattern text itself (a short memcmp, no hash of the input, which would
//! cost as much as it saves). The "key" is the one constant a statement
//! binds.
//!
//! An invalid pattern is never cached: every evaluation that reaches it
//! fails exactly as before. A pattern whose program is past the cached
//! budget is remembered as such (no program retained), so it skips the
//! failed budgeted compile and pays only the one default-limit compile.
//!
//! Engine routing, compilation, and match-time refusal mapping live in
//! [`super::regex_engine`]; this module owns admission, recency, and the
//! cached-program budget alone.

use std::cell::RefCell;
use std::num::NonZeroUsize;
use std::rc::Rc;

use relate_core::Result;

use crate::eval::regex_dialect::{Dialect, Mode};
use crate::eval::regex_engine::{
    build_budgeted, build_default, PatternError, Program, Refusal, UseError,
};
use crate::recency::RecencySlots;

/// Longest pattern text that is cached.
const MAX_CACHED_PATTERN_BYTES: usize = 1024;
/// Compiled-program budget for a cached pattern: it bounds both the compiled
/// NFA and the lazy-DFA match cache (which defaults to 2 MiB per pattern),
/// so the eight cached patterns a connection thread can pin after the
/// statement stay within a few MiB.
const MAX_CACHED_PROGRAM_BYTES: usize = 256 * 1024;

/// Patterns kept per thread. A statement binds a handful of `=~` patterns;
/// past this the oldest is dropped, so a stream of distinct dynamic
/// patterns costs one compile each, as before, and never grows the table.
const CACHED_PATTERNS: usize = 8;

#[cfg(test)]
mod java_tests;
#[cfg(test)]
mod tests;

/// The compiled-pattern table: one bounded-recency [`RecencySlots`]
/// over the repo's shared policy — the back holds the recently used
/// pattern, the front is the eviction victim — carrying this cache's
/// own slot type; recency and eviction live in the shared table, never
/// here.
struct PatternCache(RecencySlots<Slot>);

/// One cached pattern: the key (pattern text and mode) and what the table
/// knows about it.
struct Slot {
    pattern: Box<str>,
    mode: Mode,
    entry: Entry,
}

impl Slot {
    /// Whether this slot is the one for `pattern` compiled under `mode`.
    fn matches(&self, pattern: &str, mode: Mode) -> bool {
        self.mode == mode && &*self.pattern == pattern
    }
}

/// What the table knows about a pattern.
#[derive(Clone)]
enum Entry {
    /// The compiled program, within the cached budget.
    Compiled(Rc<Program>),
    /// Valid, but past the cached budget: answered by an uncached
    /// default-limit compile, remembered so the budgeted attempt is not
    /// repeated on every evaluation.
    OverBudget,
}

impl PatternCache {
    /// The refreshed entry for `pattern` — recency moves it to the back —
    /// or `None` when the table holds no such pattern. The caller owns the
    /// match, so this API never takes the subject text.
    fn hit(&mut self, pattern: &str, mode: Mode) -> Option<&Entry> {
        self.0
            .hit(|slot| slot.matches(pattern, mode))
            .map(|slot| &slot.entry)
    }

    /// A newly classified pattern takes the back; a full table first drops
    /// its least recently used front entry.
    fn insert(&mut self, pattern: &str, mode: Mode, entry: Entry) {
        // A pattern slot carries nothing to refund on eviction — the
        // evicted program's teardown is its drop.
        let _ = self.0.insert(Slot {
            pattern: pattern.into(),
            mode,
            entry,
        });
    }
}

thread_local! {
    static COMPILED: RefCell<PatternCache> =
        const {
            RefCell::new(PatternCache(RecencySlots::new(
                NonZeroUsize::new(CACHED_PATTERNS).expect("a non-zero cache cap"),
            )))
        };
}

/// Reads `pattern` in Java's dialect under `mode`, mapping a dialect
/// refusal onto the cache's unified [`UseError::Invalid`] channel.
fn read_dialect(pattern: &str, mode: Mode) -> std::result::Result<Dialect<'_>, UseError> {
    Dialect::read(pattern, mode).map_err(|error| UseError::Invalid(PatternError::Dialect(error)))
}

/// The one default-limit compile for a pattern the table cannot keep —
/// too long to store, or past the cached program budget — used, never
/// stored.
fn uncached<R>(
    pattern: &str,
    mode: Mode,
    use_program: impl FnOnce(&Program) -> Result<R>,
) -> std::result::Result<R, UseError> {
    let read = read_dialect(pattern, mode)?;
    let program = build_default(&read).map_err(UseError::Invalid)?;
    use_program(&program).map_err(UseError::Use)
}

/// Runs `use_program` on the compiled program for `pattern` under `mode`,
/// compiling it once into the per-thread table when it fits the budget.
/// A fallible use is flattened into the one error channel, so each
/// caller unwraps once and maps by variant.
pub(in crate::eval) fn with_program<R>(
    pattern: &str,
    mode: Mode,
    use_program: impl FnOnce(&Program) -> Result<R>,
) -> std::result::Result<R, UseError> {
    // The admission rule first: a pattern too long to keep never consults
    // the table (it can never be in it).
    if pattern.len() > MAX_CACHED_PATTERN_BYTES {
        return uncached(pattern, mode, use_program);
    }
    COMPILED.with(|cache| {
        let hit = cache.borrow_mut().hit(pattern, mode).cloned();
        match hit {
            Some(Entry::Compiled(program)) => return use_program(&program).map_err(UseError::Use),
            Some(Entry::OverBudget) => return uncached(pattern, mode, use_program),
            None => {}
        }
        let read = read_dialect(pattern, mode)?;
        match build_budgeted(&read, MAX_CACHED_PROGRAM_BYTES) {
            Ok(program) => {
                let program = Rc::new(program);
                cache
                    .borrow_mut()
                    .insert(pattern, mode, Entry::Compiled(Rc::clone(&program)));
                use_program(&program).map_err(UseError::Use)
            }
            // Past the cached budget: the default limits decide first —
            // only a pattern they can build is remembered over budget,
            // so one they refuse stays out of the table like any
            // invalid pattern, and the budgeted attempt is not
            // repeated either way.
            Err(Refusal::PastLimits) => {
                let program = build_default(&read).map_err(UseError::Invalid)?;
                cache.borrow_mut().insert(pattern, mode, Entry::OverBudget);
                use_program(&program).map_err(UseError::Use)
            }
            // An invalid pattern fails exactly as before, never cached.
            Err(Refusal::Invalid(error)) => Err(UseError::Invalid(error)),
        }
    })
}

/// Whether `text` matches `pattern` as a whole string.
pub(in crate::eval) fn regex_is_match(text: &str, pattern: &str) -> Result<bool> {
    with_program(pattern, Mode::Anchored, |program| program.is_match(text))
        .map_err(UseError::into_error)
}
