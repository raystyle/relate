//! REL8-3149: a path is an entity-identity value. `p = p` compared the
//! paths' stored node and relationship property maps, so a NaN property
//! (NaN != NaN) made a path unequal to itself, while a lone node and
//! `nodes(p) = nodes(p)` already compared by id. Path equality now answers
//! on the node-id and relationship-id sequences, matching the path order
//! and the grouping key, so `=`, `<>`, `IN`, `DISTINCT` and `count(DISTINCT)`
//! agree whatever the stored properties hold.

use crate::common;

use common::fixtures::connection;
use common::rows::{row, run};
use relate::Value;

/// Two nodes with a NaN and a control property, as in the report.
fn cities() -> relate::Connection {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:City {area: 0.0 / 0.0}), (:City {area: 1.0})",
    );
    c
}

/// A chain `a -> b -> c` with NaN on both end nodes and on the first
/// relationship, so every multi-hop path carries a NaN somewhere.
fn chain() -> relate::Connection {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (a:Stop {name: 'a', v: 0.0 / 0.0})-[:NEXT {w: 0.0 / 0.0}]->\
                (b:Stop {name: 'b', v: 1.0})-[:NEXT {w: 1.0}]->\
                (z:Stop {name: 'z', v: 0.0 / 0.0})",
    );
    c
}

fn ints(values: &[i64]) -> Vec<Value> {
    values.iter().copied().map(Value::Int).collect()
}

#[test]
fn a_zero_hop_variable_length_path_equals_itself_with_a_nan_node() {
    let mut c = cities();
    assert_eq!(
        row(
            &mut c,
            "MATCH p = (n:City)-[:LIVES_IN*0..0]-(n) \
             RETURN count(CASE WHEN p = p THEN 1 END) AS e, count(*) AS c",
        ),
        ints(&[2, 2])
    );
}

#[test]
fn a_zero_hop_path_is_never_unequal_to_itself() {
    let mut c = cities();
    assert_eq!(
        row(
            &mut c,
            "MATCH p = (n:City)-[:LIVES_IN*0..0]-(n) \
             RETURN count(CASE WHEN p <> p THEN 1 END) AS ne, \
                    count(CASE WHEN p IN [p] THEN 1 END) AS member, \
                    count(CASE WHEN [p] = [p] THEN 1 END) AS in_list, \
                    count(CASE WHEN {k: p} = {k: p} THEN 1 END) AS in_map, \
                    count(CASE WHEN n = n THEN 1 END) AS node, \
                    count(CASE WHEN nodes(p) = nodes(p) THEN 1 END) AS node_list",
        ),
        ints(&[0, 2, 2, 2, 2, 2])
    );
}

#[test]
fn distinct_and_grouping_keep_each_zero_hop_path_once() {
    let mut c = cities();
    assert_eq!(
        row(
            &mut c,
            "MATCH p = (n:City)-[:LIVES_IN*0..0]-(n) \
             UNWIND [p, p] AS x RETURN count(DISTINCT x) AS d, count(x) AS all",
        ),
        ints(&[2, 4])
    );
}

#[test]
fn multi_hop_paths_with_nan_node_and_relationship_properties_equal_themselves() {
    let mut c = chain();
    // a->b, b->z, a->b->z: three paths, each through a NaN node or relationship.
    assert_eq!(
        row(
            &mut c,
            "MATCH p = (:Stop)-[:NEXT*1..2]->(:Stop) \
             RETURN count(p) AS paths, \
                    count(CASE WHEN p = p THEN 1 END) AS eq, \
                    count(CASE WHEN p <> p THEN 1 END) AS ne, \
                    count(CASE WHEN p IN [p] THEN 1 END) AS member, \
                    count(DISTINCT p) AS distinct_paths",
        ),
        ints(&[3, 3, 0, 3, 3])
    );
    // A fixed-length hop, whose relationship alone carries the NaN.
    assert_eq!(
        row(
            &mut c,
            "MATCH p = (:Stop {name: 'a'})-[r:NEXT]->(:Stop {name: 'b'}) \
             RETURN p = p AS eq, p <> p AS ne, [r] = [r] AS rels",
        ),
        vec![Value::Bool(true), Value::Bool(false), Value::Bool(true)]
    );
}

#[test]
fn two_matches_of_the_same_path_are_equal_and_different_paths_are_not() {
    let mut c = chain();
    // Three paths matched twice: the three same-path pairs are equal, the
    // other six pairs differ.
    assert_eq!(
        row(
            &mut c,
            "MATCH p = (:Stop)-[:NEXT*1..2]->(:Stop) \
             MATCH q = (:Stop)-[:NEXT*1..2]->(:Stop) \
             RETURN count(CASE WHEN p = q THEN 1 END) AS same, \
                    count(CASE WHEN p <> q THEN 1 END) AS different, \
                    count(*) AS pairs",
        ),
        ints(&[3, 6, 9])
    );
}

#[test]
fn paths_over_the_same_nodes_through_different_relationships_differ() {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (a:P {v: 0.0 / 0.0}), (b:P {v: 0.0 / 0.0}), \
                (a)-[:R {w: 0.0 / 0.0}]->(b), (a)-[:R {w: 0.0 / 0.0}]->(b)",
    );
    assert_eq!(
        row(
            &mut c,
            "MATCH p = (:P)-[:R]->(:P) MATCH q = (:P)-[:R]->(:P) \
             RETURN count(CASE WHEN p = q THEN 1 END) AS same, \
                    count(CASE WHEN p <> q THEN 1 END) AS different, \
                    count(DISTINCT p) AS distinct_paths",
        ),
        ints(&[2, 2, 2])
    );
}

#[test]
fn paths_of_different_lengths_or_nodes_differ() {
    let mut c = chain();
    assert_eq!(
        row(
            &mut c,
            "MATCH p = (:Stop {name: 'a'})-[:NEXT*1..1]->(:Stop) \
             MATCH q = (:Stop {name: 'a'})-[:NEXT*2..2]->(:Stop) \
             MATCH s = (:Stop {name: 'b'})-[:NEXT*1..1]->(:Stop) \
             RETURN p = q AS shorter, p = s AS other_nodes, p <> q AS ne",
        ),
        vec![Value::Bool(false), Value::Bool(false), Value::Bool(true)]
    );
}
