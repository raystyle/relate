//! REL8-2625: `INSERT (c:Person {active: n1:(Movie)})` was rejected with
//! the pattern-position paren-group 42I06 (`Invalid input '('`) although
//! a property map's values run the shared expression grammar, whose
//! label predicates keep a parenthesised label expression -- the
//! reference engine accepts the query and answers `[]` on the empty
//! graph. The paren-group fact now rides the returned label spec and is
//! promoted into the clause-local flag only by the pattern-position
//! call sites (a node pattern's label spec, a relationship bracket's
//! type spec), so INSERT still rejects the grouping in its own pattern's
//! specs while the property-map predicates parse like every other
//! clause's. The flag is also clause-local the way the label-mixing
//! clause flags are: reset at every clause start (nested included) and
//! isolated from subquery-expression bodies, so no earlier clause or
//! nested `EXISTS {}` can feed or erase the check. This file pins the
//! corrected answers on the empty and the two-node graph, the shapes
//! both engines already agreed on, the still-rejected spec forms, and
//! the clause-local scoping.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, first_column_bools, run};

/// The finding's graph: two Person nodes, one of them a Movie too, so a
/// `n1:(Movie)` predicate also has a true verdict to write (an
/// always-false answer would pass a dropped predicate as easily as a
/// correct one).
fn graph() -> relate::Connection {
    let mut conn = connection();
    run(&mut conn, "CREATE (p:Person), (pm:Person:Movie)");
    conn
}

/// The finding: both repro spellings are accepted and, on the empty
/// graph the ticket reports, answer no rows and write nothing.
#[test]
fn the_repro_queries_answer_nothing_on_the_empty_graph() {
    for repro in [
        "MATCH (n1:Person) INSERT (c:Person {active: n1:(Movie)})",
        "MATCH (n1:Person) INSERT (c:Person {active: n1:Movie&(Person)})",
    ] {
        let mut conn = connection();
        assert!(run(&mut conn, repro).rows.is_empty(), "{repro}");
        assert_eq!(
            common::rows::count(&mut conn, "MATCH (n) RETURN count(*) AS c"),
            0,
            "{repro}"
        );
    }
}

/// Both repro spellings evaluate the predicate per matched row: the
/// plain Person is not a Movie, the both-labels node is -- so the
/// grouped predicate, its `IS` spelling and the flat form INSERT always
/// accepted all write the same two verdicts.
#[test]
fn a_grouped_label_predicate_writes_each_row_s_verdict() {
    for (label, spelling) in [
        ("OutGrouped", "n1:(Movie)"),
        ("OutGroupedRight", "n1:Movie&(Person)"),
        ("OutIs", "n1 IS (Movie)"),
        ("OutFlat", "n1:Movie&Person"),
    ] {
        let mut conn = graph();
        run(
            &mut conn,
            &format!("MATCH (n1:Person) INSERT (c:{label} {{active: {spelling}}})"),
        );
        let verdicts = first_column_bools(&run(
            &mut conn,
            &format!("MATCH (c:{label}) RETURN c.active AS a ORDER BY a"),
        ));
        assert_eq!(verdicts, vec![false, true], "{spelling}");
    }
}

/// A relationship pattern's inline property map runs the same expression
/// grammar: the grouped predicate writes its verdict on the created
/// relationships too.
#[test]
fn a_rel_property_map_s_grouped_label_predicate_writes_the_verdict() {
    let mut conn = graph();
    run(
        &mut conn,
        "MATCH (n1:Person) INSERT (c:Source)-[r:R {active: n1:(Movie)}]->(d:Target)",
    );
    let verdicts = first_column_bools(&run(
        &mut conn,
        "MATCH ()-[r:R]->() RETURN r.active AS a ORDER BY a",
    ));
    assert_eq!(verdicts, vec![false, true]);
}

/// The CREATE guard keeps its behavior: the parenthesised predicate in a
/// CREATE property map (both engines already agreed here) writes the
/// same verdicts, pinned so the fix stays specific to INSERT.
#[test]
fn create_s_grouped_label_predicate_stays_accepted_and_correct() {
    let mut conn = graph();
    run(
        &mut conn,
        "MATCH (n1:Person) CREATE (c:Out {active: n1:(Movie)})",
    );
    let verdicts = first_column_bools(&run(
        &mut conn,
        "MATCH (c:Out) RETURN c.active AS a ORDER BY a",
    ));
    assert_eq!(verdicts, vec![false, true]);
}

/// The paren-group fact is clause-local: an earlier clause of the same
/// `CALL () { ... }` body -- or a subquery expression inside the
/// property map -- must not feed the INSERT check. These shapes used to
/// fail with the same 42I06 (cross-clause leak).
#[test]
fn the_paren_group_fact_stays_clause_local() {
    let mut conn = connection();
    run(&mut conn, "CALL () { CREATE (c:(A&B)) INSERT (m:Person) }");
    // Both clauses executed: the grouped CREATE spec wrote both labels,
    // and the clean INSERT after it in the same body ran -- assert every
    // created node's labels, not just whichever row sorts first.
    let created = run(&mut conn, "MATCH (n) RETURN labels(n) AS l ORDER BY l");
    let mut want = run(&mut conn, "RETURN ['A', 'B'] AS l");
    let mut person = run(&mut conn, "RETURN ['Person'] AS l");
    want.rows.append(&mut person.rows);
    assert_eq!(created.rows, want.rows);
    assert_eq!(
        common::rows::count(&mut conn, "MATCH (m:Person) RETURN count(*) AS c"),
        1
    );

    // An EXISTS subquery expression inside the property map runs
    // isolated from the check: its body's own pattern (grouped spec
    // included) is not the INSERT pattern's, and it still evaluates.
    let mut conn = connection();
    run(&mut conn, "CREATE (m:Movie)");
    assert_eq!(
        common::rows::scalar(
            &mut conn,
            "INSERT (c:Out5 {a: EXISTS { MATCH (x:(Movie&Movie)) RETURN true }}) RETURN c.a AS a"
        ),
        relate::Value::Bool(true)
    );
}

/// The pattern-position rule unchanged: INSERT still rejects the
/// grouping in its own label/type specs -- including beside an accepted
/// grouped predicate in the same clause, which must not mask the spec's
/// promotion.
#[test]
fn insert_still_rejects_the_grouping_in_its_own_label_specs() {
    for rejected in [
        "INSERT (n:(A&B))",
        "INSERT (a)-[r:(R)]->(b)",
        "MATCH (n1:Person) INSERT (c:Person {active: n1:(Movie)}), (d:(Movie))",
    ] {
        let mut conn = connection();
        let err = err_text(conn.query(rejected));
        assert!(
            err.contains("Invalid input '('"),
            "{rejected}: unexpected error: {err}"
        );
    }
}
