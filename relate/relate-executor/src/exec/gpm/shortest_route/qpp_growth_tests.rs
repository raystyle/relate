//! Conformance and error-parity tests for 1-hop QPP boolean-property `WHERE`
//! predicates routed under [`Growth::Forward`](crate::shortest::Growth::Forward).

use std::collections::BTreeMap;

use crate::exec::test_support::{exec_autocommit, try_exec_cypher_params};
use crate::graph::Graph;

use super::fixtures::{declines, parity};

#[test]
fn qpp_where_boolean_property_predicates_engage_route_and_match_gpm() {
    let g = Graph::default();
    exec_autocommit(
        &g,
        "CREATE (n0:N {id: 0, bad: false, ok: true}),
                (n1:N {id: 1, bad: true,  ok: false}),
                (n2:N {id: 2, bad: false, ok: true}),
                (n3:N {id: 3, bad: false, ok: true}),
                (n4:N {id: 4, ok: true}),
                (n5:N {id: 5, bad: false, ok: true}),
                (n0)-[:R]->(n1)-[:R]->(n5),
                (n0)-[:R]->(n2)-[:R]->(n3)-[:R]->(n5),
                (n0)-[:R]->(n4)-[:R]->(n5)",
    )
    .unwrap();

    for sel in ["SHORTEST 1", "ANY SHORTEST", "ANY", "ALL SHORTEST"] {
        for q in [
            format!("MATCH p = {sel} (a:N {{id: 0}}) ((x:N)-[:R]->(y:N) WHERE NOT x.bad)+ (b:N {{id: 5}}) RETURN length(p)"),
            format!("MATCH p = {sel} (a:N {{id: 0}}) ((x:N)-[:R]->(y:N) WHERE x.ok)+ (b:N {{id: 5}}) RETURN length(p)"),
            format!("MATCH p = {sel} (a:N {{id: 0}}) ((x:N)-[:R]->(y:N) WHERE NOT x.bad AND NOT y.bad)+ (b:N {{id: 5}}) RETURN length(p)"),
            format!("MATCH p = {sel} (a:N {{id: 0}}) ((x:N)-[:R]->(y:N) WHERE NOT y.bad)+ (b:N {{id: 5}}) RETURN length(p)"),
            format!("MATCH p = {sel} (a:N {{id: 0}}) ((x:N)-[:R]->(y:N) WHERE x.bad IS NULL OR NOT x.bad)+ (b:N {{id: 5}}) RETURN length(p)"),
            // Unbound start + bound end exercises the Growth::Forward anchor guard.
            format!("MATCH p = {sel} (a:N) ((x:N)-[:R]->(y:N) WHERE NOT x.bad)+ (b:N {{id: 5}}) RETURN a.id, length(p)"),
        ] {
            let _ = parity(&g, &q);
        }
    }
    // `ALL SHORTEST` uses `PartitionArm::Plain` (never `ClassWalk`), so it
    // routes even when materializing the path nodes.
    let _ = parity(
        &g,
        "MATCH p = ALL SHORTEST (a:N {id: 0}) ((x:N)-[:R]->(y:N) WHERE NOT x.bad)+ (b:N {id: 5}) RETURN length(p), [n IN nodes(p) | n.id]",
    );
}

#[test]
fn growth_forward_backward_would_touch_a_corrupt_node() {
    // Unreachable-from-start node `corrupt` has non-boolean `bad: 'nope'` and
    // points directly into `end`. A backward expansion from `end` would touch
    // `corrupt` and raise; `Growth::Forward` keeps exact forward GPM error parity.
    let g = Graph::default();
    exec_autocommit(
        &g,
        "CREATE (s:Start:N {id: 0, bad: false}),
                (m:N {id: 1, bad: false}),
                (e:N {id: 2, bad: false}),
                (corrupt:N {id: 99, bad: 'nope'}),
                (s)-[:R]->(m)-[:R]->(e),
                (corrupt)-[:R]->(e)",
    )
    .unwrap();
    for q in [
        "MATCH p = SHORTEST 1 (a:Start {id: 0}) ((x:N)-[:R]->(y:N) WHERE NOT x.bad)+ (b:N {id: 2}) RETURN length(p)",
        "MATCH p = ALL SHORTEST (a:Start {id: 0}) ((x:N)-[:R]->(y:N) WHERE NOT x.bad)+ (b:N {id: 2}) RETURN length(p)",
        "MATCH p = ALL SHORTEST (a:Start {id: 0}) ((x:N)-[:R]->(y:N) WHERE NOT x.bad)+ (b:N {id: 2}) RETURN [n IN nodes(p) | n.id]",
        // Unbound :Start against single bound end: anchor must fan forward, never backward.
        "MATCH p = SHORTEST 1 (a:Start) ((x:N)-[:R]->(y:N) WHERE NOT x.bad)+ (b:N {id: 2}) RETURN a.id, length(p)",
    ] {
        let _ = parity(&g, q);
    }
    // Path-materializing counted selectors decline under `Growth::Forward`
    // (avoiding unpruned `ClassWalk`) and keep exact GPM parity.
    for q in [
        "MATCH p = SHORTEST 1 (a:Start {id: 0}) ((x:N)-[:R]->(y:N) WHERE NOT x.bad)+ (b:N {id: 2}) RETURN [n IN nodes(p) | n.id]",
        "MATCH p = ANY SHORTEST (a:Start {id: 0}) ((x:N)-[:R]->(y:N) WHERE NOT x.bad)+ (b:N {id: 2}) RETURN [n IN nodes(p) | n.id]",
        "MATCH p = ANY (a:Start {id: 0}) ((x:N)-[:R]->(y:N) WHERE NOT x.bad)+ (b:N {id: 2}) RETURN [n IN nodes(p) | n.id]",
    ] {
        declines(&g, q);
    }
}

#[test]
fn growth_forward_undirected_declines_to_preserve_rel_reuse_order() {
    // On an undirected traversal, GPM rejects reusing `r1` (m -> a) before
    // evaluating `WHERE NOT y.bad`. Declining undirected can-raise QPP WHERE
    // keeps exact GPM parity without raising on `a.bad = 'oops'`.
    let g = Graph::default();
    exec_autocommit(
        &g,
        "CREATE (a:N {id: 0, bad: 'oops'}),
                (m:N {id: 1, bad: false}),
                (b:N {id: 2, bad: false}),
                (a)-[:R]->(m)-[:R]->(b)",
    )
    .unwrap();
    let q = "MATCH p = SHORTEST 1 (a:N {id: 0}) ((x:N)-[:R]-(y:N) WHERE NOT y.bad)+ (b:N {id: 2}) RETURN length(p)";
    declines(&g, q);
}

#[test]
fn growth_forward_unconstrained_tail_never_raises_on_end_node() {
    // Unconstrained tail `()` with a non-boolean `bad` on the outer end node:
    // GPM only evaluates `NOT x.bad` on the head of each hop, never on the
    // terminal end node, so `b.bad = 'not-a-bool'` must NOT raise.
    let g = Graph::default();
    exec_autocommit(
        &g,
        "CREATE (s:N {id: 0, bad: false}),
                (m:N {id: 1, bad: false}),
                (e:N {id: 2, bad: 'not-a-bool'}),
                (s)-[:R]->(m)-[:R]->(e)",
    )
    .unwrap();
    for q in [
        "MATCH p = SHORTEST 1 (a:N {id: 0}) ((x:N)-[:R]->() WHERE NOT x.bad)+ (b:N {id: 2}) RETURN length(p)",
        "MATCH p = ALL SHORTEST (a:N {id: 0}) ((x:N)-[:R]->() WHERE NOT x.bad)+ (b:N {id: 2}) RETURN length(p)",
    ] {
        let _ = parity(&g, q);
    }
}

#[test]
fn growth_forward_tail_mismatch_drops_hop_before_raising() {
    // Forward-reachable head `s` has non-boolean `bad: 'nope'` and an edge
    // into `other` (which lacks `:Zed`). GPM rejects `(y:Zed)` before running
    // `WHERE NOT x.bad`, so the hop into `other` must not raise.
    let g = Graph::default();
    exec_autocommit(
        &g,
        "CREATE (s:N {id: 0, bad: 'nope'}),
                (other:N {id: 1}),
                (s)-[:R]->(other)",
    )
    .unwrap();
    let q = "MATCH p = SHORTEST 1 (a:N {id: 0}) ((x:N)-[:R]->(y:Zed) WHERE NOT x.bad)+ (b:N {id: 1}) RETURN length(p)";
    let _ = parity(&g, q);
}

#[test]
fn growth_forward_reachable_non_boolean_raises() {
    // A reachable non-boolean node engages the route and raises the exact same
    // error as GPM (`parity` asserts both `route_runs > 0` and exact error equality).
    let g = Graph::default();
    exec_autocommit(
        &g,
        "CREATE (s:N {id: 0, bad: false}),
                (m:N {id: 1, bad: 42}),
                (e:N {id: 2, bad: false}),
                (s)-[:R]->(m)-[:R]->(e)",
    )
    .unwrap();
    let q = "MATCH p = SHORTEST 1 (a:N {id: 0}) ((x:N)-[:R]->(y:N) WHERE NOT x.bad)+ (b:N {id: 2}) RETURN length(p)";
    let _ = parity(&g, q);
    let Err(err) = try_exec_cypher_params(&g, q, &BTreeMap::new()) else {
        panic!("reachable non-boolean x.bad must raise");
    };
    assert!(err.to_string().contains("requires a boolean"), "{err}");
}

#[test]
fn growth_forward_sibling_conjunct_stays_in_edge() {
    // A routed boolean-property WHERE with a sibling `v.ok = true` keeps the
    // entire expression unsplit in `edge` (never promoting `v.ok = true` ahead
    // of `u.x AND v.ok` to prune the hop before raising).
    let g = Graph::default();
    exec_autocommit(
        &g,
        "CREATE (a:N {id: 0, x: 5}), (b:N {id: 1, ok: false}), (a)-[:R]->(b)",
    )
    .unwrap();
    let q = "MATCH p = ALL SHORTEST (a:N {id: 0}) ((u:N)-[r:R]->(v:N) WHERE (u.x AND v.ok) AND v.ok = true){1,3} (e:N {id: 1}) RETURN length(p)";
    let _ = parity(&g, q);
    let Err(err) = try_exec_cypher_params(&g, q, &BTreeMap::new()) else {
        panic!("routed QPP WHERE must not prune ahead of raising u.x AND v.ok");
    };
    assert!(err.to_string().contains("requires a boolean"), "{err}");
}

#[test]
fn growth_forward_declines_counted_multi_path_selectors() {
    // Counted multi-path and group selectors (`ANY 2`, `SHORTEST 2`,
    // `SHORTEST 2 GROUPS`) decline cleanly under `Growth::Forward` and match GPM.
    let g = Graph::default();
    exec_autocommit(
        &g,
        "CREATE (s:N {id: 0, bad: false}),
                (m1:N {id: 1, bad: false}),
                (m2:N {id: 2, bad: false}),
                (e:N {id: 3, bad: false}),
                (s)-[:R]->(m1)-[:R]->(e),
                (s)-[:R]->(m2)-[:R]->(e)",
    )
    .unwrap();
    for sel in ["ANY 2", "SHORTEST 2", "SHORTEST 2 GROUPS"] {
        let q = format!(
            "MATCH p = {sel} (a:N {{id: 0}}) ((x:N)-[:R]->(y:N) WHERE NOT x.bad)+ (b:N {{id: 3}}) RETURN length(p)"
        );
        declines(&g, &q);
    }
}
