//! LABS-1117: the PROFILE plan tree names the traversal rung that served
//! a `MATCH` clause — the chain kernel with its hop count, the hub-star,
//! the frontier-NFA rung, the shortest-path route, or the per-row walker —
//! and the wire args carry
//! it on the same operator row. EXPLAIN carries the one static rung fact,
//! the store's `RELATE_PATTERN_ENGINE` mode.
//!
//! Two distinct shapes pin the record as the actual rung, never a
//! constant: a 3-hop fixed chain (the chain kernel) and an unbounded
//! quantifier whose answer is the distinct endpoint set (the frontier).

use crate::common;

use common::fixtures::connection;
use common::plan::wire_arg;
use common::plan::{plan, rung, served};
use relate_model::wire::plan_keys;

/// A six-node bidirectional ring: an unbounded quantifier's trail
/// enumeration fans out while its endpoint set stays tiny.
fn ring(conn: &mut relate::Connection) {
    let mut create = String::from("CREATE ");
    for i in 0..6 {
        create.push_str(&format!("(n{i}:Geo {{id:'n{i}'}}), "));
    }
    for i in 0..6 {
        let j = (i + 1) % 6;
        create.push_str(&format!("(n{i})-[:LINK]->(n{j}), (n{j})-[:LINK]->(n{i}), "));
    }
    create.truncate(create.len() - 2);
    conn.query(&create).unwrap();
}

#[test]
fn profile_names_the_chain_kernel_and_its_hops() {
    let mut conn = connection();
    conn.query(relate_test_support::plan_rung::THREE_HOP_CORRIDOR)
        .unwrap();
    let result = conn
        .query(&format!(
            "PROFILE {}",
            relate_test_support::plan_rung::THREE_HOP_MATCH
        ))
        .unwrap();
    let node = served(plan(&result)).expect("a rung served the MATCH clause");
    assert_eq!(
        rung(node),
        Some(relate::KernelRung::Chain { hops: 3 }),
        "the fixed 3-hop chain runs the chain kernel"
    );
    assert_eq!(
        wire_arg(node, "KernelRung"),
        Some(relate::Value::String("chain".into())),
    );
    assert_eq!(wire_arg(node, "KernelHops"), Some(relate::Value::Int(3)));
}

#[test]
fn profile_names_the_frontier_rung_for_a_varlen_pattern() {
    let mut conn = connection();
    ring(&mut conn);
    let result = conn
        .query(
            "PROFILE MATCH (x:Geo {id:'n0'})-[:LINK*]-(y:Geo) \
             RETURN count(DISTINCT y.id) AS c",
        )
        .unwrap();
    let node = served(plan(&result)).expect("a rung served the MATCH clause");
    assert_eq!(
        rung(node),
        Some(relate::KernelRung::FrontierNfa),
        "the unbounded distinct-endpoint shape runs the frontier rung"
    );
    assert_eq!(
        wire_arg(node, "KernelRung"),
        Some(relate::Value::String("frontier-nfa".into())),
    );
    assert_eq!(
        wire_arg(node, "KernelHops"),
        None,
        "only the chain rung carries a hop count"
    );
}

/// ADR-0186 / ADR-0776: a `SHORTEST` pair the layered search answers names
/// the shortest-route rung, and the same pattern the route declines (an
/// `ACYCLIC` match mode keeps the walk) still names the walker: the record
/// is the rung that ran, never the pattern's spelling.
#[test]
fn profile_names_the_shortest_route_rung_and_not_for_a_decline() {
    let mut conn = connection();
    ring(&mut conn);
    let result = conn
        .query(
            "PROFILE MATCH p = ANY SHORTEST (a:Geo {id:'n0'})-[:LINK*]-(b:Geo {id:'n3'}) \
             RETURN [n IN nodes(p) | n.id] AS ids",
        )
        .unwrap();
    let node = served(plan(&result)).expect("a rung served the MATCH clause");
    assert_eq!(rung(node), Some(relate::KernelRung::ShortestRoute));
    assert_eq!(
        wire_arg(node, "KernelRung"),
        Some(relate::Value::String("shortest-route".into())),
    );
    assert_eq!(wire_arg(node, "KernelHops"), None);

    let declined = conn
        .query(
            "PROFILE MATCH p = ANY SHORTEST ACYCLIC (a:Geo {id:'n0'})-[:LINK*]-(b:Geo {id:'n3'}) \
             RETURN [n IN nodes(p) | n.id] AS ids",
        )
        .unwrap();
    let node = served(plan(&declined)).expect("a rung served the MATCH clause");
    assert_eq!(rung(node), Some(relate::KernelRung::Walker));
}

/// EXPLAIN cannot name the runtime rung, but it names the one static
/// choice: the store's pattern-engine mode, on the MATCH operator.
/// The first node (pre-order) carrying the pattern-engine arg — the
/// MATCH operator, wherever it sits in the tree.
fn pattern_engine(node: &relate::PlanNode) -> Option<relate::Value> {
    common::plan::find_map_node(node, |node| {
        common::plan::wire_arg(node, plan_keys::PATTERN_ENGINE)
    })
}

#[test]
fn explain_reports_the_pattern_engine_rung() {
    let mut conn = connection();
    conn.query("CREATE (:N {id: 0})").unwrap();
    let result = conn
        .query("EXPLAIN MATCH (n:N)-[:E]->(m:N) RETURN m")
        .unwrap();
    assert_eq!(
        pattern_engine(plan(&result)),
        Some(relate::Value::String("auto".into())),
        "EXPLAIN names the store's pattern-engine rung on the MATCH operator"
    );
}

/// A `SEARCH` `MATCH` runs the per-row walker directly
/// (`search_match_clause`), never the ladder, so its record names the
/// walker — the rung that actually served the pattern (LABS-1117).
#[test]
fn a_search_match_reports_the_walker() {
    let mut conn = connection();
    conn.query("CREATE VECTOR INDEX vidx FOR (p:Person) ON p.embed")
        .unwrap();
    conn.query(
        "CREATE (:Person {name: 'a', embed: [1.0, 0.0]}), \
                (:Person {name: 'b', embed: [0.0, 1.0]})",
    )
    .unwrap();
    let result = conn
        .query(
            "PROFILE MATCH (p:Person) \
             SEARCH p IN (VECTOR INDEX vidx FOR [1.0, 0.0] LIMIT 2) \
             RETURN p.name AS name",
        )
        .unwrap();
    let node = served(plan(&result)).expect("the MATCH clause records its rung");
    assert_eq!(
        rung(node),
        Some(relate::KernelRung::Walker),
        "a SEARCH MATCH walks the pattern with the per-row walker"
    );
    assert_eq!(
        wire_arg(node, "KernelRung"),
        Some(relate::Value::String("walker".into())),
    );
}

/// REL8-1441: the single-`MATCH` fan spelling of all-pairs shortest-path
/// (`MATCH path = shortestPath((p:Prompt)-[*1..k]-(n)) WHERE n <> p`) runs on
/// `KernelRung::ShortestRoute` with one source read per `:Prompt` node (not
/// `|Prompt| * |V|` pair reads) and agrees with the two-`MATCH` pair spelling.
#[test]
fn profile_fan_shortest_path_uses_shortest_route_per_source() {
    let mut conn = connection();
    conn.query(
        "CREATE (p1:Prompt {id: 1}), (p2:Prompt {id: 2}), \
                (a:Node {id: 3}), (b:Node {id: 4}), (c:Node {id: 5}) \
         CREATE (p1)-[:R]->(a)-[:R]->(b)-[:R]->(c), (p2)-[:R]->(b)",
    )
    .unwrap();

    let fan_rows = conn
        .query(
            "MATCH path = shortestPath((p:Prompt)-[*1..3]-(n)) \
             WHERE n <> p \
             RETURN p.id AS src, n.id AS dst, length(path) AS hops \
             ORDER BY src, dst",
        )
        .unwrap();
    let pair_rows = conn
        .query(
            "MATCH (p:Prompt), (n) \
             WHERE n <> p \
             MATCH path = shortestPath((p)-[*1..3]-(n)) \
             RETURN p.id AS src, n.id AS dst, length(path) AS hops \
             ORDER BY src, dst",
        )
        .unwrap();
    assert_eq!(fan_rows.rows, pair_rows.rows);
    assert_eq!(fan_rows.rows.len(), 8);

    let profiled = conn
        .query(
            "PROFILE MATCH path = shortestPath((p:Prompt)-[*1..3]-(n)) \
             WHERE n <> p \
             RETURN path",
        )
        .unwrap();
    let node = served(plan(&profiled)).expect("fan shortestPath records its serving rung");
    assert_eq!(
        rung(node),
        Some(relate::KernelRung::ShortestRoute),
        "fan spelling must stay on ShortestRoute"
    );
    assert_eq!(
        wire_arg(node, "KernelRung"),
        Some(relate::Value::String("shortest-route".into())),
    );
    let reads = node.metrics.as_ref().expect("operator metrics").reads;
    assert_eq!(
        reads.node_reads, 2,
        "fan route reads only the 2 :Prompt sources, not |Prompt| * |V| pairs"
    );
}
