//! REL8-3653: `INSERT` accepted a dynamic label (`INSERT (c:$('City'))`)
//! and a dynamic relationship type (`INSERT (a)-[r:$('KNOWS')]->(b)`)
//! although the GQL `INSERT` grammar takes plain identifiers only -- the
//! reference engine answers a syntax error (`Invalid input '$': expected
//! an identifier`). The dynamic atom is now the third CREATE-only
//! spelling `parse_insert` rejects in a pattern's own label/type spec,
//! beside the legacy colon-conjunction and the parenthesised grouping.
//! `CREATE`, `MERGE`, `MATCH` and `SET`/`REMOVE` keep their dynamic
//! atoms, and `INSERT` keeps static labels and types.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::connection;
use common::rows::{
    assert_rejected_with_params, assert_syntax_error, count, first_column_bools,
    first_column_strings, run,
};
use relate::Value;

const NEEDLE: &str = "Invalid input '$'";

fn graph() -> relate::Connection {
    let mut conn = connection();
    run(&mut conn, "CREATE (:City {name: 'Paris'})");
    conn
}

/// The one refusal assertion: `statement` (bound to `$param = 'X'`) fails
/// with `needle` in its message and the `SyntaxError` class, on a fresh
/// graph, and writes nothing (the setup's one node is all there is).
fn refused_without_writing(statement: &str, needle: &str) {
    let mut conn = graph();
    let params = BTreeMap::from([("param".to_string(), Value::String("X".into()))]);
    let error = assert_rejected_with_params(&mut conn, statement, params, needle);
    assert_syntax_error(&error);
    assert_eq!(
        count(&mut conn, "MATCH (n) RETURN count(*) AS c"),
        1,
        "{statement} wrote"
    );
}

/// Both repro queries are refused with the syntax error naming `$`.
#[test]
fn the_repro_queries_are_syntax_errors() {
    for repro in [
        "INSERT (c:$('City')) RETURN labels(c) AS l",
        "MATCH (a:City) INSERT (a)-[r:$('KNOWS')]->(a) RETURN type(r) AS t",
    ] {
        refused_without_writing(repro, "Invalid input '$', expected an identifier");
    }
}

/// Every dynamic spelling in a pattern's own spec is refused -- node and
/// relationship, bare, chained, composed, `IS`-introduced, `$param` -- and
/// nothing is written.
#[test]
fn every_dynamic_spelling_is_refused_and_writes_nothing() {
    for rejected in [
        "INSERT (c:$('City'))",
        "INSERT (c:$('A')&$('B'))",
        "INSERT (c:A&$('B'))",
        "INSERT (c IS $('A'))",
        "INSERT (c:$($param))",
        "INSERT (c:$all(['A', 'B']))",
        "INSERT (c:$any(['A', 'B']))",
        "INSERT (:$('City') {name: 'Rome'})",
        "INSERT (a:Person), (b:$('City'))",
        "INSERT (a)-[r:$('KNOWS')]->(b)",
        "INSERT (a)-[:$('KNOWS')]->(b)",
        "INSERT (a)<-[r:$($param)]-(b)",
        "INSERT (a)-[r IS $('KNOWS')]->(b)",
        "INSERT (a)-[r:KNOWS|$('LIKES')]->(b)",
        "INSERT (a:Person)-[:KNOWS]->(b:$('City'))",
    ] {
        refused_without_writing(rejected, NEEDLE);
    }
}

/// A colon-chain beside a dynamic atom stays refused: the colon
/// conjunction is the earlier rejection, a syntax error either way.
#[test]
fn a_colon_chain_with_a_dynamic_atom_stays_refused() {
    for rejected in [
        "INSERT (c:A:$('B'))",
        "INSERT (c:$('A'):B)",
        "INSERT (c:$('A'):$('B'))",
    ] {
        refused_without_writing(rejected, "is not allowed in INSERT");
    }
}

/// The refusal reaches `INSERT` inside the nested clause contexts too.
#[test]
fn nested_contexts_refuse_the_dynamic_atom() {
    for rejected in [
        "CALL () { INSERT (c:$('City')) }",
        "CALL () { MATCH (a:City) INSERT (a)-[:$('R')]->(a) }",
        "FOREACH (x IN [1] | INSERT (c:$('City')))",
        "MATCH (a:City) RETURN a UNION INSERT (c:$('City')) RETURN c AS a",
        "CALL () { CREATE (m:Person) INSERT (c:$('City')) }",
    ] {
        refused_without_writing(rejected, NEEDLE);
    }
}

/// The controls: `CREATE` keeps every dynamic label/type spelling, and
/// `INSERT` keeps static labels and types.
#[test]
fn create_keeps_dynamic_atoms_and_insert_keeps_static_ones() {
    let mut conn = graph();
    assert_eq!(
        first_column_strings(&run(
            &mut conn,
            "CREATE (c:$('City')) RETURN labels(c)[0] AS l"
        )),
        vec!["City"]
    );
    assert_eq!(
        first_column_strings(&run(
            &mut conn,
            "CREATE (c:A:$('B')) RETURN labels(c)[1] AS l"
        )),
        vec!["B"]
    );
    assert_eq!(
        first_column_strings(&run(
            &mut conn,
            "MATCH (a:City) CREATE (a)-[r:$('KNOWS')]->(a) RETURN type(r) AS t LIMIT 1"
        )),
        vec!["KNOWS"]
    );
    assert_eq!(
        first_column_strings(&run(
            &mut conn,
            "CALL () { CREATE (c:$('Inner')) RETURN labels(c)[0] AS l } RETURN l"
        )),
        vec!["Inner"]
    );
    assert_eq!(
        first_column_strings(&run(&mut conn, "INSERT (c:City) RETURN labels(c)[0] AS l")),
        vec!["City"]
    );
    assert_eq!(
        first_column_strings(&run(
            &mut conn,
            "MATCH (a:City) INSERT (a)-[r:KNOWS]->(a) RETURN type(r) AS t LIMIT 1"
        )),
        vec!["KNOWS"]
    );
    run(&mut conn, "INSERT (c IS X&Y)");
    assert_eq!(count(&mut conn, "MATCH (c:X&Y) RETURN count(*) AS c"), 1);
}

/// The rule is the INSERT pattern's own specs: a dynamic atom in a read
/// pattern, a `SET`/`REMOVE` label item or a property map's label
/// predicate beside an `INSERT` is unaffected.
#[test]
fn dynamic_atoms_outside_the_insert_pattern_stay_legal() {
    let mut conn = graph();
    run(&mut conn, "MATCH (c:$('City')) INSERT (m:Mark)");
    assert_eq!(count(&mut conn, "MATCH (m:Mark) RETURN count(*) AS c"), 1);
    run(&mut conn, "MATCH (m:Mark) SET m:$('Tagged')");
    run(&mut conn, "MATCH (m:Tagged) REMOVE m:$('Tagged')");
    let verdicts = first_column_bools(&run(
        &mut conn,
        "MATCH (c:City) INSERT (o:Out {active: c:$('City')}) RETURN o.active AS a",
    ));
    assert_eq!(verdicts, vec![true]);
    run(&mut conn, "CALL () { CREATE (c:$('A')) INSERT (m:Person) }");
}
