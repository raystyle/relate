//! Unary `-` on a duration, engine-visible: the reference server (Cypher
//! 25) reports `Type mismatch: expected Float or Integer but was Duration`
//! during semantic analysis, where Relate's runtime used to negate the
//! value (`RETURN -duration('P1D')` answered `P-1D`). The compile-time
//! gate carries the sentence for every duration-returning builtin
//! spelling, and the runtime arm answers the dynamically typed shapes —
//! a variable, a bound parameter, a subscript — with the same sentence.
//! The gate covers the whole temporal-returning family (every temporal
//! kind rejects with its own name, the class rows in
//! `compile_time_error_classes.rs`); this file pins the duration repro
//! the finding reported. The answers the rule must not touch ride
//! along: binary `duration - duration` (both engines agree), unary `+`
//! (the identity), and the number kinds' negation.

use crate::common;

use common::fixtures::connection;
use common::rows::{first_column, refused, refused_literal, run, run_with_params, scalar_one};
use common::values::{duration_value, params};
use relate::{PlanCacheOutcome, Value};

/// The pinned expectation, hand-spelled once (a pin must not compose its
/// expectation from the production helper it pins).
fn pinned_mismatch() -> &'static str {
    "InvalidArgumentType: Type mismatch: expected Float or Integer but was Duration"
}

/// Every duration-returning builtin spelling under a negation is the
/// compile-time mismatch — the constructor, the map/null/parameter
/// argument forms (the result domain is the call's declared one), the
/// `between` family, and the parenthesised call.
#[test]
fn unary_minus_over_duration_spellings_is_the_compile_time_mismatch() {
    let mut conn = connection();
    for statement in [
        "RETURN -duration('P1D') AS c",
        "RETURN -duration({years: 1}) AS c",
        "RETURN -duration(null) AS c",
        "RETURN -duration($p) AS c",
        "RETURN -(duration('P1D')) AS c",
        "RETURN -duration.between(date('2024-01-01'), date('2024-02-01')) AS c",
        "RETURN -duration_between(date('2024-01-01'), date('2024-02-01')) AS c",
        "RETURN -duration.inSeconds(date('2024-01-01'), date('2024-02-01')) AS c",
        // The rule rides the shared clause walk: a write-clause property
        // map and a `MERGE` `ON CREATE SET` value reject like the
        // projection.
        "CREATE (n {v: -duration('P1D')})",
        "MERGE (n:Person {id: 1}) ON CREATE SET n.v = -duration('P1D')",
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        assert!(
            err.contains(pinned_mismatch()),
            "`{statement}` must carry `{}`, got {err}",
            pinned_mismatch()
        );
    }
}

/// The per-row half: a duration that reaches the negation through a
/// variable, a bound parameter or a subscript is runtime-decided, so the
/// executor's arm answers it with the same sentence — never a negated
/// duration. (The class split — these spellings' SyntaxError vs the
/// per-row TypeError — is pinned in `compile_time_error_classes.rs`
/// with the other static-rule families.)
#[test]
fn dynamically_typed_duration_negation_keeps_the_same_sentence() {
    let mut conn = connection();
    for statement in [
        "WITH duration('P1D') AS d RETURN -d AS c",
        "UNWIND [duration('P1D')] AS d RETURN -d AS c",
        "RETURN -[duration('P1D')][0] AS c",
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        assert!(
            err.contains(pinned_mismatch()),
            "`{statement}` must carry `{}`, got {err}",
            pinned_mismatch()
        );
    }
    let err = refused(
        &mut conn,
        "RETURN -$p AS c",
        params(&[("p", duration_value("P1D"))]),
    )
    .to_string();
    assert!(
        err.contains(pinned_mismatch()),
        "a bound duration parameter must carry `{}`, got {err}",
        pinned_mismatch()
    );
    // A bound number parameter still negates: the refusal is the
    // duration's alone.
    assert_eq!(
        run_with_params(
            &mut conn,
            "RETURN -$p AS c",
            params(&[("p", Value::Int(2))])
        )
        .rows[0][0],
        Value::Int(-2)
    );
}

/// The answers the refusal must not touch: binary `duration - duration`
/// keeps the byte-identical answer both engines agree on, unary `+` on a
/// duration keeps its identity, and the number kinds' negation is
/// unchanged — including the spelled double negation and i64::MIN's
/// honest checked negation beside it.
#[test]
fn binary_minus_unary_plus_and_number_negation_keep_their_answers() {
    let mut conn = connection();
    // Takes the connection per call, so the closure borrows nothing and
    // the number rows below keep the same connection.
    let iso = |conn: &mut relate::Connection, query: &str| match scalar_one(conn, query) {
        Value::Temporal(t) => t.iso_string(),
        other => panic!("{query}: expected a duration, got {other:?}"),
    };
    // The agreeing binary shape, byte-identical.
    assert_eq!(
        iso(&mut conn, "RETURN duration('PT0S') - duration('P1D') AS c"),
        "P-1D"
    );
    assert_eq!(iso(&mut conn, "RETURN +duration('P1D') AS c"), "P1D");
    // Numbers negate as before.
    assert_eq!(
        first_column(&run(&mut conn, "RETURN -1 AS c")),
        vec![Value::Int(-1)]
    );
    assert_eq!(
        first_column(&run(&mut conn, "RETURN -(-2) AS c")),
        vec![Value::Int(2)]
    );
    assert_eq!(
        first_column(&run(&mut conn, "RETURN -1.5 AS c")),
        vec![Value::Float(-1.5)]
    );
    assert_eq!(
        first_column(&run(&mut conn, "RETURN -null AS c")),
        vec![Value::Null]
    );
}

/// The sign of a negated zero, as the reference answers it: a negation is
/// a subtraction from zero, so `-z`, `-(0.0)` and `-(-0.0)` are `0.0`,
/// while a minus written directly on the number is part of the literal
/// (`-0.0` is negative zero, spaced or not) and float arithmetic keeps
/// IEEE signs. Read through `toString` so the sign is compared. Each
/// statement runs twice, so the plan-cache hit answers like the compile.
#[test]
fn a_negated_zero_follows_the_subtraction_from_zero_rule() {
    let mut conn = connection();
    run(&mut conn, "CREATE (:N {x: 0.0}), (:N {x: -0.0})");
    for (statement, expected) in [
        ("WITH 0.0 AS z RETURN toString(-z) AS c", "0.0"),
        ("WITH 0.0 AS z RETURN toString(-(z)) AS c", "0.0"),
        ("WITH 0.0 AS z RETURN toString(-z * 1) AS c", "0.0"),
        ("WITH -0.0 AS z RETURN toString(-z) AS c", "0.0"),
        ("WITH -0.0 AS z RETURN toString(+z) AS c", "-0.0"),
        ("RETURN toString(-(0.0)) AS c", "0.0"),
        ("RETURN toString(-(-0.0)) AS c", "0.0"),
        ("RETURN toString(-0.0) AS c", "-0.0"),
        ("RETURN toString(- 0.0) AS c", "-0.0"),
        ("RETURN toString(0.0 * -1) AS c", "-0.0"),
        ("WITH -0.0 AS z RETURN toString(z) AS c", "-0.0"),
        ("WITH - 0.0 AS z RETURN toString(z) AS c", "-0.0"),
        ("WITH 0.0 AS z RETURN toString(z - 0.0) AS c", "0.0"),
        ("UNWIND [-0.0] AS z RETURN toString(z) AS c", "-0.0"),
        ("RETURN toString([1, -0.0][1]) AS c", "-0.0"),
        ("UNWIND [1.5] AS z RETURN toString(-z) AS c", "-1.5"),
        (
            "MATCH (n:N) WHERE toString(-n.x) = '0.0' RETURN toString(count(*)) AS c",
            "2",
        ),
    ] {
        for (pass, outcomes) in [
            // A spelling the normalizer shares a template with (`-0.0` and
            // `- 0.0`) serves its first run from that template.
            (
                "compile",
                &[PlanCacheOutcome::Miss, PlanCacheOutcome::HitTemplate][..],
            ),
            ("cache hit", &[PlanCacheOutcome::HitRawFastPath][..]),
        ] {
            let result = run(&mut conn, statement);
            assert!(
                outcomes.contains(&result.plan_cache()),
                "{statement} ({pass}): took {:?}, expected one of {outcomes:?}",
                result.plan_cache()
            );
            assert_eq!(
                first_column(&result),
                vec![Value::String(expected.into())],
                "{statement} ({pass})"
            );
        }
    }
    for (pass, outcome) in [
        ("compile", PlanCacheOutcome::Miss),
        ("cache hit", PlanCacheOutcome::HitRawFastPath),
    ] {
        let negated = run_with_params(
            &mut conn,
            "RETURN toString(-$p) AS c",
            params(&[("p", Value::Float(0.0))]),
        );
        assert_eq!(
            negated.plan_cache(),
            outcome,
            "a negated parameter zero ({pass}): the pass must take the path it names"
        );
        assert_eq!(
            first_column(&negated),
            vec![Value::String("0.0".into())],
            "a negated parameter zero ({pass})"
        );
    }
}
