//! PROFILE plan-shape parity: a labelled far node with inline equality
//! predicates keeps the operator shape of the hand-hoisted `WITH ... WHERE`
//! form, with and without RANGE indexes, and both return the same answer.
//! The far-probe pricing itself is an execution-time cost fact; its
//! behavior is pinned by the executor unit tests.

use crate::common;

use common::fixtures::connection;
use common::plan::plan;

const INLINE: &str = "MATCH (e:E) WITH e MATCH (e)<-[:MENTIONS]-(r:M) \
     WHERE r.current = true AND r.user = 'u0' RETURN count(r) AS c";
const HOISTED: &str = "MATCH (e:E) WITH e MATCH (e)<-[:MENTIONS]-(r:M) \
     WITH r WHERE r.current = true AND r.user = 'u0' RETURN count(r) AS c";

fn seed(conn: &mut relate::Connection) {
    conn.query("UNWIND range(0, 3) AS k CREATE (:E {key: k})")
        .unwrap();
    conn.query(
        "UNWIND range(0, 199) AS i MATCH (e:E {key: i % 4}) \
         CREATE (:M {id: i, current: i % 2 = 0, user: 'u' + toString(i % 4)})-[:MENTIONS]->(e)",
    )
    .unwrap();
}

/// The plan's operator names, preorder, without the `Projection` rows a
/// `WITH` stage adds: the hoisted form has one more by construction.
fn operators(node: &relate::PlanNode, out: &mut Vec<String>) {
    if node.operator != "Projection" {
        out.push(node.operator.clone());
    }
    for child in &node.children {
        operators(child, out);
    }
}

fn shape(conn: &mut relate::Connection, query: &str) -> (Vec<String>, relate::Value) {
    let result = conn.query(&format!("PROFILE {query}")).unwrap();
    let mut ops = Vec::new();
    operators(plan(&result), &mut ops);
    let count = result.rows[0][0].clone();
    (ops, count)
}

fn assert_parity(conn: &mut relate::Connection) {
    let (inline_ops, inline_rows) = shape(conn, INLINE);
    let (hoisted_ops, hoisted_rows) = shape(conn, HOISTED);
    assert_eq!(inline_rows, relate::Value::Int(50));
    assert_eq!(inline_rows, hoisted_rows);
    assert_eq!(
        inline_ops, hoisted_ops,
        "inline WHERE plans like WITH ... WHERE"
    );
}

#[test]
fn inline_equality_on_a_far_node_matches_the_hoisted_plan() {
    let mut conn = connection();
    seed(&mut conn);
    assert_parity(&mut conn);
}

#[test]
fn inline_equality_on_a_far_node_matches_the_hoisted_plan_with_range_indexes() {
    let mut conn = connection();
    seed(&mut conn);
    conn.query("CREATE RANGE INDEX m_current FOR (m:M) ON (m.current)")
        .unwrap();
    conn.query("CREATE RANGE INDEX m_user FOR (m:M) ON (m.user)")
        .unwrap();
    assert_parity(&mut conn);
}
