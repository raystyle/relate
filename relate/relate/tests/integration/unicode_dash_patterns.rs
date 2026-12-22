//! ADR-0794: the openCypher Unicode dash and arrowhead alternatives in
//! relationship patterns, end-to-end through the public `relate::Database`
//! API. A Unicode-spelled MATCH plans and runs over data written with the
//! ASCII spellings: the mixed form of the acceptance query
//! (`MATCH (a)-[r]–(b) RETURN count(*)`), the fully-Unicode directed
//! spellings on both sides, and the ASCII twin agree on the same rows —
//! while the arithmetic-minus spelling stays the character-level
//! `InvalidUnicodeCharacter` rejection (the Mathematical3 [1] class).

use crate::common;

use common::fixtures::connection;
use common::rows::{count, err_text};

#[test]
fn unicode_dash_relationship_patterns_run() {
    let mut c = connection();
    c.query(
        "CREATE (a:Person {name: 'A'})-[r1:KNOWS]->(b:Person {name: 'B'}),
                (c:Person {name: 'C'})-[r2:KNOWS]->(d:Person {name: 'D'})",
    )
    .unwrap_or_else(|e| panic!("CREATE failed: {e}"));

    // The acceptance shape: a mixed ASCII/Unicode pattern (the head dash
    // ASCII, the tail dash the oC_Dash alternative) parses and runs. The
    // undirected family answers exactly its ASCII twin (both bindings of
    // each relationship), the directed spellings exactly two: a Unicode
    // left head selects the incoming side, a spaced Unicode right head
    // the outgoing one.
    let undirected = count(&mut c, "MATCH (a)-[r]-(b) RETURN count(*) AS c");
    assert_eq!(
        count(&mut c, "MATCH (a)-[r]–(b) RETURN count(*) AS c"),
        undirected
    );
    assert_eq!(
        count(&mut c, "MATCH (a)–[r]–(b) RETURN count(*) AS c"),
        undirected
    );
    assert_eq!(
        count(&mut c, "MATCH (a)⟨–[r:KNOWS]–(b) RETURN count(*) AS c"),
        2
    );
    assert_eq!(
        count(&mut c, "MATCH (a)–[r:KNOWS]–⟩(b) RETURN count(*) AS c"),
        2
    );
    assert_eq!(
        count(&mut c, "MATCH (a)-[r:KNOWS]->(b) RETURN count(*) AS c"),
        2
    );
    assert_eq!(
        count(&mut c, "MATCH (a)––(b) RETURN count(*) AS c"),
        undirected
    );
    assert_eq!(
        count(&mut c, "MATCH (a)--(b) RETURN count(*) AS c"),
        undirected
    );
}

#[test]
fn unicode_dash_in_arithmetic_keeps_the_character_level_rejection() {
    let mut c = connection();
    let err = err_text(c.query("RETURN 42 — 41"));
    assert!(
        err.contains("InvalidUnicodeCharacter"),
        "expected the InvalidUnicodeCharacter detail in: {err}"
    );
    assert!(
        err.contains('\u{2014}'),
        "expected the decoded em dash in: {err}"
    );
}
