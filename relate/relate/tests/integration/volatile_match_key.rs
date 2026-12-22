//! A statement-volatile key in a `MATCH` evaluates once per entering row
//! (REL8-2045): the key the index lookup serves and the key the
//! per-candidate check compares are one value, so a `rand()`-keyed
//! `MATCH` over a store whose ids cover the key range always finds its
//! node — with or without an index, from a pattern map or a `WHERE`
//! equality, once per row of an `UNWIND`.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::{row, run};

const PEOPLE: i64 = 50;

/// A key that always lands on an existing id (`1..=PEOPLE`), so each
/// entering row must match exactly one node when the key is read once.
const KEY: &str = "toInteger(rand() * 49) + 1";

fn people() -> relate::Connection {
    let mut c = connection();
    run(
        &mut c,
        &format!("UNWIND range(1, {PEOPLE}) AS i CREATE (:Person {{id: i}})"),
    );
    c
}

/// [`people`] with a RANGE index on the id the key looks up.
fn indexed_people() -> relate::Connection {
    let mut c = people();
    run(&mut c, "CREATE RANGE INDEX FOR (p:Person) ON (p.id)");
    c
}

#[test]
fn a_volatile_pattern_map_key_matches_once_per_entering_row() {
    for (indexed, mut c) in [(false, people()), (true, indexed_people())] {
        for query in [
            format!("UNWIND range(1, 200) AS i MATCH (p:Person {{id: {KEY}}}) RETURN count(p)"),
            format!(
                "UNWIND range(1, 200) AS i MATCH (p:Person) WHERE p.id = {KEY} RETURN count(p)"
            ),
        ] {
            assert_eq!(
                row(&mut c, &query),
                vec![Value::Int(200)],
                "indexed={indexed}: {query}"
            );
        }
    }
}

#[test]
fn a_leading_volatile_match_finds_its_node() {
    for (indexed, mut c) in [(false, people()), (true, indexed_people())] {
        for _ in 0..20 {
            let query = format!("MATCH (p:Person {{id: {KEY}}}) RETURN count(p)");
            assert_eq!(
                row(&mut c, &query),
                vec![Value::Int(1)],
                "indexed={indexed}: {query}"
            );
        }
    }
}

#[test]
fn a_star_projection_downstream_keeps_the_clause_as_written() {
    let mut c = indexed_people();
    // `rand() * 0` is volatile but always 0.0, so the clause matches with
    // or without the hoist; the pass declines under `*`, so the answer is
    // exactly the two bound columns and never a hidden one.
    let values = row(
        &mut c,
        "MATCH (p:Person {id: 3}) WITH * \
         MATCH (q:Person {id: toInteger(rand() * 0) + 4}) RETURN *",
    );
    assert_eq!(values.len(), 2, "{values:?}");
}
