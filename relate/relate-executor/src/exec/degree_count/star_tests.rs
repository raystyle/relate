//! Differential, perturbation, decline-gate, and `PROFILE` tests for general
//! N-arm star and optional-star `O(V)` degree-product folding (`LSQB Q4` & `Q7`).

use std::collections::BTreeMap;

use relate_core::Value;

use crate::exec::test_support::{
    assert_agrees_with_held, commit_scratch, exec_cypher, exec_write, profiled, profiled_params,
    same_rows, try_exec_cypher_params, walk_only, write_scratch, written_and_held, Builder,
};
use crate::graph::Graph;
use crate::metrics::{ClauseMetricsRecord, KernelRung};

/// Social-network message star fixture modeled on LSQB Q4 / Q7:
/// - `:Message:Post` and `:Message:Comment` multi-label hubs with varying degrees
///   (including 0-degree arms, multi-arm optional matches, and self-loops)
/// - `:Tag`, `:Person`, `:Comment` leaves
/// - Disjunctive tag types `:Post_hasTag_Tag` and `:Comment_hasTag_Tag`
fn lsqb_star_fixture() -> Graph {
    let b = Builder::new();
    let t1 = b.prop_node("t1", &["Tag"], &[("id", Value::Int(1))]);
    let t2 = b.prop_node("t2", &["Tag"], &[("id", Value::Int(2))]);
    let t3 = b.prop_node("t3", &["Tag"], &[("id", Value::Int(3))]);

    let p1 = b.prop_node("p1", &["Person"], &[("id", Value::Int(10))]);
    let p2 = b.prop_node("p2", &["Person"], &[("id", Value::Int(11))]);
    let p3 = b.prop_node("p3", &["Person"], &[("id", Value::Int(12))]);

    // m1: Post with tags, creator, replies, and likes (all 4 arms non-zero)
    let m1 = b.prop_node(
        "m1",
        &["Message", "Post"],
        &[("id", Value::Int(100)), ("score", Value::Int(10))],
    );
    // m2: Comment with tags and creator, NO replies, 2 likes
    let m2 = b.prop_node(
        "m2",
        &["Message", "Comment"],
        &[("id", Value::Int(101)), ("score", Value::Int(20))],
    );
    // m3: Post with tags and creator, 1 reply, NO likes
    let m3 = b.prop_node(
        "m3",
        &["Message", "Post"],
        &[("id", Value::Int(102)), ("score", Value::Int(30))],
    );
    // m4: Comment with tags and creator, NO replies, NO likes
    let m4 = b.prop_node(
        "m4",
        &["Message", "Comment"],
        &[("id", Value::Int(103)), ("score", Value::Int(40))],
    );
    // m5: Post with NO tags (0-degree required arm -> short-circuits!)
    let m5 = b.prop_node(
        "m5",
        &["Message", "Post"],
        &[("id", Value::Int(104)), ("score", Value::Int(50))],
    );
    // Replies (also :Comment, and m6 has a self-loop REPLY_OF to test self-loops)
    let r1 = b.prop_node("r1", &["Comment"], &[("id", Value::Int(200))]);
    let r2 = b.prop_node("r2", &["Comment"], &[("id", Value::Int(201))]);
    let m6 = b.prop_node(
        "m6",
        &["Message", "Comment"],
        &[("id", Value::Int(105)), ("score", Value::Int(60))],
    );

    // Tags (disjunctive rel types)
    b.rel(m1, t1, "Post_hasTag_Tag", &[]);
    b.rel(m1, t2, "Post_hasTag_Tag", &[]);
    b.rel(m2, t1, "Comment_hasTag_Tag", &[]);
    b.rel(m2, t3, "Comment_hasTag_Tag", &[]);
    b.rel(m3, t2, "Post_hasTag_Tag", &[]);
    b.rel(m4, t1, "Comment_hasTag_Tag", &[]);
    b.rel(m4, t2, "Comment_hasTag_Tag", &[]);
    b.rel(m4, t3, "Comment_hasTag_Tag", &[]);
    b.rel(m6, t1, "Comment_hasTag_Tag", &[]);

    // Creators
    b.rel(m1, p1, "HAS_CREATOR", &[]);
    b.rel(m2, p2, "HAS_CREATOR", &[]);
    b.rel(m3, p1, "HAS_CREATOR", &[]);
    b.rel(m3, p2, "HAS_CREATOR", &[]);
    b.rel(m4, p3, "HAS_CREATOR", &[]);
    b.rel(m5, p1, "HAS_CREATOR", &[]);
    b.rel(m6, p2, "HAS_CREATOR", &[]);

    // Replies
    b.rel(r1, m1, "REPLY_OF", &[]);
    b.rel(r2, m1, "REPLY_OF", &[]);
    b.rel(r1, m3, "REPLY_OF", &[]);
    b.rel(m6, m6, "REPLY_OF", &[]); // self-loop on m6!

    // Likes
    b.rel(p1, m1, "LIKES", &[]);
    b.rel(p2, m1, "LIKES", &[]);
    b.rel(p3, m1, "LIKES", &[]);
    b.rel(p1, m2, "LIKES", &[]);
    b.rel(p2, m2, "LIKES", &[]);
    b.rel(p3, m5, "LIKES", &[]);

    b.done()
}

fn total_hops(records: &[ClauseMetricsRecord]) -> u64 {
    records.iter().map(|r| r.reads.hops).sum()
}

fn total_walks(records: &[ClauseMetricsRecord]) -> u64 {
    records.iter().map(|r| r.reads.neighbor_walks).sum()
}

fn assert_off_walker(records: &[ClauseMetricsRecord], label: &str) {
    assert!(
        records.iter().all(|r| r.kernel != Some(KernelRung::Walker)),
        "{label}: expected star degree fold off Walker, got kernels: {:?}",
        records.iter().map(|r| r.kernel).collect::<Vec<_>>()
    );
}

fn assert_star_parity(fixture: impl Fn() -> Graph, query: &str) {
    let g = fixture();
    let got = exec_cypher(&g, query);
    let expected = exec_cypher(&walk_only(fixture()), query);
    assert!(
        same_rows(&got, &expected),
        "star parity mismatch for `{query}`: got {:?}, walker {:?}",
        got.rows,
        expected.rows
    );
}

#[test]
fn lsqb_q4_four_arm_star_disjunctive_types_and_multi_label_hub_parity_and_profile() {
    // Exact LSQB Q4 shape: 3 comma patterns, 4 arms, disjunctive rel types.
    let q4 = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(:Person), \
              (:Comment)-[:REPLY_OF]->(m), \
              (m)<-[:LIKES]-(:Person) \
              RETURN count(*) AS c";
    assert_star_parity(lsqb_star_fixture, q4);
    let prof = profiled(&lsqb_star_fixture(), q4);
    assert_off_walker(&prof, "LSQB Q4");
    assert_eq!(total_hops(&prof), 0, "LSQB Q4 must perform zero edge hops");

    // Multi-label `:Message:Post` hub variant.
    let q4_post = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message:Post)-[:HAS_CREATOR]->(:Person), \
                   (:Comment)-[:REPLY_OF]->(m), \
                   (m)<-[:LIKES]-(:Person) \
                   RETURN count(*) AS c";
    assert_star_parity(lsqb_star_fixture, q4_post);
    assert_off_walker(&profiled(&lsqb_star_fixture(), q4_post), "LSQB Q4 Post");

    // Dense star graph: verify O(V) degree reads and zero hops on high-cardinality product.
    let n = 100usize;
    let deg = 10usize;
    let b = Builder::new();
    let hubs: Vec<_> = (0..n)
        .map(|i| {
            b.prop_node(
                &format!("m{i}"),
                &["Message", "Post"],
                &[("id", Value::Int(i as i64))],
            )
        })
        .collect();
    let tags: Vec<_> = (0..deg)
        .map(|i| b.prop_node(&format!("t{i}"), &["Tag"], &[("id", Value::Int(i as i64))]))
        .collect();
    let people: Vec<_> = (0..deg)
        .map(|i| {
            b.prop_node(
                &format!("p{i}"),
                &["Person"],
                &[("id", Value::Int(i as i64))],
            )
        })
        .collect();
    let replies: Vec<_> = (0..deg)
        .map(|i| {
            b.prop_node(
                &format!("c{i}"),
                &["Comment"],
                &[("id", Value::Int(i as i64))],
            )
        })
        .collect();
    for &h in &hubs {
        for j in 0..deg {
            b.rel(h, tags[j], "Post_hasTag_Tag", &[]);
            b.rel(h, people[j], "HAS_CREATOR", &[]);
            b.rel(replies[j], h, "REPLY_OF", &[]);
            b.rel(people[j], h, "LIKES", &[]);
        }
    }
    let g = b.done();
    // 100 hubs * 10^4 = 1,000,000 paths answered in 400 degree reads!
    let res = exec_cypher(&g, q4_post);
    assert_eq!(
        res.rows,
        vec![vec![Value::Int((n * deg * deg * deg * deg) as i64)]]
    );
    let dense_prof = profiled(&g, q4_post);
    assert_off_walker(&dense_prof, "LSQB Q4 dense");
    assert_eq!(total_hops(&dense_prof), 0, "dense Q4 must do 0 hops");
    assert!(
        total_walks(&dense_prof) <= (4 * n as u64) + 50,
        "dense Q4 neighbor_walks must be O(V) (~{}), got {}",
        4 * n,
        total_walks(&dense_prof)
    );
}

#[test]
fn lsqb_q7_optional_star_and_multi_arm_optional_parity_and_profile() {
    // Exact LSQB Q7 shape: required 2-arm MATCH + 2 separate OPTIONAL MATCH clauses.
    let q7 = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(:Person) \
              OPTIONAL MATCH (:Comment)-[:REPLY_OF]->(m) \
              OPTIONAL MATCH (m)<-[:LIKES]-(:Person) \
              RETURN count(*) AS c";
    assert_star_parity(lsqb_star_fixture, q7);
    let prof = profiled(&lsqb_star_fixture(), q7);
    assert_off_walker(&prof, "LSQB Q7");
    assert_eq!(total_hops(&prof), 0, "LSQB Q7 must perform zero edge hops");

    // Multi-arm OPTIONAL MATCH: `(deg_reply * deg_like).max(1)` per hub.
    // Covers all 4 (reply, like) zero/non-zero quadrants across m1..m6.
    let q_multi_opt = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(:Person) \
                       OPTIONAL MATCH (:Comment)-[:REPLY_OF]->(m), (m)<-[:LIKES]-(:Person) \
                       RETURN count(*) AS c";
    assert_star_parity(lsqb_star_fixture, q_multi_opt);
    let multi_prof = profiled(&lsqb_star_fixture(), q_multi_opt);
    assert_off_walker(&multi_prof, "multi-arm OPTIONAL MATCH");
    assert_eq!(total_hops(&multi_prof), 0);
}

#[test]
fn count_required_var_engages_and_count_optional_var_declines_cleanly() {
    // count(m) and count(t) bind in required MATCH -> engage!
    for q in [
        "MATCH (t:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(p:Person) \
         OPTIONAL MATCH (c:Comment)-[:REPLY_OF]->(m) \
         RETURN count(m) AS c",
        "MATCH (t:Tag)<-[r:Post_hasTag_Tag|Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(p:Person) \
         OPTIONAL MATCH (c:Comment)-[:REPLY_OF]->(m) \
         RETURN count(t) AS c",
        "MATCH (t:Tag)<-[r:Post_hasTag_Tag|Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(p:Person) \
         OPTIONAL MATCH (c:Comment)-[:REPLY_OF]->(m) \
         RETURN count(r) AS c",
    ] {
        assert_star_parity(lsqb_star_fixture, q);
        let prof = profiled(&lsqb_star_fixture(), q);
        assert_off_walker(&prof, q);
        assert_eq!(total_hops(&prof), 0, "expected 0 hops for `{q}`");
    }

    // count(optional_var) MUST decline (openCypher does not count null rows) and match walker!
    let q_opt_var = "MATCH (t:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(p:Person) \
                     OPTIONAL MATCH (c:Comment)-[rr:REPLY_OF]->(m) \
                     RETURN count(c) AS c";
    assert_star_parity(lsqb_star_fixture, q_opt_var);
    let q_opt_rel = "MATCH (t:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(p:Person) \
                     OPTIONAL MATCH (c:Comment)-[rr:REPLY_OF]->(m) \
                     RETURN count(rr) AS c";
    assert_star_parity(lsqb_star_fixture, q_opt_rel);
}

#[test]
fn hub_where_bytecode_overlap_rules_optional_label_and_overlay_guards() {
    // 1. Hub WHERE with OR / NOT / $param compiles via NodeBytecode and engages.
    let mut params = BTreeMap::new();
    params.insert("min_score".to_string(), Value::Int(25));
    let q_where = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(:Person) \
                   WHERE (m.score >= $min_score OR m.id = 100) AND NOT (m.score = 40) \
                   OPTIONAL MATCH (:Comment)-[:REPLY_OF]->(m) \
                   RETURN count(*) AS c";
    let g = lsqb_star_fixture();
    let got = try_exec_cypher_params(&g, q_where, &params).unwrap();
    let g_walk = walk_only(lsqb_star_fixture());
    let expected = try_exec_cypher_params(&g_walk, q_where, &params).unwrap();
    assert!(same_rows(&got, &expected), "hub WHERE parity mismatch");
    let where_prof = profiled_params(&g, q_where, &params);
    assert_off_walker(&where_prof, "hub WHERE NodeBytecode");
    assert_eq!(total_hops(&where_prof), 0);

    // 2. Same rel-type overlap ACROSS separate OPTIONAL MATCH clauses is ADMITTED!
    let q_cross_opt_overlap = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(:Person) \
                               OPTIONAL MATCH (:Comment)-[:REPLY_OF]->(m) \
                               OPTIONAL MATCH (:Comment)-[:REPLY_OF]->(m) \
                               RETURN count(*) AS c";
    assert_star_parity(lsqb_star_fixture, q_cross_opt_overlap);
    let cross_prof = profiled(&lsqb_star_fixture(), q_cross_opt_overlap);
    assert_off_walker(&cross_prof, "cross-OPTIONAL overlap");
    assert_eq!(total_hops(&cross_prof), 0);

    // 3. Same rel-type overlap WITHIN the same MATCH clause MUST decline and match walker!
    let q_same_clause_overlap = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(:Person), \
                                 (:Comment)-[:REPLY_OF]->(m), \
                                 (:Comment)-[:REPLY_OF]->(m) \
                                 RETURN count(*) AS c";
    assert_star_parity(lsqb_star_fixture, q_same_clause_overlap);

    // 4. OPTIONAL MATCH adding a stricter label on `m` (e.g. `:Post` when required is `:Message`)
    //    MUST decline and match walker!
    let q_opt_new_label = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(:Person) \
                           OPTIONAL MATCH (:Comment)-[:REPLY_OF]->(m:Post) \
                           RETURN count(*) AS c";
    assert_star_parity(lsqb_star_fixture, q_opt_new_label);

    // 5. Uncommitted overlay MUST decline cleanly and reflect uncommitted writes!
    let g = lsqb_star_fixture();
    let q7 = "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(:Person) \
              OPTIONAL MATCH (:Comment)-[:REPLY_OF]->(m) \
              OPTIONAL MATCH (m)<-[:LIKES]-(:Person) \
              RETURN count(*) AS c";
    let scratch = write_scratch(&g);
    exec_write(
        &g,
        &scratch,
        "MATCH (m:Message {id: 103}), (p:Person {id: 10}) CREATE (p)-[:LIKES]->(m)",
    )
    .unwrap();
    let in_tx = exec_write(&g, &scratch, q7).unwrap();
    let g_walk = walk_only(lsqb_star_fixture());
    let scratch_walk = write_scratch(&g_walk);
    exec_write(
        &g_walk,
        &scratch_walk,
        "MATCH (m:Message {id: 103}), (p:Person {id: 10}) CREATE (p)-[:LIKES]->(m)",
    )
    .unwrap();
    let in_tx_walk = exec_write(&g_walk, &scratch_walk, q7).unwrap();
    assert!(same_rows(&in_tx, &in_tx_walk), "uncommitted overlay parity");
    commit_scratch(&g, scratch);
    let (w, h) = written_and_held(
        "MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(:Person) \
         OPTIONAL MATCH (:Comment)-[:REPLY_OF]->(m) \
         OPTIONAL MATCH (m)<-[:LIKES]-(:Person)",
        "RETURN count(*) AS c",
    );
    assert_agrees_with_held(lsqb_star_fixture, "star_q7", &w, &h);
}
