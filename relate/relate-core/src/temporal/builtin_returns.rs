//! The temporal-returning builtin classification — the declared
//! return-type fact the front's static type rules read (REL8-2761): a
//! direct call to one of these names declares a result domain of one
//! temporal value or null, whatever its arguments spell, so the
//! boolean-position policy and the `IN` list rule reject it at compile
//! time exactly as the reference server's semantic analysis does
//! (`Type mismatch: expected Boolean but was Date` for
//! `date.realtime() OR true`).
//!
//! Three name families carry that domain, each classified through its
//! own canonical vocabulary — no second table restates a family the
//! engine already owns:
//!
//! - the *constructors* and their alias spellings through
//!   [`constructor_kind`], the construction paths' own classifier;
//! - the *clock spellings* (`date.realtime()`,
//!   `datetime.transaction()`, …) through [`clock_access`], the clock
//!   registry's own classifier over the same rows the executor's
//!   builtin table generates from;
//! - the *value-accessing builtins* — `<kind>.truncate`,
//!   `duration.between` and its `in*` siblings (the GQL
//!   `duration_between` spelling included), `datetime.fromepoch*` —
//!   through the table here, the one family with no other owner.
//!
//! The whole classification is pinned to the function signature
//! registry by the executor's drift test, ADR-0715's list-table
//! contract: every non-aggregating registry row declaring a temporal
//! return type classifies with that kind, every other row classifies
//! `None`, and the table here invents no name the registry does not
//! carry.

use super::clock::clock_access;
use super::constructor_name::constructor_kind;
use super::TemporalKind;

/// The value-accessing temporal builtins, lower-case: every
/// non-constructor, non-clock name whose catalog-declared return type
/// is temporal. The three families stay split — a constructor or clock
/// spelling belongs to its own vocabulary, never here — and the drift
/// test pins membership to the signature registry's rows.
const TEMPORAL_RETURNING: &[(&str, TemporalKind)] = &[
    // `duration.between` and its unit siblings, the GQL underscore
    // spelling included: `DURATION` every one.
    ("duration.between", TemporalKind::Duration),
    ("duration_between", TemporalKind::Duration),
    ("duration.indays", TemporalKind::Duration),
    ("duration.inmonths", TemporalKind::Duration),
    ("duration.inseconds", TemporalKind::Duration),
    // The epoch constructors.
    ("datetime.fromepoch", TemporalKind::DateTime),
    ("datetime.fromepochmillis", TemporalKind::DateTime),
    // The truncate spellings, one per clock kind.
    ("date.truncate", TemporalKind::Date),
    ("datetime.truncate", TemporalKind::DateTime),
    ("localdatetime.truncate", TemporalKind::LocalDateTime),
    ("localtime.truncate", TemporalKind::LocalTime),
    ("time.truncate", TemporalKind::Time),
];

/// The temporal kind a builtin call's catalog-declared return type
/// carries — constructors, clock spellings and value-accessing builtins
/// alike — or `None` for every name whose declared result is not
/// temporal. The one classification the front's boolean-position policy
/// and `IN` list rule read (REL8-2761): the declared domain is knowable
/// by the call's name alone, whatever its arguments spell, so both
/// rules reject it where a boolean or a list is required. Case
/// insensitive and allocation-free, like every name classifier the
/// static layer reads.
pub fn builtin_temporal_kind(name: &str) -> Option<TemporalKind> {
    if let Some(kind) = constructor_kind(name) {
        return Some(kind);
    }
    if let Some((kind, _)) = clock_access(name) {
        return Some(kind.temporal_kind());
    }
    super::lookup_ignore_case(TEMPORAL_RETURNING, name)
}
/// The table itself, for the executor registry's drift test — the one
/// reader that pins it to the signature registry's temporal-returning
/// rows (ADR-0715's shared-fact contract).
pub fn temporal_returning_rows() -> &'static [(&'static str, TemporalKind)] {
    TEMPORAL_RETURNING
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temporal::clock_spelling_rows;

    /// The table is the drift test's asserted set — pin its size and its
    /// one-family shape (lower-case, no constructor spelling, no clock
    /// spelling) so a silent partial build or a bad edit fails here
    /// first.
    #[test]
    fn the_table_carries_the_value_accessing_rows_only() {
        assert_eq!(TEMPORAL_RETURNING.len(), 12, "{:?}", TEMPORAL_RETURNING);
        for (name, _) in TEMPORAL_RETURNING {
            assert_eq!(
                name.to_ascii_lowercase(),
                *name,
                "{name} must be lower-case, the table's row convention — the classification reads it case-insensitively, like every name classifier the static layer reads"
            );
            assert!(constructor_kind(name).is_none(), "{name} is a constructor");
            assert!(
                !clock_spelling_rows().any(|(spelling, _, _)| spelling == *name),
                "{name} is a clock spelling: the clock vocabulary owns it"
            );
        }
    }

    /// One classification over all three families, case-insensitively:
    /// the accessor rows through the table, the clock spellings through
    /// their registry, the constructors (alias spellings included)
    /// through the construction vocabulary — and the names whose
    /// declared result is not temporal answer `None`.
    #[test]
    fn the_classification_covers_the_three_families() {
        for (name, kind) in [
            ("duration.between", TemporalKind::Duration),
            ("duration_between", TemporalKind::Duration),
            ("duration.inseconds", TemporalKind::Duration),
            ("datetime.fromepoch", TemporalKind::DateTime),
            ("datetime.fromepochmillis", TemporalKind::DateTime),
            ("date.truncate", TemporalKind::Date),
            ("datetime.truncate", TemporalKind::DateTime),
            ("date.realtime", TemporalKind::Date),
            ("DATE.REALTIME", TemporalKind::Date),
            ("Datetime.Transaction", TemporalKind::DateTime),
            ("localdatetime.statement", TemporalKind::LocalDateTime),
            ("localtime.realtime", TemporalKind::LocalTime),
            ("time.statement", TemporalKind::Time),
            // Constructor spellings, base and alias, stay classified.
            ("date", TemporalKind::Date),
            ("Duration", TemporalKind::Duration),
            ("local_date_time", TemporalKind::LocalDateTime),
            ("zoned_date_time", TemporalKind::DateTime),
        ] {
            assert_eq!(builtin_temporal_kind(name), Some(kind), "{name}");
        }
        for name in [
            "tail",
            "format",
            "tostring",
            "count",
            "timestamp",
            "point",
            "coll.zip",
        ] {
            assert_eq!(builtin_temporal_kind(name), None, "{name}");
        }
    }

    /// Every clock spelling classifies to its own row's kind — the
    /// composition wiring, pinned so the registry-derived path cannot
    /// silently drop out of the classification.
    #[test]
    fn every_clock_spelling_classifies_to_its_kind() {
        for (spelling, kind, _) in clock_spelling_rows() {
            assert_eq!(
                builtin_temporal_kind(spelling),
                Some(kind.temporal_kind()),
                "{spelling}"
            );
        }
    }
}
