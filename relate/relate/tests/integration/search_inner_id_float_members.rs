//! An inner `WHERE id(n) IN [...]` of a FULLTEXT or VECTOR `SEARCH` source
//! reads its members by the engine's one Int/Float rule: an exactly
//! integral float is the id it equals, as in an ordinary `WHERE` and in
//! the outer `SEARCH ... WHERE`. The oracle for every list is the ordinary
//! `WHERE`: the outer and both inner forms answer its count.

use crate::common;

use common::fixtures::connection;
use common::rows::{column_ints, count, run};
use common::vector::index_ddl_on;

/// The two search sources over the one `Doc` label, each as the text
/// between `SEARCH n IN (` and its optional `WHERE`/`LIMIT` tail.
const FULLTEXT: &str = "FULLTEXT INDEX ft FOR 'alpha'";
const VECTOR: &str = "VECTOR INDEX vi FOR [1.0, 0.0]";

/// Three `Doc` nodes (the first gets id 0 in a fresh store), carrying both
/// a fulltext and a vector index over the same label.
fn store() -> relate::Connection {
    let mut c = connection();
    run(
        &mut c,
        &index_ddl_on("(n:Doc)", "vi", "(n.emb) WITH [n.k]", 2, Some("none")),
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX ft FOR (n:Doc) ON EACH [n.title]",
    );
    run(
        &mut c,
        "CREATE (:Doc {k: 0, title: 'alpha', emb: vector([1.0, 0.0], 2, FLOAT32)}), \
         (:Doc {k: 1, title: 'alpha', emb: vector([0.9, 0.1], 2, FLOAT32)}), \
         (:Doc {k: 2, title: 'alpha', emb: vector([0.5, 0.5], 2, FLOAT32)})",
    );
    run(&mut c, "CALL db.awaitIndexes()");
    assert_eq!(
        column_ints(&mut c, "MATCH (n:Doc {k: 0}) RETURN id(n)"),
        [0],
        "fresh store: the first node is id 0"
    );
    c
}

/// The node pattern every statement matches: all `Doc` nodes, or the one
/// whose `k` property is `k`.
fn doc(k: Option<i64>) -> String {
    let bound = k.map(|k| format!(" {{k: {k}}}")).unwrap_or_default();
    format!("n:Doc{bound}")
}

/// Which `WHERE` slot of the search a predicate occupies: the source's own
/// inner filter, or the outer filter after `SCORE AS s`.
enum Slot<'a> {
    Inner(&'a str),
    Outer(&'a str),
}

/// `MATCH (n:Doc[ {k: <k>}]) SEARCH n IN (<source>[ WHERE <inner>] LIMIT 10)
/// SCORE AS s[ WHERE <outer>] RETURN count(n)`; `k` pre-binds one node.
fn search_count(c: &mut relate::Connection, k: Option<i64>, source: &str, slot: Slot) -> i64 {
    let doc = doc(k);
    let (inner, outer) = match slot {
        Slot::Inner(w) => (format!(" WHERE {w}"), String::new()),
        Slot::Outer(w) => (String::new(), format!(" WHERE {w}")),
    };
    count(
        c,
        &format!(
            "MATCH ({doc}) SEARCH n IN ({source}{inner} LIMIT 10) SCORE AS s{outer} \
             RETURN count(n)"
        ),
    )
}

/// The four answers for one predicate over `n` (optionally pre-bound to
/// the node with property `k`): ordinary `WHERE`, outer `SEARCH WHERE`,
/// inner fulltext `WHERE`, inner vector `WHERE`.
fn four_counts(c: &mut relate::Connection, k: Option<i64>, predicate: &str) -> [i64; 4] {
    let doc = doc(k);
    let ordinary = count(
        c,
        &format!("MATCH ({doc}) WHERE {predicate} RETURN count(n)"),
    );
    let outer = search_count(c, k, FULLTEXT, Slot::Outer(predicate));
    let inner_ft = search_count(c, k, FULLTEXT, Slot::Inner(predicate));
    let inner_vec = search_count(c, k, VECTOR, Slot::Inner(predicate));
    [ordinary, outer, inner_ft, inner_vec]
}

/// Every list answers the same count in all four positions, and that count
/// is the expected one: integral floats (and `-0.0`) are the ids they
/// equal; fractional, NaN, null, infinite, out-of-`i64` and not-an-id
/// (2^53 is exactly integral but names no node) members match nothing.
#[test]
fn every_position_answers_like_the_ordinary_where() {
    let mut c = store();
    for (list, expected) in [
        ("[0.0]", 1),
        ("[0]", 1),
        ("[-0.0]", 1),
        ("[0.0, 7.5]", 1),
        ("[1.0, 2.0]", 2),
        ("[0.5, 1.0, null]", 1),
        ("[0.5]", 0),
        ("[0.0 / 0.0]", 0),
        ("[null]", 0),
        ("[1.0 / 0.0]", 0),
        ("[-1.0 / 0.0]", 0),
        ("[9007199254740992.0]", 0),
        ("[9223372036854775808.0]", 0),
    ] {
        let predicate = format!("id(n) IN {list}");
        assert_eq!(
            four_counts(&mut c, None, &predicate),
            [expected; 4],
            "{list}"
        );
    }
}

/// The entity form never matches a float member, in any position
/// (node-member matching is pinned by `vector_identity_allowlist`).
#[test]
fn entity_membership_is_unchanged_by_float_members() {
    let mut c = store();
    assert_eq!(four_counts(&mut c, None, "n IN [0.0]"), [0; 4]);
}

#[test]
fn a_pre_bound_node_composes_with_an_inner_float_id_list() {
    let mut c = store();
    for (k, expected) in [(0, 1), (2, 0)] {
        let found = four_counts(&mut c, Some(k), "id(n) IN [0.0, 1.0]");
        assert_eq!(found, [expected; 4], "bound k={k}");
    }
}
