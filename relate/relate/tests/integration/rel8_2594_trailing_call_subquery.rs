//! REL8-2594: a query's own conclusion may not be a result-returning
//! `CALL { … }` subquery call. Live Neo4j refuses the finding's two
//! repros with "Query cannot conclude with CALL (must be a RETURN
//! clause, a FINISH clause, an update clause, a unit subquery call, or a
//! procedure call with no YIELD)"; the engine ran them and answered an
//! empty result. The rule is scoped to the conclusions live judges —
//! the statement's final clause, and a `WHEN`/`ELSE` arm body's (the
//! arm-class round's live probes: the exporting-subquery arm "dies on
//! the conclude rule"); every other position is deliberately outside
//! it, because upstream's own acceptance corpus pins the opposite
//! there: an exporting `OPTIONAL CALL` may end a `UNION` arm another
//! arm's `RETURN` follows, and a nested exporting call may end a `CALL
//! { … }` body (correctness/AggregationAndGrouping's ordered-skip
//! scenario, ported from Neo4j's acceptance suite — pinned here as the
//! boundary control). The unit subquery call (a body with no exporting
//! `RETURN`), the procedure call, every `CALL { … }` another clause
//! follows, and the batched `… IN TRANSACTIONS` spelling (ADR-0210 §2's
//! concluding batched call keeps its own projection semantics) stay
//! legal conclusions.

use crate::common;

use common::ce_errors::MUST_CONCLUDE_SUFFIX;
use common::fixtures::connection;
use common::rows::{assert_ce_rejection, column_ints, rows};

/// The refusal, in the positions live Neo4j judges: the finding's two
/// repros (scope-less and importing, plus the naked pre-25 spelling and
/// the optional form), a driving clause's importing call, a final `NEXT`
/// part, the last `UNION` arm (the query's last written clause), and a
/// lone `WHEN` arm body.
#[test]
fn a_result_returning_call_subquery_cannot_conclude_a_query() {
    let mut c = connection();
    for statement in [
        "CALL () { MATCH (g:Genre) RETURN g.name AS k }",
        "CALL { MATCH (g:Genre) RETURN g.name AS k }",
        "MATCH (a:Person) CALL (a) { MATCH (a)-[:KNOWS]->(b) RETURN b.name AS k }",
        "UNWIND [1, 2] AS i CALL (i) { MATCH (m) RETURN m.name AS k }",
        "OPTIONAL CALL () { MATCH (g) RETURN g.name AS k }",
        "MATCH (n) RETURN 1 AS a NEXT CALL () { RETURN 2 AS b }",
        "CALL () { RETURN 1 AS a } UNION ALL CALL () { RETURN 2 AS a }",
        "WHEN true THEN { CALL () { RETURN 1 AS x } }",
    ] {
        assert_ce_rejection(&mut c, statement, MUST_CONCLUDE_SUFFIX, "SyntaxError");
    }
}

/// The legal side of the boundary: the unit subquery call concludes the
/// statement and a driving clause alike (an update tail, a body that
/// updates after reading, a void-call tail, a lone yielding-call tail —
/// no exporting `RETURN`, so no statement result), and an exporting call
/// that another clause follows never concludes anything.
#[test]
fn unit_subquery_calls_stay_legal_conclusions() {
    let mut c = connection();
    for statement in [
        "CALL () { CREATE (:X) }",
        "MATCH (n) CALL (n) { CREATE (:X) }",
        "CALL () { MATCH (n) CREATE (:X) }",
        "CALL () { CALL db.awaitIndexes() }",
        "CALL () { CALL db.labels() YIELD label }",
        "CALL () { MATCH (g:Genre) RETURN g.name AS k } RETURN k",
    ] {
        assert!(rows(&mut c, statement).is_empty(), "{statement}");
    }
}

/// The positions upstream's acceptance corpus pins as legal — the
/// narrow rule's boundary controls (correctness/AggregationAndGrouping's
/// ordered-skip scenario, this suite's sibling in the harness): an
/// exporting `OPTIONAL CALL` ends the first `UNION` arm (the last arm's
/// `RETURN` is the query's conclusion), and a nested exporting call ends
/// the mid-arm `CALL { … }` body. The ported scenario's own answer is
/// the expectation.
#[test]
fn an_exporting_call_still_ends_a_union_arm_and_a_nested_body() {
    let mut c = connection();
    rows(
        &mut c,
        "CREATE (:A {name: 'a'}), (:A {name: 'b'}), (:A {name: 'c'}), \
         (:A {alt_name: 'd'}), (:A {name: '', alt_name: ''})",
    );
    let result = c
        .query(
            "OPTIONAL CALL () { \
                 MATCH (n:A) \
                 WHERE (n.name IS NOT NULL AND n.name <> '' \
                        OR n.alt_name IS NOT NULL AND n.alt_name <> '') \
                 WITH n ORDER BY n.name ASC SKIP 1 \
                 RETURN collect(n) AS data \
             } \
             UNION ALL \
             WITH * WHERE false \
             CALL () { \
                 OPTIONAL CALL () { \
                     MATCH (n:A) \
                     WHERE (n.name IS NOT NULL AND n.name <> '' \
                            OR n.alt_name IS NOT NULL AND n.alt_name <> '') \
                     WITH n ORDER BY n.name ASC SKIP 1 \
                     RETURN collect(n) AS data \
                 } \
             } \
             RETURN *",
        )
        .unwrap();
    assert_eq!(result.header.columns, vec!["data".to_string()]);
    assert_eq!(result.rows.len(), 1, "one arm's rows reach the RETURN");
}

/// The batched spelling keeps ADR-0210 §2's concluding semantics whatever
/// its body: a concluding batched call with a terminal `RETURN` projects
/// the body's exported rows, importing or not — the conclude rule's
/// subquery arm deliberately stands down for it.
#[test]
fn batched_call_conclusions_keep_their_projection_semantics() {
    let mut c = connection();
    assert!(rows(&mut c, "CALL { MATCH (n) RETURN n } IN TRANSACTIONS").is_empty());
    assert_eq!(
        column_ints(
            &mut c,
            "UNWIND [1, 2, 3] AS x CALL { WITH x RETURN x + 1 AS y } IN TRANSACTIONS OF 2 ROWS"
        ),
        vec![2, 3, 4]
    );
}
