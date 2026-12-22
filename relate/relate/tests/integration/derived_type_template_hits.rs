//! The plan-cache half of the derived-type operand reads: the hit
//! veto's re-derivation of the compile-time verdict under a hit's
//! values — the element-preserving bases the cold compile now types (a
//! comprehension's elements, `tail()`'s element-decorated return, a
//! map-literal key read's entry, inline and alias-carried) never serve
//! a rejected element from a cached template, while the output-only
//! shapes keep their hits: a whole terminal `RETURN` item, a
//! scalar-valued map entry, and `keys()`' value-independent
//! `List<String>` return. A `keys()` read subscripted into a further
//! expression is vetoed all the same — the declared-return rows' own
//! class, the behavior `labels()` and `nodes()` subscripts already
//! show. The compile-time-rejection scenarios live in the sibling
//! `boolean_position_derived_types` suite. The nested-comprehension
//! fold's bounded work is pinned here too: a multi-pinned alias
//! iterated by eight nested comprehensions vets or answers on the hit
//! itself, never re-folding per domain candidate.

use crate::common;

use common::fixtures::connection;
use common::rows::refused_literal;
use relate::PlanCacheOutcome;

/// The element-preserving reads the cold compile now types (live
/// 2026.10.2: a comprehension's elements, `tail()`'s return, a
/// map-literal key read's entry — inline and alias-carried) join the
/// list-subscript class's bases: a cached numeric element never serves
/// the string element's statement — the shared template's hit is
/// vetoed into the uncached compile that reports the mismatch itself.
/// The `tail()` twin routes its list through a WITH item: a literal
/// call argument never extracts (ADR-0503's participation rule), so
/// the argument-position spelling would not share a template at all.
#[test]
fn comprehension_tail_and_map_key_hit_twins_never_serve_a_rejected_element() {
    for (warm, probe) in [
        (
            "RETURN [x IN [1] | x][0] * 2 AS r",
            "RETURN [x IN ['a'] | x][0] * 2 AS r",
        ),
        (
            "WITH [1] AS l RETURN tail(l)[0] * 2 AS r",
            "WITH ['a'] AS l RETURN tail(l)[0] * 2 AS r",
        ),
        (
            "RETURN {k: [1]}['k'][0] * 2 AS r",
            "RETURN {k: ['a']}['k'][0] * 2 AS r",
        ),
        (
            "WITH {k: [1]} AS m RETURN m['k'][0] * 2 AS r",
            "WITH {k: ['a']} AS m RETURN m['k'][0] * 2 AS r",
        ),
    ] {
        let mut conn = connection();
        common::rows::warm_twice(&mut conn, warm);
        let err = refused_literal(&mut conn, probe).to_string();
        assert!(
            err.contains("Type mismatch: expected Float, Integer or Duration but was String"),
            "`{probe}`: {err}"
        );
    }
}

/// The hits these shapes keep: a whole terminal `RETURN` item over
/// each new base is only output, so its template hits serve across
/// differing values — each pair also proving the twin family's list
/// collapses to one template. A scalar-valued map entry never flips a
/// verdict — the placeholder's type tag rides the template key, so its
/// statement keeps its hits across differing integer values; and an
/// output-only `keys()` statement — the `List<String>` return is the
/// name's, not the values' (typed even for an unknown map argument,
/// probed 2026.10.2) — keeps its hit across kind-flipping values. A
/// `keys()` read subscripted into a further expression is vetoed all
/// the same (pinned below), the declared-return rows' own class.
#[test]
fn terminal_items_scalar_entries_and_keys_keep_their_hits() {
    for (first, second) in [
        (
            "RETURN [x IN [1] | x][0] AS r",
            "RETURN [x IN [2] | x][0] AS r",
        ),
        (
            "WITH [1] AS l RETURN tail(l)[0] AS r",
            "WITH [2] AS l RETURN tail(l)[0] AS r",
        ),
        (
            "RETURN {k: [1]}['k'][0] AS r",
            "RETURN {k: [2]}['k'][0] AS r",
        ),
        (
            "WITH {k: [1]} AS m RETURN m['k'][0] AS r",
            "WITH {k: [2]} AS m RETURN m['k'][0] AS r",
        ),
        (
            "WITH {k: 1} AS m RETURN m['k'] * 2 AS r",
            "WITH {k: 2} AS m RETURN m['k'] * 2 AS r",
        ),
        (
            "WITH {k: [1]} AS m RETURN keys(m) AS r",
            "WITH {k: ['a']} AS m RETURN keys(m) AS r",
        ),
    ] {
        let mut conn = connection();
        let first = common::rows::run(&mut conn, first);
        assert_eq!(first.plan_cache(), PlanCacheOutcome::Miss, "`{second}`");
        assert_eq!(
            common::rows::run(&mut conn, second).plan_cache(),
            PlanCacheOutcome::HitTemplate,
            "`{second}` keeps its hit — the veto judges the values, not the shape"
        );
    }
}

/// A `keys()` read subscripted into a further expression joins the
/// declared-return rows' veto class — the behavior `labels()` and
/// `nodes()` subscripts already show: the return is the name's, not
/// the values', so no verdict can flip and the vetoed hit only costs a
/// compile. Run twice with differing values, every subscripted
/// statement's second run is vetoed into the cold compile (a `Miss`)
/// and answers what the first answered, while the output-only `keys()`
/// statement keeps its hit.
#[test]
fn subscripted_keys_reads_veto_like_labels_and_nodes() {
    let mut conn = connection();
    let first = common::rows::run(&mut conn, "WITH {k: [1]} AS m RETURN keys(m)[0] + 'a' AS r");
    assert_eq!(first.plan_cache(), PlanCacheOutcome::Miss);
    let second = common::rows::run(
        &mut conn,
        "WITH {k: ['a']} AS m RETURN keys(m)[0] + 'a' AS r",
    );
    assert_eq!(
        second.plan_cache(),
        PlanCacheOutcome::Miss,
        "the differing-values hit is vetoed into the cold compile — the declared-return rows' class, a wasted compile"
    );
    assert_eq!(
        second.rows, first.rows,
        "the vetoed compile answers alike — no verdict can flip"
    );
    for (warm, probe) in [
        (
            "MATCH (n:P) RETURN labels(n)[0] + 1 AS r",
            "MATCH (n:P) RETURN labels(n)[0] + 2 AS r",
        ),
        (
            "MATCH p=(a:P)-[:R]->(b:P) RETURN labels(nodes(p)[0])[0] + 1 AS r",
            "MATCH p=(a:P)-[:R]->(b:P) RETURN labels(nodes(p)[0])[0] + 2 AS r",
        ),
    ] {
        let mut conn = connection();
        common::rows::run(&mut conn, "CREATE (:P)-[:R]->(:P)");
        let first = common::rows::run(&mut conn, warm);
        assert_eq!(first.plan_cache(), PlanCacheOutcome::Miss, "`{probe}`");
        assert_eq!(
            common::rows::run(&mut conn, probe).plan_cache(),
            PlanCacheOutcome::Miss,
            "`{probe}` vetoes the hit — the same class `labels()`/`nodes()` subscripts already show"
        );
    }
    let mut conn = connection();
    let first = common::rows::run(&mut conn, "WITH {k: [1]} AS m RETURN keys(m) AS r");
    assert_eq!(first.plan_cache(), PlanCacheOutcome::Miss);
    assert_eq!(
        common::rows::run(&mut conn, "WITH {k: ['a']} AS m RETURN keys(m) AS r").plan_cache(),
        PlanCacheOutcome::HitTemplate,
        "the output-only keys statement keeps its hit"
    );
}

/// The review's pathological shape (REL8-2920's security round 2),
/// end-to-end on the hit path: six WITHs decorate one alias `v` with
/// six distinct element kinds (every list extractable — only
/// integer/float/string elements collapse to the template's LIST
/// placeholder, so the kinds come from nesting), eight nested
/// comprehensions iterate it, and a cached hit runs the veto's fold
/// over all of it — the fold layers every domain element kind at once
/// and folds each projection exactly once (the per-domain-candidate
/// re-fold was candidates^depth folds on this shape, hanging the
/// hit), so every hit flavor vets or answers in bounded work: the
/// output-only spelling's template hit serves, and the WITH-subscript
/// spelling's raw fast-path hit vets into the cold compile and
/// answers alike.
#[test]
fn nested_comprehensions_over_a_multi_pinned_alias_stay_bounded_on_the_hit() {
    let pins = "WITH [1] AS v WITH [1.5] AS v WITH ['a'] AS v \
                WITH [[1]] AS v WITH [[1.5]] AS v WITH [['a']] AS v";
    let other = "WITH [2] AS v WITH [2.5] AS v WITH ['b'] AS v \
                 WITH [[2]] AS v WITH [[2.5]] AS v WITH [['b']] AS v";
    let nested = "[a IN v | [b IN v | [c IN v | [d IN v | [e IN v | [f IN v | [g IN v | \
                  [h IN v | h]]]]]]]]";
    let mut conn = connection();
    let output_only = format!("{pins} RETURN {nested} AS r");
    assert_eq!(
        common::rows::run(&mut conn, &output_only).plan_cache(),
        PlanCacheOutcome::Miss
    );
    assert_eq!(
        common::rows::run(&mut conn, &format!("{other} RETURN {nested} AS r")).plan_cache(),
        PlanCacheOutcome::HitTemplate,
        "the output-only template hit serves — the bounded fold finds no class"
    );
    let mut conn = connection();
    let subscripted = format!("{pins} WITH {nested} AS w WITH w[0] AS z RETURN z");
    let first = common::rows::run(&mut conn, &subscripted);
    assert_eq!(first.plan_cache(), PlanCacheOutcome::Miss);
    let second = common::rows::run(&mut conn, &subscripted);
    assert_eq!(
        second.plan_cache(),
        PlanCacheOutcome::Miss,
        "the raw fast-path hit vets — w's element kinds are the values' — in bounded work"
    );
    assert_eq!(second.rows, first.rows, "the vetoed compile answers alike");
}
