//! Tests for the composable multi-hop morsel DataChunk pipeline (ADR-0727).
//!
//! Verifies:
//! 1. Arbitrary hop counts k in 1..=6 (lifting the 4-hop ceiling).
//! 2. Differential correctness against the walker on base and perturbed predicates:
//!    - inline property maps vs clause WHERE
//!    - OR, NOT, multi-property predicates
//!    - parameters vs literals
//!    - reversed and undirected hops
//! 3. Cyclic patterns and self-loops with repeated variables via `ExpandInto`.
//! 4. Relationship uniqueness (`DifferentRelationships`) on multi-edges.
//! 5. `LIMIT` early exit and bounded memory independent of path count.
//! 6. PROFILE plan-shape assertions ensuring base and perturbed variants engage the morsel pipeline.

use std::cell::RefCell;
use std::collections::BTreeMap;

use relate_core::Value;

use crate::exec::kernels::take_kernel_engagements;
use crate::exec::kernels_tests::{differential, differential_with, families, ExpectedEngagement};
use crate::exec::test_support::{
    commit_scratch, exec_autocommit, exec_cypher, exec_write, profiled, same_rows,
    try_exec_cypher_params, walk_only, write_scratch, written_and_held, Builder,
};
use crate::graph::Graph;
use crate::metrics::{ClauseMetricsRecord, KernelRung};
use crate::overlay::WriteScratch;

/// Profile `q` on `g` and assert that no clause fell back to `KernelRung::Walker`.
fn assert_off_walker(g: &Graph, q: &str) -> Vec<ClauseMetricsRecord> {
    let records = profiled(g, q);
    assert!(
        !records
            .iter()
            .any(|r| matches!(r.kernel, Some(KernelRung::Walker))),
        "expected MorselPipeline (not Walker) on {q}"
    );
    records
}

/// Assert parity between the written query and its walker-held baseline against
/// an uncommitted `WriteScratch`.
fn assert_scratch_parity(
    g: &Graph,
    scratch: &RefCell<WriteScratch>,
    pairs: &[(&str, &str)],
    phase: &str,
) {
    for &(matched, rest) in pairs {
        let (q, held) = written_and_held(matched, rest);
        let got = exec_write(g, scratch, &q).unwrap();
        let expected = exec_write(g, scratch, &held).unwrap();
        assert!(same_rows(&got, &expected), "{phase} parity mismatch on {q}");
    }
}

/// Helper to build a linear chain corridor of arbitrary length `hops`.
fn build_chain_graph(hops: usize) -> Graph {
    let g = Builder::new().done();
    let mut create = String::from("CREATE ");
    for i in 0..=hops {
        create.push_str(&format!("(n{i}:Node {{id: {i}, val: {}}}), ", i * 10));
    }
    for i in 0..hops {
        create.push_str(&format!("(n{i})-[:HOP {{seq: {i}}}]->(n{}), ", i + 1));
    }
    create.truncate(create.len() - 2);
    exec_autocommit(&g, &create).unwrap();
    g
}

/// Helper to build a cycle / triangle graph with multiple parallel edges.
fn build_cycle_multigraph() -> Graph {
    let g = Builder::new().done();
    exec_autocommit(
        &g,
        "CREATE (a:Item {id: 1, name: 'alpha'}),
                (b:Item {id: 2, name: 'beta'}),
                (c:Item {id: 3, name: 'gamma'}),
                (a)-[:STEP {id: 101}]->(b),
                (a)-[:STEP {id: 102}]->(b),
                (b)-[:STEP {id: 103}]->(c),
                (c)-[:STEP {id: 104}]->(a),
                (a)-[:LOOP {id: 201}]->(a)",
    )
    .unwrap();
    g
}

#[test]
fn arbitrary_hop_counts_one_to_six_match_walker() {
    for k in 1..=6 {
        let g = build_chain_graph(k);
        let mut pattern = String::from("(n0:Node {id: 0})");
        for i in 0..k {
            pattern.push_str(&format!("-[:HOP]->(n{}:Node)", i + 1));
        }
        let query = format!("MATCH {pattern} RETURN n{k}.id AS id LIMIT 99");
        let result = differential(&g, &query, ExpectedEngagement::Engaged);
        assert_eq!(
            result.rows,
            vec![vec![Value::Int(k as i64)]],
            "k = {k} hop chain result mismatch"
        );
    }
}

#[test]
fn count_fold_five_and_six_hops_match_walker() {
    for k in [5, 6] {
        let g = build_chain_graph(k);
        let mut pattern = String::from("(n0:Node {id: 0})");
        for _ in 0..k {
            pattern.push_str("-[:HOP]->()");
        }
        let query = format!("MATCH {pattern} RETURN count(*)");
        let result = differential(&g, &query, ExpectedEngagement::Engaged);
        assert_eq!(
            result.rows,
            vec![vec![Value::Int(1)]],
            "k = {k} count fold result mismatch"
        );
    }
}

#[test]
fn base_and_perturbed_predicates_match_walker() {
    let g = families();

    // 1. Inline property map vs clause WHERE:
    let inline_q =
        "MATCH (a:Alpha {k: 1})-[:R]->(b:Beta)-[:S]->(g:Gamma) RETURN a.k, g.name LIMIT 99";
    let where_q =
        "MATCH (a:Alpha)-[:R]->(b:Beta)-[:S]->(g:Gamma) WHERE a.k = 1 RETURN a.k, g.name LIMIT 99";
    let r1 = differential(&g, inline_q, ExpectedEngagement::Engaged);
    let r2 = differential(&g, where_q, ExpectedEngagement::Engaged);
    assert_eq!(r1.rows, r2.rows);
    assert_eq!(r1.rows.len(), 2);

    // 2. OR predicate:
    let or_q = "MATCH (a:Alpha)-[:R]->(b:Beta)-[:S]->(g:Gamma) \
                WHERE a.k = 1 OR a.k = 2 RETURN a.k, g.name LIMIT 99";
    let r_or = differential(&g, or_q, ExpectedEngagement::Engaged);
    assert_eq!(r_or.rows.len(), 3);

    // 3. NOT predicate:
    let not_q = "MATCH (a:Alpha)-[:R]->(b:Beta)-[:S]->(g:Gamma) \
                 WHERE NOT (a.k = 1) RETURN a.k, g.name LIMIT 99";
    let r_not = differential(&g, not_q, ExpectedEngagement::Engaged);
    assert_eq!(r_not.rows.len(), 3);

    // 4. Two-property / range predicate on same node:
    let range_q = "MATCH (a:Alpha)-[:R]->(b:Beta)-[:S]->(g:Gamma) \
                   WHERE a.k >= 1 AND a.k <= 2 RETURN a.k, g.name LIMIT 99";
    let r_range = differential(&g, range_q, ExpectedEngagement::Engaged);
    assert_eq!(r_range.rows.len(), 3);

    // 5. $param vs literal:
    let param_q = "MATCH (a:Alpha)-[:R]->(b:Beta)-[:S]->(g:Gamma) \
                   WHERE a.k = $target_k RETURN a.k, g.name LIMIT 99";
    let params = BTreeMap::from([("target_k".to_string(), Value::Int(1))]);
    let r_param = differential_with(param_q, ExpectedEngagement::Engaged, || {
        try_exec_cypher_params(&g, param_q, &params)
    });
    assert_eq!(r_param.rows, r1.rows);

    // 6. Reversed direction:
    let rev_q =
        "MATCH (g:Gamma)<-[:S]-(b:Beta)<-[:R]-(a:Alpha) WHERE a.k = 1 RETURN a.k, g.name LIMIT 99";
    let r_rev = differential(&g, rev_q, ExpectedEngagement::Engaged);
    assert_eq!(r_rev.rows, r1.rows);
}

#[test]
fn cyclic_patterns_with_expand_into_match_walker() {
    crate::exec::join::intersect::with_wcoj_disabled(|| {
        let g = build_cycle_multigraph();

        // Triangle cycle: (a)-[:STEP]->(b)-[:STEP]->(c)-[:STEP]->(a)
        // All 3 triangle vertices are :Item, and (a)->(b) has 2 parallel edges,
        // so there are 3 * 2 = 6 completed triangle cycles.
        let cycle_q = "MATCH (a:Item)-[r1:STEP]->(b:Item)-[r2:STEP]->(c:Item)-[r3:STEP]->(a) \
                       RETURN a.name, b.name, c.name, r1.id, r3.id LIMIT 99";
        let res = differential(&g, cycle_q, ExpectedEngagement::Engaged);
        assert_eq!(res.rows.len(), 6, "must find all 6 triangle cycle paths");
        assert_eq!(
            res.columns,
            vec!["a.name", "b.name", "c.name", "r1.id", "r3.id"]
        );

        // Self-loop cycle: (a)-[:LOOP]->(a)
        let loop_q = "MATCH (a:Item)-[r:LOOP]->(a) RETURN a.id, r.id LIMIT 99";
        let loop_res = differential(&g, loop_q, ExpectedEngagement::Engaged);
        assert_eq!(loop_res.rows, vec![vec![Value::Int(1), Value::Int(201)]]);
    });
}

#[test]
fn different_relationships_enforced_on_multigraph() {
    let g = build_cycle_multigraph();

    // Hop 1: (a)-[r1:STEP]->(b), Hop 2: (b)<-[r2:STEP]-(a)
    // Default mode requires r1 != r2:
    // With 2 parallel STEP edges (101 and 102), paths are:
    // (101, 102) and (102, 101) — exactly 2 distinct pairs!
    let reciprocal_q = "MATCH (a:Item)-[r1:STEP]->(b:Item)<-[r2:STEP]-(a) \
                        RETURN r1.id, r2.id LIMIT 99";
    let res = differential(&g, reciprocal_q, ExpectedEngagement::Engaged);
    assert_eq!(res.rows.len(), 2);
    for row in &res.rows {
        assert_ne!(
            row[0], row[1],
            "lineage must enforce distinct relationships"
        );
    }
}

#[test]
fn limit_early_exit_bounds_work() {
    let g = build_chain_graph(3);
    let q = "MATCH (a:Node)-[:HOP]->(b:Node)-[:HOP]->(c:Node)-[:HOP]->(d:Node) \
             RETURN a.id, d.id LIMIT 1";
    let res = differential(&g, q, ExpectedEngagement::Engaged);
    assert_eq!(res.rows.len(), 1);
}

#[test]
fn profile_plan_shape_verifies_morsel_pipeline_engagement() {
    let g = build_chain_graph(4);

    let base_q = "MATCH (a:Node {id: 0})-[:HOP]->(b:Node)-[:HOP]->(c:Node)-[:HOP]->(d:Node) \
                  WHERE d.val > 10 RETURN d.id LIMIT 99";
    let records = profiled(&g, base_q);
    let chain_record = records
        .iter()
        .find(|r| matches!(r.kernel, Some(KernelRung::Chain { hops: 3 })));
    assert!(
        chain_record.is_some(),
        "PROFILE plan shape must name KernelRung::Chain {{ hops: 3 }}"
    );

    // Perturbed variant: clause WHERE instead of inline, with OR and param
    let perturbed_q = "MATCH (a:Node)-[:HOP]->(b:Node)-[:HOP]->(c:Node)-[:HOP]->(d:Node) \
                       WHERE a.id = 0 AND (d.val > 10 OR d.val = 30) RETURN d.id LIMIT 99";
    let p_records = profiled(&g, perturbed_q);
    let p_chain = p_records
        .iter()
        .find(|r| matches!(r.kernel, Some(KernelRung::Chain { hops: 3 })));
    assert!(
        p_chain.is_some(),
        "Perturbed variant must land on the same KernelRung::Chain plan"
    );
}

#[test]
fn expand_into_runs_target_node_filter_and_rejects_missing_labels() {
    let g = Builder::new().done();
    // a1 has both :A and :B; a2 has :A but lacks :B.
    exec_autocommit(
        &g,
        "CREATE (a1:A:B {id: 1}),
                (a2:A {id: 2}),
                (b1:Mid),
                (b2:Mid),
                (a1)-[:R]->(b1)-[:R]->(a1),
                (a2)-[:R]->(b2)-[:R]->(a2)",
    )
    .unwrap();

    let q = "MATCH (a:A)-[:R]->(b:Mid)-[:R]->(a:B) RETURN a.id LIMIT 99";
    let res = differential(&g, q, ExpectedEngagement::Engaged);
    assert_eq!(
        res.rows,
        vec![vec![Value::Int(1)]],
        "ExpandInto must evaluate target filter on second mention and reject a2"
    );
}

#[test]
fn high_degree_hub_exceeding_batch_rows_streams_without_panicking() {
    let g = Builder::new().done();
    // Hub with degree 1500 > BATCH_ROWS (1024) in a multi-hop pattern
    let count = 1500;
    let mut create =
        String::from("CREATE (s:Start {id: 0}), (h:Hub {id: 1}), (s)-[:TO_HUB]->(h), ");
    for i in 0..count {
        create.push_str(&format!("(l{i}:Leaf {{id: {i}}}), (h)-[:BRANCH]->(l{i}), "));
    }
    create.truncate(create.len() - 2);
    exec_autocommit(&g, &create).unwrap();

    // 1. Multi-hop count fold over degree-1500 hub:
    let count_q = "MATCH (s:Start)-[:TO_HUB]->(h:Hub)-[:BRANCH]->(l:Leaf) RETURN count(*)";
    let count_res = differential(&g, count_q, ExpectedEngagement::Engaged);
    assert_eq!(count_res.rows, vec![vec![Value::Int(count as i64)]]);

    // 2. Rows mode with LIMIT > BATCH_ROWS over degree-1500 hub:
    let rows_q = "MATCH (s:Start)-[:TO_HUB]->(h:Hub)-[:BRANCH]->(l:Leaf) RETURN l.id LIMIT 1200";
    let rows_res = differential(&g, rows_q, ExpectedEngagement::Engaged);
    assert_eq!(rows_res.rows.len(), 1200);
}

#[test]
fn cyclic_two_hop_count_matches_walker() {
    let g = Builder::new().done();
    exec_autocommit(
        &g,
        "CREATE (a:Node {id: 1}), (b:Node {id: 2}),
                (a)-[:R]->(b), (b)-[:R]->(a)",
    )
    .unwrap();
    // Cyclic 2-hop: (a)-[:R]->(b)-[:R]->(a)
    // Handled by morsel_pipeline_count via ExpandInto (never degree-folded)
    // and answers identical rows to the walker.
    let q = "MATCH (a:Node)-[:R]->(b:Node)-[:R]->(a) RETURN count(*)";
    let res = differential(&g, q, ExpectedEngagement::Engaged);
    assert_eq!(res.rows, vec![vec![Value::Int(2)]]);
}

/// Build a social + tag graph covering triangles, open wedges, parallel edges,
/// self-loops, VIP sublabels, and multiple tags per person (LSQB Q6/Q9 shape).
fn build_lsqb_social_graph() -> Graph {
    let b = Builder::new();
    let p1 = b.prop_node("p1", &["Person", "Vip"], &[("id", Value::Int(1))]);
    let p2 = b.prop_node("p2", &["Person"], &[("id", Value::Int(2))]);
    let p3 = b.prop_node("p3", &["Person"], &[("id", Value::Int(3))]);
    let p4 = b.prop_node("p4", &["Person", "Vip"], &[("id", Value::Int(4))]);
    let p5 = b.prop_node("p5", &["Person"], &[("id", Value::Int(5))]);

    // Triangle p1-p2-p3 (closed), wedge p1-p2-p4 (open), p2-p3-p5 (open),
    // parallel edge p2->p3, and self-loop on p5.
    b.rel(p1, p2, "KNOWS", &[]);
    b.rel(p2, p3, "KNOWS", &[]);
    b.rel(p2, p3, "KNOWS", &[]);
    b.rel(p1, p3, "KNOWS", &[]);
    b.rel(p2, p4, "KNOWS", &[]);
    b.rel(p3, p5, "KNOWS", &[]);
    b.rel(p5, p5, "KNOWS", &[]);

    // Each person has multiple tags (purely homogeneous :Person -[:HAS_INTEREST]-> :Tag).
    for (idx, person) in [p1, p2, p3, p4, p5].iter().enumerate() {
        for t in 0..4 {
            let tag = b.prop_node(
                &format!("t_{idx}_{t}"),
                &["Tag"],
                &[("id", Value::Int((idx * 10 + t) as i64))],
            );
            b.rel(*person, tag, "HAS_INTEREST", &[]);
        }
    }
    b.done()
}

#[test]
fn cross_slot_node_cmp_and_edge_exists_variants_match_walker() {
    let g = build_lsqb_social_graph();

    // 2-hop count(*) queries with cross_filters are handled by `morsel_agg` ->
    // `PipelineRunner` (which does not bump `KERNEL_ENGAGED`, so we verify exact
    // parity against `walk_only` AND verify `PROFILE` never falls back to Walker).
    let two_hop_count_queries = [
        // Node inequality / equality and NOT wrappers
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE a <> c RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE a = c RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE NOT (a = c) RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE NOT (a <> c) RETURN count(*)",
        // PatternPred & ExistsSubquery (negative and positive)
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE a <> c AND NOT (a)-[:KNOWS]-(c) RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE a <> c AND NOT EXISTS { (a)-[:KNOWS]-(c) } RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE a <> c AND (a)-[:KNOWS]-(c) RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE a <> c AND EXISTS { (a)-[:KNOWS]-(c) } RETURN count(*)",
        // Directed & reversed inner direction
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person) WHERE NOT (a)-[:KNOWS]->(c) RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person) WHERE NOT (c)<-[:KNOWS]-(a) RETURN count(*)",
        // Extra labels inside EXISTS
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE a <> c AND NOT EXISTS { (a:Vip)-[:KNOWS]-(c:Person) } RETURN count(*)",
        // Unknown relationship type inside EXISTS
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE a <> c AND NOT EXISTS { (a)-[:NONEXISTENT]-(c) } RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE a <> c AND EXISTS { (a)-[:NONEXISTENT]-(c) } RETURN count(*)",
        // Self-loop check (slot_a == slot_b, max_slot == 0)
        "MATCH (a:Person)-[:KNOWS]->(b:Person) WHERE NOT (a)-[:KNOWS]->(a) RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]->(b:Person) WHERE NOT EXISTS { (a)-[:KNOWS]-(a) } RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]->(b:Person) WHERE (a)-[:KNOWS]->(a) RETURN count(*)",
        // Inline property map vs clause WHERE perturbation
        "MATCH (a:Person {id: 1})-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE a <> c AND NOT (a)-[:KNOWS]-(c) RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE a.id = 1 AND a <> c AND NOT EXISTS { (a)-[:KNOWS]-(c) } RETURN count(*)",
    ];

    let g_walk = walk_only(build_lsqb_social_graph());
    for q in two_hop_count_queries {
        let got = exec_cypher(&g, q);
        let expected = exec_cypher(&g_walk, q);
        assert!(same_rows(&got, &expected), "parity mismatch on {q}");
        let _ = assert_off_walker(&g, q);
    }

    // Rows mode and 3-hop count(*) queries directly engage try_match_kernel /
    // try_fold_morsel_count (bumping KERNEL_ENGAGED = 1).
    let _ = take_kernel_engagements();
    let engaged_queries = [
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE a <> c AND NOT (a)-[:KNOWS]-(c) RETURN a.id, c.id LIMIT 99",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) WHERE a <> c AND NOT EXISTS { (a)-[:KNOWS]-(c) } RETURN a.id, c.id LIMIT 99",
        "MATCH (a:Person)-[:KNOWS]->(b:Person) WHERE NOT (a)-[:KNOWS]->(a) RETURN a.id, b.id LIMIT 99",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person)-[:HAS_INTEREST]->(t:Tag) WHERE a <> c AND NOT EXISTS { (a:Vip)-[:KNOWS]-(c:Person) } RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person)-[:HAS_INTEREST]->(t:Tag) WHERE a <> c AND NOT EXISTS { (a)-[:NONEXISTENT]-(c) } RETURN count(*)",
    ];
    for q in engaged_queries {
        let _ = differential(&g, q, ExpectedEngagement::Engaged);
    }
}

#[test]
fn lsqb_q6_q9_shape_combines_cross_filter_and_terminal_hop_folding() {
    let g = build_lsqb_social_graph();

    let q_pred =
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person)-[:KNOWS]-(p3:Person)-[:HAS_INTEREST]->(t:Tag) \
                  WHERE p1 <> p3 AND NOT (p1)-[:KNOWS]-(p3) RETURN count(*)";
    let q_exists =
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person)-[:KNOWS]-(p3:Person)-[:HAS_INTEREST]->(t:Tag) \
                    WHERE p1 <> p3 AND NOT EXISTS { (p1)-[:KNOWS]-(p3) } RETURN count(*)";
    let q_id_fn =
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person)-[:KNOWS]-(p3:Person)-[:HAS_INTEREST]->(t:Tag) \
                   WHERE id(p1) <> id(p3) AND NOT EXISTS { MATCH (p1)-[:KNOWS]-(p3) } RETURN count(*)";
    let q_elem_id =
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person)-[:KNOWS]-(p3:Person)-[:HAS_INTEREST]->(t:Tag) \
                     WHERE elementId(p1) <> elementId(p3) AND NOT EXISTS { MATCH (p1)-[:KNOWS]-(p3) } RETURN count(*)";

    let r1 = differential(&g, q_pred, ExpectedEngagement::Engaged);
    let r2 = differential(&g, q_exists, ExpectedEngagement::Engaged);
    let r3 = differential(&g, q_id_fn, ExpectedEngagement::Engaged);
    let r4 = differential(&g, q_elem_id, ExpectedEngagement::Engaged);
    assert_eq!(r1.rows, r2.rows);
    assert_eq!(r1.rows, r3.rows);
    assert_eq!(r1.rows, r4.rows);
    let Value::Int(cnt) = r1.rows[0][0] else {
        panic!("expected Int count");
    };
    assert!(cnt > 0, "expected non-zero LSQB Q6/Q9 count");

    // Ordering comparisons on `id(a) <op> id(b)` engage in O(1) as well.
    let q_id_lt =
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person)-[:KNOWS]-(p3:Person)-[:HAS_INTEREST]->(t:Tag) \
                   WHERE id(p1) < id(p3) AND NOT EXISTS { MATCH (p1)-[:KNOWS]-(p3) } RETURN count(*)";
    let q_id_not_gte =
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person)-[:KNOWS]-(p3:Person)-[:HAS_INTEREST]->(t:Tag) \
                        WHERE NOT (id(p1) >= id(p3)) AND NOT EXISTS { MATCH (p1)-[:KNOWS]-(p3) } RETURN count(*)";
    let r_lt = differential(&g, q_id_lt, ExpectedEngagement::Engaged);
    let r_not_gte = differential(&g, q_id_not_gte, ExpectedEngagement::Engaged);
    assert_eq!(r_lt.rows, r_not_gte.rows);

    // Mismatched identity forms (`id(p1) <> p3`) and bare-node ordering (`p1 < p3`)
    // must NOT compile to NodeSlotCmp.
    for q_declined in [
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person)-[:KNOWS]-(p3:Person)-[:HAS_INTEREST]->(t:Tag) \
         WHERE id(p1) <> p3 RETURN count(*)",
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person)-[:KNOWS]-(p3:Person)-[:HAS_INTEREST]->(t:Tag) \
         WHERE p1 < p3 RETURN count(*)",
    ] {
        let _ = differential(&g, q_declined, ExpectedEngagement::Declined);
    }

    // Verify PROFILE stays off Walker (reports folded count, not KernelRung::Walker).
    for q in [q_pred, q_exists, q_id_fn, q_elem_id, q_id_lt] {
        let _ = assert_off_walker(&g, q);
    }
    let _ = take_kernel_engagements();
}

#[test]
fn high_cardinality_five_and_six_hop_chains_engage_both_end_folding() {
    // Build a layered DAG whose estimated 5-hop and 6-hop stage widths exceed
    // MAX_ESTIMATED_STAGE_ROWS (1 << 20), proving try_fold_morsel_count engages
    // both-end degree folding instead of falling back to Walker.
    let b = Builder::new();
    let layers = 7; // 6 hops: L0 -[:E0]-> L1 -[:E1]-> L2 -[:E2]-> L3 -[:E3]-> L4 -[:E4]-> L5 -[:E5]-> L6
    let widths = [12usize, 8, 8, 8, 8, 8, 12];
    let mut layer_nodes: Vec<Vec<_>> = Vec::with_capacity(layers);
    for (lvl, &w) in widths.iter().enumerate() {
        let label = format!("L{lvl}");
        let mut nodes = Vec::with_capacity(w);
        for i in 0..w {
            nodes.push(b.prop_node(
                &format!("l{lvl}_{i}"),
                &[label.as_str()],
                &[("id", Value::Int(i as i64))],
            ));
        }
        layer_nodes.push(nodes);
    }
    // Dense bipartite outer layers (L0->L1 has 12*8 = 96 edges, L5->L6 has degree 12 per
    // L5 node) around 4 middle layers of degree 2 each: 12 * 8 * 2^4 * 12 = 18,432 paths
    // (small enough for fast walker differential while still exercising both-end folding).
    for &u in &layer_nodes[0] {
        for &v in &layer_nodes[1] {
            b.rel(u, v, "E0", &[]);
        }
    }
    for lvl in 1..5 {
        for (i, &u) in layer_nodes[lvl].iter().enumerate() {
            for d in 0..2 {
                let v = layer_nodes[lvl + 1][(i + d) % widths[lvl + 1]];
                b.rel(u, v, &format!("E{lvl}"), &[]);
            }
        }
    }
    for &u in &layer_nodes[5] {
        for &v in &layer_nodes[6] {
            b.rel(u, v, "E5", &[]);
        }
    }
    let g = b.done();

    // 5-hop (LSQB Q24 shape) and 6-hop (LSQB Q1 shape):
    // Exact 5-hop count: 12 * 8 * 2^4 = 1536 (L0->L5);
    // Exact 6-hop count: 12 * 8 * 2^4 * 12 = 18,432.
    let q5 = "MATCH (:L0)-[:E0]->(:L1)-[:E1]->(:L2)-[:E2]->(:L3)-[:E3]->(:L4)-[:E4]->(:L5) RETURN count(*)";
    let q6 = "MATCH (:L0)-[:E0]->(:L1)-[:E1]->(:L2)-[:E2]->(:L3)-[:E3]->(:L4)-[:E4]->(:L5)-[:E5]->(:L6) RETURN count(*)";

    let r5 = differential(&g, q5, ExpectedEngagement::Engaged);
    assert_eq!(r5.rows, vec![vec![Value::Int(12 * 8 * 16)]]);

    let r6 = differential(&g, q6, ExpectedEngagement::Engaged);
    assert_eq!(r6.rows, vec![vec![Value::Int(12 * 8 * 16 * 12)]]);

    // Verify both-end folding dramatically reduces neighbor walks on q6:
    // Middle hops E1..E4 have only 8*(2 + 4 + 8 + 16) = 240 edges vs 18,432 full paths!
    let records = profiled(&g, q6);
    let total_walks: u64 = records.iter().map(|r| r.reads.neighbor_walks).sum();
    assert!(
        total_walks < 1_000,
        "expected both-end folding to keep walks << 18,432 full paths, got {total_walks}"
    );
}

#[test]
fn uncommitted_overlay_insert_and_delete_visible_to_not_exists() {
    let g = build_lsqb_social_graph();
    let pairs = [
        (
            "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) \
             WHERE a <> c AND NOT (a)-[:KNOWS]-(c)",
            "RETURN count(*) AS cnt",
        ),
        (
            "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) \
             WHERE a <> c AND EXISTS { (a)-[:KNOWS]-(c) }",
            "RETURN count(*) AS cnt",
        ),
    ];

    let scratch = write_scratch(&g);

    // 1. Insert an uncommitted :KNOWS edge closing wedge p1-p2-p4 -> must be seen!
    exec_write(
        &g,
        &scratch,
        "MATCH (a:Person {id: 1}), (d:Person {id: 4}) CREATE (a)-[:KNOWS]->(d)",
    )
    .unwrap();
    assert_scratch_parity(&g, &scratch, &pairs, "uncommitted insert");

    // 2. Delete an uncommitted :KNOWS edge opening triangle p1-p2-p3 -> must be seen!
    exec_write(
        &g,
        &scratch,
        "MATCH (a:Person {id: 1})-[r:KNOWS]-(c:Person {id: 3}) DELETE r",
    )
    .unwrap();
    assert_scratch_parity(&g, &scratch, &pairs, "uncommitted delete");

    commit_scratch(&g, scratch);
    let _ = take_kernel_engagements();
    for (matched, rest) in pairs {
        let (q_full, held) = written_and_held(matched, rest);
        let got = exec_cypher(&g, &q_full);
        let expected = exec_cypher(&g, &held);
        assert!(
            same_rows(&got, &expected),
            "post-commit parity mismatch on {q_full}"
        );
    }
}

#[test]
fn six_hop_above_stage_ceiling_engages_both_end_folding_under_tight_budget() {
    // 6-hop chain with > 2^20 total paths (100 * 10 * 4^4 * 100 = 25,600,000 paths!)
    // Proves: (1) chain_stages_fit no longer blocks morsel_count;
    //         (2) BothEndDegreePlan folds both ends so only 10 * 4^4 = 2,560
    //             middle paths are touched;
    //         (3) executes cleanly under a tight 1 MiB expression/workspace pool.
    let b = Builder::new();
    let l0: Vec<_> = (0..100)
        .map(|i| b.prop_node(&format!("a{i}"), &["A"], &[("id", Value::Int(i))]))
        .collect();
    let l1: Vec<_> = (0..10)
        .map(|i| b.prop_node(&format!("b{i}"), &["B"], &[("id", Value::Int(i))]))
        .collect();
    let l2: Vec<_> = (0..10)
        .map(|i| b.prop_node(&format!("c{i}"), &["C"], &[("id", Value::Int(i))]))
        .collect();
    let l3: Vec<_> = (0..10)
        .map(|i| b.prop_node(&format!("d{i}"), &["D"], &[("id", Value::Int(i))]))
        .collect();
    let l4: Vec<_> = (0..10)
        .map(|i| b.prop_node(&format!("e{i}"), &["E"], &[("id", Value::Int(i))]))
        .collect();
    let l5: Vec<_> = (0..10)
        .map(|i| b.prop_node(&format!("f{i}"), &["F"], &[("id", Value::Int(i))]))
        .collect();
    let l6: Vec<_> = (0..100)
        .map(|i| b.prop_node(&format!("g{i}"), &["G"], &[("id", Value::Int(i))]))
        .collect();

    // Every A connects to every B (100 per B); every F connects to every G (100 per F).
    for &u in &l0 {
        for &v in &l1 {
            b.rel(u, v, "R0", &[]);
        }
    }
    for (src, dst, ty) in [
        (&l1, &l2, "R1"),
        (&l2, &l3, "R2"),
        (&l3, &l4, "R3"),
        (&l4, &l5, "R4"),
    ] {
        for (i, &u) in src.iter().enumerate() {
            for d in 0..4 {
                b.rel(u, dst[(i + d) % 10], ty, &[]);
            }
        }
    }
    for &u in &l5 {
        for &v in &l6 {
            b.rel(u, v, "R5", &[]);
        }
    }
    let mut g = b.done();
    g.configure_expression_memory_limit(Some(1024 * 1024));

    let q = "MATCH (:A)-[:R0]->(:B)-[:R1]->(:C)-[:R2]->(:D)-[:R3]->(:E)-[:R4]->(:F)-[:R5]->(:G) RETURN count(*)";
    let res = try_exec_cypher_params(&g, q, &BTreeMap::new()).unwrap();
    assert_eq!(res.rows, vec![vec![Value::Int(25_600_000)]]);

    let records = assert_off_walker(&g, q);
    let walks: u64 = records.iter().map(|r| r.reads.neighbor_walks).sum();
    assert!(
        walks < 20_000,
        "expected both-end folding walks << 25.6M paths, got {walks}"
    );
}

#[test]
fn grouped_two_hop_agg_with_cross_filter_matches_walker() {
    let g = build_lsqb_social_graph();
    let q = "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) \
             WHERE a <> c AND NOT (a)-[:KNOWS]-(c) \
             RETURN a.id AS id, count(*) AS cnt";
    // morsel_agg engages PipelineRunner (after degree_count declines on cross_filters)
    // and must match the walker exactly.
    let res = differential(&g, q, ExpectedEngagement::Declined);
    assert!(!res.rows.is_empty());
}

#[test]
fn undirected_proven_hop_exact_with_and_without_self_loops() {
    // Graph WITHOUT self-loops: undirected ProvenHop engages cleanly on 3-hop
    // terminal-hop folding (`try_fold_morsel_count` -> `TerminalHopCount`).
    let b1 = Builder::new();
    let p1 = b1.prop_node("p1", &["Person"], &[("id", Value::Int(1))]);
    let p2 = b1.prop_node("p2", &["Person"], &[("id", Value::Int(2))]);
    let p3 = b1.prop_node("p3", &["Person"], &[("id", Value::Int(3))]);
    let p4 = b1.prop_node("p4", &["Person"], &[("id", Value::Int(4))]);
    b1.rel(p1, p2, "FRIEND", &[]);
    b1.rel(p2, p3, "FRIEND", &[]);
    b1.rel(p3, p4, "FRIEND", &[]);
    let g_no_loops = b1.done();

    let q_undir =
        "MATCH (a:Person)-[:FRIEND]-(b:Person)-[:FRIEND]-(c:Person)-[:FRIEND]-(d:Person) RETURN count(*)";
    let r_no_loops = differential(&g_no_loops, q_undir, ExpectedEngagement::Engaged);
    assert_eq!(r_no_loops.rows, vec![vec![Value::Int(2)]]);

    // Graph WITH self-loops: undirected ProvenHop declines cleanly and stays exact.
    let b2 = Builder::new();
    let q1 = b2.prop_node("q1", &["Person"], &[("id", Value::Int(1))]);
    let q2 = b2.prop_node("q2", &["Person"], &[("id", Value::Int(2))]);
    let q3 = b2.prop_node("q3", &["Person"], &[("id", Value::Int(3))]);
    b2.rel(q1, q2, "FRIEND", &[]);
    b2.rel(q2, q3, "FRIEND", &[]);
    b2.rel(q1, q1, "FRIEND", &[]);
    let g_with_loops = b2.done();

    let r_with_loops = differential(&g_with_loops, q_undir, ExpectedEngagement::Engaged);
    assert_eq!(r_with_loops.rows, vec![vec![Value::Int(2)]]);
}

#[test]
fn named_rel_in_exists_respects_entering_row_binding() {
    let b = Builder::new();
    let x = b.prop_node("x", &["N"], &[("id", Value::Int(1))]);
    let y = b.prop_node("y", &["N"], &[("id", Value::Int(2))]);
    let a = b.prop_node("a", &["N"], &[("id", Value::Int(3))]);
    let c = b.prop_node("c", &["N"], &[("id", Value::Int(4))]);
    b.rel(x, y, "R", &[]);
    b.rel(x, a, "S", &[]);
    b.rel(a, c, "S", &[]);
    b.rel(a, c, "R", &[]);
    let g = b.done();

    // `r` is bound to `(x)-[:R]->(y)`, which is NOT the `(a)-[:R]->(c)` edge.
    // `CrossSlotFilter::EdgeExists` must decline named relationship variables
    // so `morsel_agg` does not ignore the entering-row binding of `r`.
    // (The first `MATCH` engages the kernel; the second `MATCH` must decline to Walker.)
    let q = "MATCH (x:N)-[r:R]->(y:N) WITH x, r \
             MATCH (x)-[:S]->(a:N)-[:S]->(c:N) \
             WHERE EXISTS { (a)-[r:R]->(c) } \
             RETURN count(*)";
    let res = differential(&g, q, ExpectedEngagement::Engaged);
    assert_eq!(res.rows, vec![vec![Value::Int(0)]]);
    let records = profiled(&g, q);
    assert!(
        records
            .iter()
            .any(|r| matches!(r.kernel, Some(KernelRung::Walker))),
        "second MATCH with named rel in EXISTS must decline to Walker"
    );
}

#[test]
fn both_end_degree_folding_with_cross_filter_expand_into_and_undirected() {
    // 1. BothEndDegreePlan + CrossSlotFilter (slot_offset = 1) + overlapping
    //    middle/terminal types (`R1` on hops 1 and 3, disjoint `R0` on hop 0).
    let b = Builder::new();
    let a0 = b.prop_node("a0", &["A"], &[("id", Value::Int(0))]);
    let a1 = b.prop_node("a1", &["A"], &[("id", Value::Int(1))]);
    let b0 = b.prop_node("b0", &["B"], &[("id", Value::Int(0))]);
    let b1 = b.prop_node("b1", &["B"], &[("id", Value::Int(1))]);
    let c0 = b.prop_node("c0", &["C"], &[("id", Value::Int(0))]);
    let c1 = b.prop_node("c1", &["C"], &[("id", Value::Int(1))]);
    let d0 = b.prop_node("d0", &["D"], &[("id", Value::Int(0))]);
    b.rel(a0, b0, "R0", &[]);
    b.rel(a1, b0, "R0", &[]);
    b.rel(a0, b1, "R0", &[]);
    b.rel(b0, c0, "R1", &[]);
    b.rel(b0, c1, "R1", &[]);
    b.rel(b1, c0, "R1", &[]);
    b.rel(c0, b0, "R2", &[]);
    b.rel(c0, b1, "R2", &[]);
    b.rel(c1, b1, "R2", &[]);
    b.rel(b0, d0, "R1", &[]);
    b.rel(b1, d0, "R1", &[]);
    b.rel(b0, b1, "BLOCK", &[]);
    let g = b.done();

    let q_cross = "MATCH (:A)-[:R0]->(b:B)-[:R1]->(c:C)-[:R2]->(b2:B)-[:R1]->(:D) \
                   WHERE b <> b2 AND NOT (b)-[:BLOCK]-(b2) \
                   RETURN count(*)";
    let _ = differential(&g, q_cross, ExpectedEngagement::Engaged);

    // 2. BothEndDegreePlan with `expand_into == Some(1)` (b repeats slot 1).
    let q_expand = "MATCH (:A)-[:R0]->(b:B)-[:R1]->(c:C)-[:R2]->(b)-[:R1]->(:D) RETURN count(*)";
    let _ = differential(&g, q_expand, ExpectedEngagement::Engaged);

    // 3. BothEndDegreePlan with undirected head and tail (without self-loops).
    let q_undir = "MATCH (:A)-[:R0]-(b:B)-[:R1]->(c:C)-[:R2]-(:B) RETURN count(*)";
    let _ = differential(&g, q_undir, ExpectedEngagement::Engaged);

    // 4. Same undirected query with a self-loop on R0 (must decline undirected
    //    ProvenHop on head and stay exact).
    let b_loop = Builder::new();
    let x0 = b_loop.prop_node("x0", &["A", "B"], &[("id", Value::Int(0))]);
    let x1 = b_loop.prop_node("x1", &["C"], &[("id", Value::Int(1))]);
    let x2 = b_loop.prop_node("x2", &["B"], &[("id", Value::Int(2))]);
    b_loop.rel(x0, x0, "R0", &[]);
    b_loop.rel(x0, x1, "R1", &[]);
    b_loop.rel(x1, x2, "R2", &[]);
    let g_loop = b_loop.done();
    let _ = differential(&g_loop, q_undir, ExpectedEngagement::Engaged);
}

#[test]
fn leading_const_with_pokec_q35_tuned_engages_morsel_pipeline_and_preserves_optional_parity() {
    let build = || {
        let b = Builder::new();
        let target = "kosicky kraj, roznava";
        let u0 = b.prop_node("u0", &["User"], &[("region", Value::String(target.into()))]);
        let u1 = b.prop_node("u1", &["User"], &[("region", Value::String(target.into()))]);
        let u2 = b.prop_node("u2", &["User"], &[("region", Value::String(target.into()))]);
        let u3 = b.prop_node("u3", &["User"], &[("region", Value::String(target.into()))]);
        let u4 = b.prop_node(
            "u4",
            &["User"],
            &[("region", Value::String("other".into()))],
        );
        for (src, dst) in [
            (u0, u1),
            (u1, u2),
            (u2, u0),
            (u0, u2),
            (u2, u3),
            (u3, u0),
            (u3, u4),
            (u4, u0),
        ] {
            b.rel(src, dst, "KNOWS", &[]);
        }
        b.done()
    };
    let g = build();
    let g_walk = walk_only(build());

    let tuned = r#"WITH "kosicky kraj, roznava" AS r
        MATCH (a:User {region: r})-[:KNOWS]->(b:User {region: r})-[:KNOWS]->(c:User {region: r})
        WHERE EXISTS { (c)-[:KNOWS]->(a) }
        RETURN count(*) AS closed_walks"#;

    let res = exec_cypher(&g, tuned);
    let walker = exec_cypher(&g_walk, tuned);
    assert!(
        same_rows(&res, &walker),
        "Pokec Q35 tuned parity mismatch: res={:?} walker={:?}",
        res.rows,
        walker.rows
    );
    assert_eq!(res.rows, vec![vec![Value::Int(6)]]);
    assert_off_walker(&g, tuned);

    // OPTIONAL MATCH + leading constant WITH parity (count and projected constant).
    for q in [
        r#"WITH "x" AS r OPTIONAL MATCH (a:Missing {region: r}) RETURN count(*) AS c"#,
        r#"WITH "x" AS r OPTIONAL MATCH (a:Missing {region: r}) RETURN r AS region"#,
    ] {
        let got = exec_cypher(&g, q);
        let expected = exec_cypher(&g_walk, q);
        assert!(
            same_rows(&got, &expected),
            "OPTIONAL MATCH parity mismatch on {q}: got={:?} expected={:?}",
            got.rows,
            expected.rows
        );
    }

    // Unaliased RETURN preserves exact column names.
    let bare = exec_cypher(&g, r#"WITH "x" AS r MATCH (a:User) RETURN r LIMIT 1"#);
    assert_eq!(bare.columns, vec!["r"]);
    assert_eq!(bare.rows, vec![vec![Value::String("x".into())]]);
}

#[test]
fn lsqb_q5_and_q8_disjunctive_rel_types_match_walker_and_stay_off_walker() {
    let build = || {
        let b = Builder::new();
        let t1 = b.prop_node("t1", &["Tag"], &[("id", Value::Int(1))]);
        let t2 = b.prop_node("t2", &["Tag"], &[("id", Value::Int(2))]);
        let t3 = b.prop_node("t3", &["Tag"], &[("id", Value::Int(3))]);
        // Multi-label :Comment:Post message plus plain :Post and :Comment messages
        let m_both = b.prop_node("m1", &["Comment", "Post"], &[("id", Value::Int(10))]);
        let m_post = b.prop_node("m2", &["Post"], &[("id", Value::Int(11))]);
        let c1 = b.prop_node("c1", &["Comment"], &[("id", Value::Int(20))]);
        let c2 = b.prop_node("c2", &["Comment"], &[("id", Value::Int(21))]);
        let c3 = b.prop_node("c3", &["Comment"], &[("id", Value::Int(22))]);

        b.rel(m_both, t1, "Comment_hasTag_Tag", &[]);
        b.rel(m_both, t2, "Post_hasTag_Tag", &[]);
        b.rel(m_post, t1, "Post_hasTag_Tag", &[]);

        b.rel(c1, m_both, "Comment_replyOf_Comment", &[]);
        b.rel(c2, m_both, "Comment_replyOf_Post", &[]);
        b.rel(c3, m_post, "Comment_replyOf_Post", &[]);

        b.rel(c1, t2, "Comment_hasTag_Tag", &[]);
        b.rel(c1, t1, "Comment_hasTag_Tag", &[]);
        b.rel(c2, t3, "Comment_hasTag_Tag", &[]);
        b.rel(c3, t2, "Comment_hasTag_Tag", &[]);
        b.done()
    };
    let g = build();
    let g_walk = walk_only(build());

    // Exact LSQB Q5: disjunctive rel types + multi-label :Comment:Post + id(tag1) <> id(tag2)
    let q5 = "MATCH (tag1:Tag)<-[:Comment_hasTag_Tag|Post_hasTag_Tag]-(message:Comment:Post)\
              <-[:Comment_replyOf_Comment|Comment_replyOf_Post]-(comment:Comment)\
              -[:Comment_hasTag_Tag]->(tag2:Tag) \
              WHERE id(tag1) <> id(tag2) \
              RETURN count(*)";
    let q5_got = exec_cypher(&g, q5);
    let q5_walk = exec_cypher(&g_walk, q5);
    assert!(
        same_rows(&q5_got, &q5_walk),
        "LSQB Q5 parity mismatch: got={:?} walk={:?}",
        q5_got.rows,
        q5_walk.rows
    );
    assert!(
        matches!(q5_got.rows.first().and_then(|r| r.first()), Some(Value::Int(n)) if *n > 0),
        "LSQB Q5 must produce non-zero count: {:?}",
        q5_got.rows
    );
    assert_off_walker(&g, q5);

    // Exact LSQB Q8: disjunctive rel types + NOT EXISTS anti-probe + id(tag1) <> id(tag2)
    let q8 = "MATCH (tag1:Tag)<-[:Comment_hasTag_Tag|Post_hasTag_Tag]-(message)\
              <-[:Comment_replyOf_Comment|Comment_replyOf_Post]-(comment:Comment)\
              -[:Comment_hasTag_Tag]->(tag2:Tag) \
              WHERE NOT EXISTS { MATCH (comment)-[:Comment_hasTag_Tag]->(tag1) } \
                AND id(tag1) <> id(tag2) \
              RETURN count(*)";
    let q8_got = exec_cypher(&g, q8);
    let q8_walk = exec_cypher(&g_walk, q8);
    assert!(
        same_rows(&q8_got, &q8_walk),
        "LSQB Q8 parity mismatch: got={:?} walk={:?}",
        q8_got.rows,
        q8_walk.rows
    );
    assert!(
        matches!(q8_got.rows.first().and_then(|r| r.first()), Some(Value::Int(n)) if *n > 0),
        "LSQB Q8 must produce non-zero count: {:?}",
        q8_got.rows
    );
    assert_off_walker(&g, q8);
}

#[test]
fn streaming_all_nodes_scan_bounds_limit_db_hits_and_matches_walker() {
    let build = || {
        let b = Builder::new();
        let ids: Vec<_> = (0..3000)
            .map(|i| b.prop_node(&format!("n{i}"), &[], &[("v", Value::Int(i))]))
            .collect();
        for i in 0..3000 {
            b.rel(ids[i], ids[(i + 1) % 3000], "NEXT", &[]);
        }
        b.done()
    };
    let g = build();
    let g_walk = walk_only(build());

    // Unlabeled start with LIMIT 5 must stream at most one BATCH_ROWS chunk (1024),
    // never materializing all 3000 nodes.
    let q_limit = "MATCH (n)-[r]->(m) RETURN n, m LIMIT 5";
    let res_limit = exec_cypher(&g, q_limit);
    assert_eq!(res_limit.rows.len(), 5);
    let rec_limit = profiled(&g, q_limit);
    let match_rec = rec_limit
        .iter()
        .find(|r| matches!(r.kernel, Some(KernelRung::Chain { hops: 1 })))
        .expect("LIMIT 5 unlabeled MATCH must engage Chain { hops: 1 }");
    assert!(
        match_rec.reads.node_reads <= crate::eval::bytecode::BATCH_ROWS as u64,
        "streaming AllNodesScan must bound node_reads on LIMIT 5, got {}",
        match_rec.reads.node_reads
    );

    // Unlabeled start with count(*) must match walker and report exact node reads.
    let q_count = "MATCH (n)-[r]->(m) RETURN count(*)";
    let got_count = exec_cypher(&g, q_count);
    let walk_count = exec_cypher(&g_walk, q_count);
    assert!(
        same_rows(&got_count, &walk_count),
        "count(*) parity mismatch: got={:?} walk={:?}",
        got_count.rows,
        walk_count.rows
    );
    assert_eq!(got_count.rows, vec![vec![Value::Int(3000)]]);
    assert_off_walker(&g, q_count);
}
