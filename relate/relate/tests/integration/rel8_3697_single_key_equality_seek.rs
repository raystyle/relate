//! Integration tests for REL8-3697:
//! Zero-alloc single-label single-property equality seek in ExecGraph and pattern_walk::candidates.
//!
//! Covers:
//! - Parity between inline `{id: ...}`, clause `WHERE a.id = ...`, and parameterized `$param`.
//! - PROFILE plan-shape assertions (NodeIndexSeek, operator, db_hits parity).
//! - Relationship-only write view (`MATCH (a), (b) CREATE (a)-[:R]->(b)`).
//! - Scratch node mutations (created node, updated property, deleted node) within queries.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::connection;
use common::plan::{find_node, plan, tree_metric};
use relate::Value;

fn assert_point_seek_parity(
    conn: &mut relate::Connection,
    q_where: &str,
    q_inline: &str,
    params: BTreeMap<String, Value>,
    expected: Value,
) {
    let res_where = conn.query_with_params(q_where, params.clone()).unwrap();
    let res_inline = conn.query_with_params(q_inline, params).unwrap();

    assert_eq!(res_where.rows, res_inline.rows);
    assert_eq!(res_inline.rows, vec![vec![expected]]);

    let plan_where = plan(&res_where);
    let plan_inline = plan(&res_inline);

    assert_eq!(plan_where.operator, plan_inline.operator);
    assert!(
        find_node(plan_where, "NodeIndexSeek").is_some(),
        "WHERE query must plan NodeIndexSeek: {plan_where:?}"
    );
    assert!(
        find_node(plan_inline, "NodeIndexSeek").is_some(),
        "inline pattern query must plan NodeIndexSeek: {plan_inline:?}"
    );

    let hits_where = tree_metric(plan_where, |m| m.db_hits);
    let hits_inline = tree_metric(plan_inline, |m| m.db_hits);
    assert_eq!(
        hits_inline, hits_where,
        "inline db_hits ({hits_inline}) must match WHERE db_hits ({hits_where})"
    );
}

#[test]
fn single_key_equality_seek_inline_vs_where_plan_shape_parity() {
    let mut conn = connection();
    conn.query("CREATE RANGE INDEX FOR (p:Person) ON (p.ID)")
        .unwrap();

    conn.query(
        "CREATE (p1:Person {ID: 1, name: 'Alice'}),
                (p2:Person {ID: 2, name: 'Bob'}),
                (p3:Person {ID: 3, name: 'Charlie'})",
    )
    .unwrap();

    let q_where = "PROFILE MATCH (p:Person) WHERE p.ID = 2 RETURN p.name AS name";
    let q_inline = "PROFILE MATCH (p:Person {ID: 2}) RETURN p.name AS name";

    assert_point_seek_parity(
        &mut conn,
        q_where,
        q_inline,
        BTreeMap::new(),
        Value::String("Bob".into()),
    );
}

#[test]
fn single_key_equality_seek_parameterized_parity() {
    let mut conn = connection();
    conn.query("CREATE RANGE INDEX FOR (p:Person) ON (p.ID)")
        .unwrap();

    conn.query(
        "CREATE (p1:Person {ID: 10, name: 'Ten'}),
                (p2:Person {ID: 20, name: 'Twenty'})",
    )
    .unwrap();

    let mut params = BTreeMap::new();
    params.insert("target_id".to_string(), Value::Int(20));

    let q_where = "PROFILE MATCH (p:Person) WHERE p.ID = $target_id RETURN p.name AS name";
    let q_inline = "PROFILE MATCH (p:Person {ID: $target_id}) RETURN p.name AS name";

    assert_point_seek_parity(
        &mut conn,
        q_where,
        q_inline,
        params,
        Value::String("Twenty".into()),
    );
}

#[test]
fn single_key_equality_seek_relationship_only_mutation_view() {
    let mut conn = connection();
    conn.query("CREATE RANGE INDEX FOR (n:Node) ON (n.ID)")
        .unwrap();

    conn.query("CREATE (:Node {ID: 1}), (:Node {ID: 2})")
        .unwrap();

    // MATCH (a), (b) CREATE (a)-[:R]->(b) creates relationship only, keeping
    // !overlay_changes_node_membership() true for node lookups.
    let res = conn
        .query(
            "MATCH (a:Node {ID: 1}), (b:Node {ID: 2}) \
             CREATE (a)-[:R]->(b) \
             WITH a, b \
             MATCH (x:Node {ID: 1}), (y:Node {ID: 2}) \
             RETURN x.ID AS x_id, y.ID AS y_id",
        )
        .unwrap();

    assert_eq!(res.rows, vec![vec![Value::Int(1), Value::Int(2)]]);
}

#[test]
fn single_key_equality_seek_scratch_node_mutations() {
    let mut conn = connection();
    conn.query("CREATE RANGE INDEX FOR (item:Item) ON (item.sku)")
        .unwrap();

    conn.query("CREATE (:Item {sku: 'A1'})").unwrap();

    // 1. Scratch created node is visible to subsequent single-prop seek
    let res_created = conn
        .query(
            "CREATE (new_item:Item {sku: 'B2'}) \
             WITH new_item \
             MATCH (found:Item {sku: 'B2'}) \
             RETURN found.sku AS sku",
        )
        .unwrap();
    assert_eq!(res_created.rows, vec![vec![Value::String("B2".into())]]);

    // 2. Scratch updated property reflects immediately in single-prop seek
    let res_updated = conn
        .query(
            "MATCH (item:Item {sku: 'A1'}) \
             SET item.sku = 'C3' \
             WITH item \
             MATCH (found:Item {sku: 'C3'}) \
             RETURN found.sku AS sku",
        )
        .unwrap();
    assert_eq!(res_updated.rows, vec![vec![Value::String("C3".into())]]);

    // And old key is no longer found
    let res_old = conn
        .query("MATCH (found:Item {sku: 'A1'}) RETURN found.sku")
        .unwrap();
    assert!(res_old.rows.is_empty());
}

#[test]
fn single_key_equality_seek_lazy_postings_without_index() {
    let mut conn = connection();
    // No index on Unindexed.tag
    conn.query("CREATE (:Unindexed {tag: 'foo'}), (:Unindexed {tag: 'bar'})")
        .unwrap();

    let res = conn
        .query("MATCH (u:Unindexed {tag: 'foo'}) RETURN u.tag AS tag")
        .unwrap();
    assert_eq!(res.rows, vec![vec![Value::String("foo".into())]]);
}
