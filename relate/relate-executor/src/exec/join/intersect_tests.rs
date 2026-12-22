//! Differential parity, edge-case, write-overlay, and PROFILE `db_hits` tests
//! for composable WCOJ multi-way CSR `Intersect` (ADR-0749).

use std::cell::RefCell;
use std::collections::BTreeMap;

use relate_core::Value;

use super::intersect::{take_wcoj_engagements, with_wcoj_disabled};
use crate::exec::test_support::{exec_cypher, profiled, same_rows, try_exec_cypher_params};
use crate::graph::Graph;
use crate::overlay::{ExecGraph, WriteScratch};

fn assert_wcoj_parity(g: &Graph, query: &str) {
    let _ = take_wcoj_engagements();
    let wcoj = exec_cypher(g, query);
    assert!(
        take_wcoj_engagements() >= 1,
        "expected WcojIntersect to engage for: {query}"
    );
    let baseline = with_wcoj_disabled(|| exec_cypher(g, query));
    assert!(
        same_rows(&wcoj, &baseline),
        "WCOJ parity mismatch for `{query}`:\nwcoj={:?}\nbaseline={:?}",
        wcoj.rows,
        baseline.rows
    );
}

fn assert_wcoj_parity_params(g: &Graph, query: &str, params: &BTreeMap<String, Value>) {
    let _ = take_wcoj_engagements();
    let wcoj = try_exec_cypher_params(g, query, params).unwrap();
    assert!(
        take_wcoj_engagements() >= 1,
        "expected WcojIntersect to engage for parameterized: {query}"
    );
    let baseline = with_wcoj_disabled(|| try_exec_cypher_params(g, query, params).unwrap());
    assert!(
        same_rows(&wcoj, &baseline),
        "WCOJ parameterized parity mismatch for `{query}`:\nwcoj={:?}\nbaseline={:?}",
        wcoj.rows,
        baseline.rows
    );
}

/// Build a rich cyclic graph containing triangles, 4-cycles, diamonds, a 4-clique (K4),
/// mixed relationship types, node labels, and node properties.
fn build_cyclic_graph() -> Graph {
    let g = Graph::default();
    g.begin_write().unwrap();

    let mut nodes = Vec::new();
    for i in 0..8i64 {
        let group = if i % 2 == 0 { "even" } else { "odd" };
        let id = g
            .create_node(
                vec!["Person".into()],
                BTreeMap::from([
                    ("id".into(), Value::Int(i)),
                    ("age".into(), Value::Int(20 + i * 5)),
                    ("group".into(), Value::String(group.into())),
                    ("active".into(), Value::Bool(i < 6)),
                ]),
            )
            .unwrap();
        nodes.push(id);
    }

    // K4 on nodes 0, 1, 2, 3 (directed from lower to higher + cycle back 2->0, 3->0)
    let knows_edges = [
        (0, 1),
        (0, 2),
        (0, 3),
        (1, 2),
        (1, 3),
        (2, 3),
        (2, 0),
        (3, 0),
        // 4-cycle on 3 -> 4 -> 5 -> 6 -> 3 and diamond 4 -> 6
        (3, 4),
        (4, 5),
        (5, 6),
        (6, 3),
        (4, 6),
        // Extra triangle 5 -> 7 -> 6 -> 5
        (5, 7),
        (7, 6),
        (6, 5),
    ];
    for (u, v) in knows_edges {
        g.create_rel(nodes[u], nodes[v], "KNOWS".into(), BTreeMap::new())
            .unwrap();
    }

    // Mixed relationship types T1, T2, T3 forming triangles and squares
    for (u, v, ty) in [
        (0, 1, "T1"),
        (1, 2, "T2"),
        (0, 2, "T3"),
        (2, 3, "T1"),
        (3, 4, "T2"),
        (2, 4, "T3"),
        (0, 4, "T1"),
        (4, 5, "T3"),
        (1, 5, "T4"),
    ] {
        g.create_rel(nodes[u], nodes[v], ty.into(), BTreeMap::new())
            .unwrap();
    }

    g.commit_write();
    g
}

#[test]
fn triangles_directed_undirected_comma_and_mixed_types_parity() {
    let g = build_cyclic_graph();

    let queries = [
        // Directed single-path triangle
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) RETURN count(c)",
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) RETURN a.id, b.id, c.id",
        // Undirected triangle
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person)-[:KNOWS]-(a) RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person)-[:KNOWS]-(a) RETURN a.id, b.id, c.id",
        // Comma-separated triangle
        "MATCH (a:Person)-[:KNOWS]->(b:Person), (b)-[:KNOWS]->(c:Person), (a)-[:KNOWS]->(c) RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]->(b:Person), (b)-[:KNOWS]->(c:Person), (a)-[:KNOWS]->(c) RETURN count(c)",
        "MATCH (a:Person)-[:KNOWS]->(b:Person), (b)-[:KNOWS]->(c:Person), (a)-[:KNOWS]->(c) RETURN a.id, b.id, c.id",
        // Mixed relationship types
        "MATCH (a)-[:T1]->(b)-[:T2]->(c)<-[:T3]-(a) RETURN count(*)",
        "MATCH (a)-[:T1]->(b)-[:T2]->(c)<-[:T3]-(a) RETURN a.id, b.id, c.id",
    ];

    for q in queries {
        assert_wcoj_parity(&g, q);
    }
}

#[test]
fn four_cycles_diamonds_cliques_and_lsqb_q2_parity() {
    let g = build_cyclic_graph();

    let queries = [
        // 4-cycle / square
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person), (a)-[:KNOWS]->(d:Person)-[:KNOWS]->(c) RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person), (a)-[:KNOWS]->(d:Person)-[:KNOWS]->(c) RETURN a.id, b.id, c.id, d.id",
        // Diamond (5 edges)
        "MATCH (a)-[:KNOWS]->(b), (a)-[:KNOWS]->(c), (b)-[:KNOWS]->(c), (b)-[:KNOWS]->(d), (c)-[:KNOWS]->(d) RETURN count(*)",
        "MATCH (a)-[:KNOWS]->(b), (a)-[:KNOWS]->(c), (b)-[:KNOWS]->(c), (b)-[:KNOWS]->(d), (c)-[:KNOWS]->(d) RETURN a.id, b.id, c.id, d.id",
        // 4-clique (K4, 6 edges)
        "MATCH (a)-[:KNOWS]->(b), (a)-[:KNOWS]->(c), (a)-[:KNOWS]->(d), (b)-[:KNOWS]->(c), (b)-[:KNOWS]->(d), (c)-[:KNOWS]->(d) RETURN count(*)",
        "MATCH (a)-[:KNOWS]->(b), (a)-[:KNOWS]->(c), (a)-[:KNOWS]->(d), (b)-[:KNOWS]->(c), (b)-[:KNOWS]->(d), (c)-[:KNOWS]->(d) RETURN a.id, b.id, c.id, d.id",
    ];

    for q in queries {
        assert_wcoj_parity(&g, q);
    }

    // LSQB Q2 shape: (p1)-[:KNOWS]-(p2), (m)-[:HAS_CREATOR]->(p1), (c)-[:HAS_CREATOR]->(p2), (c)-[:REPLY_OF]->(m)
    let lsqb = Graph::default();
    lsqb.begin_write().unwrap();
    let p1 = lsqb
        .create_node(
            vec!["Person".into()],
            BTreeMap::from([("id".into(), Value::Int(1))]),
        )
        .unwrap();
    let p2 = lsqb
        .create_node(
            vec!["Person".into()],
            BTreeMap::from([("id".into(), Value::Int(2))]),
        )
        .unwrap();
    let p3 = lsqb
        .create_node(
            vec!["Person".into()],
            BTreeMap::from([("id".into(), Value::Int(3))]),
        )
        .unwrap();
    let m1 = lsqb
        .create_node(
            vec!["Message".into()],
            BTreeMap::from([("id".into(), Value::Int(10))]),
        )
        .unwrap();
    let c1 = lsqb
        .create_node(
            vec!["Comment".into()],
            BTreeMap::from([("id".into(), Value::Int(20))]),
        )
        .unwrap();
    let c2 = lsqb
        .create_node(
            vec!["Comment".into()],
            BTreeMap::from([("id".into(), Value::Int(21))]),
        )
        .unwrap();
    lsqb.create_rel(p1, p2, "KNOWS".into(), BTreeMap::new())
        .unwrap();
    lsqb.create_rel(p2, p3, "KNOWS".into(), BTreeMap::new())
        .unwrap();
    lsqb.create_rel(m1, p1, "HAS_CREATOR".into(), BTreeMap::new())
        .unwrap();
    lsqb.create_rel(c1, p2, "HAS_CREATOR".into(), BTreeMap::new())
        .unwrap();
    lsqb.create_rel(c2, p3, "HAS_CREATOR".into(), BTreeMap::new())
        .unwrap();
    lsqb.create_rel(c1, m1, "REPLY_OF".into(), BTreeMap::new())
        .unwrap();
    lsqb.create_rel(c2, m1, "REPLY_OF".into(), BTreeMap::new())
        .unwrap();
    lsqb.commit_write();

    assert_wcoj_parity(
        &lsqb,
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person), \
               (m:Message)-[:HAS_CREATOR]->(p1), \
               (c:Comment)-[:HAS_CREATOR]->(p2), \
               (c)-[:REPLY_OF]->(m) \
         RETURN count(*)",
    );
    assert_wcoj_parity(
        &lsqb,
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person), \
               (m:Message)-[:HAS_CREATOR]->(p1), \
               (c:Comment)-[:HAS_CREATOR]->(p2), \
               (c)-[:REPLY_OF]->(m) \
         RETURN p1.id, p2.id, m.id, c.id",
    );
}

#[test]
fn parallel_edges_and_self_loops_different_vs_repeatable_elements() {
    let g = Graph::default();
    g.begin_write().unwrap();

    let n0 = g
        .create_node(
            vec!["N".into()],
            BTreeMap::from([("id".into(), Value::Int(0))]),
        )
        .unwrap();
    let n1 = g
        .create_node(
            vec!["N".into()],
            BTreeMap::from([("id".into(), Value::Int(1))]),
        )
        .unwrap();
    let n2 = g
        .create_node(
            vec!["N".into()],
            BTreeMap::from([("id".into(), Value::Int(2))]),
        )
        .unwrap();

    // Parallel edges between (n0, n1) x2, (n1, n2) x3, (n2, n0) x2
    for _ in 0..2 {
        g.create_rel(n0, n1, "R".into(), BTreeMap::new()).unwrap();
    }
    for _ in 0..3 {
        g.create_rel(n1, n2, "R".into(), BTreeMap::new()).unwrap();
    }
    for _ in 0..2 {
        g.create_rel(n2, n0, "R".into(), BTreeMap::new()).unwrap();
    }
    // Self-loops on n0 x2 and n1 x1
    g.create_rel(n0, n0, "R".into(), BTreeMap::new()).unwrap();
    g.create_rel(n0, n0, "R".into(), BTreeMap::new()).unwrap();
    g.create_rel(n1, n1, "R".into(), BTreeMap::new()).unwrap();
    g.commit_write();

    let queries = [
        // Default DIFFERENT RELATIONSHIPS (directed and undirected)
        "MATCH (a:N)-[:R]->(b:N)-[:R]->(c:N)-[:R]->(a) RETURN count(*)",
        "MATCH (a:N)-[:R]->(b:N)-[:R]->(c:N)-[:R]->(a) RETURN a.id, b.id, c.id",
        "MATCH (a:N)-[:R]-(b:N)-[:R]-(c:N)-[:R]-(a) RETURN count(*)",
        "MATCH (a:N)-[:R]-(b:N)-[:R]-(c:N)-[:R]-(a) RETURN a.id, b.id, c.id",
        // REPEATABLE ELEMENTS (directed and undirected)
        "MATCH REPEATABLE ELEMENTS (a:N)-[:R]->(b:N)-[:R]->(c:N)-[:R]->(a) RETURN count(*)",
        "MATCH REPEATABLE ELEMENTS (a:N)-[:R]->(b:N)-[:R]->(c:N)-[:R]->(a) RETURN a.id, b.id, c.id",
        "MATCH REPEATABLE ELEMENTS (a:N)-[:R]-(b:N)-[:R]-(c:N)-[:R]-(a) RETURN count(*)",
        // Explicit self-loop inside a triangle pattern
        "MATCH (a:N)-[:R]->(a), (a)-[:R]->(b:N), (b)-[:R]->(c:N), (c)-[:R]->(a) RETURN count(*)",
        "MATCH REPEATABLE ELEMENTS (a:N)-[:R]->(a), (a)-[:R]->(b:N), (b)-[:R]->(c:N), (c)-[:R]->(a) RETURN count(*)",
    ];

    for q in queries {
        assert_wcoj_parity(&g, q);
    }
}

#[test]
fn node_bytecode_predicates_params_limit_and_grouped_agg_parity() {
    let g = build_cyclic_graph();

    let queries = [
        // Inline property map
        "MATCH (a:Person {group: 'even'})-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) RETURN count(*)",
        // Clause WHERE with boolean OR/AND on multiple vertices (NodeBytecode)
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) \
         WHERE a.age >= 20 AND (b.group = 'odd' OR b.active = true) AND c.id < 6 \
         RETURN a.id, b.id, c.id",
        // Cross-node residual WHERE
        "MATCH (a:Person)-[:KNOWS]->(b:Person), (b)-[:KNOWS]->(c:Person), (a)-[:KNOWS]->(c) \
         WHERE a.id < b.id AND b.id < c.id \
         RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]->(b:Person), (b)-[:KNOWS]->(c:Person), (a)-[:KNOWS]->(c) \
         WHERE a.id < b.id AND b.id < c.id \
         RETURN a.id, b.id, c.id",
        // Grouped aggregate via streaming RowFold
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) \
         RETURN a.id, count(*) AS tris",
    ];

    for q in queries {
        assert_wcoj_parity(&g, q);
    }

    // Parameterized NodeBytecode predicate
    let params = BTreeMap::from([
        ("grp".to_string(), Value::String("even".into())),
        ("min_age".to_string(), Value::Int(25)),
    ]);
    assert_wcoj_parity_params(
        &g,
        "MATCH (a:Person)-[:KNOWS]->(b:Person), (b)-[:KNOWS]->(c:Person), (a)-[:KNOWS]->(c) \
         WHERE a.group = $grp AND c.age >= $min_age \
         RETURN a.id, b.id, c.id",
        &params,
    );

    // LIMIT early halt: exact row count and every emitted row belongs to the full result set.
    let _ = take_wcoj_engagements();
    let limited = exec_cypher(
        &g,
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) \
         RETURN a.id, b.id, c.id LIMIT 3",
    );
    assert!(take_wcoj_engagements() >= 1);
    assert_eq!(limited.rows.len(), 3);
    let full = with_wcoj_disabled(|| {
        exec_cypher(
            &g,
            "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) \
             RETURN a.id, b.id, c.id",
        )
    });
    for row in &limited.rows {
        assert!(
            full.rows.contains(row),
            "limited row {row:?} not in full result set"
        );
    }
}

#[test]
fn uncommitted_write_overlay_add_and_delete_parity() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let n0 = g
        .create_node(
            vec!["P".into()],
            BTreeMap::from([("id".into(), Value::Int(0))]),
        )
        .unwrap();
    let n1 = g
        .create_node(
            vec!["P".into()],
            BTreeMap::from([("id".into(), Value::Int(1))]),
        )
        .unwrap();
    let n2 = g
        .create_node(
            vec!["P".into()],
            BTreeMap::from([("id".into(), Value::Int(2))]),
        )
        .unwrap();
    let n3 = g
        .create_node(
            vec!["P".into()],
            BTreeMap::from([("id".into(), Value::Int(3))]),
        )
        .unwrap();
    // Committed triangle: 0->1->2->0, plus open path 0->1->3
    g.create_rel(n0, n1, "KNOWS".into(), BTreeMap::new())
        .unwrap();
    let r_1_2 = g
        .create_rel(n1, n2, "KNOWS".into(), BTreeMap::new())
        .unwrap();
    g.create_rel(n2, n0, "KNOWS".into(), BTreeMap::new())
        .unwrap();
    g.create_rel(n1, n3, "KNOWS".into(), BTreeMap::new())
        .unwrap();
    g.commit_write();

    // Open uncommitted write scratch: delete 1->2 (destroying triangle 0-1-2) and
    // add 3->0 (creating triangle 0-1-3).
    let scratch = RefCell::new(WriteScratch::new(
        ExecGraph::read(&g).snapshot_ts(),
        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1000)),
        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1000)),
    ));
    let view = ExecGraph::write(&g, &scratch);
    view.delete_rel(r_1_2);
    view.create_rel(n3, n0, "KNOWS".into(), BTreeMap::new())
        .unwrap();

    let query_str =
        "MATCH (a:P)-[:KNOWS]->(b:P)-[:KNOWS]->(c:P)-[:KNOWS]->(a) RETURN a.id, b.id, c.id";
    let parsed = relate_front::parse_and_lower(query_str).unwrap();
    let plan = relate_planner::plan(parsed, &mut |_| false).unwrap();
    let params = BTreeMap::new();
    let req = crate::exec::ExecRequest::new(&plan, &params, query_str);

    let _ = take_wcoj_engagements();
    let wcoj = crate::exec::execute(&view, &req).unwrap();
    assert!(take_wcoj_engagements() >= 1);
    let baseline = with_wcoj_disabled(|| crate::exec::execute(&view, &req).unwrap());
    assert!(
        same_rows(&wcoj, &baseline),
        "overlay parity mismatch:\nwcoj={:?}\nbaseline={:?}",
        wcoj.rows,
        baseline.rows
    );
    // Exactly 3 rotations of triangle (0, 1, 3), none containing deleted edge 1->2.
    assert_eq!(wcoj.rows.len(), 3);
}

#[test]
fn profile_db_hits_skewed_hub_triangle_is_dramatically_lower_than_nested_loop() {
    // Skewed hub-triangle graph:
    // - 1 hub node (id=0) connected to 500 leaf nodes (id=1..=500)
    // - Only 5 small triangles among leaves 1..=10 (hub -> i -> i+1 -> hub)
    let g = Graph::default();
    g.begin_write().unwrap();

    let hub = g
        .create_node(
            vec!["Hub".into(), "Person".into()],
            BTreeMap::from([("id".into(), Value::Int(0))]),
        )
        .unwrap();
    let mut leaves = Vec::with_capacity(500);
    for i in 1..=500i64 {
        let leaf = g
            .create_node(
                vec!["Person".into()],
                BTreeMap::from([("id".into(), Value::Int(i))]),
            )
            .unwrap();
        g.create_rel(hub, leaf, "KNOWS".into(), BTreeMap::new())
            .unwrap();
        leaves.push(leaf);
    }
    // 5 triangles closing back to hub
    for i in 0..5 {
        g.create_rel(leaves[i], leaves[i + 1], "KNOWS".into(), BTreeMap::new())
            .unwrap();
        g.create_rel(leaves[i + 1], hub, "KNOWS".into(), BTreeMap::new())
            .unwrap();
    }
    // Give each of the remaining 490 leaves 2 outgoing edges to other leaves that do NOT close to hub
    for i in 10..498 {
        g.create_rel(leaves[i], leaves[i + 1], "KNOWS".into(), BTreeMap::new())
            .unwrap();
        g.create_rel(leaves[i], leaves[i + 2], "KNOWS".into(), BTreeMap::new())
            .unwrap();
    }
    g.commit_write();

    let query = "MATCH (h:Hub)-[:KNOWS]->(b:Person), \
                       (b)-[:KNOWS]->(c:Person), \
                       (c)-[:KNOWS]->(h) \
                 RETURN count(*) AS tris";

    let _ = take_wcoj_engagements();
    let wcoj_res = exec_cypher(&g, query);
    assert!(take_wcoj_engagements() >= 1, "WCOJ must engage");
    let base_res = with_wcoj_disabled(|| exec_cypher(&g, query));
    assert_eq!(wcoj_res.rows, base_res.rows);
    assert_eq!(wcoj_res.rows, vec![vec![Value::Int(5)]]);

    let wcoj_prof = profiled(&g, query);
    let base_prof = with_wcoj_disabled(|| profiled(&g, query));

    let wcoj_hits: u64 = wcoj_prof.iter().map(|r| r.reads.total()).sum();
    let base_hits: u64 = base_prof.iter().map(|r| r.reads.total()).sum();
    assert!(
        wcoj_hits < base_hits,
        "WCOJ db_hits ({wcoj_hits}) must be lower than baseline ({base_hits})"
    );
}

#[test]
fn rel_type_expressions_disjunction_engages_and_conjunction_declines_with_parity() {
    let g = build_cyclic_graph();

    // Disjunction `[:T1|T2|T3]` is a complete filter: WCOJ engages and matches walker.
    assert_wcoj_parity(
        &g,
        "MATCH (a)-[:T1|T2]->(b)-[:T1|T2]->(c)<-[:T3|T1]-(a) RETURN count(*)",
    );
    assert_wcoj_parity(
        &g,
        "MATCH (a)-[:T1|T2]->(b)-[:T1|T2]->(c)<-[:T3|T1]-(a) RETURN a.id, b.id, c.id",
    );

    // Conjunction `[:T1&T2]` is NOT a complete filter: WCOJ must decline and match
    // walker (0 rows, since no single relationship has two distinct types).
    let conj_q = "MATCH (a)-[:T1&T2]->(b)-[:T2]->(c)<-[:T3]-(a) RETURN a.id, b.id, c.id";
    let _ = take_wcoj_engagements();
    let res = exec_cypher(&g, conj_q);
    assert_eq!(
        take_wcoj_engagements(),
        0,
        "WCOJ must decline conjunctive rel-type expression `[:T1&T2]`"
    );
    let baseline = with_wcoj_disabled(|| exec_cypher(&g, conj_q));
    assert!(same_rows(&res, &baseline));
    assert!(res.rows.is_empty());
}

#[test]
fn leading_const_with_pokec_q35_verbatim_engages_wcoj_with_walker_parity() {
    use crate::metrics::KernelRung;

    let g = Graph::default();
    g.begin_write().unwrap();
    let target_region = "kosicky kraj, roznava";
    let mut users = Vec::new();
    for i in 0..6i64 {
        let region = if i < 4 { target_region } else { "other" };
        let id = g
            .create_node(
                vec!["User".into()],
                BTreeMap::from([
                    ("id".into(), Value::Int(i)),
                    ("region".into(), Value::String(region.into())),
                ]),
            )
            .unwrap();
        users.push(id);
    }
    // Two directed triangles in target_region: (0->1->2->0) and (0->2->3->0),
    // plus an edge into the "other" region (3->4->5->3) that must be excluded.
    for (u, v) in [
        (0, 1),
        (1, 2),
        (2, 0),
        (0, 2),
        (2, 3),
        (3, 0),
        (3, 4),
        (4, 5),
        (5, 3),
    ] {
        g.create_rel(users[u], users[v], "KNOWS".into(), BTreeMap::new())
            .unwrap();
    }
    g.commit_write();

    let query = r#"WITH "kosicky kraj, roznava" AS r
        MATCH (a:User {region: r})-[:KNOWS]->(b:User {region: r})-[:KNOWS]->(c:User {region: r})-[:KNOWS]->(a)
        RETURN count(*) AS closed_walks"#;

    assert_wcoj_parity(&g, query);
    let res = exec_cypher(&g, query);
    assert_eq!(res.rows, vec![vec![Value::Int(6)]]);

    let records = profiled(&g, query);
    assert!(
        !records
            .iter()
            .any(|r| matches!(r.kernel, Some(KernelRung::Walker))),
        "Pokec Q35 verbatim must not fall back to Walker"
    );
}

#[test]
fn wcoj_cross_vertex_predicates_parity_and_profile_perturbations() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let mut nodes = Vec::new();
    for i in 0..12i64 {
        let mut props = BTreeMap::new();
        if i != 10 {
            // Mix Int and Float on one node to exercise cross-kind binary_pure fallback.
            if i == 11 {
                props.insert("id".into(), Value::Float(11.0));
            } else {
                props.insert("id".into(), Value::Int(i));
            }
            props.insert("name".into(), Value::String(format!("n{i:02}").into()));
        }
        nodes.push(g.create_node(vec!["N".into()], props).unwrap());
    }
    // Undirected-style symmetric clique among 0..8 plus edges to 10 (missing id) and 11 (float id).
    for u in 0..nodes.len() {
        for v in (u + 1)..nodes.len() {
            if (u < 8 && v < 8) || (u < 4 && v >= 10) || (u == 10 && v == 11) {
                g.create_rel(nodes[u], nodes[v], "E".into(), BTreeMap::new())
                    .unwrap();
                g.create_rel(nodes[v], nodes[u], "E".into(), BTreeMap::new())
                    .unwrap();
            }
        }
    }
    g.commit_write();

    let base = "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) \
                WHERE a.id < b.id AND b.id < c.id RETURN count(*) AS triangles";
    let mirrored = "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) \
                    WHERE b.id > a.id AND c.id > b.id RETURN count(*) AS triangles";
    let by_internal_id = "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) \
                          WHERE id(a) < id(b) AND id(b) < id(c) RETURN count(*) AS triangles";
    let by_string = "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) \
                     WHERE a.name < b.name AND b.name < c.name RETURN count(*) AS triangles";
    let node_neq = "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) \
                    WHERE a <> b AND b <> c AND a <> c RETURN count(*) AS triangles";
    // Non-comparison binary predicates (STARTS WITH, CONTAINS, etc.) must decline
    // cleanly to residual_conjuncts without panicking.
    let non_cmp = "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) \
                   WHERE a.name STARTS WITH b.name RETURN count(*) AS triangles";

    let base_res = exec_cypher(&g, base);
    let mirrored_res = exec_cypher(&g, mirrored);
    assert_eq!(base_res.rows, mirrored_res.rows);

    for q in [base, mirrored, by_internal_id, by_string, node_neq, non_cmp] {
        assert_wcoj_parity(&g, q);
        let records = profiled(&g, q);
        assert!(
            !records
                .iter()
                .any(|r| matches!(r.kernel, Some(crate::KernelRung::Walker))),
            "cross-vertex WCOJ query fell back to Walker: {q}"
        );
    }
}

#[test]
fn wcoj_cross_vertex_predicates_respect_uncommitted_overlay() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let n0 = g
        .create_node(
            vec!["N".into()],
            BTreeMap::from([("id".into(), Value::Int(1))]),
        )
        .unwrap();
    let n1 = g
        .create_node(
            vec!["N".into()],
            BTreeMap::from([("id".into(), Value::Int(2))]),
        )
        .unwrap();
    let n2 = g
        .create_node(
            vec!["N".into()],
            BTreeMap::from([("id".into(), Value::Int(3))]),
        )
        .unwrap();
    for (u, v) in [(n0, n1), (n1, n2), (n0, n2)] {
        g.create_rel(u, v, "E".into(), BTreeMap::new()).unwrap();
    }
    g.commit_write();

    let scratch = RefCell::new(WriteScratch::new(
        ExecGraph::read(&g).snapshot_ts(),
        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1000)),
        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1000)),
    ));
    let view = ExecGraph::write(&g, &scratch);
    // Flip n1's id above n2 in uncommitted scratch so a.id < b.id < c.id no longer holds.
    let _ = crate::exec::test_support::exec_cypher_on(&view, "MATCH (n:N {id: 2}) SET n.id = 10");

    let query_str = "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) \
                     WHERE a.id < b.id AND b.id < c.id RETURN count(*) AS triangles";
    let parsed = relate_front::parse_and_lower(query_str).unwrap();
    let plan = relate_planner::plan_with_tokens(
        parsed,
        &mut |_| false,
        &relate_planner::NoPatternStats,
        &g,
    )
    .unwrap();
    let params = BTreeMap::new();
    let req = crate::exec::ExecRequest::new(&plan, &params, query_str);

    let _ = take_wcoj_engagements();
    let wcoj = crate::exec::execute(&view, &req).unwrap();
    assert!(take_wcoj_engagements() >= 1);
    let baseline = with_wcoj_disabled(|| crate::exec::execute(&view, &req).unwrap());
    assert_eq!(wcoj.rows, baseline.rows);
    assert_eq!(wcoj.rows, vec![vec![Value::Int(0)]]);
}

#[test]
fn wcoj_grouped_count_fold_root_and_deeper_levels_parity_and_profile() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let mut nodes = Vec::new();
    for i in 0..14i64 {
        let mut props = BTreeMap::new();
        props.insert("id".into(), Value::Int(i));
        // Non-unique property to verify multi-node group merging in CountedGroups.
        props.insert("bucket".into(), Value::Int(i % 3));
        nodes.push(g.create_node(vec!["N".into()], props).unwrap());
    }
    // Dense symmetric graph on 0..10 plus smaller cliques on 10..14.
    for u in 0..10 {
        for v in (u + 1)..10 {
            if (u + v) % 3 != 0 || u < 5 {
                g.create_rel(nodes[u], nodes[v], "E".into(), BTreeMap::new())
                    .unwrap();
                g.create_rel(nodes[v], nodes[u], "E".into(), BTreeMap::new())
                    .unwrap();
            }
        }
    }
    for (u, v) in [(10, 11), (11, 12), (10, 12), (12, 13), (11, 13)] {
        g.create_rel(nodes[u], nodes[v], "E".into(), BTreeMap::new())
            .unwrap();
        g.create_rel(nodes[v], nodes[u], "E".into(), BTreeMap::new())
            .unwrap();
    }
    g.commit_write();

    for q in [
        // SNAP q12 verbatim shape: root-level grouped count + ORDER BY + LIMIT.
        "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) WHERE b.id < c.id \
         RETURN a.id AS id, count(*) AS triangles ORDER BY triangles DESC, id LIMIT 5",
        // Deeper-level grouping (b.id and c.id) + SKIP + LIMIT.
        "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) WHERE b.id < c.id \
         RETURN b.id AS id, count(*) AS triangles ORDER BY triangles DESC, id SKIP 1 LIMIT 4",
        "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) WHERE b.id < c.id \
         RETURN c.id AS id, count(*) AS triangles ORDER BY triangles DESC, id LIMIT 4",
        // Non-unique property grouping (multiple nodes share the same bucket).
        "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) WHERE a.id < b.id AND b.id < c.id \
         RETURN a.bucket AS bucket, count(*) AS triangles ORDER BY bucket",
        // Internal id() grouping + count(c) variant.
        "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) WHERE b.id < c.id \
         RETURN id(a) AS nid, count(c) AS triangles ORDER BY triangles DESC, nid LIMIT 5",
        // Zero-match grouped query returns 0 rows.
        "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) WHERE a.id > 1000 \
         RETURN a.id AS id, count(*) AS triangles ORDER BY triangles DESC LIMIT 5",
    ] {
        assert_wcoj_parity(&g, q);
        let records = profiled(&g, q);
        assert!(
            !records
                .iter()
                .any(|r| matches!(r.kernel, Some(crate::KernelRung::Walker))),
            "grouped WCOJ query fell back to Walker: {q}"
        );
    }
}
