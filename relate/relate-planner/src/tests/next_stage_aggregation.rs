//! REL8-2585: after `NEXT`, an aggregation reading a previous stage's
//! column must apply the ordinary implicit-grouping discipline — the
//! column is an aggregation import ([`crate::agg::Imports`], ADR-0453)
//! only inside the `CALL` body that actually declared it, never across a
//! `NEXT` boundary. The planner's `NEXT`-chain seed used to re-derive a
//! stage's imports from its own bindings ([`crate::validate::Scope::stage`]),
//! so every `NEXT`-inherited column was wrongly exempt; it now carries the
//! chain's own fixed import set instead
//! ([`crate::validate::chain::StageSeed::imports`]).

use super::*;

/// The three ticket repro shapes: a `NEXT`-inherited column beside an
/// aggregate, with no grouping key covering it — the direct spelling, a
/// same-named passthrough `WITH`, and a `UNION` head feeding the `NEXT`.
#[test]
fn next_inherited_column_beside_an_aggregate_is_ambiguous() {
    for src in [
        "RETURN 1.0 AS c0 NEXT RETURN c0 - count(*) AS d",
        "RETURN 1 AS c0 NEXT WITH c0 AS c0 RETURN c0 - count(*) AS d",
        "RETURN 1 AS c0 UNION RETURN 1.0 AS c0 NEXT RETURN c0 - count(*) AS d",
    ] {
        let err = rejection(src);
        assert!(
            err.contains("AmbiguousAggregationExpression"),
            "{src}: expected AmbiguousAggregationExpression, got {err}"
        );
    }
}

/// A renaming `WITH` between the `NEXT` and the aggregate hits the same
/// rule under the renamed alias — the gap was never specific to the
/// original name.
#[test]
fn a_renamed_next_inherited_column_is_also_ambiguous() {
    let err = rejection("RETURN 1 AS c0 NEXT WITH c0 AS x RETURN x - count(*) AS d");
    assert!(
        err.contains("AmbiguousAggregationExpression"),
        "expected AmbiguousAggregationExpression, got {err}"
    );
}

/// The same shape inside a `CALL { … }` body's own `NEXT` chain: a body's
/// imports (ADR-0453) are its declared/whole-row seed, never a later
/// stage's exports, so a body-internal `NEXT` is as ambiguous as a
/// top-level one.
#[test]
fn a_call_body_next_inherited_column_is_also_ambiguous() {
    for src in [
        "CALL () { RETURN 1 AS a NEXT RETURN a - count(*) AS d } RETURN d",
        "WITH 1 AS a CALL (a) { RETURN a + 1 AS b NEXT RETURN a + b - count(*) AS d } RETURN d",
    ] {
        let err = rejection(src);
        assert!(
            err.contains("AmbiguousAggregationExpression"),
            "{src}: expected AmbiguousAggregationExpression, got {err}"
        );
    }
}

/// Controls: a `NEXT`-inherited column stays legal beside an aggregate
/// when it is itself a grouping key (projected alongside the aggregate,
/// or the aggregate alone with no other item), with or without an
/// intervening renaming `WITH`.
#[test]
fn next_inherited_column_as_a_grouping_key_stays_accepted() {
    for src in [
        "RETURN 1 AS c0 NEXT RETURN c0, count(*) AS d",
        "RETURN 1 AS c0 NEXT RETURN count(*) AS d",
        "RETURN 1 AS c0 NEXT WITH c0 AS x RETURN x, count(*) AS d",
    ] {
        plan_of(src);
    }
}

/// A true `CALL`-subquery import (ADR-0453) stays exempt from the
/// grouping-key discipline inside its own body, scope clause or naked —
/// the fix must not demote a real import to an ordinary grouping
/// candidate.
#[test]
fn a_true_call_import_stays_exempt() {
    for src in [
        "WITH 1 AS a CALL (a) { RETURN a - count(*) AS d } RETURN d",
        "WITH 1 AS a CALL { WITH a RETURN a - count(*) AS d } RETURN d",
    ] {
        plan_of(src);
    }
}

/// Within one query part, the rule is unchanged: a bare `RETURN`-level
/// column beside an aggregate is still ambiguous (the front-end's own
/// check, not this fix — pinned here so the `NEXT` fix cannot regress
/// it). The column is bound by a leading `WITH` so the undefined-variable
/// check does not answer first.
#[test]
fn within_one_part_the_rule_is_unchanged() {
    let err = rejection("WITH 1 AS c0 RETURN c0 - count(*) AS d");
    assert!(
        err.contains("AmbiguousAggregationExpression"),
        "expected AmbiguousAggregationExpression, got {err}"
    );
}
