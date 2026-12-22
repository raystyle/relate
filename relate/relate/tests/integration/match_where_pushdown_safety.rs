//! Multi-clause `MATCH` / `WITH` predicate push-down safety (`REL8-3720`):
//! a fallible predicate on a later `MATCH` or pass-through `WITH` must never
//! cross backward into an earlier `MATCH` where an unmatched candidate would
//! surface an error, and a later raise-free predicate or clause merge must
//! never cross ahead of an earlier clause's fallible `WHERE`. Raise-free
//! predicates keep their cross-clause push-down and index-seek plan shape.

use crate::common;

use common::fixtures::connection;
use common::plan::{assert_scan_free, find_node, plan};
use common::rows::{
    assert_rejected, assert_rejected_with_params, column_ints, run, run_with_params,
};
use common::values::{int, map, params};
use relate::Value;

const MAX: i64 = i64::MAX;

/// Graph with one good chain `(a1:A)-[:R]->(b1:B)-[:S]->(c1:C)` and three
/// dead-end `:A` nodes carrying overflow, string-add, divide-by-zero, and
/// non-finite-point payloads (each also wired to `:T` so non-absorbed
/// `MATCH (a:A)-[:T]->(:T)` shapes exercise them without `:R` completion).
fn seed_unmatched_fallibles(conn: &mut relate::Connection) {
    run(
        conn,
        &format!(
            "CREATE (x:X {{id: 1}}), \
             (t:T {{id: 1}}), \
             (a_good:A {{k: 1, v: 2, z: 1, p: 1.5, tag: 'ok'}})-[:T]->(t), \
             (a_good)-[:R]->(b_good:B {{k: 10}})-[:S]->(c_good:C {{k: 100}}), \
             (a_ovf:A {{k: 1, v: {MAX}, z: 1, p: 1.0, tag: 'ovf'}})-[:T]->(t), \
             (a_bool:A {{k: 2, v: true, z: 1, p: 'bad', tag: 'bool'}})-[:T]->(t), \
             (a_str:A {{k: 2, v: 'oops', z: 1, p: 'bad', tag: 'str'}})-[:T]->(t), \
             (a_zero:A {{k: 1, v: 1, z: 0, p: 0.0 / 0.0, tag: 'zero'}})-[:T]->(t)"
        ),
    );
}

#[test]
fn fallible_where_on_later_match_does_not_raise_on_unmatched_candidates() {
    let mut conn = connection();
    seed_unmatched_fallibles(&mut conn);

    // Both absorbed (`MATCH (a:A) MATCH (a)-[:R]->(b:B)`) and non-absorbed
    // multi-MATCH shapes (earlier WHERE, earlier relationship pattern,
    // comma pattern, reversed direction, inline WHERE on the later MATCH).
    let prefixes = [
        "MATCH (a:A) MATCH (a)-[:R]->(b:B)",
        "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (a)-[:R]->(b:B)",
        "MATCH (a:A)-[:T]->(:T) MATCH (a)-[:R]->(b:B)",
        "MATCH (a:A)-[:T]->(:T) WITH a MATCH (a)-[:R]->(b:B)",
        "MATCH (a:A), (x:X) MATCH (a)-[:R]->(b:B)",
        "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (b:B)<-[:R]-(a)",
    ];
    let predicates = [
        "a.v + 1 > 0",
        "a.v - 1 > 0",
        "1 / a.z > 0",
        "point({x: a.p, y: 0}) IS NOT NULL",
        "a.v + 1 > 0 AND a.k = 1",
        "a.k = 1 AND a.v + 1 > 0",
        "a.k = 1 OR a.v + 1 > 0",
        "a.v + 1 > 0 OR a.k = 1",
    ];
    for prefix in prefixes {
        for pred in predicates {
            let query = format!("{prefix} WHERE {pred} RETURN b.k AS k");
            assert_eq!(column_ints(&mut conn, &query), [10], "{query}");
        }
    }
    // Inline WHERE on the later MATCH (with and without repeated label).
    for query in [
        "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (a:A WHERE a.v + 1 > 0)-[:R]->(b:B) RETURN b.k AS k",
        "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (a WHERE a.v + 1 > 0)-[:R]->(b:B) RETURN b.k AS k",
    ] {
        assert_eq!(column_ints(&mut conn, query), [10], "{query}");
    }

    // Parameterised fallible predicates (arithmetic parameter + non-list IN parameter).
    for prefix in prefixes {
        let add_param = format!("{prefix} WHERE a.v + $inc > 0 RETURN b.k AS k");
        let res = run_with_params(&mut conn, &add_param, params(&[("inc", int(1))]));
        assert_eq!(res.rows, vec![vec![int(10)]], "{add_param}");
    }
    // Non-list container `$bad_map` in `IN $bad_map`: dead-end `:A` nodes with
    // no `:R` edge never evaluate it; remove the good `:R` edge first in a
    // dedicated graph so 0 rows complete.
    let mut empty_r = connection();
    run(
        &mut empty_r,
        &format!(
            "CREATE (:A {{k: 1, v: {MAX}, tag: 'ovf'}}), (:A {{k: 2, v: 'oops', tag: 'str'}})"
        ),
    );
    let bad_map = map(&[("x", int(1))]);
    for query in [
        "MATCH (a:A) MATCH (a)-[:R]->(b:B) WHERE a.k IN $ks RETURN b.k AS k",
        "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (a)-[:R]->(b:B) WHERE a.k IN $ks RETURN b.k AS k",
        "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (a WHERE a.v + 1 > 0)-[:R]->(b:B) RETURN b.k AS k",
    ] {
        let res = run_with_params(&mut empty_r, query, params(&[("ks", bad_map.clone())]));
        assert!(res.rows.is_empty(), "expected 0 rows for {query}");
    }
}

#[test]
fn fallible_where_on_later_match_raises_when_candidate_completes() {
    let cases = [
        (
            format!("CREATE (:A {{k: 1, v: {MAX}, tag: 'ovf'}})-[:R]->(:B {{k: 10}})"),
            "a.v + 1 > 0",
            "integer out of range",
        ),
        (
            "CREATE (:A {k: 1, v: true, tag: 'bool'})-[:R]->(:B {k: 10})".to_owned(),
            "a.v + 1 > 0",
            "type mismatch",
        ),
        (
            "CREATE (:A {k: 1, v: 'oops', tag: 'str'})-[:R]->(:B {k: 10})".to_owned(),
            "a.v - 1 > 0",
            "numeric op",
        ),
        (
            "CREATE (:A {k: 1, v: 0, tag: 'zero'})-[:R]->(:B {k: 10})".to_owned(),
            "1 / a.v > 0",
            "/ by zero",
        ),
        (
            "CREATE (:A {k: 1, v: 0.0 / 0.0, tag: 'nan'})-[:R]->(:B {k: 10})".to_owned(),
            "point({x: a.v, y: 0}) IS NOT NULL",
            "point",
        ),
        (
            format!("CREATE (:A {{k: 1, v: {MAX}, tag: 'ovf'}})-[:R]->(:B {{k: 10}})"),
            "a.v + 1 > 0 AND a.k = 1",
            "integer out of range",
        ),
        (
            format!("CREATE (:A {{k: 2, v: {MAX}, tag: 'ovf'}})-[:R]->(:B {{k: 10}})"),
            "a.k = 1 OR a.v + 1 > 0",
            "integer out of range",
        ),
    ];
    for (setup, pred, expected_err) in cases {
        let mut conn = connection();
        run(&mut conn, &setup);
        for query in [
            format!("MATCH (a:A) MATCH (a)-[:R]->(b:B) WHERE {pred} RETURN b.k AS k"),
            format!(
                "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (a)-[:R]->(b:B) WHERE {pred} RETURN b.k AS k"
            ),
            format!(
                "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (b:B)<-[:R]-(a) WHERE {pred} RETURN b.k AS k"
            ),
        ] {
            assert_rejected(&mut conn, &query, expected_err);
        }
    }

    // Parameterised `IN` with non-list container raises once the pattern matches.
    let mut conn = connection();
    run(
        &mut conn,
        "CREATE (:A {k: 1, tag: 'ok'})-[:R]->(:B {k: 10})",
    );
    let bad_map = map(&[("x", int(1))]);
    assert_rejected_with_params(
        &mut conn,
        "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (a)-[:R]->(b:B) WHERE a.k IN $ks RETURN b.k AS k",
        params(&[("ks", bad_map)]),
        "IN requires a list",
    );
}

#[test]
fn three_match_chain_defers_fallible_where_until_third_clause_matches() {
    let mut conn = connection();
    run(
        &mut conn,
        &format!(
            "CREATE (:A {{k: 1, v: {MAX}}})-[:R]->(:B {{k: 10}}), \
             (:A {{k: 2, v: 5}})-[:R]->(:B {{k: 20}})-[:S]->(:C {{k: 200}})"
        ),
    );
    for query in [
        "MATCH (a:A) MATCH (a)-[:R]->(b:B) MATCH (b)-[:S]->(c:C) WHERE a.v + 1 > 0 RETURN c.k AS k",
        "MATCH (a:A) WHERE a.k >= 0 MATCH (a)-[:R]->(b:B) MATCH (b)-[:S]->(c:C) WHERE a.v + 1 > 0 RETURN c.k AS k",
    ] {
        assert_eq!(column_ints(&mut conn, query), [200], "{query}");
    }

    // Once the overflowing branch also completes `:S`, the third MATCH's WHERE raises.
    run(
        &mut conn,
        "MATCH (b:B {k: 10}) CREATE (b)-[:S]->(:C {k: 100})",
    );
    for query in [
        "MATCH (a:A) MATCH (a)-[:R]->(b:B) MATCH (b)-[:S]->(c:C) WHERE a.v + 1 > 0 RETURN c.k AS k",
        "MATCH (a:A) WHERE a.k >= 0 MATCH (a)-[:R]->(b:B) MATCH (b)-[:S]->(c:C) WHERE a.v + 1 > 0 RETURN c.k AS k",
    ] {
        assert_rejected(&mut conn, query, "integer out of range");
    }

    // Even when pass-through `WITH` erasure merges the second and third `MATCH`
    // clauses and re-runs `rewrite_part`, the fallible predicate must still not
    // cross back into the first `MATCH`.
    let mut with_conn = connection();
    run(
        &mut with_conn,
        &format!(
            "CREATE (:A {{k: 1, v: {MAX}}}), \
             (:A {{k: 2, v: 5}})-[:R]->(:B {{k: 20}})-[:S]->(:C {{k: 200}})"
        ),
    );
    assert_eq!(
        column_ints(
            &mut with_conn,
            "MATCH (a:A) WHERE a.k >= 0 \
             MATCH (a)-[:R]->(b:B) WITH a, b \
             MATCH (b)-[:S]->(c:C) WHERE a.v + 1 > 0 \
             RETURN c.k AS k"
        ),
        [200]
    );
}

#[test]
fn earlier_fallible_match_is_never_masked_by_later_match_or_with_passes() {
    let mut conn = connection();
    run(
        &mut conn,
        &format!(
            "CREATE (t:T {{id: 1}}), \
             (:A {{k: 2, v: {MAX}}})-[:T]->(t), \
             (:A {{k: 1, v: 5}})-[:T]->(t), \
             (:A {{k: 3, v: 5}})-[:R]->(:B {{k: 10}})"
        ),
    );
    // 1. Pass-through WITH after a bare-node MATCH keeps the earlier fallible
    //    MATCH intact so its error still fires on the edge-less overflowing `:A`.
    assert_rejected(
        &mut conn,
        "MATCH (a:A) WHERE a.v + 1 > 0 WITH a MATCH (a)-[:R]->(b:B) RETURN b.k AS k",
        "integer out of range",
    );
    // 2. Pass-through WITH WHERE push-down must not fold `a.k = 1` ahead of
    //    the earlier MATCH's fallible `a.v + 1 > 0`.
    assert_rejected(
        &mut conn,
        "MATCH (a:A) WHERE a.v + 1 > 0 WITH a WHERE a.k = 1 RETURN a.k AS k",
        "integer out of range",
    );
    // 3. Cross-MATCH push-down barrier: later `a.k = 1` must not fold ahead of
    //    earlier `a.v + 1 > 0`.
    assert_rejected(
        &mut conn,
        "MATCH (a:A) WHERE a.v + 1 > 0 MATCH (a)-[:R]->(b:B) WHERE a.k = 1 RETURN b.k AS k",
        "integer out of range",
    );
    // 4. OPTIONAL MATCH anti-join fusion must not reorder ahead of an earlier
    //    fallible WHERE (even when the overflowing node HAS an `:R` edge).
    let mut has_r = connection();
    run(
        &mut has_r,
        &format!("CREATE (:A {{k: 1, v: {MAX}}})-[:R]->(:B {{k: 10}})"),
    );
    assert_rejected(
        &mut has_r,
        "MATCH (a:A) WHERE a.v + 1 > 0 OPTIONAL MATCH (a)-[r:R]->(b:B) WITH a, r WHERE r IS NULL RETURN a.k AS k",
        "integer out of range",
    );
    // 5. Conversely, a fallible WHERE on a pass-through WITH after a MATCH
    //    must wait for the MATCH to complete (0 rows when `:R` is absent).
    let mut no_r = connection();
    run(&mut no_r, &format!("CREATE (:A {{k: 1, v: {MAX}}})"));
    assert!(column_ints(
        &mut no_r,
        "MATCH (a:A)-[:R]->(b:B) WITH a, b WHERE a.v + 1 > 0 RETURN b.k AS k"
    )
    .is_empty());
}

/// `PROFILE` plan-shape assertions: raise-free predicates on a later `MATCH`
/// (and pass-through `WITH`) still push down into the earlier `MATCH` and
/// engage its index seek, across syntactic perturbations and mixed conjunctions.
#[test]
fn profile_proves_raise_free_predicates_keep_cross_match_index_seek_pushdown() {
    let mut conn = connection();
    run(&mut conn, "CREATE INDEX FOR (a:A) ON (a.k)");
    run(
        &mut conn,
        "UNWIND range(1, 50) AS i \
         CREATE (:A {k: i, v: i, tag: 'ok'})-[:R]->(:B {k: i * 10})",
    );

    let assert_seeks_a =
        |conn: &mut relate::Connection, query: &str, bindings: &[(&str, Value)], want: &[i64]| {
            let result = run_with_params(conn, &format!("PROFILE {query}"), params(bindings));
            let got: Vec<i64> = result
                .rows
                .iter()
                .map(|r| match r[0] {
                    Value::Int(n) => n,
                    ref other => panic!("expected int, got {other:?} for {query}"),
                })
                .collect();
            assert_eq!(got, want, "row mismatch for {query}");
            let tree = plan(&result);
            assert!(
                find_node(tree, "NodeIndexSeek").is_some()
                    || find_node(tree, "NodeByLabelSeek").is_some(),
                "expected pushed-down index seek for {query}, got {tree:?}"
            );
            assert_scan_free(tree, query);
        };

    // Base non-absorbed multi-MATCH (earlier WHERE prevents `absorb_bare_node_parts`).
    assert_seeks_a(
        &mut conn,
        "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (a)-[:R]->(b:B) WHERE a.k = 7 RETURN b.k AS k",
        &[],
        &[70],
    );
    // Parameter perturbation.
    assert_seeks_a(
        &mut conn,
        "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (a)-[:R]->(b:B) WHERE a.k = $k RETURN b.k AS k",
        &[("k", int(7))],
        &[70],
    );
    // Reversed relationship direction perturbation.
    assert_seeks_a(
        &mut conn,
        "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (b:B)<-[:R]-(a) WHERE a.k = 7 RETURN b.k AS k",
        &[],
        &[70],
    );
    // Inline WHERE perturbations (on the second labeled node and on the first MATCH).
    assert_seeks_a(
        &mut conn,
        "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (a:A WHERE a.k = 7)-[:R]->(b:B) RETURN b.k AS k",
        &[],
        &[70],
    );
    assert_seeks_a(
        &mut conn,
        "MATCH (a:A WHERE a.tag IS NOT NULL) MATCH (a)-[:R]->(b:B) WHERE a.k = 7 RETURN b.k AS k",
        &[],
        &[70],
    );
    // Literal IN list perturbation.
    assert_seeks_a(
        &mut conn,
        "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (a)-[:R]->(b:B) WHERE a.k IN [7, 8] RETURN b.k AS k ORDER BY k",
        &[],
        &[70, 80],
    );
    // Mixed conjunction: `a.k = 7` pushes down to index-seek clause 0 while
    // fallible `a.v + 1 > 0` remains on clause 1.
    assert_seeks_a(
        &mut conn,
        "MATCH (a:A) WHERE a.tag IS NOT NULL MATCH (a)-[:R]->(b:B) WHERE a.v + 1 > 0 AND a.k = 7 RETURN b.k AS k",
        &[],
        &[70],
    );
    // Pass-through WITH with mixed conjunction pushes `a.k = 7` into MATCH.
    assert_seeks_a(
        &mut conn,
        "MATCH (a:A)-[:R]->(b:B) WITH a, b WHERE a.v + 1 > 0 AND a.k = 7 RETURN b.k AS k",
        &[],
        &[70],
    );
}

/// `WITH *, v AS a` overwrites a previously live node variable `a` with an
/// untracked runtime scalar `v` (from `a.v`, dynamically typed so plan-time
/// validation allows `a.k`). Property access `a.k` on the rebound scalar raises
/// `InvalidArgumentType` at runtime, so `WHERE a.k = 1` / `WHERE a.k IS NULL`
/// on a later `MATCH` must NOT push into an earlier `MATCH` whose sibling
/// pattern produces zero rows.
#[test]
fn with_star_rebind_to_scalar_blocks_property_pushdown_to_earlier_match() {
    let mut conn = connection();
    run(&mut conn, "CREATE (:A {k: 1, v: 42}), (:X {id: 1})");

    for pred in ["a.k = 1", "a.k IS NULL"] {
        let suppressed = format!(
            "MATCH (a:A) WITH a, a.v AS v WITH *, v AS a \
             MATCH (x:X) MATCH (y:Missing) WHERE {pred} RETURN x.id AS id"
        );
        assert!(
            column_ints(&mut conn, &suppressed).is_empty(),
            "rebound scalar `a` must not push `{pred}` ahead of empty MATCH (y:Missing): {suppressed}"
        );
        // When the later MATCH actually matches, the rebound scalar property
        // read does raise at runtime (confirming the test exercises a live error).
        let reached = format!(
            "MATCH (a:A) WITH a, a.v AS v WITH *, v AS a \
             MATCH (x:X) MATCH (y:X) WHERE {pred} RETURN x.id AS id"
        );
        assert_rejected(&mut conn, &reached, "InvalidArgumentType");
    }
}
