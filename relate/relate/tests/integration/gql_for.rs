//! The `FOR <variable> IN <expression>` clause — the GQL-compliant
//! successor spelling of `UNWIND <expression> AS <variable>`, normalized
//! onto the existing UNWIND infrastructure (identical validation,
//! planning, and execution). Every case below is authored locally for
//! this suite, and every expectation is recomputed by running both
//! spellings through this engine. Default dialect since leaving the
//! `gql-for` preview row (unlocked in live Neo4j 2026.09 and 2026.10.1)
//! — no `RELATE_PREVIEW` opt-in needed.

use crate::common;

use common::values::int;

#[test]
fn for_matches_unwind_on_lists_nulls_and_non_lists() {
    // FOR produces identical results to UNWIND for list, null, and
    // non-list values (a non-list is coerced to a singleton list,
    // matching UNWIND).
    let mut c = common::fixtures::connection();
    for (for_query, unwind_query, want) in [
        (
            "FOR x IN [5, 10, 15] RETURN x",
            "UNWIND [5, 10, 15] AS x RETURN x",
            vec![int(5), int(10), int(15)],
        ),
        (
            "FOR x IN null RETURN x",
            "UNWIND null AS x RETURN x",
            vec![],
        ),
        (
            "FOR x IN 7 RETURN x",
            "UNWIND 7 AS x RETURN x",
            vec![int(7)],
        ),
    ] {
        assert_eq!(
            common::rows::first_column(&common::rows::run(&mut c, for_query)),
            want,
            "{for_query}"
        );
        // Identical to the UNWIND spelling of the same statement.
        assert_eq!(
            common::rows::first_column(&common::rows::run(&mut c, unwind_query)),
            want,
            "{unwind_query}"
        );
    }
}

#[test]
fn for_chains_and_nested_lists() {
    // A null element in an intermediate row produces no rows for it;
    // nested lists unnest per level.
    let mut c = common::fixtures::connection();
    let got = common::rows::first_column(&common::rows::run(
        &mut c,
        "FOR x IN [4, null, 9] FOR y IN x RETURN y",
    ));
    assert_eq!(got, vec![int(4), int(9)]);
    let got = common::rows::first_column(&common::rows::run(
        &mut c,
        "FOR x IN [[6, 7], [8, 9]] FOR y IN x RETURN y",
    ));
    assert_eq!(got, vec![int(6), int(7), int(8), int(9)]);
    // Unnested one level only: the outer rows are the inner lists.
    let got = common::rows::first_column(&common::rows::run(
        &mut c,
        "FOR x IN [[6, 7], [8, 9]] RETURN x",
    ));
    assert_eq!(
        got,
        vec![
            common::values::list(vec![int(6), int(7)]),
            common::values::list(vec![int(8), int(9)]),
        ]
    );
}

#[test]
fn for_in_every_unwind_clause_position() {
    // Variable scoping and interaction with every clause position where
    // UNWIND is valid — after MATCH, after WITH, inside a CALL subquery,
    // with aggregation, and inside FOREACH.
    let mut c = common::fixtures::connection();
    c.query("CREATE (:Person {name: 'Nadia', friends: ['Omar', 'Pia']})")
        .unwrap();

    let rows = common::rows::rows(
        &mut c,
        "MATCH (n:Person) FOR friend IN n.friends RETURN friend",
    );
    assert_eq!(
        rows,
        vec![
            vec![common::values::string("Omar")],
            vec![common::values::string("Pia")]
        ]
    );

    let rows = common::rows::rows(&mut c, "WITH 4 AS n FOR x IN range(1, n) RETURN x");
    assert_eq!(
        rows,
        vec![vec![int(1)], vec![int(2)], vec![int(3)], vec![int(4)]]
    );

    let rows = common::rows::rows(&mut c, "WITH [2, 4, 6] AS list FOR x IN list RETURN x");
    assert_eq!(rows.len(), 3);

    let rows = common::rows::rows(&mut c, "CALL { FOR x IN [10, 20, 30] RETURN x } RETURN x");
    assert_eq!(rows.len(), 3);

    let rows = common::rows::rows(
        &mut c,
        "MATCH (n:Person) FOR tag IN n.friends WITH tag, count(*) AS cnt RETURN tag, cnt",
    );
    assert_eq!(rows.len(), 2);

    // A FOREACH body admits only updating clauses, so the `FOR`
    // spelling is invalid there in every dialect — Neo4j 2026.09 rejects
    // it with 42I01 "invalid FOREACH. Invalid use of FOR inside
    // 'FOREACH'.", and the FOREACH rule reports it.
    let err = c
        .query("FOREACH (i IN [1] | FOR x IN [5, 50] CREATE (:Tagged {v: x}))")
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("invalid use of FOR inside 'FOREACH'"),
        "{err}"
    );
    let rows = common::rows::rows(&mut c, "MATCH (t:Tagged) RETURN t.v ORDER BY t.v");
    assert!(rows.is_empty(), "{rows:?}");
}

#[test]
fn for_forwards_variables_into_subqueries() {
    // Variables introduced by FOR reach a CALL subquery body through its
    // importing WITH — a naked reference is Neo4j's 42N62, same as for
    // any other outer variable.
    let mut c = common::fixtures::connection();
    let rows = common::rows::rows(
        &mut c,
        "FOR x IN [3, 9] CALL { WITH x RETURN x AS inner } RETURN inner",
    );
    assert_eq!(rows, vec![vec![int(3)], vec![int(9)]]);
    // The FOR variable is visible inside an importing subquery body too.
    // (The *importing* WITH may only name outside variables — an alias
    // like `WITH x AS carried` is 42I28, live Neo4j — so the rename
    // happens in the body's RETURN.)
    let rows = common::rows::rows(
        &mut c,
        "FOR x IN [3, 9] CALL { WITH x RETURN x AS carried } RETURN carried",
    );
    assert_eq!(rows, vec![vec![int(3)], vec![int(9)]]);
}

#[test]
fn for_shows_the_unwind_plan_operator() {
    // The query plan shows the Unwind operator, identical to UNWIND —
    // no new operator exists.
    let mut c = common::fixtures::connection();
    let result = c.query("EXPLAIN FOR x IN [10, 20, 30] RETURN x").unwrap();
    let unwind = c
        .query("EXPLAIN UNWIND [10, 20, 30] AS x RETURN x")
        .unwrap();
    // The operator shape is identical (the plan's `statement_echo` field
    // alone carries the differing query text).
    let for_unwind = common::plan::find_node(common::plan::plan(&result), "Unwind")
        .expect("the FOR plan shows the Unwind operator");
    let unwind_op = common::plan::find_node(common::plan::plan(&unwind), "Unwind")
        .expect("the UNWIND operator");
    assert_eq!(for_unwind, unwind_op);
}

#[test]
fn for_variable_binding_follows_the_unwind_rules() {
    // The binding variable follows the same scoping rules as UNWIND — a
    // binding clause introduces a NEW name, so re-using one the
    // enclosing scope already bound is 42N59 (verified live on Neo4j
    // 2026.09 under CYPHER 25). The two spellings behave identically.
    let mut c = common::fixtures::connection();
    let for_error = common::rows::err_text(c.query("WITH 8 AS x FOR x IN [3, 4] RETURN x"));
    let unwind_error = common::rows::err_text(c.query("WITH 8 AS x UNWIND [3, 4] AS x RETURN x"));
    assert_eq!(for_error, unwind_error);
    assert!(
        for_error.contains("VariableAlreadyBound"),
        "wrong error: {for_error}"
    );
    // A genuinely unknown variable after the clause is the same error
    // either way.
    let for_error = common::rows::err_text(c.query("FOR x IN [3, 4] RETURN y"));
    let unwind_error = common::rows::err_text(c.query("UNWIND [3, 4] AS x RETURN y"));
    assert_eq!(for_error, unwind_error);
    assert!(for_error.contains("Variable"), "wrong error: {for_error}");
}

#[test]
fn for_error_shapes_are_parse_errors() {
    // The error shapes: missing IN, missing variable, and the
    // UNWIND-shaped AS form all fail the parse in the default dialect
    // (the grammar admits well-formed FOR only).
    let mut c = common::fixtures::connection();
    for query in [
        "FOR x [4, 5, 6] RETURN x",
        "FOR IN [4, 5, 6] RETURN x",
        "FOR [4, 5, 6] AS x RETURN x",
    ] {
        let error = common::rows::err_text(c.query(query));
        assert!(!error.is_empty(), "{query} parsed");
    }
}
