//! Property-based syntactic-perturbation and differential-oracle tests for the
//! query engine (REL8-2410).
//!
//! Generates small adversarial multigraphs (skewed hubs, leaves, self-loops,
//! parallel multi-edges, disconnected nodes, multi-label nodes, NULL and
//! boundary properties, non-negative float weights) and checks:
//! 1. Exact multiset result parity AND bounded `PROFILE` `db_hits` invariance
//!    across meaning-preserving syntactic perturbations (inline vs clause
//!    `WHERE`, mirrored comparisons, boolean identities, literal vs `$param`,
//!    reversed pattern direction, `OPTIONAL MATCH ... IS NULL` vs `NOT EXISTS`,
//!    2-hop fixed-endpoint reversal, pass-through `WITH`).
//! 2. Exact reachability and shortest-path weight optimality of
//!    `apoc.algo.dijkstra` against an independent Bellman-Ford oracle.
//! 3. `ANY SHORTEST` anchor-order reversal parity.

use std::collections::BTreeMap;

use proptest::prelude::*;
use proptest::test_runner::Config;
use relate_core::{NodeId, Value};

use crate::exec::test_support::{
    exec_cypher, profiled, profiled_params, same_rows, try_exec_cypher_params,
};
use crate::graph::Graph;

#[derive(Debug, Clone)]
struct NodeSpec {
    labels: u8, // bit 0 => :A, bit 1 => :B
    v: Option<i64>,
    tag: Option<u8>, // 0 => "", 1 => "x", 2 => "y"
}

#[derive(Debug, Clone)]
struct EdgeSpec {
    src: usize,
    dst: usize,
    is_r: bool, // true => :R, false => :S
    w_tenths: u16,
}

#[derive(Debug, Clone)]
struct AdversarialGraph {
    nodes: Vec<NodeSpec>,
    edges: Vec<EdgeSpec>,
}

fn arb_graph() -> impl Strategy<Value = AdversarialGraph> {
    let node_strat = (
        0u8..4,
        prop_oneof![
            Just(None),
            Just(Some(-1i64)),
            Just(Some(0i64)),
            Just(Some(1i64)),
            Just(Some(2i64)),
            Just(Some(5i64)),
        ],
        prop_oneof![
            Just(None),
            Just(Some(0u8)),
            Just(Some(1u8)),
            Just(Some(2u8))
        ],
    )
        .prop_map(|(labels, v, tag)| NodeSpec { labels, v, tag });

    prop::collection::vec(node_strat, 5..=10).prop_flat_map(|nodes| {
        let n = nodes.len();
        let edge_strat =
            (0..n, 0..n, any::<bool>(), 0u16..=50).prop_map(|(src, dst, is_r, w_tenths)| {
                EdgeSpec {
                    src,
                    dst,
                    is_r,
                    w_tenths,
                }
            });
        (Just(nodes), prop::collection::vec(edge_strat, 0..=24))
            .prop_map(|(nodes, edges)| AdversarialGraph { nodes, edges })
    })
}

fn materialize(spec: &AdversarialGraph) -> (Graph, Vec<NodeId>) {
    let g = Graph::default();
    let mut ids = Vec::with_capacity(spec.nodes.len());
    for (idx, n) in spec.nodes.iter().enumerate() {
        let mut labels = Vec::new();
        // Node 0 and Node 1 always carry :A so fixed-endpoint / SHORTEST
        // probes always have valid anchors; remaining nodes vary freely.
        if idx < 2 || (n.labels & 1) != 0 {
            labels.push("A".to_string());
        }
        if (n.labels & 2) != 0 {
            labels.push("B".to_string());
        }
        let mut props = BTreeMap::new();
        props.insert("id".to_string(), Value::Int(idx as i64));
        if let Some(v) = n.v {
            props.insert("v".to_string(), Value::Int(v));
        }
        if let Some(t) = n.tag {
            let s = match t {
                0 => "",
                1 => "x",
                _ => "y",
            };
            props.insert("tag".to_string(), Value::String(s.into()));
        }
        ids.push(g.create_node(labels, props).unwrap());
    }
    for e in &spec.edges {
        let rel_type = if e.is_r { "R" } else { "S" };
        let mut props = BTreeMap::new();
        props.insert("w".to_string(), Value::Float(f64::from(e.w_tenths) / 10.0));
        g.create_rel(ids[e.src], ids[e.dst], rel_type.to_string(), props)
            .unwrap();
    }
    (g, ids)
}

fn total_db_hits(records: &[crate::metrics::ClauseMetricsRecord]) -> u64 {
    records.iter().map(|r| r.reads.total()).sum()
}

/// Independent Bellman-Ford oracle for directed `:R` edges with non-negative
/// float weights `w_tenths / 10.0` (self-loops skipped, matching Dijkstra).
fn bellman_ford_r(spec: &AdversarialGraph, start: usize, end: usize) -> Option<f64> {
    let n = spec.nodes.len();
    let mut dist = vec![f64::INFINITY; n];
    dist[start] = 0.0;
    for _ in 0..n {
        let mut changed = false;
        for e in &spec.edges {
            if !e.is_r || e.src == e.dst {
                continue;
            }
            let w = f64::from(e.w_tenths) / 10.0;
            if dist[e.src].is_finite() && dist[e.src] + w < dist[e.dst] {
                dist[e.dst] = dist[e.src] + w;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    dist[end].is_finite().then_some(dist[end])
}

fn config() -> Config {
    Config {
        cases: 24,
        ..Config::default()
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn syntactic_perturbation_parity_and_profile_invariance(
        spec in arb_graph(),
        k in -1i64..=3i64,
    ) {
        let (g, _) = materialize(&spec);

        // 1. Inline WHERE vs clause WHERE vs mirrored vs boolean identity vs $param.
        let base_q = format!("MATCH (a:A) WHERE a.v > {k} RETURN a.id AS id");
        let base = exec_cypher(&g, &base_q);
        let base_hits = total_db_hits(&profiled(&g, &base_q));

        let variants = [
            format!("MATCH (a:A WHERE a.v > {k}) RETURN a.id AS id"),
            format!("MATCH (a:A) WHERE {k} < a.v RETURN a.id AS id"),
            format!("MATCH (a:A) WHERE (a.v > {k} OR false) RETURN a.id AS id"),
            format!("MATCH (a:A) WHERE (a.v > {k} AND true) RETURN a.id AS id"),
        ];
        for q in &variants {
            let res = exec_cypher(&g, q);
            prop_assert!(same_rows(&base, &res), "mismatch for {}", q);
            let hits = total_db_hits(&profiled(&g, q));
            prop_assert!(
                hits <= base_hits.saturating_mul(3).saturating_add(16),
                "db_hits cliff for {}: {} vs base {}",
                q,
                hits,
                base_hits
            );
        }

        let params = BTreeMap::from([("k".to_string(), Value::Int(k))]);
        let param_q = "MATCH (a:A) WHERE a.v > $k RETURN a.id AS id";
        let param_res = try_exec_cypher_params(&g, param_q, &params).unwrap();
        prop_assert!(same_rows(&base, &param_res), "param mismatch for k={}", k);
        let param_hits = total_db_hits(&profiled_params(&g, param_q, &params));
        prop_assert!(
            param_hits <= base_hits.saturating_mul(3).saturating_add(16),
            "param db_hits cliff: {} vs base {}",
            param_hits,
            base_hits
        );

        // 2. Reversed pattern direction.
        let fwd = exec_cypher(&g, "MATCH (a:A)-[r:R]->(b:B) RETURN a.id AS a, b.id AS b");
        let rev = exec_cypher(&g, "MATCH (b:B)<-[r:R]-(a:A) RETURN a.id AS a, b.id AS b");
        prop_assert!(same_rows(&fwd, &rev), "reversed pattern direction mismatch");

        // 3. OPTIONAL MATCH ... IS NULL vs NOT EXISTS { ... }.
        let opt_anti = exec_cypher(
            &g,
            "MATCH (a:A) OPTIONAL MATCH (a)-[:R]->(b:B) WITH a, b WHERE b IS NULL RETURN a.id AS id",
        );
        let not_exists = exec_cypher(
            &g,
            "MATCH (a:A) WHERE NOT EXISTS { MATCH (a)-[:R]->(:B) } RETURN a.id AS id",
        );
        prop_assert!(
            same_rows(&opt_anti, &not_exists),
            "OPTIONAL MATCH IS NULL vs NOT EXISTS mismatch"
        );

        // 4. 2-hop fixed-endpoint reversal parity.
        let two_fwd = exec_cypher(
            &g,
            "MATCH (a:A {id: 0})-[:R]->(m)-[:R]->(b:A {id: 1}) RETURN count(m) AS c",
        );
        let two_rev = exec_cypher(
            &g,
            "MATCH (b:A {id: 1})<-[:R]-(m)<-[:R]-(a:A {id: 0}) RETURN count(m) AS c",
        );
        prop_assert!(same_rows(&two_fwd, &two_rev), "2-hop reversal mismatch");

        // 5. Pass-through WITH ... WHERE parity.
        let direct = exec_cypher(
            &g,
            &format!("MATCH (a:A)-[:R]->(b:B) WHERE b.v = {k} RETURN a.id AS id"),
        );
        let via_with = exec_cypher(
            &g,
            &format!("MATCH (a:A)-[:R]->(b:B) WITH a, b WHERE b.v = {k} RETURN a.id AS id"),
        );
        prop_assert!(same_rows(&direct, &via_with), "pass-through WITH mismatch");
    }

    #[test]
    fn dijkstra_matches_bellman_ford_oracle_on_weighted_multigraphs(
        spec in arb_graph(),
        target_idx in 0usize..5,
    ) {
        let target = target_idx % spec.nodes.len();
        let (g, _) = materialize(&spec);
        let oracle = bellman_ford_r(&spec, 0, target);
        let q = format!(
            "MATCH (s:A {{id: 0}}), (e {{id: {target}}}) \
             CALL apoc.algo.dijkstra(s, e, 'R>', 'w') YIELD path, weight \
             RETURN weight, length(path) AS hops"
        );
        let res = exec_cypher(&g, &q);
        match oracle {
            None => {
                prop_assert!(
                    res.rows.is_empty(),
                    "dijkstra found path where Bellman-Ford found none: {:?}",
                    res.rows
                );
            }
            Some(expected_w) => {
                prop_assert_eq!(
                    res.rows.len(),
                    1,
                    "expected 1 dijkstra row for reachable target {}",
                    target
                );
                let Value::Float(actual_w) = res.rows[0][0] else {
                    prop_assert!(false, "expected Float weight, got {:?}", res.rows[0][0]);
                    unreachable!();
                };
                prop_assert!(
                    (actual_w - expected_w).abs() < 1e-9,
                    "dijkstra weight {} != Bellman-Ford {}",
                    actual_w,
                    expected_w
                );
            }
        }
    }

    #[test]
    fn shortest_anchor_reversal_parity(spec in arb_graph()) {
        let (g, _) = materialize(&spec);
        let fwd = exec_cypher(
            &g,
            "MATCH p = ANY SHORTEST (a:A {id: 0})-[:R*1..4]->(b:A {id: 1}) RETURN length(p) AS len",
        );
        let rev = exec_cypher(
            &g,
            "MATCH p = ANY SHORTEST (b:A {id: 1})<-[:R*1..4]-(a:A {id: 0}) RETURN length(p) AS len",
        );
        prop_assert!(same_rows(&fwd, &rev), "ANY SHORTEST anchor reversal mismatch");
    }
}
