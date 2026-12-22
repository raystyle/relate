//! Statically dead data writes, for the `queryType` projection of the
//! access fold ([`crate::access`]).
//!
//! A `CREATE` / `SET` / `REMOVE` / `DELETE` whose input row stream is
//! provably empty runs on no rows, and Neo4j plans no write operator for
//! it: `MATCH (n) WHERE false CREATE (:Z)` reports `r`. [`DeadWrites`]
//! tracks, clause by clause through one part, whether the stream reaching
//! the next clause is provably empty. It is deliberately narrower than
//! "no row can reach this write": a write is called dead only in the
//! shapes below, so a statement that might write is never classified a
//! read.
//!
//! What empties the stream: a non-optional `MATCH`, a pass-through `WITH`
//! / `FILTER` or a `CALL … YIELD … WHERE` whose predicate folds to the
//! constant `false` ([`crate::literal::is_const_false`]). What keeps it empty: further
//! `MATCH`es, pass-through `WITH`s and dead writes. What ends the dead
//! run: any clause that can produce rows from nothing (`UNWIND`, `CALL`,
//! `CALL { … }`, `LOAD CSV`, a projecting `WITH` — renaming, computing,
//! aggregating, `DISTINCT`, `ORDER BY`, `SKIP`, `LIMIT` — `MERGE`,
//! `FOREACH`), a `WITH` after an `OPTIONAL MATCH`, and any `MATCH` or
//! `WITH` after a dead write. `null`, `x OR false`, `LIMIT 0`,
//! `UNWIND []` and a parameter are not constant `false`.
//!
//! Only the `queryType` projection reads this. The namespace write gate
//! and the write route keep the conservative fold, so a dead write is
//! still gated and routed as a write, and read-only enforcement keys on
//! the executor's write-attempt fact, never on the query type.

use relate_ir::{Clause, Expr};

use crate::literal::is_const_false;

/// Whether an optional `WHERE` is the constant `false`.
fn filters_everything(predicate: Option<&Expr>) -> bool {
    predicate.is_some_and(is_const_false)
}

/// What is known about the row stream reaching the next clause.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Stream {
    /// Rows may arrive; `optional` records an `OPTIONAL MATCH` in the current run.
    Live { optional: bool },
    /// Provably no rows; `optional` records an `OPTIONAL MATCH` in the current run.
    Dead { optional: bool },
    /// Provably no rows after passing a dead write; a later `MATCH` or `WITH` restarts live.
    DeadAfterWrite,
}

impl Stream {
    pub(crate) const LIVE: Self = Self::Live { optional: false };
    pub(crate) const DEAD: Self = Self::Dead { optional: false };

    fn after_match(self, optional: bool, emptied: bool) -> Self {
        match (self, optional, emptied) {
            (Self::Live { .. } | Self::DeadAfterWrite, true, _) => Self::Live { optional: true },
            (Self::Dead { .. }, true, _) => Self::Dead { optional: true },
            (Self::Live { optional: opt }, false, false) => Self::Live { optional: opt },
            (Self::Live { optional: opt }, false, true)
            | (Self::Dead { optional: opt }, false, _) => Self::Dead { optional: opt },
            (Self::DeadAfterWrite, false, false) => Self::LIVE,
            (Self::DeadAfterWrite, false, true) => Self::DEAD,
        }
    }

    fn after_pass_through_with(self, emptied: bool) -> Self {
        match self {
            Self::Live { optional: true } | Self::Dead { optional: true } => Self::LIVE,
            Self::Live { optional: false } | Self::DeadAfterWrite => {
                if emptied {
                    Self::DEAD
                } else {
                    Self::LIVE
                }
            }
            Self::Dead { optional: false } => Self::DEAD,
        }
    }
}

/// The row-stream state of one part, advanced clause by clause.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DeadWrites {
    Disabled,
    Enabled(Stream),
}

impl DeadWrites {
    pub(crate) fn enabled() -> Self {
        Self::Enabled(Stream::LIVE)
    }

    pub(crate) fn disabled() -> Self {
        Self::Disabled
    }

    /// Advance past `clause`. `true` when it is a data write on a
    /// provably empty stream, so it contributes no write to the
    /// statement.
    pub(crate) fn step(&mut self, clause: &Clause) -> bool {
        let Self::Enabled(stream) = self else {
            return false;
        };
        match clause {
            Clause::Create { .. }
            | Clause::Set { .. }
            | Clause::Remove { .. }
            | Clause::Delete { .. } => {
                return match *stream {
                    Stream::Live { .. } => false,
                    Stream::Dead { .. } | Stream::DeadAfterWrite => {
                        *stream = Stream::DeadAfterWrite;
                        true
                    }
                };
            }
            Clause::Match {
                optional,
                where_clause,
                ..
            } => {
                *stream = stream.after_match(*optional, filters_everything(where_clause.as_ref()));
            }
            Clause::With { .. } => match clause.pass_through_with() {
                Some(with) => {
                    *stream = stream.after_pass_through_with(filters_everything(with.where_clause));
                }
                None => *stream = Stream::LIVE,
            },
            Clause::Call {
                optional: false,
                where_clause,
                ..
            } if filters_everything(where_clause.as_ref()) => {
                *stream = Stream::DEAD;
            }
            Clause::Return { .. } | Clause::Finish | Clause::Use { .. } => {}
            Clause::Call { .. }
            | Clause::Unwind { .. }
            | Clause::Merge { .. }
            | Clause::LoadCsv { .. }
            | Clause::CallSubquery { .. }
            | Clause::Conditional { .. }
            | Clause::Foreach { .. }
            | Clause::Catalog(_)
            | Clause::CreateIndex { .. }
            | Clause::DropIndex { .. }
            | Clause::ShowIndexes => *stream = Stream::LIVE,
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clauses_of;

    #[test]
    fn disabled_never_drops_writes() {
        let mut tracker = DeadWrites::disabled();
        for clause in &clauses_of("MATCH (n) WHERE false CREATE (:Z)") {
            assert!(!tracker.step(clause));
            assert_eq!(tracker, DeadWrites::Disabled);
        }
    }

    #[test]
    fn dead_write_transitions_to_dead_after_write_and_restarts_on_match() {
        let clauses =
            clauses_of("MATCH (n) WHERE false CREATE (:A) CREATE (:B) MATCH (m) CREATE (:C)");
        let mut tracker = DeadWrites::enabled();
        assert!(!tracker.step(&clauses[0]));
        assert_eq!(tracker, DeadWrites::Enabled(Stream::DEAD));
        assert!(tracker.step(&clauses[1]));
        assert_eq!(tracker, DeadWrites::Enabled(Stream::DeadAfterWrite));
        assert!(tracker.step(&clauses[2]));
        assert_eq!(tracker, DeadWrites::Enabled(Stream::DeadAfterWrite));
        assert!(!tracker.step(&clauses[3]));
        assert_eq!(tracker, DeadWrites::Enabled(Stream::LIVE));
        assert!(!tracker.step(&clauses[4]));
        assert_eq!(tracker, DeadWrites::Enabled(Stream::LIVE));
    }

    #[test]
    fn optional_match_prevents_pass_through_with_from_emptying_or_preserving_dead() {
        let clauses = clauses_of(
            "MATCH (n) WHERE false OPTIONAL MATCH (n)--(m) WITH n, m WHERE false CREATE (:A)",
        );
        let mut tracker = DeadWrites::enabled();
        assert!(!tracker.step(&clauses[0]));
        assert_eq!(
            tracker,
            DeadWrites::Enabled(Stream::Dead { optional: false })
        );
        assert!(!tracker.step(&clauses[1]));
        assert_eq!(
            tracker,
            DeadWrites::Enabled(Stream::Dead { optional: true })
        );
        assert!(!tracker.step(&clauses[2]));
        assert_eq!(tracker, DeadWrites::Enabled(Stream::LIVE));
        assert!(!tracker.step(&clauses[3]));
    }
}
