//! Regression tests for procedure `YIELD ... WHERE` scope visibility across
//! `EXPLAIN`, planning, and execution — specifically subquery expressions
//! (`EXISTS`, `COUNT`, `COLLECT`), pattern predicates/comprehensions, and
//! scoped `CALL` interactions.

use crate::common;

use common::fixtures::connection;
use common::rows::{run, run_with_params};
use common::values::params;
use relate::{Error, ErrorStage, Value};

fn fulltext_fixture() -> relate::Connection {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:L1 {p1: 1, text: 'alpha match'}), \
                (:L1 {p1: 2, text: 'alpha only'}), \
                (:L2 {p1: 1})",
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX ft_l1 FOR (n:L1) ON EACH [n.text]",
    );
    c
}

#[test]
fn fulltext_yield_alias_visible_in_exists_explain_and_execute() {
    let mut c = fulltext_fixture();
    let p = params(&[
        ("i", Value::String("ft_l1".into())),
        ("q", Value::String("alpha".into())),
    ]);

    let not_exists_query = "\
        CALL db.index.fulltext.queryNodes($i, $q) YIELD node AS m \
        WHERE NOT EXISTS { MATCH (mm:L2) WHERE mm.p1 = m.p1 } \
        RETURN m.p1 AS p1 ORDER BY p1";

    // EXPLAIN with exact shape on an empty store and no bound parameters.
    let mut empty = connection();
    let explain_empty = run(
        &mut empty,
        "EXPLAIN CALL db.index.fulltext.queryNodes($i, $q) YIELD node AS m \
         WHERE NOT EXISTS { MATCH (mm:L2) WHERE mm.p1 = m.p1 } RETURN m",
    );
    assert!(
        explain_empty.plan.is_some(),
        "EXPLAIN on empty store without params should produce a plan"
    );

    // EXPLAIN with exact shape returning the node alias itself.
    let explain = run_with_params(
        &mut c,
        "EXPLAIN CALL db.index.fulltext.queryNodes($i, $q) YIELD node AS m \
         WHERE NOT EXISTS { MATCH (mm:L2) WHERE mm.p1 = m.p1 } RETURN m",
        p.clone(),
    );
    assert!(explain.plan.is_some(), "EXPLAIN should produce a plan");

    // Execution of NOT EXISTS returns only p1 = 2 (p1 = 1 has a matching :L2).
    let res = run_with_params(&mut c, not_exists_query, p.clone());
    assert_eq!(res.rows, vec![vec![Value::Int(2)]]);

    // Positive EXISTS returns only p1 = 1.
    let res = run_with_params(
        &mut c,
        "CALL db.index.fulltext.queryNodes($i, $q) YIELD node AS m \
         WHERE EXISTS { MATCH (mm:L2) WHERE mm.p1 = m.p1 } \
         RETURN m.p1 AS p1",
        p.clone(),
    );
    assert_eq!(res.rows, vec![vec![Value::Int(1)]]);

    // Unaliased YIELD column in WHERE EXISTS works identically.
    let res = run_with_params(
        &mut c,
        "CALL db.index.fulltext.queryNodes($i, $q) YIELD node \
         WHERE NOT EXISTS { MATCH (mm:L2) WHERE mm.p1 = node.p1 } \
         RETURN node.p1 AS p1",
        p,
    );
    assert_eq!(res.rows, vec![vec![Value::Int(2)]]);
}

#[test]
fn db_labels_yield_alias_in_exists_count_and_collect() {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:Keep {ok: true}), (:Drop {ok: false}), (:Keep {ok: true})",
    );

    // EXPLAIN and execute EXISTS
    let explained = run(
        &mut c,
        "EXPLAIN CALL db.labels() YIELD label AS lbl \
         WHERE EXISTS { MATCH (n) WHERE lbl IN labels(n) AND n.ok = true } \
         RETURN lbl",
    );
    assert!(
        explained.plan.is_some(),
        "EXPLAIN CALL db.labels() YIELD ... WHERE EXISTS should return a plan"
    );
    let res = run(
        &mut c,
        "CALL db.labels() YIELD label AS lbl \
         WHERE EXISTS { MATCH (n) WHERE lbl IN labels(n) AND n.ok = true } \
         RETURN lbl ORDER BY lbl",
    );
    assert_eq!(res.rows, vec![vec![Value::String("Keep".into())]]);

    // COUNT { ... } in YIELD ... WHERE
    let res = run(
        &mut c,
        "CALL db.labels() YIELD label AS lbl \
         WHERE COUNT { MATCH (n) WHERE lbl IN labels(n) } = 2 \
         RETURN lbl",
    );
    assert_eq!(res.rows, vec![vec![Value::String("Keep".into())]]);

    // COLLECT { ... } in YIELD ... WHERE
    let res = run(
        &mut c,
        "CALL db.labels() YIELD label AS lbl \
         WHERE size(COLLECT { MATCH (n) WHERE lbl IN labels(n) AND n.ok = false RETURN n }) = 1 \
         RETURN lbl",
    );
    assert_eq!(res.rows, vec![vec![Value::String("Drop".into())]]);
}

#[test]
fn yield_where_pattern_predicates_and_comprehensions() {
    let mut c = fulltext_fixture();
    run(
        &mut c,
        "MATCH (a:L1 {p1: 1}), (b:L2 {p1: 1}) CREATE (a)-[:LINK]->(b)",
    );

    // Pattern predicate in YIELD ... WHERE
    let res = run(
        &mut c,
        "CALL db.index.fulltext.queryNodes('ft_l1', 'alpha') YIELD node AS m \
         WHERE (m)-[:LINK]->(:L2) \
         RETURN m.p1 AS p1",
    );
    assert_eq!(res.rows, vec![vec![Value::Int(1)]]);

    // Pattern comprehension in YIELD ... WHERE
    let res = run(
        &mut c,
        "CALL db.index.fulltext.queryNodes('ft_l1', 'alpha') YIELD node AS m \
         WHERE size([(m)-[:LINK]->(t:L2) | t.p1]) > 0 \
         RETURN m.p1 AS p1",
    );
    assert_eq!(res.rows, vec![vec![Value::Int(1)]]);

    // List comprehension / quantifier predicate in YIELD ... WHERE
    let res = run(
        &mut c,
        "CALL db.index.fulltext.queryNodes('ft_l1', 'alpha') YIELD node AS m \
         WHERE any(k IN [2, 3] WHERE k = m.p1) \
         RETURN m.p1 AS p1",
    );
    assert_eq!(res.rows, vec![vec![Value::Int(2)]]);
}

#[test]
fn yield_alias_visible_in_later_clause_and_optional_call() {
    let mut c = fulltext_fixture();

    // Later WITH ... WHERE EXISTS
    let res = run(
        &mut c,
        "CALL db.index.fulltext.queryNodes('ft_l1', 'alpha') YIELD node AS m \
         WITH m WHERE NOT EXISTS { MATCH (mm:L2) WHERE mm.p1 = m.p1 } \
         RETURN m.p1 AS p1",
    );
    assert_eq!(res.rows, vec![vec![Value::Int(2)]]);

    // OPTIONAL CALL with YIELD ... WHERE EXISTS null-pads when all rows are filtered out.
    let res = run(
        &mut c,
        "UNWIND [1, 99] AS target \
         OPTIONAL CALL db.index.fulltext.queryNodes('ft_l1', 'alpha') YIELD node AS m \
         WHERE m.p1 = target AND EXISTS { MATCH (mm:L2) WHERE mm.p1 = m.p1 } \
         RETURN target, m.p1 AS found ORDER BY target",
    );
    assert_eq!(
        res.rows,
        vec![
            vec![Value::Int(1), Value::Int(1)],
            vec![Value::Int(99), Value::Null],
        ]
    );
}

#[test]
fn scoped_call_and_nested_exists_with_call_procedure() {
    let mut c = fulltext_fixture();

    // Scoped CALL () wrapping procedure CALL with YIELD ... WHERE EXISTS
    let res = run(
        &mut c,
        "CALL () { \
            CALL db.index.fulltext.queryNodes('ft_l1', 'alpha') YIELD node AS m \
            WHERE NOT EXISTS { MATCH (mm:L2) WHERE mm.p1 = m.p1 } \
            RETURN m.p1 AS p1 \
         } RETURN p1",
    );
    assert_eq!(res.rows, vec![vec![Value::Int(2)]]);

    // Procedure CALL nested inside EXISTS referencing both its own YIELD alias
    // and an enclosing MATCH variable.
    let res = run(
        &mut c,
        "MATCH (m:L2) \
         WHERE EXISTS { \
            CALL db.labels() YIELD label AS lbl \
            WHERE lbl = 'L1' AND m.p1 = 1 \
            RETURN lbl \
         } \
         RETURN m.p1 AS p1",
    );
    assert_eq!(res.rows, vec![vec![Value::Int(1)]]);
}

#[test]
fn yield_where_and_args_reject_invalid_scope_and_composition() {
    let mut c = fulltext_fixture();

    // Standalone YIELD * WHERE and in-query YIELD * WHERE are rejected at
    // compile time for clause composition / YIELD *, not UndefinedVariable.
    for (query, expected) in [
        (
            "CALL db.labels() YIELD * WHERE EXISTS { MATCH (n) }",
            Error::syntax(
                "InvalidClauseComposition: a standalone call cannot carry a WHERE clause",
            ),
        ),
        (
            "CALL db.labels() YIELD * WHERE EXISTS { MATCH (n) } RETURN label",
            Error::syntax("UnexpectedSyntax: YIELD * is not allowed in in-query CALL"),
        ),
    ] {
        let err = c.query(query).unwrap_err();
        let info = relate::error_info(&err);
        assert_eq!(
            info.neo4j_code, "Neo.ClientError.Statement.SyntaxError",
            "{query}: {err}"
        );
        assert_eq!(info.gql_status, "42N06", "{query}: {err}");
        assert_eq!(info.stage, ErrorStage::Compile, "{query}: {err}");
        assert_eq!(err.unlocated(), &expected, "{query}");
    }

    // Undefined variables in YIELD WHERE EXISTS, procedure args (including
    // references to same-clause YIELD aliases), scoped CALL, and nested EXISTS
    // bodies still fail with UndefinedVariable.
    for (query, missing) in [
        (
            "CALL db.labels() YIELD label AS lbl WHERE EXISTS { MATCH (n) WHERE ghost = lbl } RETURN lbl",
            "ghost",
        ),
        (
            "CALL db.index.fulltext.queryNodes('ft_l1', COLLECT { RETURN ghost }[0]) YIELD node RETURN node",
            "ghost",
        ),
        (
            "CALL db.index.fulltext.queryNodes('ft_l1', ghost) YIELD node RETURN node",
            "ghost",
        ),
        (
            "CALL () { CALL db.labels() YIELD label AS lbl WHERE true OR ghost = lbl RETURN lbl }",
            "ghost",
        ),
        (
            "RETURN EXISTS { CALL db.labels() YIELD label WHERE true OR ghost = 1 RETURN label } AS r",
            "ghost",
        ),
        (
            "RETURN EXISTS { CALL db.index.fulltext.queryNodes('ft_l1', true OR ghost) YIELD node RETURN node } AS r",
            "ghost",
        ),
        (
            "CALL db.index.fulltext.queryNodes('ft_l1', m) YIELD node AS m RETURN m",
            "m",
        ),
        (
            "CALL db.index.fulltext.queryNodes('ft_l1', COLLECT { RETURN m }[0]) YIELD node AS m RETURN m",
            "m",
        ),
    ] {
        let err = c.query(query).unwrap_err();
        assert_eq!(
            err.unlocated(),
            &Error::undefined_variable(missing),
            "{query}: got {err}"
        );
    }
}
