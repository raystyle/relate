//! A unit statement body concluding in a procedure call: a `CALL { … }`
//! body or a `WHEN … THEN { … }` / `ELSE { … }` arm whose final stage ends
//! in `CALL p() YIELD x` (a lone call) or a void call (`db.awaitIndexes()`)
//! has no `RETURN`, so it passes each outer row through exactly once —
//! never multiplied by the call's rows, never dropped by a void call's
//! empty result — and a top-level unit `WHEN` returns no rows. A `NEXT`
//! stage ending in a void call seeds the next stage with one row
//! (ADR-0287), like a write stage. A standalone top-level call keeps
//! returning its own rows. An `EXISTS { … }` / `COUNT { … }` body
//! concluding in a void call keeps its rows the same way — the terminal
//! call's empty unit result is the statement-boundary fact, never the
//! body's rows. Every expectation is the reference implementation's
//! answer on the `CREATE (:A), (:B)` graph.

use crate::common;

use common::fixtures::ab_store;
use common::rows::{column_ints, column_strings, first_column_bools, rows, run};

fn sorted_strings(c: &mut relate::Connection, statement: &str) -> Vec<String> {
    let mut strings = column_strings(c, statement);
    strings.sort();
    strings
}

#[test]
fn a_call_body_concluding_in_a_yield_call_passes_each_outer_row_once() {
    let mut c = ab_store();
    for statement in [
        "CALL () { CALL db.labels() YIELD label } RETURN 1 AS z",
        "CALL { CALL db.labels() YIELD label } RETURN 1 AS z",
        "CALL () { RETURN 1 AS a NEXT CALL db.labels() YIELD label } RETURN 1 AS z",
        "OPTIONAL CALL () { CALL db.labels() YIELD label } RETURN 1 AS z",
        "CALL () { CALL () { CALL db.labels() YIELD label } } RETURN 1 AS z",
        "CALL () { CALL db.labels() YIELD label UNION CALL db.labels() YIELD label } \
         RETURN 1 AS z",
    ] {
        assert_eq!(column_ints(&mut c, statement), vec![1], "{statement}");
    }
    assert_eq!(
        column_ints(
            &mut c,
            "UNWIND [1, 2, 3] AS i CALL (i) { CALL db.labels() YIELD label } RETURN i"
        ),
        vec![1, 2, 3]
    );
    assert_eq!(
        rows(
            &mut c,
            "MATCH (n) CALL (n) { CALL db.labels() YIELD label } RETURN n"
        )
        .len(),
        2
    );
}

#[test]
fn a_call_body_concluding_in_a_void_call_keeps_each_outer_row() {
    let mut c = ab_store();
    for statement in [
        "CALL () { CALL db.awaitIndexes() } RETURN 1 AS one",
        "CALL () { MATCH (n) CALL db.awaitIndexes() } RETURN 1 AS one",
        "OPTIONAL CALL () { CALL db.awaitIndexes() } RETURN 1 AS one",
    ] {
        assert_eq!(column_ints(&mut c, statement), vec![1], "{statement}");
    }
    assert_eq!(
        column_ints(
            &mut c,
            "UNWIND [1, 2, 3] AS i CALL (i) { CALL db.awaitIndexes() } RETURN i"
        ),
        vec![1, 2, 3]
    );
    assert_eq!(
        column_ints(
            &mut c,
            "UNWIND [1, 2] AS i CALL (i) { CALL db.awaitIndexes() } IN TRANSACTIONS RETURN i"
        ),
        vec![1, 2]
    );
}

#[test]
fn a_when_arm_concluding_in_a_call_is_unit() {
    let mut c = ab_store();
    for statement in [
        "WHEN true THEN { CALL db.labels() YIELD label }",
        "WHEN true THEN { RETURN 1 AS a NEXT CALL db.labels() YIELD label }",
        "WHEN true THEN { CALL db.awaitIndexes() }",
    ] {
        assert!(rows(&mut c, statement).is_empty(), "{statement}");
    }
    assert_eq!(
        column_ints(
            &mut c,
            "CALL () { WHEN true THEN { CALL db.labels() YIELD label } } RETURN 1 AS z"
        ),
        vec![1]
    );
    assert_eq!(
        column_ints(
            &mut c,
            "UNWIND [1, 2] AS i \
             CALL (i) { WHEN i = 1 THEN { CALL db.labels() YIELD label } } RETURN i"
        ),
        vec![1, 2]
    );
}

/// An `EXISTS`/`COUNT` expression-subquery body concluding in a void
/// call keeps its rows: the call passed the driving rows through — a
/// lone void-call body its one unit row — and the empty unit result the
/// terminal call reports (a statement-boundary fact) never shadows
/// them. A void call over an emptied driving table passes nothing
/// through, a void call with clauses after it keeps the pipeline rows,
/// and the yielding controls bracket the rule (the missing-`YIELD`
/// rejection is `procedure_validation`'s battery, not this test's
/// subject).
#[test]
fn an_expression_subquery_body_concluding_in_a_void_call_keeps_its_rows() {
    let mut c = ab_store();
    // The EXISTS family: the lone void call, the void call after other
    // clauses, the void UNION arms, the mid-body void call with clauses
    // after it, the NEXT-tail chains, the per-outer-row answers, the
    // emptied driving table (a void call never fabricates the unit row
    // over no rows), and the yielding control.
    for (statement, expected) in [
        ("RETURN EXISTS { CALL db.awaitIndexes() } AS e", vec![true]),
        (
            "RETURN EXISTS { MATCH (n) CALL db.awaitIndexes() } AS e",
            vec![true],
        ),
        (
            "RETURN EXISTS { CALL db.awaitIndexes() UNION CALL db.awaitIndexes() } AS e",
            vec![true],
        ),
        (
            "RETURN EXISTS { CALL db.awaitIndexes() WITH 1 AS x } AS e",
            vec![true],
        ),
        (
            "RETURN EXISTS { CALL db.awaitIndexes() NEXT RETURN 1 AS a } AS e",
            vec![true],
        ),
        (
            "RETURN EXISTS { MATCH (n) CALL db.awaitIndexes() NEXT RETURN 1 AS a } AS e",
            vec![true],
        ),
        (
            "UNWIND [1, 2] AS i RETURN EXISTS { CALL db.awaitIndexes() } AS e",
            vec![true, true],
        ),
        (
            "RETURN EXISTS { MATCH (n:Nope) CALL db.awaitIndexes() } AS e",
            vec![false],
        ),
        (
            "RETURN EXISTS { CALL db.labels() YIELD label } AS e",
            vec![true],
        ),
    ] {
        assert_eq!(
            first_column_bools(&run(&mut c, statement)),
            expected,
            "{statement}"
        );
    }
    // The COUNT family: the lone void call's one unit row, the void call
    // after other clauses counting the driving rows, the NEXT-tail
    // chain, the emptied driving table, and the yielding controls (a
    // `YIELD` call's own rows are the body's rows, composed with the
    // driving rows before it).
    for (statement, expected) in [
        ("RETURN COUNT { CALL db.awaitIndexes() } AS c", 1),
        ("RETURN COUNT { MATCH (n) CALL db.awaitIndexes() } AS c", 2),
        (
            "RETURN COUNT { CALL db.awaitIndexes() NEXT RETURN 1 AS a } AS c",
            1,
        ),
        (
            "RETURN COUNT { MATCH (n:Nope) CALL db.awaitIndexes() } AS c",
            0,
        ),
        ("RETURN COUNT { CALL db.labels() YIELD label } AS c", 2),
        (
            "RETURN COUNT { MATCH (n) CALL db.labels() YIELD label } AS c",
            4,
        ),
    ] {
        assert_eq!(
            column_ints(&mut c, statement),
            vec![expected],
            "{statement}"
        );
    }
}

#[test]
fn a_void_call_stage_seeds_the_next_stage_with_one_row() {
    let mut c = ab_store();
    for statement in [
        "CALL db.awaitIndexes() NEXT RETURN 1 AS y",
        "UNWIND [1, 2, 3] AS i CALL db.awaitIndexes() NEXT RETURN 1 AS y",
        "MATCH (n:Nope) CALL db.awaitIndexes() NEXT RETURN 1 AS y",
        "UNWIND [1, 2, 3] AS i CREATE (:C) NEXT RETURN 1 AS y",
    ] {
        assert_eq!(column_ints(&mut c, statement), vec![1], "{statement}");
    }
    assert_eq!(
        column_ints(
            &mut c,
            "RETURN 1 AS a NEXT CALL db.awaitIndexes() NEXT RETURN 2 AS b"
        ),
        vec![2]
    );
    // A projecting stage with no rows seeds nothing.
    assert!(rows(&mut c, "MATCH (n:Nope) RETURN n NEXT RETURN 1 AS y").is_empty());
}

#[test]
fn projecting_bodies_and_standalone_calls_keep_their_rows() {
    let mut c = ab_store();
    assert_eq!(
        sorted_strings(
            &mut c,
            "CALL () { CALL db.labels() YIELD label RETURN label } RETURN label"
        ),
        vec!["A", "B"]
    );
    assert_eq!(
        sorted_strings(
            &mut c,
            "WHEN true THEN { CALL db.labels() YIELD label RETURN label }"
        ),
        vec!["A", "B"]
    );
    assert_eq!(
        sorted_strings(&mut c, "CALL db.labels() YIELD label"),
        vec!["A", "B"]
    );
    assert_eq!(sorted_strings(&mut c, "CALL db.labels()"), vec!["A", "B"]);
    for statement in [
        "CALL db.awaitIndexes()",
        "RETURN 1 AS a NEXT CALL db.awaitIndexes()",
    ] {
        assert!(rows(&mut c, statement).is_empty(), "{statement}");
    }
    assert_eq!(
        column_ints(&mut c, "CALL () { CREATE (:C) } RETURN 1 AS z"),
        vec![1]
    );
}

/// The `EXISTS`/`COUNT` body composition rules bracketing the unit form:
/// a final `NEXT` stage or a conditional arm concluding without `RETURN`
/// is a FINISH-ending query (only a lone stage's void call is the unit
/// form), and RETURN-omitting UNION arms must agree on concluding in a
/// void call.
#[test]
fn expression_body_composition_rules_refuse_what_the_reference_refuses() {
    let mut c = ab_store();
    for (statement, message) in [
        (
            "RETURN EXISTS { WHEN true THEN { CALL db.awaitIndexes() } } AS e",
            "An Exists Expression cannot contain a query ending with FINISH",
        ),
        (
            "RETURN COUNT { WHEN true THEN { CALL db.awaitIndexes() } } AS c",
            "A Count Expression cannot contain a query ending with FINISH",
        ),
        (
            "RETURN EXISTS { CALL db.awaitIndexes() NEXT CALL db.awaitIndexes() } AS e",
            "An Exists Expression cannot contain a query ending with FINISH",
        ),
        (
            "RETURN COUNT { RETURN 1 AS a NEXT CALL db.awaitIndexes() } AS c",
            "A Count Expression cannot contain a query ending with FINISH",
        ),
        (
            "RETURN EXISTS { CALL db.awaitIndexes() UNION CALL db.labels() YIELD label } AS e",
            "All UNION subqueries must have the same return column names",
        ),
    ] {
        let error = common::rows::refused_literal(&mut c, statement);
        assert!(error.to_string().contains(message), "{statement}: {error}");
    }
    // The literal FINISH keeps its own rejection.
    let error = common::rows::refused_literal(&mut c, "RETURN EXISTS { MATCH (n) FINISH } AS e");
    assert!(
        error
            .to_string()
            .contains("FINISH is not allowed in a subquery expression"),
        "{error}"
    );
    for (statement, expected) in [
        ("RETURN EXISTS { CALL db.awaitIndexes() } AS e", vec![true]),
        (
            "RETURN EXISTS { MATCH (n) UNION CALL db.labels() YIELD label } AS e",
            vec![true],
        ),
        (
            "RETURN EXISTS { WHEN true THEN { RETURN 1 AS x } } AS e",
            vec![true],
        ),
    ] {
        assert_eq!(
            first_column_bools(&run(&mut c, statement)),
            expected,
            "{statement}"
        );
    }
}
