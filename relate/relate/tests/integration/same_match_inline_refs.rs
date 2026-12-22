//! Same-`MATCH` cross-pattern inline predicate dependency tests (REL8-3479):
//!
//! When a comma-separated `MATCH` contains a pattern whose inline property map,
//! inline `WHERE`, or relationship property map references a variable bound by
//! an earlier pattern in the same `MATCH`, cost-based pattern reordering and
//! independent two-pattern hash-join execution must keep the producer pattern
//! ahead of the consumer regardless of label cardinalities.

use super::common::fixtures::connection;
use super::common::rows::{assert_rejected, count, run};

#[test]
fn same_match_property_map_referencing_earlier_node_survives_smaller_second_label() {
    let mut conn = connection();

    // Exact reported shape: 2 `:C` nodes, 1 `:R` node — `:R` is smaller so
    // naive cardinality ordering would schedule `(r:R {i: x.room})` before `(x:C)`.
    run(
        &mut conn,
        "CREATE (:C {room: 0}), (:C {room: 0}), (:R {i: 0})",
    );

    assert_eq!(
        count(
            &mut conn,
            "MATCH (x:C), (r:R {i: x.room}) RETURN count(*) AS n"
        ),
        2
    );

    // Inline WHERE variant on the same cardinality skew.
    assert_eq!(
        count(
            &mut conn,
            "MATCH (x:C), (r:R WHERE r.i = x.room) RETURN count(*) AS n",
        ),
        2
    );

    // Symmetric cardinality (more `:R` than `:C`) continues to agree.
    run(&mut conn, "CREATE (:R {i: 0}), (:R {i: 0})");
    assert_eq!(
        count(
            &mut conn,
            "MATCH (x:C), (r:R {i: x.room}) RETURN count(*) AS n"
        ),
        6
    );
}

#[test]
fn chained_same_match_inline_dependencies_respect_topological_order() {
    let mut conn = connection();

    // Strictly decreasing cardinalities |A| = 4 > |B| = 2 > |C| = 1 so cost
    // ordering would invert the entire chain without dependency gating.
    run(
        &mut conn,
        "CREATE (:A {k: 7}), (:A {k: 7}), (:A {k: 7}), (:A {k: 9}), \
                (:B {k: 7}), (:B {k: 7}), \
                (:C {k: 7})",
    );

    assert_eq!(
        count(
            &mut conn,
            "MATCH (a:A), (b:B {k: a.k}), (c:C {k: b.k}) RETURN count(*) AS n",
        ),
        6
    );
}

#[test]
fn same_match_relationship_property_map_and_connected_peer_inline_ref() {
    let mut conn = connection();

    // Relationship property map referencing an earlier disconnected node.
    run(
        &mut conn,
        "CREATE (:Seed {v: 1}), (:Seed {v: 1}), (:Seed {v: 2}), \
                (:P {id: 0})-[:LINK {v: 1}]->(:Q {id: 0})",
    );
    assert_eq!(
        count(
            &mut conn,
            "MATCH (s:Seed), (p:P)-[:LINK {v: s.v}]->(q:Q) RETURN count(*) AS n",
        ),
        2
    );

    // Two connected patterns above HASH_JOIN_MIN_SIDE_ROWS (100) where the
    // second pattern's inline property map references a non-junction variable
    // from the first pattern: both planner and executor hash join must decline
    // so `a` is bound before evaluating `{k: a.k}`.
    run(
        &mut conn,
        "UNWIND range(1, 200) AS i \
         CREATE (a:HA {k: i % 2})-[:HR]->(b:HB {id: i})-[:HS]->(c:HC {k: i % 2})",
    );
    assert_eq!(
        count(
            &mut conn,
            "MATCH (a:HA)-[:HR]->(b:HB), (b)-[:HS]->(c:HC {k: a.k}) RETURN count(*) AS n",
        ),
        200
    );
}

#[test]
fn truly_undefined_variable_in_same_match_property_map_still_errors() {
    let mut conn = connection();
    run(&mut conn, "CREATE (:C {room: 0}), (:R {i: 0})");

    assert_rejected(
        &mut conn,
        "MATCH (x:C), (r:R {i: missing.room}) RETURN count(*) AS n",
        "UndefinedVariable",
    );
}
