//! The builtin-name determinism rows: the statement-fixedness answer
//! ([`is_statement_volatile`]) — which calls sample something the
//! statement itself does not fix, so two evaluations inside one
//! statement can answer differently (entropy, or the realtime wall
//! clock) — and the aggregate-argument pair
//! ([`is_aggregate_nondeterministic`]) — the two names the reference
//! engine rejects inside aggregate arguments. The one home every layer
//! reads: the planner's statement-constant notion and the executor's
//! builtin registry consult the volatile row, and the front's
//! aggregate-argument probe consults the pair row — no layer carries
//! its own copy.
//!
//! The clock-access spellings split by mode
//! ([`crate::temporal::ClockMode`]): the realtime spellings sample the
//! clock per call, while the transaction/statement spellings are
//! pinned once per transaction/statement — fixed within the statement,
//! so only the realtime rows are statement-volatile here. The
//! executor's own row-stability classification stays deliberately
//! broader (its clock/truncate row shapes decline fast paths in every
//! mode, a false-positive-tolerated answer): that is a row-stability
//! question, not this fixedness one.

use crate::temporal::{clock_access, ClockMode};

/// Whether a builtin call name answers different values on two calls
/// inside one statement — the entropy pair `rand` and `randomUUID`. The
/// reference engine's aggregate-argument rule carries exactly these two
/// names (probed live, 2026-12-03, Neo4j 2026.10.1 enterprise: its
/// `count(timestamp())` and `count(uuid())` answer 1, so the pair is
/// deliberately narrower than [`is_statement_volatile`]); the front's
/// two determinism rules consult this row instead of carrying their own
/// copies — the aggregate-argument probe and the CALL subquery's
/// `DISJOINT BY` key rule (a key of either name puts every row in its
/// own partition) — so a name joining the pair reaches every consumer
/// at once.
pub fn is_aggregate_nondeterministic(name: &str) -> bool {
    matches!(name.to_ascii_lowercase().as_str(), "rand" | "randomuuid")
}

/// Whether a builtin call name is statement-volatile: an entropy
/// sampler (`rand`, `randomUUID`, `uuid` — the no-argument spelling
/// draws a random v7 tail), the realtime millis clock (`timestamp`),
/// or a realtime clock-access spelling (`date.realtime`,
/// `datetime.realtime`, … — the canonical name→(kind, mode) lookup
/// [`clock_access`] answers which spelling names which mode, the same
/// lookup the front's function validator reads). Case-insensitive,
/// matching the registry's lookup convention; callers must not
/// re-derive either half (the clock half is the one lookup, and the
/// entropy names are spelled here alone).
pub fn is_statement_volatile(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "rand" | "randomuuid" | "uuid" | "timestamp"
    ) || matches!(clock_access(name), Some((_, ClockMode::Realtime)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temporal::clock_spelling_rows;

    /// The clock-mode split, driven from the canonical spelling registry
    /// so the pin cannot drift when a kind or mode joins it, and the
    /// entropy names, pinned beside the answer: the realtime spellings
    /// sample per call, the transaction/statement spellings are fixed
    /// within the statement, and the entropy names — `uuid`'s
    /// no-argument spelling draws a random v7 tail per call — are
    /// volatile however spelled.
    #[test]
    fn the_clock_modes_and_entropy_names_are_pinned() {
        for (spelling, _, mode) in clock_spelling_rows() {
            assert_eq!(
                is_statement_volatile(spelling),
                mode == ClockMode::Realtime,
                "{spelling}: volatile exactly when the mode is realtime"
            );
        }
        for name in ["rand", "randomUUID", "uuid", "UUID", "timestamp"] {
            assert!(is_statement_volatile(name), "{name} is statement-volatile");
        }
        // The aggregate-argument pair: the reference's rule carries
        // exactly these two names — timestamp and uuid answer 1 inside
        // its aggregates, so the pair stays narrower than the volatile
        // row.
        for name in ["rand", "randomUUID", "RAND"] {
            assert!(
                is_aggregate_nondeterministic(name),
                "{name} is nondeterministic inside an aggregate"
            );
        }
        for name in ["timestamp", "uuid", "date.realtime", "size"] {
            assert!(
                !is_aggregate_nondeterministic(name),
                "{name} is deterministic inside an aggregate"
            );
        }
        for name in ["size", "abs", "toString", "datetime.fromepoch"] {
            assert!(
                !is_statement_volatile(name),
                "{name} is fixed for the statement"
            );
        }
    }
}
