//! A closed `WHERE` conjunct that must fail fails the statement when its
//! filter starts (ADR-0895): `WHERE 1 <= 1999 / 0` raises over a pattern
//! no row matches, as the reference engine does. Every probe below was
//! run on the reference engine (Neo4j 2026.09 and 2026.11, Cypher 25) over
//! the graph `(:Person {name:'frank'})`; the "does not raise" rows are the
//! controls that keep the rule from over-reaching.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::connection;
use common::rows::{
    assert_division_by_zero, assert_rejected, count, first_column, refused, row, run,
    run_with_params,
};
use relate::{PlanCacheOutcome, Value};

fn people() -> relate::Connection {
    let mut conn = connection();
    run(&mut conn, "CREATE (:Person {name: 'frank'})");
    conn
}

fn answers_no_rows(conn: &mut relate::Connection, query: &str) {
    let result = run(conn, query);
    assert!(first_column(&result).is_empty(), "{query}");
}

fn refuses_by_zero(conn: &mut relate::Connection, queries: &[&str]) {
    for query in queries {
        assert_division_by_zero(conn, query);
    }
}

/// Each probe the reference rejects before it reads a row, with the
/// message the statement already raises when a row reaches the same
/// expression.
#[test]
fn a_closed_conjunct_that_must_fail_raises_without_a_row() {
    let mut conn = people();
    for (query, needle) in [
        (
            "MATCH (n:Person {name:'nobody'}) WHERE 1 <= (1999 / 0) RETURN n",
            "by zero",
        ),
        (
            "MATCH (n:Person {name:'nobody'}) WHERE (1/0) IS NULL RETURN n",
            "by zero",
        ),
        (
            "MATCH (n:Person {name:'nobody'}) WHERE abs(1/0) = 1 RETURN n",
            "by zero",
        ),
        (
            "MATCH (n:Person {name:'nobody'}) WHERE 1 % 0 = 0 RETURN n",
            "by zero",
        ),
        (
            "MATCH (n:Person {name:'nobody'}) WHERE 9223372036854775807 + 1 > 0 RETURN n",
            "out of range",
        ),
        (
            "MATCH (n:Person {name:'nobody'}) WHERE left('Memento', -1) = 'x' RETURN n",
            "left()",
        ),
        (
            "MATCH (n:Person {name:'nobody'}) WHERE right('abc', -1) = 'x' RETURN n",
            "right()",
        ),
        (
            "MATCH (n:Person {name:'nobody'}) WHERE size(range(1, 5, 0)) > 0 RETURN n",
            "range",
        ),
    ] {
        assert_rejected(&mut conn, query, needle);
    }
}

/// The closed conjunct is judged on its own, beside conjuncts that need
/// a row, constant `true` and `null` operands, and `OR`/`CASE`/`coalesce`
/// forms whose taken branch fails.
#[test]
fn a_closed_conjunct_is_judged_on_its_own() {
    let mut conn = people();
    refuses_by_zero(
        &mut conn,
        &[
            "MATCH (n:Person) WHERE n.name = 'x' AND 1/0 > 0 RETURN n",
            "MATCH (n:Person) WHERE n.f AND 1/0 = 1 RETURN n",
            "MATCH (n:Person) WHERE true AND 1/0 > 0 RETURN n",
            "MATCH (n:Person) WHERE false OR 1/0 > 0 RETURN n",
            "MATCH (n:Person) WHERE null AND 1/0 > 0 RETURN n",
            "MATCH (n:Person) WHERE CASE WHEN true THEN 1/0 ELSE 1 END > 0 RETURN n",
            "MATCH (n:Person) WHERE coalesce(null, 1/0) > 0 RETURN n",
        ],
    );
}

/// A constant boolean decides the operator before its other side is
/// judged, an untaken branch is never evaluated, a value that is not an
/// error is not one, and projections stay lazy.
#[test]
fn what_the_reference_does_not_raise_answers_as_before() {
    let mut conn = people();
    for query in [
        "MATCH (n:Person) WHERE false AND 1/0 > 0 RETURN n",
        "MATCH (n:Person) WHERE (1/0 > 0) AND false RETURN n",
        "MATCH (n:Person) WHERE NOT true AND 1/0 > 0 RETURN n",
        "MATCH (n:Person) WHERE n.name = 'x' AND 1 > 2 AND 1/0 > 0 RETURN n",
        // A derived `false` decides in either operand order, over a row or
        // none: a row reaching the filter never evaluates the dead operand.
        "MATCH (n:Person {name:'nobody'}) WHERE 1/0 > 0 AND 1 > 2 RETURN n",
        "MATCH (n:Person) WHERE 1/0 > 0 AND 1 > 2 RETURN n",
        "MATCH (n:Person) WHERE n.name = 'frank' AND 1/0 > 0 AND 1 > 2 RETURN n",
        "MATCH (n:Person) WITH n WHERE 1/0 > 0 AND 1 > 2 RETURN n",
        "MATCH (n:Person) WHERE CASE WHEN false THEN 1/0 ELSE 1 END > 1 RETURN n",
        "MATCH (n:Person) WHERE coalesce(1, 1/0) > 1 RETURN n",
        "MATCH (n:Person) WHERE 1 / 0.0 > 0 AND sqrt(-1) > 0 RETURN n",
        "MATCH (n:Person) WHERE toInteger('x') = 1 OR [1,2][5] = 1 RETURN n",
        "MATCH (n:Person {name:'nobody'}) RETURN 1/0 AS n",
        "MATCH (n:Person {name:'nobody'}) WITH 1/0 AS x RETURN x AS n",
        "MATCH (n:Person {name:'nobody'}) RETURN n ORDER BY 1/0",
    ] {
        answers_no_rows(&mut conn, query);
    }
    // `true OR` and `OR true` decide the disjunction either way round.
    for query in [
        "MATCH (n:Person) WHERE true OR 1/0 > 0 RETURN n",
        "MATCH (n:Person) WHERE 1/0 > 0 OR true RETURN n",
    ] {
        assert_eq!(row(&mut conn, query).len(), 1, "{query}");
    }
}

/// The filter's start is judged wherever the filter sits: `WITH … WHERE`
/// over an input that found nothing, a `MATCH` that follows an empty
/// `MATCH`, each `UNION` arm, a `WHERE` inside a comprehension, and an
/// `OPTIONAL MATCH` that opens the statement.
#[test]
fn every_filter_that_starts_judges_its_closed_conjuncts() {
    let mut conn = people();
    refuses_by_zero(
        &mut conn,
        &[
            "MATCH (n:Person {name:'nobody'}) WITH n WHERE 1/0 > 0 RETURN n",
            "MATCH (n:Person {name:'nobody'}) MATCH (m:Person) WHERE 1/0 > 0 RETURN m",
            "MATCH (n:Person {name:'nobody'}) RETURN n UNION MATCH (n:Person {name:'nobody'}) WHERE 1/0 > 0 RETURN n",
            "MATCH (n:Person {name:'nobody'}) WHERE size([x IN [1,2] WHERE 1/0 > x]) > 0 RETURN n",
            "OPTIONAL MATCH (n:Person) WHERE 1/0 > 0 RETURN n",
        ],
    );
}

/// A body no outer row enters never raises; with an outer row the
/// conjunct raises, as it did before this decision.
#[test]
fn a_body_starts_when_an_outer_row_enters_it() {
    let mut conn = people();
    for query in [
        "MATCH (n:Person {name:'nobody'}) OPTIONAL MATCH (m:Person) WHERE 1/0 > 0 RETURN m",
        "MATCH (n:Person {name:'nobody'}) CALL { MATCH (m:Person) WHERE 1/0 > 0 RETURN m } RETURN m",
        "MATCH (n:Person {name:'nobody'}) WHERE EXISTS { MATCH (m:Person) WHERE 1/0 > 0 } RETURN n",
    ] {
        answers_no_rows(&mut conn, query);
    }
    refuses_by_zero(
        &mut conn,
        &[
            "MATCH (n:Person) OPTIONAL MATCH (m:Person) WHERE 1/0 > 0 RETURN m",
            "MATCH (n:Person) CALL { MATCH (m:Person) WHERE 1/0 > 0 RETURN m } RETURN m",
            "MATCH (n:Person) WHERE EXISTS { MATCH (m:Person) WHERE 1/0 > 0 } RETURN n",
        ],
    );
}

/// A parameter is a constant of its execution: the one cached plan serves
/// a value that does not fail and a value that does.
#[test]
fn a_parameter_folds_with_its_executions_value() {
    let mut conn = people();
    let query = "MATCH (n:Person {name:'nobody'}) WHERE 1999 / $z > 0 RETURN n";
    let param = |z: i64| BTreeMap::from([("z".to_string(), Value::Int(z))]);

    let ok = run_with_params(&mut conn, query, param(1));
    assert!(first_column(&ok).is_empty());
    assert_eq!(ok.plan_cache(), PlanCacheOutcome::Miss);

    let error = refused(&mut conn, query, param(0)).to_string();
    assert!(error.contains("by zero"), "{error}");

    let again = run_with_params(&mut conn, query, param(2));
    assert!(first_column(&again).is_empty());
    assert_eq!(again.plan_cache(), PlanCacheOutcome::HitRawFastPath);
}

/// A left operand that is false at run time no longer protects a closed
/// right operand of an `AND` that raises (the reference engine raises
/// here too): the closed conjunct is judged when the filter starts. The
/// `OR` forms and the projection forms still protect it
/// (`boolean_short_circuit`).
#[test]
fn a_false_left_operand_does_not_protect_a_closed_right_operand() {
    let mut conn = connection();
    run(&mut conn, "CREATE (:P {v: 1, f: false, t: true})");
    refuses_by_zero(
        &mut conn,
        &[
            "MATCH (n:P) WHERE n.f AND 1 / 0 = 1 RETURN n.v",
            "UNWIND [false] AS b WITH b WHERE b AND (1 / 0 = 1) RETURN b",
        ],
    );
}

/// An `OPTIONAL MATCH` that expands from an outer row (the shapes the
/// executor fuses into a chain or folds into an aggregate) judges its
/// closed conjunct when the outer row enters it, and not before.
#[test]
fn an_optional_expansion_judges_its_closed_conjunct_per_entering_row() {
    let mut conn = connection();
    run(
        &mut conn,
        "CREATE (:Person {name: 'frank'})-[:K]->(:Person {name: 'bob'})",
    );
    refuses_by_zero(
        &mut conn,
        &[
            "MATCH (n:Person) OPTIONAL MATCH (n)-[:K]->(m) WHERE 1/0 > 0 RETURN n, m",
            "MATCH (n:Person) OPTIONAL MATCH (n)-[:K]->(m) WHERE 1/0 > 0 RETURN count(m) AS c",
            "MATCH (n:Person) OPTIONAL MATCH (n)-[:K]->(m) WHERE 1/0 > 0 WITH n, m RETURN count(*) AS c",
            "MATCH (n:Person) OPTIONAL MATCH (n)-[:K]->(m) WHERE 1/0 > 0 OPTIONAL MATCH (m)-[:K]->(o) RETURN count(o) AS c",
        ],
    );
    assert_eq!(
        count(
            &mut conn,
            "MATCH (n:Person {name:'nobody'}) OPTIONAL MATCH (n)-[:K]->(m) WHERE 1/0 > 0 RETURN count(m) AS c"
        ),
        0
    );
}

/// An argument of the wrong type in a closed conjunct raises when the
/// filter starts, as the reference does (22N01 / 22N27), over a pattern no
/// row matches.
#[test]
fn a_wrong_type_argument_in_a_closed_conjunct_raises_without_a_row() {
    let mut conn = people();
    for query in [
        "MATCH (n:Person {name:'nobody'}) WHERE reverse(1) IN ['x'] RETURN n",
        "MATCH (n:Person {name:'nobody'}) WHERE size(1) > 0 RETURN n",
        "MATCH (n:Person {name:'nobody'}) WHERE toUpper(1) = 'A' RETURN n",
    ] {
        assert_rejected(&mut conn, query, "InvalidArgumentType");
    }
}

/// A fused `OPTIONAL MATCH` stage whose pattern matches nothing still
/// judges its closed conjunct when the outer row enters it.
#[test]
fn a_fused_optional_stage_judges_its_closed_conjunct_when_nothing_matches() {
    let mut conn = people();
    refuses_by_zero(
        &mut conn,
        &[
            "MATCH (n:Person) OPTIONAL MATCH (n)-[:MISSING]->(m) WHERE 1/0 > 0 RETURN n, m",
            "MATCH (n:Person) OPTIONAL MATCH (m:Nobody) WHERE 1/0 > 0 RETURN m",
            "UNWIND [1] AS x OPTIONAL MATCH (m:Nobody) WHERE 1/0 > 0 RETURN m",
        ],
    );
}

/// The part is judged once before any dispatch branch: a generator-seeded
/// tail and a statement the stats short-circuit could answer both raise.
#[test]
fn every_dispatch_route_judges_the_part() {
    let mut conn = people();
    refuses_by_zero(
        &mut conn,
        &[
            "UNWIND range(1, 3) AS x MATCH (n:Nobody) WHERE 1/0 > 0 RETURN n",
            "MATCH (n:Person) WHERE 1/0 > 0 RETURN count(n) AS c",
            "MATCH (n) WHERE 1/0 > 0 RETURN count(*) AS c",
        ],
    );
}
