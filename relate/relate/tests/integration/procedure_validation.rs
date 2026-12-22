//! Compile-time `CALL` validation must cover `NEXT` stages and every
//! nested body: a procedure call in a later stage is checked against the
//! canonical signature registry exactly like a first-stage call, and the
//! call-site rules (42N25 a non-void call without `YIELD` inside a query,
//! 42N71 a stage feeding a `NEXT` concluding with `CALL … YIELD`) judge
//! the positions inside `CALL { … }` bodies, `WHEN`/`ELSE` arms and
//! `EXISTS`/`COUNT`/`COLLECT` subqueries exactly like the top level
//! (live Neo4j 2026.10). Includes the regression tests for the bug where
//! `validate_calls` iterated only `logical.parts` without recursing into
//! `plan.next`, so a `NEXT`-stage `CALL … YIELD <undeclared>` silently
//! bound null instead of failing with `UnknownProcedureOutput`.

use crate::common;

use common::fixtures::connection;

#[test]
fn next_stage_yield_of_undeclared_column_fails_validation() {
    let mut c = connection();
    let error = c
        .query("CREATE (:L) RETURN 1 AS x NEXT CALL db.labels() YIELD nope RETURN nope")
        .unwrap_err();
    assert!(
        error.to_string().contains("UnknownProcedureOutput"),
        "NEXT-stage undeclared YIELD must fail at compile time, got: {error}"
    );
    assert!(
        error.to_string().contains("nope"),
        "error should name the unknown column, got: {error}"
    );
}

#[test]
fn next_stage_valid_call_runs() {
    let mut c = connection();
    c.query("CREATE (:L) RETURN 1 AS x NEXT CALL db.labels() YIELD label RETURN label")
        .unwrap();
    let result = c
        .query("CREATE (:L2) RETURN 1 AS x NEXT CALL db.labels() YIELD label RETURN label")
        .unwrap();
    assert_eq!(result.header.columns, ["label"]);
    // The created labels are visible to the NEXT-stage call.
    let labels: Vec<&str> = result
        .rows
        .iter()
        .filter_map(|row| row[0].as_string())
        .collect();
    assert!(labels.contains(&"L"), "labels: {labels:?}");
    assert!(labels.contains(&"L2"), "labels: {labels:?}");
}

#[test]
fn next_stage_call_with_bad_arity_fails_validation() {
    let mut c = connection();
    let error = c.query("RETURN 1 AS x NEXT CALL db.labels(1)").unwrap_err();
    assert!(
        error.to_string().contains("InvalidNumberOfArguments"),
        "NEXT-stage arity violation must fail at compile time, got: {error}"
    );
}

#[test]
fn nested_call_yield_of_undeclared_column_fails_validation() {
    // Regression: `validate_calls` walks the full clause tree — a `CALL`
    // nested in a `CALL { … }` subquery is checked against the signature
    // registry exactly like a top-level call. Before the full descent a
    // nested `CALL … YIELD <undeclared>` silently bound null instead of
    // failing with `UnknownProcedureOutput`.
    let mut c = connection();
    let error = c
        .query("CALL { CALL db.labels() YIELD nope RETURN nope } RETURN 1 AS x")
        .unwrap_err();
    assert!(
        error.to_string().contains("UnknownProcedureOutput"),
        "nested undeclared YIELD must fail at compile time, got: {error}"
    );
    assert!(
        error.to_string().contains("nope"),
        "error should name the unknown column, got: {error}"
    );
}

#[test]
fn nested_valid_call_runs() {
    let mut c = connection();
    c.query("CREATE (:L)").unwrap();
    let result = c
        .query("CALL { CALL db.labels() YIELD label RETURN label } RETURN 1 AS x")
        .unwrap();
    assert_eq!(result.header.columns, ["x"]);
}

/// The declared-type argument check's computed half (ADR-0917): a
/// statically-known argument kind that contradicts the signature's
/// declared type string is refused at compile time, and everything a row
/// decides — a variable's value — by the per-row binder's runtime check
/// under the typed `InvalidArgumentType` class, one stage earlier than
/// the computed expression the literal rule never judged.
#[test]
fn declared_argument_types_are_enforced_both_stages() {
    let mut c = connection();
    let error = c
        .query("CALL db.awaitIndexes(toString(1))")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("InvalidArgumentType: db.awaitIndexes argument expects INTEGER"),
        "{error}"
    );
    let error = c
        .query("WITH 'x' AS t CALL db.awaitIndexes(t)")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(
            "InvalidArgumentType: db.awaitIndexes argument `timeOutSeconds` expects INTEGER"
        ),
        "{error}"
    );
    assert!(
        error.starts_with("type error"),
        "the runtime refusal carries the type-error class, got: {error}"
    );
}

/// 42N25 inside nested bodies: a non-void call without `YIELD` is the
/// standalone form only — inside a `CALL { … }` body, a `WHEN`/`ELSE` arm
/// or an `EXISTS`/`COUNT`/`COLLECT` subquery it names nothing, exactly as
/// at the top level (live Neo4j 2026.10.1 answers every row of this
/// battery). A void call stays callable without `YIELD` anywhere.
#[test]
fn a_non_void_call_without_yield_inside_a_body_fails_42n25() {
    let mut c = connection();
    for statement in [
        "CALL () { CALL db.labels() } RETURN 1 AS z",
        "CALL () { MATCH (n) CALL db.labels() } RETURN 1 AS z",
        "WHEN true THEN { CALL db.labels() }",
        "WHEN true THEN { MATCH (n) CALL db.labels() }",
        "RETURN EXISTS { CALL db.labels() } AS e",
        "RETURN COUNT { CALL db.labels() } AS c",
        // The standalone exemption is the whole top-level statement being
        // a lone CALL: a nested body never inherits it, even as a block's
        // lone clause — and a naked `CALL { … }`, a `WHEN` or a `FOREACH`
        // as the whole statement is not the standalone call either.
        "CALL () { CALL () { CALL db.labels() } } RETURN 1 AS z",
        "CALL { CALL db.labels() }",
    ] {
        let Err(error) = c.query(statement) else {
            panic!("{statement}: expected the 42N25 missing-YIELD rejection, query succeeded")
        };
        assert!(
            error.to_string().contains("42N25"),
            "{statement}: expected the 42N25 missing-YIELD rejection, got: {error}"
        );
    }
    // A COLLECT body's lone call is rejected one rule earlier — the
    // single-return-column shape a COLLECT subquery requires (live 2026.10
    // answers 42N25 there; both reject the statement).
    let error = c
        .query("RETURN COLLECT { CALL db.labels() } AS l")
        .unwrap_err();
    assert!(
        error.to_string().contains("single return column"),
        "got: {error}"
    );
}

/// The 42N25 controls: a void call runs without `YIELD` at every nested
/// position, and a `YIELD`ing call inside a body stays valid.
#[test]
fn a_void_or_yielding_call_inside_a_body_still_runs() {
    let mut c = connection();
    for statement in [
        "CALL () { CALL db.awaitIndexes() } RETURN 1 AS one",
        "CALL () { MATCH (n) CALL db.awaitIndexes() } RETURN 1 AS one",
        "WHEN true THEN { CALL db.awaitIndexes() }",
        "RETURN EXISTS { CALL db.awaitIndexes() } AS e",
        "CALL () { CALL db.labels() YIELD label } RETURN 1 AS z",
        "CALL () { RETURN 1 AS a NEXT CALL db.labels() YIELD label } RETURN 1 AS z",
    ] {
        c.query(statement)
            .unwrap_or_else(|error| panic!("{statement}: {error}"));
    }
}

/// 42N71 inside nested bodies: a stage that feeds a `NEXT` cannot conclude
/// with `CALL … YIELD` — the body sites' concluding leniency (a lone
/// unfiltered call may conclude the block) belongs to the block's final
/// stage only (live 2026.10.1).
#[test]
fn a_body_stage_feeding_a_next_cannot_conclude_with_a_yielding_call() {
    let mut c = connection();
    for statement in [
        "CALL () { CALL db.labels() YIELD label NEXT RETURN count(*) AS c } RETURN c",
        "CALL () { MATCH (n) CALL db.labels() YIELD label NEXT RETURN count(*) AS c } RETURN c",
        "WHEN true THEN { CALL db.labels() YIELD label NEXT RETURN 1 AS a }",
        "RETURN EXISTS { CALL db.labels() YIELD label NEXT RETURN 1 AS a } AS e",
        // The final stage's void call is a fine conclusion; the stage
        // feeding the NEXT still is not.
        "CALL () { CALL db.labels() YIELD label NEXT CALL db.awaitIndexes() } RETURN 1 AS z",
        // A stage's UNION arms feed the NEXT exactly like its head.
        "CALL () { CALL db.labels() YIELD label UNION CALL db.labels() YIELD label \
         NEXT RETURN count(*) AS c } RETURN c",
    ] {
        let Err(error) = c.query(statement) else {
            panic!("{statement}: expected the 42N71 concluding rejection, query succeeded")
        };
        assert!(
            error.to_string().contains("cannot conclude with CALL"),
            "{statement}: expected the 42N71 concluding rejection, got: {error}"
        );
    }
}

/// The 42N71 control: a void unit call (no `YIELD`) concludes any stage it
/// sits in — the NEXT stage it feeds is seeded with one row (ADR-0287),
/// inside a body exactly as at the top level.
#[test]
fn a_void_unit_call_still_concludes_a_stage_feeding_a_next_inside_a_body() {
    let mut c = connection();
    for statement in [
        "CALL () { CALL db.awaitIndexes() NEXT RETURN 1 AS a } RETURN 1 AS z",
        "CALL () { MATCH (n) CALL db.awaitIndexes() NEXT RETURN 1 AS a } RETURN 1 AS z",
    ] {
        c.query(statement)
            .unwrap_or_else(|error| panic!("{statement}: {error}"));
    }
}
