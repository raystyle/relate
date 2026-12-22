//! The 42N3A conditional-arm compatibility rule (REL8-2518): every arm of
//! one conditional — each `WHEN` body and the `ELSE` body, at every
//! nesting (top level, inside a `CALL { … }` body, inside another
//! conditional, in a later `NEXT` stage of an arm body — the arm bodies
//! ride the whole-chain stage driver, so every stage's conditionals are
//! checked) — must agree on what it does to the outer query. An arm
//! either returns
//! rows (its final stage concludes with `RETURN`), is unit (concludes
//! with an update, `FINISH`, a void or writes-flagged procedure call, or
//! a subquery call whose body is itself unit), or only reads (a reading
//! `CALL … YIELD`, a returning or reading subquery call, or a clause list
//! that simply stops). Returning mixes with nothing but returning;
//! read-only mixes with nothing but read-only; unit is the write family.
//! A lone arm of any class is legal, and a feed-tailed arm (a `MATCH` or
//! `WITH` tail) is refused by the conclude rule the arm bodies' own stage
//! validation carries — the same verdict live Neo4j gives those shapes.
//! Every expectation is the live Neo4j answer (Enterprise 2026.10.1 over
//! Bolt, probed 2026-12-01); the exporting-subquery arm, which live Neo4j
//! refuses with its cannot-conclude error, is refused the same way
//! (`rel8_2594_trailing_call_subquery` pins that rule).

use crate::common;

use common::ce_errors::MUST_CONCLUDE_SUFFIX;
use common::fixtures::connection;
use common::rows::{
    assert_ce_rejection, assert_syntax_error, column_ints, count, refused_literal, rows, run,
};

/// The refusal every mixed-class shape must raise, verbatim.
const MIX_TEXT: &str =
    "IncompatibleConditionalQuery: conditional arms must either all return rows or all update the graph";

#[test]
fn mixing_arm_classes_is_refused() {
    let mut c = connection();
    for statement in [
        // Returning beside unit.
        "WHEN false THEN { RETURN 1 AS x } ELSE { CREATE (:C) }",
        "WHEN false THEN { RETURN 1 AS x } ELSE { FINISH }",
        // An arm that writes and returns is still a returning arm.
        "WHEN false THEN { CREATE (:C) RETURN 1 AS x } ELSE { CREATE (:D) }",
        // Returning beside read-only.
        "WHEN false THEN { RETURN 1 AS x } ELSE { CALL db.labels() YIELD label }",
        // Unit beside read-only: the refused shape of the card, both
        // orders, both predicate values (the rule is compile-time), a
        // void call beside a write, and a `MATCH`-tail arm.
        "WHEN false THEN { CREATE (:C) } ELSE { CALL db.labels() YIELD label }",
        "WHEN true THEN { CREATE (:C) } ELSE { CALL db.labels() YIELD label }",
        "WHEN false THEN { CALL db.labels() YIELD label } ELSE { CREATE (:C) }",
        "WHEN true THEN { CALL db.labels() YIELD label } ELSE { CALL db.awaitIndexes() }",
        "WHEN true THEN { CALL db.labels() YIELD label } ELSE { FINISH }",
        "WHEN false THEN { MATCH (n) } ELSE { CREATE (:C) }",
        "WHEN false THEN { MATCH (n) } ELSE { FINISH }",
        "WHEN false THEN { WITH 1 AS a } ELSE { FINISH }",
        // Read-only beside read-only-of-a-different-kind is still a mix
        // with unit: `FINISH` is unit, a reading call is not.
        "WHEN false THEN { CREATE (:C) } WHEN false THEN { CALL db.labels() YIELD label }",
        // A `NEXT` chain is classified by its last stage: the trailing
        // reading call reads, whatever the earlier `RETURN` did.
        "WHEN false THEN { RETURN 1 AS a NEXT CALL db.labels() YIELD label } \
         ELSE { RETURN 2 AS a }",
        "WHEN false THEN { RETURN 1 AS a NEXT CALL db.labels() YIELD label } \
         ELSE { CREATE (:C) }",
        // A subquery call returning rows is not a unit subquery call.
        "WHEN false THEN { CALL () { RETURN 1 AS x } } ELSE { RETURN 2 AS x }",
        "WHEN false THEN { CALL () { RETURN 1 AS x } } ELSE { CREATE (:C) }",
        "WHEN false THEN { CALL () { RETURN 1 AS x } } ELSE { FINISH }",
        "WHEN false THEN { CALL () { RETURN 1 AS x } } ELSE { CALL db.awaitIndexes() }",
        // A unit subquery call beside a returning arm.
        "WHEN false THEN { CALL () { CREATE (:C) } } ELSE { RETURN 1 AS x }",
        // Inside a `CALL { … }` body the rule is the same.
        "CALL () { WHEN false THEN { CREATE (:C) } ELSE { CALL db.labels() YIELD label } } \
         RETURN 1 AS z",
        // A `UNION` inside the arm folds: a read-only part makes the arm
        // read-only.
        "WHEN true THEN { CREATE (:C) UNION CALL db.labels() YIELD label } ELSE { FINISH }",
        // A `LOAD CSV` tail is the read family's derived placement (the
        // row-projection table answers it true): refused beside `FINISH`.
        "WHEN false THEN { LOAD CSV FROM 'https://example.com/x.csv' AS row } \
         ELSE { FINISH }",
        // An exporting subquery call is the reading class whatever its
        // body does — the wrapped write does not make the arm unit
        // (probed live: all three mixes are 42N3A on Neo4j; the fourth
        // pair, beside a reading call, passes 42N3A there and dies on
        // the conclude rule instead).
        "WHEN false THEN { CALL () { CREATE (:C) RETURN 1 AS x } } ELSE { CREATE (:D) }",
        "WHEN false THEN { CALL () { CREATE (:C) RETURN 1 AS x } } ELSE { RETURN 2 AS x }",
        "WHEN false THEN { CALL () { CREATE (:C) RETURN 1 AS x } } ELSE { FINISH }",
        // A write earlier in the arm does not make a feed-tailed arm
        // unit either — probed live: all these mixes are 42N3A on Neo4j
        // (the arm reads even though it also writes).
        "WHEN false THEN { CREATE (:C) MATCH (n) } ELSE { CREATE (:D) }",
        "WHEN false THEN { CREATE (:C) WITH 1 AS a } ELSE { CREATE (:D) }",
        "WHEN false THEN { CREATE (:C) NEXT MATCH (n) } ELSE { CREATE (:D) }",
        "WHEN false THEN { CREATE (:C) MATCH (n) } ELSE { FINISH }",
    ] {
        assert_ce_rejection(&mut c, statement, MIX_TEXT, "SyntaxError");
    }
}

#[test]
fn same_class_arms_keep_running() {
    let mut c = connection();
    // All unit: writes beside writes, beside FINISH, beside a void call,
    // beside a unit subquery call, a FOREACH arm, and a `UNION` of unit
    // parts.
    for statement in [
        "WHEN false THEN { CREATE (:C) } ELSE { CREATE (:D) }",
        "WHEN false THEN { CREATE (:C) } ELSE { FINISH }",
        "WHEN false THEN { CREATE (:C) } ELSE { CALL db.awaitIndexes() }",
        "WHEN false THEN { CREATE (:C) } ELSE { CALL db.createLabel('Rel2518') }",
        "WHEN false THEN { MATCH (n) FINISH } ELSE { CREATE (:C) }",
        "WHEN false THEN { MATCH (n) FINISH } ELSE { CALL db.awaitIndexes() }",
        "WHEN false THEN { FOREACH (x IN [1] | CREATE (:C)) } ELSE { FINISH }",
        "WHEN false THEN { CALL () { CREATE (:C) } } ELSE { FINISH }",
        "WHEN true THEN { CREATE (:C) UNION FINISH } ELSE { FINISH }",
        "WHEN true THEN { CALL db.awaitIndexes() } ELSE { CALL db.awaitIndexes() }",
        // A compact DDL arm's unit answer is the derived one (the
        // row-projection table answers it false, beside the writes):
        // accepted beside `FINISH`, the arm untaken so nothing is
        // created. Live Neo4j was not probed for a DDL arm (its
        // subquery DDL restrictions likely refuse the shape outright —
        // the leniency family the lone-arm test records).
        "WHEN false THEN { CREATE INDEX i FOR (n:N) ON (n.p) } ELSE { FINISH }",
    ] {
        assert!(rows(&mut c, statement).is_empty(), "{statement}");
    }
    // The refused mix's predicates decide the side effects, not the
    // admission: the ELSE write arm of an all-unit conditional writes.
    let mut effects = connection();
    run(
        &mut effects,
        "WHEN false THEN { CREATE (:C) } ELSE { CREATE (:D) }",
    );
    assert_eq!(
        count(&mut effects, "MATCH (n) RETURN count(n) AS n"),
        1,
        "the ELSE arm's write ran"
    );
    // All returning, including a write-and-return arm and a nested
    // conditional arm.
    assert_eq!(
        column_ints(
            &mut c,
            "WHEN false THEN { CREATE (:C) RETURN 1 AS x } ELSE { RETURN 2 AS x }"
        ),
        vec![2]
    );
    assert_eq!(
        column_ints(
            &mut c,
            "UNWIND [1, 3, 6, 9] AS n CALL (n) {
                 WHEN n % 3 = 0 THEN {
                     WHEN n % 2 = 0 THEN RETURN true AS value
                     ELSE RETURN false AS value
                 }
                 ELSE RETURN false AS value
             } RETURN count(*) AS c"
        ),
        vec![4]
    );
    // All read-only: two reading calls agree.
    assert!(rows(
        &mut c,
        "WHEN true THEN { CALL db.labels() YIELD label } \
         ELSE { CALL db.labels() YIELD label }"
    )
    .is_empty());
    // The rule rides a CALL body too: unit beside FINISH returns the
    // outer row once.
    assert_eq!(
        column_ints(
            &mut c,
            "CALL () { WHEN false THEN { CREATE (:C) } ELSE { FINISH } } \
         RETURN 1 AS z"
        ),
        vec![1]
    );
}

#[test]
fn a_bodyless_then_arm_is_refused_as_an_empty_part() {
    // `WHEN true THEN` with no body parses to an arm whose clause list
    // is empty; the arm-class pass folds ahead of the per-arm
    // validation that owns the empty-part refusal, so it refuses the
    // empty shape itself — the same `empty query part` answer the
    // per-arm validation gives, never a panic on the body-descent
    // entries' part invariant (the rust-review's regression case).
    let mut c = connection();
    for statement in [
        "WHEN true THEN",
        "WHEN true THEN ELSE { RETURN 1 AS x }",
        // The bodyless arm at nesting depth: inside a conditional arm,
        // and inside a subquery call's conditional arm — the descent
        // visits those bodies too, and each is refused at the
        // classification's own entry guard.
        "WHEN true THEN { WHEN true THEN }",
        "WHEN true THEN { WHEN true THEN ELSE { FINISH } }",
        "WHEN true THEN { CALL () { WHEN true THEN } }",
    ] {
        let error = refused_literal(&mut c, statement);
        let rendered = error.to_string();
        assert!(
            rendered.contains("empty query part"),
            "{statement}: {rendered}"
        );
        assert_syntax_error(&error);
    }
}

/// The wrapsub arm beside a reading call: same class (the reading
/// family), so the class rule is silent — and the pair dies on the
/// conclude rule, not the column rule: the arm body ends in a
/// result-returning subquery call, which may no more conclude an arm
/// than a statement (REL8-2594 — the live probe's own order, the class
/// doc's fourth pair: beside a reading call it passes 42N3A and dies on
/// the conclude rules). The column rule's boundary keeps its own pin
/// below, on returning arms that reach it.
#[test]
fn a_wrapsub_arm_beside_a_reading_call_dies_on_the_conclude_rule() {
    let mut c = connection();
    assert_ce_rejection(
        &mut c,
        "WHEN false THEN { CALL () { CREATE (:C) RETURN 1 AS x } } \
         ELSE { CALL db.labels() YIELD label }",
        MUST_CONCLUDE_SUFFIX,
        "SyntaxError",
    );
}

/// The column rule's boundary, on the shapes that reach it: two
/// returning arms of mismatched exports — the class rule is silent (both
/// returning), the columns refuse.
#[test]
fn the_column_rule_refuses_mismatched_returning_arms() {
    let mut c = connection();
    assert_ce_rejection(
        &mut c,
        "WHEN false THEN { MATCH (n) RETURN 1 AS x } ELSE { MATCH (m) RETURN 2 AS y }",
        "ColumnNameConflict: conditional branches must return the same columns",
        "SyntaxError",
    );
}

#[test]
fn the_mix_refusal_reports_the_42n3a_status() {
    // The refusal's wire status is the live condition token (42001 with
    // cause 42N3A on Neo4j 2026.10.1), not the generic SyntaxError
    // status — clients matching 42N3A see it.
    let mut c = connection();
    let error = refused_literal(
        &mut c,
        "WHEN false THEN { CREATE (:C) } ELSE { CALL db.labels() YIELD label }",
    );
    let info = relate::error_info(&error);
    assert_eq!(info.gql_status, "42N3A", "{error}");
    assert_eq!(
        info.neo4j_code, "Neo.ClientError.Statement.SyntaxError",
        "{error}"
    );
}

#[test]
fn a_registered_read_procedure_arm_rides_the_conservative_write_gate() {
    // The classification's procedure flag is the access-gate predicate —
    // conservative: a *registered* procedure of unknown writes-ness
    // counts as writing. So an arm calling a store-registered read
    // procedure classifies unit and runs beside a write arm — the
    // registration-counting approximation, pinned as the engine's
    // answer (the built-ins carry exact flags; narrowing the predicate
    // for the classification is follow-up work).
    let db = common::fixtures::database();
    db.register_procedure(relate::Procedure {
        name: "custom.ping".to_string(),
        arg_names: vec![],
        arg_types: vec![],
        yield_names: vec!["ok".to_string()],
        rows: vec![std::collections::BTreeMap::from([(
            "ok".to_string(),
            relate::Value::Bool(true),
        )])],
    })
    .unwrap();
    let mut c = db.connect().unwrap();
    let error = c
        .query("WHEN false THEN { CALL custom.ping() YIELD ok } ELSE { CREATE (:C) }")
        .err();
    assert!(
        error.is_none(),
        "{}",
        error.map(|e| e.to_string()).unwrap_or_default()
    );
    assert_eq!(
        count(&mut c, "MATCH (n) RETURN count(n) AS n"),
        1,
        "the ELSE arm's write ran"
    );
}

/// An arm that cannot conclude is refused by the conclude rule (the
/// charter above states it): the feed-tailed shapes — a `MATCH` or `WITH`
/// tail, alone or beside a same-class arm — and the exporting-subquery
/// arm (REL8-2594), whose body concludes with a result-returning
/// subquery call instead of a `RETURN` of its own; the implicit-FINISH
/// leniency these shapes had is closed by the full-stage arm validation.
#[test]
fn an_arm_that_cannot_conclude_is_refused() {
    let mut c = connection();
    for statement in [
        "WHEN true THEN { MATCH (n) }",
        "WHEN true THEN { WITH 1 AS a }",
        "WHEN false THEN { LOAD CSV FROM 'https://example.com/x.csv' AS row } \
         ELSE { MATCH (n) }",
        // The mid-chain variants, both classes of inner conditional:
        // the engine's stage driver refuses the mid-stage MATCH tail
        // (stage order) wherever the inner arms land — live refuses both
        // shapes too, leading with 42N3A for the mixed inner one (a
        // message-order divergence, the verdict and class identical).
        "WHEN true THEN { MATCH (n) NEXT WHEN true THEN { CREATE (:C) } ELSE { CREATE (:D) } }",
        "WHEN true THEN { MATCH (n) NEXT WHEN true THEN { CREATE (:C) } ELSE { RETURN 1 AS x } }",
        // The exporting-subquery arm: live Neo4j's cannot-conclude
        // refusal — the arm body concludes with a result-returning
        // subquery call, not a RETURN of its own.
        "WHEN true THEN { CALL () { RETURN 1 AS x } }",
    ] {
        assert_ce_rejection(&mut c, statement, MUST_CONCLUDE_SUFFIX, "SyntaxError");
    }
}

#[test]
fn a_lone_arm_of_any_class_is_admitted() {
    // The rule is homogeneity, not admission: a conditional with one arm
    // and no ELSE runs whatever the arm's class. The unit and read-only
    // answers are the live Neo4j ones (a unit arm passes no outer row
    // through, a lone reading call returns none of its own). The arms
    // that cannot conclude are refused by the arm bodies' stage
    // validation (`an_arm_that_cannot_conclude_is_refused` above).
    let mut c = connection();
    for statement in [
        "WHEN true THEN { CALL db.labels() YIELD label }",
        "WHEN true THEN { CALL db.awaitIndexes() }",
        "WHEN true THEN { CREATE (:C) }",
        "WHEN true THEN { FINISH }",
    ] {
        assert!(rows(&mut c, statement).is_empty(), "{statement}");
    }
    // A lone returning arm answers its rows: a lone `RETURN` arm, and a
    // lone arm that updates and then returns.
    assert_eq!(
        column_ints(&mut c, "WHEN true THEN { RETURN 1 AS x }"),
        vec![1]
    );
    assert_eq!(
        column_ints(&mut c, "WHEN true THEN { CREATE (:C) RETURN 1 AS x }"),
        vec![1]
    );
}

/// REL8-2921: a `RETURN *` UNION arm over `CALL (*) { … }` declares only
/// the names the arm introduces, so it agrees with a sibling arm that
/// returns the same column — inside a `WHEN` branch body under an
/// importing `CALL (*)`, and inside an `EXISTS` body, where the enclosing
/// bindings are imported but never star-expanded.
#[test]
fn a_star_union_arm_over_call_star_agrees_with_its_sibling() {
    let mut c = connection();
    for union in ["UNION", "UNION ALL"] {
        let in_branch = format!(
            "WITH true AS a CALL (*) {{ WHEN a THEN {{ RETURN 6 AS x {union} \
             CALL (*) {{ RETURN 0 AS x }} RETURN * }} ELSE RETURN 4 AS x }} \
             RETURN x AS x"
        );
        assert_eq!(column_ints(&mut c, &in_branch), vec![6, 0], "{in_branch}");
        let star_first = format!(
            "WITH true AS a CALL (*) {{ WHEN a THEN {{ CALL (*) {{ RETURN 0 AS x }} \
             RETURN * {union} RETURN 6 AS x }} ELSE RETURN 4 AS x }} RETURN x AS x"
        );
        assert_eq!(column_ints(&mut c, &star_first), vec![0, 6], "{star_first}");
    }
    let in_exists = "WITH true AS a RETURN EXISTS { RETURN 2 AS x UNION \
                     CALL (*) { RETURN 0 AS x } RETURN * } AS e";
    assert_eq!(
        rows(&mut c, in_exists),
        vec![vec![relate::Value::Bool(true)]]
    );
    // The executed COUNT body folds its arms too: two rows, one column.
    assert_eq!(
        column_ints(
            &mut c,
            "WITH true AS a RETURN COUNT { RETURN 2 AS x UNION \
             CALL (*) { RETURN 0 AS x } RETURN * } AS n"
        ),
        vec![2]
    );
}

/// The agreement above is over declared names, not a blanket pass: an arm
/// that introduces a further column of its own is still refused.
#[test]
fn a_star_union_arm_with_an_extra_column_is_still_refused() {
    let mut c = connection();
    let err = c
        .query(
            "WITH true AS a CALL (*) { WHEN a THEN { RETURN 6 AS x UNION \
             WITH 1 AS q CALL (*) { RETURN 0 AS x } RETURN * } ELSE RETURN 4 AS x } \
             RETURN *",
        )
        .expect_err("arms with different declared columns are refused");
    assert!(
        err.to_string().contains("UNION requires same columns"),
        "{err}"
    );
}
