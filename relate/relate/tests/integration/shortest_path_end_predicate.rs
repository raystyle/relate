//! 51N23 and the end pattern's inline predicate: the same-node pair a
//! `shortestPath()` spelling would reject forms only if the origin
//! satisfies the end pattern — an origin failing its inline `WHERE` is not
//! a reached end, so the pair never exists and the route answers the real
//! ends (the TCK's `ShortestPathAcceptance` "Using all with shortestPath
//! and property predicate" pair, live-planned this way). An origin that
//! *does* satisfy it keeps the 51N23 rejection.

use crate::common;

use common::fixtures::connection;
use common::rows::scalar;
use relate::Value;

/// The corpus setup: a chain of levels, one A-coded child per level —
/// seeded once through the suite's canonical runner.
const CHAIN: &[&str] = &[
    "CREATE (:N {level: 0})",
    "UNWIND range(0, 4) AS level CALL (level) { \
     MATCH (n {level: level}) UNWIND ['A', 'B', 'C'] AS code \
     CREATE (n)-[:R]->(:N {level: level + 1, code: code}) }",
];

fn seeded() -> relate::Connection {
    let mut c = connection();
    for statement in CHAIN {
        common::rows::run(&mut c, statement);
    }
    c
}

#[test]
fn an_origin_failing_the_end_predicate_is_not_a_same_node_pair() {
    let mut c = seeded();
    // The origin (level 0) fails `e.level > 0`, so the (s, s) partition
    // never forms — no 51N23 rejection — and the real ends answer.
    assert_eq!(
        scalar(
            &mut c,
            "MATCH p = shortestPath((:N {level: 0})-[r*]-(e:N WHERE e.level > 0)) \
             WHERE all(n IN nodes(p) WHERE coalesce(n.code = 'A', true)) \
             RETURN count(p) AS c"
        ),
        Value::Int(5)
    );
}

#[test]
fn an_origin_satisfying_the_end_predicate_keeps_the_rejection() {
    let mut c = seeded();
    // The origin satisfies `e.level >= 0`, so the same-node pair forms and
    // 51N23 rejects it exactly as before.
    let err = common::rows::err_text(c.query(
        "MATCH p = shortestPath((:N {level: 0})-[r*]-(e:N WHERE e.level >= 0)) \
         RETURN count(p) AS c",
    ));
    assert!(
        err.contains("start and end nodes are the same"),
        "the satisfying-origin pair still rejects, got {err}"
    );
}

/// REL8-2750: under ISO GQL / Cypher 25 semantics, a clause-level `WHERE`
/// outside `SHORTEST 1` filters *after* selection (returning empty when the
/// shortest path fails the predicate), while a `WHERE` inside the parenthesized
/// path pattern pre-filters candidate paths and agrees with `min(length(p))`.
#[test]
fn shortest_1_outer_where_is_post_selection_and_inner_where_matches_min_length() {
    let mut c = connection();
    common::rows::run(
        &mut c,
        "CREATE (n0:N {id:0})-[:NEXT {w:1}]->(n1:N {id:1})-[:NEXT {w:1}]->\
                (n2:N {id:2})-[:NEXT {w:1}]->(n3:N {id:3})-[:NEXT {w:1}]->\
                (n4:N {id:4})-[:NEXT {w:1}]->(n5:N {id:5})-[:NEXT {w:1}]->(n0)",
    );

    // Post-selection: shortest path from 0 to 4 has length 4, so outer WHERE
    // `length(p) > 6` rejects it and returns no rows.
    let post = c
        .query(
            "MATCH REPEATABLE ELEMENTS p = SHORTEST 1 (s:N {id:0})-[:NEXT]->{1,100}(e:N {id:4}) \
             WHERE length(p) > 6 RETURN length(p) AS len",
        )
        .expect("outer WHERE SHORTEST 1");
    assert!(
        post.rows.is_empty(),
        "post-selection WHERE rejects the length-4 shortest path, got {:?}",
        post.rows
    );

    // Pre-selection: inner WHERE inside parenthesized path pattern filters
    // candidate paths before SHORTEST 1 picks the shortest, matching min(length(p)).
    let pre_len = scalar(
        &mut c,
        "MATCH REPEATABLE ELEMENTS p = SHORTEST 1 \
           ((s:N {id:0})-[r:NEXT]->{1,100}(e:N {id:4}) WHERE size(r) > 6) \
         RETURN length(p)",
    );
    let min_len = scalar(
        &mut c,
        "MATCH REPEATABLE ELEMENTS p = (s:N {id:0})-[:NEXT]->{1,100}(e:N {id:4}) \
         WHERE length(p) > 6 RETURN min(length(p))",
    );
    assert_eq!(pre_len, Value::Int(10));
    assert_eq!(pre_len, min_len);

    // Same parity for a property-accumulating `reduce(...)` pre-filter (length 16).
    let pre_reduce = scalar(
        &mut c,
        "MATCH REPEATABLE ELEMENTS p = SHORTEST 1 \
           ((s:N {id:0})-[r:NEXT]->{1,100}(e:N {id:4}) \
            WHERE reduce(acc = 0, rel IN r | acc + rel.w) >= 16) \
         RETURN length(p)",
    );
    let min_reduce = scalar(
        &mut c,
        "MATCH REPEATABLE ELEMENTS p = (s:N {id:0})-[r:NEXT]->{1,100}(e:N {id:4}) \
         WHERE reduce(acc = 0, rel IN r | acc + rel.w) >= 16 \
         RETURN min(length(p))",
    );
    assert_eq!(pre_reduce, Value::Int(16));
    assert_eq!(pre_reduce, min_reduce);
}

/// REL8-3646: comma-separated endpoint patterns in the same `MATCH` clause must
/// bind both endpoints before `shortestPath` / `allShortestPaths` / `SHORTEST`
/// runs, so distinct endpoints do not falsely trigger `ShortestPathCommonEndNodes`
/// while genuine same-node endpoints still reject.
#[test]
fn comma_separated_endpoints_bind_before_shortest_path() {
    let mut c = connection();
    common::rows::run(
        &mut c,
        "CREATE (a:Person {id: 1})-[:KNOWS]->(b:Person {id: 2})-[:WORKS_AT]->(:Company {name: 'Acme'})",
    );

    for q in [
        "MATCH (a:Person {id: 1}), (b:Person {id: 2}), p = shortestPath((a)-[:KNOWS*]-(b)) RETURN length(p)",
        "MATCH p = shortestPath((a)-[:KNOWS*]-(b)), (a:Person {id: 1}), (b:Person {id: 2}) RETURN length(p)",
        "MATCH (a:Person {id: 1}), (b:Person {id: 2}), p = allShortestPaths((a)-[:KNOWS*]-(b)) RETURN length(p)",
        "MATCH (a:Person {id: 1}), p = shortestPath((a)-[:KNOWS*]-(b)), (b)-[:WORKS_AT]->(:Company {name: 'Acme'}) RETURN length(p)",
    ] {
        assert_eq!(scalar(&mut c, q), Value::Int(1), "{q}");
    }

    // Genuine same-node endpoints in a comma-separated MATCH must still raise 51N23.
    let err = common::rows::err_text(c.query(
        "MATCH (a:Person {id: 1}), (b:Person {id: 1}), p = shortestPath((a)-[:KNOWS*]-(b)) RETURN p",
    ));
    assert!(
        err.contains("ShortestPathCommonEndNodes"),
        "expected ShortestPathCommonEndNodes for same-node endpoints, got: {err}"
    );
}
