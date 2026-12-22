//! REL8-2590: an aggregate nested inside an aggregate rejects at compile
//! time wherever the nesting hides — through a `CASE` arm, through a
//! scalar wrapper's arguments (`size(collect(sum(x)))`), and inside the
//! nested statement bodies a plain clause walk cannot see (a `CALL { … }`
//! subquery body, a UNION arm beyond the head) — with the same
//! `NestedAggregation` the direct `count(count(*))` raises. Before the
//! fix these shapes answered values: the CASE form returned null, the
//! wrapper form returned 0, and the CALL-body form returned 0 (the
//! executor's scalar-eval backstop only fired when rows actually flowed,
//! so the zero-row spellings slipped past it).

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::{run, scalar_one};

/// Every hiding spelling rejects with the compile-time
/// `NestedAggregation`, on an empty database so the zero-row shapes are
/// the ones under test (the shapes the old executor backstop missed).
#[test]
fn nested_aggregates_reject_end_to_end_on_an_empty_database() {
    let mut c = connection();
    for query in [
        // The CASE arm hides the inner aggregate.
        "MATCH (n:Person) RETURN max(CASE WHEN false THEN count(*) ELSE 25 END) AS x",
        // The scalar wrapper hides the aggregating call itself.
        "UNWIND [] AS u RETURN size(collect(sum(0.5))) AS x",
        // The CALL-subquery boundary hides the whole projection.
        "CALL () { MATCH (n:Person {name:'nobody'}) RETURN count(count(*)) AS k } RETURN k",
        "CALL { MATCH (n) RETURN count(count(*)) AS k } RETURN k",
        // A UNION arm beyond the head.
        "MATCH (n) RETURN 1 AS x UNION MATCH (m) RETURN count(count(*)) AS x",
        // An expression-embedded subquery body.
        "MATCH (n) RETURN EXISTS { MATCH (m) RETURN count(count(*)) } AS e",
        "MATCH (n) RETURN COUNT { MATCH (m) RETURN count(count(*)) } AS c",
        // The two fixes combined: the CASE shape inside a body.
        "CALL { MATCH (n) RETURN max(CASE WHEN false THEN count(*) ELSE 25 END) AS x } RETURN x",
    ] {
        let err = c.query(query).unwrap_err();
        let err = err.to_string();
        assert!(
            err.contains("NestedAggregation"),
            "{query}: expected a compile-time NestedAggregation, got: {err}"
        );
    }
}

/// The nesting-free neighbours still execute and answer values: a scalar
/// wrapper over one aggregate, a CASE over plain values inside an
/// aggregate, a CASE over a clean aggregate, and aggregation inside a
/// nested body (correlated and naked).
#[test]
fn clean_aggregations_through_the_same_positions_execute() {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:Person {name: 'a'}), (:Person {name: 'b'}), (:Movie)",
    );

    assert_eq!(
        scalar_one(&mut c, "UNWIND [1, 2] AS u RETURN size(collect(u)) AS s"),
        Value::Int(2)
    );
    assert_eq!(
        scalar_one(
            &mut c,
            "UNWIND [1, 2] AS u RETURN max(CASE WHEN u > 1 THEN u ELSE 0 END) AS x"
        ),
        Value::Int(2)
    );
    assert_eq!(
        scalar_one(
            &mut c,
            "UNWIND [1, 2] AS u RETURN count(CASE WHEN true THEN 1 ELSE 2 END) AS x"
        ),
        Value::Int(2)
    );
    assert_eq!(
        scalar_one(
            &mut c,
            "UNWIND [1, 2] AS u RETURN CASE WHEN true THEN count(*) ELSE 0 END AS x"
        ),
        Value::Int(2)
    );

    // Aggregation inside a correlated CALL body: one count per person.
    let r = run(
        &mut c,
        "MATCH (p:Person) CALL (p) { MATCH (m:Movie) RETURN count(m) AS c } RETURN c",
    );
    assert_eq!(r.rows, vec![vec![Value::Int(1)], vec![Value::Int(1)]]);

    // A clean aggregation in a naked CALL body, and in a UNION arm
    // beyond the head.
    assert_eq!(
        scalar_one(
            &mut c,
            "CALL { MATCH (n:Person) RETURN count(n) AS c } RETURN c"
        ),
        Value::Int(2)
    );
    let r = run(
        &mut c,
        "MATCH (n:Person) RETURN 1 AS x UNION ALL MATCH (m:Movie) RETURN count(m) AS x",
    );
    // Two Person rows from the head arm, then the movie arm's count.
    assert_eq!(
        r.rows,
        vec![
            vec![Value::Int(1)],
            vec![Value::Int(1)],
            vec![Value::Int(1)]
        ]
    );

    // Clean expression-embedded subquery bodies over the same data: one
    // COUNT { … } row per person, and EXISTS { … } true for each.
    let r = run(
        &mut c,
        "MATCH (n:Person) RETURN COUNT { MATCH (m:Movie) RETURN m } AS c",
    );
    assert_eq!(r.rows, vec![vec![Value::Int(1)], vec![Value::Int(1)]]);
    assert_eq!(
        scalar_one(
            &mut c,
            "MATCH (n:Person) RETURN EXISTS { MATCH (m:Movie) RETURN m } AS e LIMIT 1"
        ),
        Value::Bool(true)
    );
}
