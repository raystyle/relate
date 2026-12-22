//! Differential correctness and `PROFILE` plan-shape tests for static label
//! disjunctions (`:Post|Comment`, `:A|B|C`, `:Post|Ghost`) in `StarDegreePlan`,
//! `CandidateStream::LabelUnion`, and `MorselPipeline` (LSQB Q4/Q5/Q7/Q8).

use relate_core::Value;

use crate::exec::test_support::{exec_cypher, profiled, same_rows, walk_only, Builder};
use crate::graph::Graph;
use crate::metrics::{ClauseMetricsRecord, KernelRung};

/// Social-network fixture with `:Post`, `:Comment`, dual-labeled `:Post:Comment`,
/// `:Tag`, `:Topic`, `:Person`, and hundreds of `:Noise` nodes so any fallback
/// to a full-store scan is immediately visible in `PROFILE` node reads.
fn label_or_fixture(include_dual_post_comment: bool) -> Graph {
    let b = Builder::new();
    let t1 = b.prop_node("t1", &["Tag"], &[("id", Value::Int(1))]);
    let t2 = b.prop_node("t2", &["Tag"], &[("id", Value::Int(2))]);
    let top1 = b.prop_node("top1", &["Topic"], &[("id", Value::Int(3))]);

    let p1 = b.prop_node("p1", &["Person"], &[("id", Value::Int(10))]);
    let p2 = b.prop_node("p2", &["Person"], &[("id", Value::Int(11))]);

    // Pure :Post (also :Message for differential comparison)
    let m1 = b.prop_node("m1", &["Message", "Post"], &[("id", Value::Int(100))]);
    // Pure :Comment (also :Message)
    let m2 = b.prop_node("m2", &["Message", "Comment"], &[("id", Value::Int(101))]);
    // Pure :Post with no replies / no likes
    let m3 = b.prop_node("m3", &["Message", "Post"], &[("id", Value::Int(102))]);
    // Pure :Comment with 0 tags (short-circuit arm)
    let m4 = b.prop_node("m4", &["Message", "Comment"], &[("id", Value::Int(103))]);

    // Replies (also :Comment:Message so (:Post|Comment) == (:Message) across the graph)
    let r1 = b.prop_node("r1", &["Message", "Comment"], &[("id", Value::Int(200))]);
    let r2 = b.prop_node("r2", &["Message", "Comment"], &[("id", Value::Int(201))]);

    // Optional dual-labeled :Post:Comment hub (must be counted ONCE, never twice!)
    let dual = if include_dual_post_comment {
        Some(b.prop_node(
            "m_dual",
            &["Message", "Post", "Comment"],
            &[("id", Value::Int(104))],
        ))
    } else {
        None
    };

    // 400 unrelated :Noise nodes to catch any full-store scan regression
    for i in 0..400 {
        b.prop_node(&format!("noise{i}"), &["Noise"], &[("id", Value::Int(i))]);
    }

    // Tag & Topic edges
    b.rel(m1, t1, "Post_hasTag_Tag", &[]);
    b.rel(m1, t2, "Post_hasTag_Tag", &[]);
    b.rel(m1, top1, "Post_hasTopic_Topic", &[]);
    b.rel(m2, t1, "Comment_hasTag_Tag", &[]);
    b.rel(m3, t2, "Post_hasTag_Tag", &[]);
    b.rel(r1, t2, "Comment_hasTag_Tag", &[]);
    b.rel(r2, t1, "Comment_hasTag_Tag", &[]);

    // Unified HAS_TAG edges for Q5/Q8 chain tests
    b.rel(m1, t1, "HAS_TAG", &[]);
    b.rel(m1, t2, "HAS_TAG", &[]);
    b.rel(m2, t1, "HAS_TAG", &[]);
    b.rel(r1, t2, "HAS_TAG", &[]);
    b.rel(r2, t1, "HAS_TAG", &[]);
    b.rel(r2, t2, "HAS_TAG", &[]);

    // Creators
    b.rel(m1, p1, "HAS_CREATOR", &[]);
    b.rel(m2, p2, "HAS_CREATOR", &[]);
    b.rel(m3, p1, "HAS_CREATOR", &[]);
    b.rel(m4, p2, "HAS_CREATOR", &[]);

    // Replies
    b.rel(r1, m1, "REPLY_OF", &[]);
    b.rel(r2, m1, "REPLY_OF", &[]);
    b.rel(r1, m2, "REPLY_OF", &[]);
    b.rel(r2, m2, "REPLY_OF", &[]);

    // Likes
    b.rel(p1, m1, "LIKES", &[]);
    b.rel(p2, m1, "LIKES", &[]);
    b.rel(p1, m2, "LIKES", &[]);

    if let Some(d) = dual {
        b.rel(d, t1, "Post_hasTag_Tag", &[]);
        b.rel(d, t2, "Comment_hasTag_Tag", &[]);
        b.rel(d, top1, "Post_hasTopic_Topic", &[]);
        b.rel(d, t1, "HAS_TAG", &[]);
        b.rel(d, p1, "HAS_CREATOR", &[]);
        b.rel(r1, d, "REPLY_OF", &[]);
        b.rel(p2, d, "LIKES", &[]);
    }

    b.done()
}

fn total_hops(records: &[ClauseMetricsRecord]) -> u64 {
    records.iter().map(|r| r.reads.hops).sum()
}

fn total_node_reads(records: &[ClauseMetricsRecord]) -> u64 {
    records.iter().map(|r| r.reads.node_reads).sum()
}

fn assert_off_walker(records: &[ClauseMetricsRecord], label: &str) {
    assert!(
        records.iter().all(|r| r.kernel != Some(KernelRung::Walker)),
        "{label}: expected kernel engagement off Walker, got kernels: {:?}",
        records.iter().map(|r| r.kernel).collect::<Vec<_>>()
    );
}

fn assert_parity_with_walker(fixture: impl Fn() -> Graph, query: &str) {
    let got = exec_cypher(&fixture(), query);
    let expected = exec_cypher(&walk_only(fixture()), query);
    assert!(
        same_rows(&got, &expected),
        "walker parity mismatch for `{query}`: got {:?}, walker {:?}",
        got.rows,
        expected.rows
    );
}

#[test]
fn lsqb_q4_star_count_label_or_matches_message_and_deduplicates_overlap() {
    let q4_or = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Post|Comment)-[:HAS_CREATOR]->(:Person), \
                 (:Comment)-[:REPLY_OF]->(m), \
                 (m)<-[:LIKES]-(:Person) \
                 RETURN count(*) AS c";
    let q4_msg = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(:Person), \
                  (:Comment)-[:REPLY_OF]->(m), \
                  (m)<-[:LIKES]-(:Person) \
                  RETURN count(*) AS c";

    // With dual-labeled :Post:Comment node: counted ONCE, exact parity with :Message & walker.
    let g = label_or_fixture(true);
    let res_or = exec_cypher(&g, q4_or);
    let res_msg = exec_cypher(&g, q4_msg);
    assert!(same_rows(&res_or, &res_msg), "Q4 :Post|Comment vs :Message");
    assert_parity_with_walker(|| label_or_fixture(true), q4_or);

    let prof = profiled(&g, q4_or);
    assert_off_walker(&prof, "LSQB Q4 :Post|Comment");
    assert_eq!(total_hops(&prof), 0, "LSQB Q4 :Post|Comment must do 0 hops");
    assert!(
        total_node_reads(&prof) < 50,
        "LSQB Q4 :Post|Comment must stream label union, not full-store scan (reads={})",
        total_node_reads(&prof)
    );
}

#[test]
fn lsqb_q7_optional_star_label_or_matches_message_and_handles_opt_hub() {
    let q7_or = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Post|Comment)-[:HAS_CREATOR]->(:Person) \
                 OPTIONAL MATCH (:Comment)-[:REPLY_OF]->(m) \
                 OPTIONAL MATCH (m)<-[:LIKES]-(:Person) \
                 RETURN count(*) AS c";
    let q7_msg = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(:Person) \
                  OPTIONAL MATCH (:Comment)-[:REPLY_OF]->(m) \
                  OPTIONAL MATCH (m)<-[:LIKES]-(:Person) \
                  RETURN count(*) AS c";

    let g = label_or_fixture(true);
    assert!(same_rows(&exec_cypher(&g, q7_or), &exec_cypher(&g, q7_msg)));
    assert_parity_with_walker(|| label_or_fixture(true), q7_or);

    let prof = profiled(&g, q7_or);
    assert_off_walker(&prof, "LSQB Q7 :Post|Comment");
    assert_eq!(total_hops(&prof), 0, "LSQB Q7 :Post|Comment must do 0 hops");
    assert!(
        total_node_reads(&prof) < 50,
        "LSQB Q7 :Post|Comment must not full-store scan (reads={})",
        total_node_reads(&prof)
    );

    // Repeating `(m:Post|Comment)` on OPTIONAL MATCH hub still engages StarDegreePlan.
    let q7_repeat = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Post|Comment)-[:HAS_CREATOR]->(:Person) \
                     OPTIONAL MATCH (:Comment)-[:REPLY_OF]->(m:Post|Comment) \
                     RETURN count(*) AS c";
    assert_parity_with_walker(|| label_or_fixture(true), q7_repeat);
    let prof_rep = profiled(&g, q7_repeat);
    assert_off_walker(&prof_rep, "LSQB Q7 repeated opt hub");
    assert_eq!(total_hops(&prof_rep), 0);

    // Narrowing OPTIONAL MATCH hub to `(m:Post)` declines StarDegreePlan and matches walker.
    let q7_narrow = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Post|Comment)-[:HAS_CREATOR]->(:Person) \
                     OPTIONAL MATCH (:Comment)-[:REPLY_OF]->(m:Post) \
                     RETURN count(*) AS c";
    assert_parity_with_walker(|| label_or_fixture(true), q7_narrow);
}

#[test]
fn lsqb_q5_and_q8_morsel_pipeline_label_or_engages_without_full_scan() {
    // LSQB Q5 shape: 3-hop chain with :Post|Comment at slot 1 (both-end degree fold + LabelUnion).
    let q5_or = "MATCH (:Tag)<-[:HAS_TAG]-(message:Post|Comment)<-[:REPLY_OF]-(:Comment)-[:HAS_TAG]->(:Tag) \
                 RETURN count(*) AS c";
    let q5_msg =
        "MATCH (:Tag)<-[:HAS_TAG]-(message:Message)<-[:REPLY_OF]-(:Comment)-[:HAS_TAG]->(:Tag) \
                  RETURN count(*) AS c";

    let g = label_or_fixture(true);
    assert!(same_rows(&exec_cypher(&g, q5_or), &exec_cypher(&g, q5_msg)));
    assert_parity_with_walker(|| label_or_fixture(true), q5_or);

    let prof_q5 = profiled(&g, q5_or);
    assert_off_walker(&prof_q5, "LSQB Q5 :Post|Comment");
    assert!(
        total_node_reads(&prof_q5) < 50,
        "LSQB Q5 :Post|Comment must not full-store scan (reads={})",
        total_node_reads(&prof_q5)
    );

    // LSQB Q8 shape: 3-hop chain with negated EdgeExists cross-slot filter.
    let q8_or = "MATCH (t1:Tag)<-[:HAS_TAG]-(message:Post|Comment)<-[:REPLY_OF]-(:Comment)-[:HAS_TAG]->(t2:Tag) \
                 WHERE NOT (message)-[:HAS_TAG]->(t2) \
                 RETURN count(*) AS c";
    let q8_msg = "MATCH (t1:Tag)<-[:HAS_TAG]-(message:Message)<-[:REPLY_OF]-(:Comment)-[:HAS_TAG]->(t2:Tag) \
                  WHERE NOT (message)-[:HAS_TAG]->(t2) \
                  RETURN count(*) AS c";

    assert!(same_rows(&exec_cypher(&g, q8_or), &exec_cypher(&g, q8_msg)));
    assert_parity_with_walker(|| label_or_fixture(true), q8_or);
    let prof_q8 = profiled(&g, q8_or);
    assert_off_walker(&prof_q8, "LSQB Q8 :Post|Comment");
    assert!(
        total_node_reads(&prof_q8) < 50,
        "LSQB Q8 :Post|Comment must not full-store scan (reads={})",
        total_node_reads(&prof_q8)
    );

    // Start-node :Post|Comment in MorselPipeline (count and rows modes).
    let q_start_count = "MATCH (m:Post|Comment)-[:HAS_TAG]->(:Tag) RETURN count(*) AS c";
    let q_start_msg = "MATCH (m:Message)-[:HAS_TAG]->(:Tag) RETURN count(*) AS c";
    assert!(same_rows(
        &exec_cypher(&g, q_start_count),
        &exec_cypher(&g, q_start_msg)
    ));
    assert_parity_with_walker(|| label_or_fixture(true), q_start_count);
    let prof_start = profiled(&g, q_start_count);
    assert_off_walker(&prof_start, "MorselPipeline start :Post|Comment");
    assert!(
        total_node_reads(&prof_start) < 50,
        "MorselPipeline start :Post|Comment must stream label union (reads={})",
        total_node_reads(&prof_start)
    );
}

#[test]
fn conjunction_empty_and_non_empty_intersections_return_exact_counts() {
    let q4_conj = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Post:Comment)-[:HAS_CREATOR]->(:Person), \
                   (:Comment)-[:REPLY_OF]->(m), \
                   (m)<-[:LIKES]-(:Person) \
                   RETURN count(*) AS c";

    // Empty intersection (no node carries both :Post and :Comment): returns 0 cleanly.
    let g_empty = label_or_fixture(false);
    assert_eq!(
        exec_cypher(&g_empty, q4_conj).rows,
        vec![vec![Value::Int(0)]]
    );
    assert_parity_with_walker(|| label_or_fixture(false), q4_conj);
    let prof_empty = profiled(&g_empty, q4_conj);
    assert_off_walker(&prof_empty, "empty :Post:Comment conjunction");
    assert_eq!(total_hops(&prof_empty), 0);

    // Non-empty intersection (dual-labeled :Post:Comment node present): exact count.
    let g_dual = label_or_fixture(true);
    let res_dual = exec_cypher(&g_dual, q4_conj);
    assert_ne!(res_dual.rows, vec![vec![Value::Int(0)]]);
    assert_parity_with_walker(|| label_or_fixture(true), q4_conj);
    let prof_dual = profiled(&g_dual, q4_conj);
    assert_off_walker(&prof_dual, "non-empty :Post:Comment conjunction");
    assert_eq!(total_hops(&prof_dual), 0);
}

#[test]
fn perturbations_three_way_or_missing_label_and_leaf_disjunction() {
    // 1. 3-way disjunction :A|B|C with all overlap combinations.
    let three_way_fixture = || {
        let b = Builder::new();
        let x1 = b.prop_node("x1", &["X"], &[("id", Value::Int(1))]);
        let y1 = b.prop_node("y1", &["Y"], &[("id", Value::Int(2))]);
        let n_a = b.prop_node("a", &["A"], &[("id", Value::Int(10))]);
        let n_b = b.prop_node("b", &["B"], &[("id", Value::Int(11))]);
        let n_c = b.prop_node("c", &["C"], &[("id", Value::Int(12))]);
        let n_ab = b.prop_node("ab", &["A", "B"], &[("id", Value::Int(13))]);
        let n_ac = b.prop_node("ac", &["A", "C"], &[("id", Value::Int(14))]);
        let n_bc = b.prop_node("bc", &["B", "C"], &[("id", Value::Int(15))]);
        let n_abc = b.prop_node("abc", &["A", "B", "C"], &[("id", Value::Int(16))]);
        for i in 0..200 {
            b.prop_node(&format!("noise{i}"), &["Noise"], &[("id", Value::Int(i))]);
        }
        for h in [n_a, n_b, n_c, n_ab, n_ac, n_bc, n_abc] {
            b.rel(h, x1, "RX", &[]);
            b.rel(h, y1, "RY", &[]);
        }
        b.done()
    };

    let q_3way = "MATCH (:X)<-[:RX]-(h:A|B|C)-[:RY]->(:Y) RETURN count(*) AS c";
    assert_eq!(
        exec_cypher(&three_way_fixture(), q_3way).rows,
        vec![vec![Value::Int(7)]]
    );
    assert_parity_with_walker(three_way_fixture, q_3way);
    let prof_3way = profiled(&three_way_fixture(), q_3way);
    assert_off_walker(&prof_3way, "3-way :A|B|C");
    assert_eq!(total_hops(&prof_3way), 0);
    assert!(
        total_node_reads(&prof_3way) < 50,
        "3-way :A|B|C must not full-store scan (reads={})",
        total_node_reads(&prof_3way)
    );

    // 2. Missing / uncreated label in disjunction: :Post|Ghost, :Ghost|Post, :Ghost1|Ghost2.
    let g = label_or_fixture(true);
    for q in [
        "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Post|Ghost)-[:HAS_CREATOR]->(:Person), \
         (:Comment)-[:REPLY_OF]->(m) RETURN count(*) AS c",
        "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Ghost|Post)-[:HAS_CREATOR]->(:Person), \
         (:Comment)-[:REPLY_OF]->(m) RETURN count(*) AS c",
        "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Ghost1|Ghost2)-[:HAS_CREATOR]->(:Person), \
         (:Comment)-[:REPLY_OF]->(m) RETURN count(*) AS c",
    ] {
        assert_parity_with_walker(|| label_or_fixture(true), q);
        let prof = profiled(&g, q);
        assert_off_walker(&prof, q);
        assert_eq!(total_hops(&prof), 0, "missing-label disjunction must do 0 hops");
    }

    // 3. Leaf disjunction (:Tag|Topic) with homogeneous per-type endpoints -> engages StarDegreePlan!
    let q_leaf_or = "MATCH (:Tag|Topic)<-[:Post_hasTag_Tag|Post_hasTopic_Topic]-(m:Post|Comment)-[:HAS_CREATOR]->(:Person), \
                     (:Comment)-[:REPLY_OF]->(m) \
                     RETURN count(*) AS c";
    assert_parity_with_walker(|| label_or_fixture(true), q_leaf_or);
    let prof_leaf = profiled(&g, q_leaf_or);
    assert_off_walker(&prof_leaf, "leaf :Tag|Topic disjunction");
    assert_eq!(
        total_hops(&prof_leaf),
        0,
        "homogeneous leaf :Tag|Topic must do 0 hops"
    );
    assert!(
        total_node_reads(&prof_leaf) < 50,
        "leaf :Tag|Topic star must not full-store scan (reads={})",
        total_node_reads(&prof_leaf)
    );

    // 4. Leaf disjunction (:Tag|Ghost) with missing label on homogeneous :Tag edge -> engages!
    let q_leaf_ghost =
        "MATCH (:Tag|Ghost)<-[:Post_hasTag_Tag]-(m:Post|Comment)-[:HAS_CREATOR]->(:Person), \
                        (:Comment)-[:REPLY_OF]->(m) \
                        RETURN count(*) AS c";
    assert_parity_with_walker(|| label_or_fixture(true), q_leaf_ghost);
    let prof_leaf_ghost = profiled(&g, q_leaf_ghost);
    assert_off_walker(&prof_leaf_ghost, "leaf :Tag|Ghost disjunction");
    assert_eq!(total_hops(&prof_leaf_ghost), 0);

    // 5. Non-homogeneous leaf disjunction (:Tag|Topic) on mixed rel type -> declines cleanly & matches walker!
    let mixed_leaf_fixture = || {
        let b = Builder::new();
        let m1 = b.prop_node("m1", &["Post"], &[("id", Value::Int(1))]);
        let t1 = b.prop_node("t1", &["Tag"], &[("id", Value::Int(2))]);
        let top1 = b.prop_node("top1", &["Topic"], &[("id", Value::Int(3))]);
        let other = b.prop_node("o1", &["Other"], &[("id", Value::Int(4))]);
        let p1 = b.prop_node("p1", &["Person"], &[("id", Value::Int(5))]);
        b.rel(m1, t1, "MIXED_TAG", &[]);
        b.rel(m1, top1, "MIXED_TAG", &[]);
        b.rel(m1, other, "MIXED_TAG", &[]);
        b.rel(m1, p1, "HAS_CREATOR", &[]);
        b.done()
    };
    let q_mixed = "MATCH (:Tag|Topic)<-[:MIXED_TAG]-(m:Post|Comment)-[:HAS_CREATOR]->(:Person) \
                   RETURN count(*) AS c";
    assert_eq!(
        exec_cypher(&mixed_leaf_fixture(), q_mixed).rows,
        vec![vec![Value::Int(2)]]
    );
    assert_parity_with_walker(mixed_leaf_fixture, q_mixed);
}

#[test]
fn label_or_sees_uncommitted_write_overlay_mutations_with_walker_parity() {
    use crate::exec::test_support::exec_write_uncommitted;

    let g = label_or_fixture(false);
    g.begin_write().unwrap();

    // Uncommitted CreateNode (single label, dual label, and brand-new uninterned label),
    // AddLabels, RemoveLabels, and DeleteNode within an active write transaction.
    exec_write_uncommitted(
        &g,
        "CREATE (p_new:Post {id: 9001}), (dual_new:Post:Comment {id: 9002}), \
                (fresh:BrandNewLabel {id: 9003}), (t:Tag {id: 9010}), (u:Person {id: 9020}) \
         CREATE (p_new)-[:Post_hasTag_Tag]->(t), (p_new)-[:HAS_CREATOR]->(u), \
                (dual_new)-[:Post_hasTag_Tag]->(t), (dual_new)-[:HAS_CREATOR]->(u), \
                (fresh)-[:Post_hasTag_Tag]->(t), (fresh)-[:HAS_CREATOR]->(u)",
    );
    exec_write_uncommitted(&g, "MATCH (n:Noise {id: 100}) SET n:Post");
    exec_write_uncommitted(&g, "MATCH (n:Post {id: 1}) REMOVE n:Post");
    exec_write_uncommitted(&g, "MATCH (n:Comment {id: 2}) DETACH DELETE n");

    let queries = [
        "MATCH (m:Post|Comment) RETURN count(m) AS c",
        "MATCH (m:Post|Comment|BrandNewLabel) RETURN count(m) AS c",
        "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Post|Comment)-[:HAS_CREATOR]->(:Person) \
         RETURN count(*) AS c",
        "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Post|BrandNewLabel)-[:HAS_CREATOR]->(:Person) \
         RETURN count(*) AS c",
    ];
    for q in queries {
        let fast = exec_cypher(&g, q).rows;
        let baseline = crate::exec::kernels::with_kernels_disabled(|| exec_cypher(&g, q).rows);
        assert_eq!(fast, baseline, "uncommitted overlay parity failed for: {q}");
    }
    g.abort_write();
}
