//! ADR-0889: opt-in fixed-seed budgeted walk sampling
//! (`RELATE_PLAN_SAMPLE_BUDGET`) for high-uncertainty patterns.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::connection;
use common::plan::{plan, tree_metric};
use relate::Value;
use relate_core::with_plan_sample_budget;

fn seed_skewed_hub_graph(conn: &mut relate::Connection) {
    conn.query("CREATE INDEX user_id FOR (u:User) ON (u.id)")
        .unwrap();
    conn.query("CREATE INDEX post_id FOR (p:Post) ON (p.id)")
        .unwrap();
    // 1,000 users: User {id: 1} is a hub with 500 FOLLOWS edges (avg ~0.5,
    // uncertainty ~1,000x); the other 999 users have 0 edges.
    conn.query("UNWIND range(1, 1000) AS i CREATE (:User {id: i})")
        .unwrap();
    conn.query("UNWIND range(1, 500) AS j CREATE (:Topic {id: j})-[:IN_CAT]->(:Cat {id: j})")
        .unwrap();
    conn.query("UNWIND range(1, 100) AS k CREATE (:Post {id: k})")
        .unwrap();
    conn.query("MATCH (u:User {id: 1}), (t:Topic) CREATE (u)-[:FOLLOWS]->(t)")
        .unwrap();
    // Every Post has 5 TAG edges to Cat (uniform degree 5, uncertainty 1x);
    // Post {id: 1} connects to Cats 1..=5.
    conn.query(
        "MATCH (p:Post), (c:Cat) \
         WHERE c.id >= ((p.id - 1) % 99) * 5 + 1 AND c.id <= ((p.id - 1) % 99) * 5 + 5 \
         CREATE (p)-[:TAG]->(c)",
    )
    .unwrap();
}

fn first_match_details(result: &relate::QueryResult) -> &str {
    let root = plan(result);
    root.children
        .first()
        .expect("ProduceResults must wrap the MATCH plan node")
        .details
        .as_str()
}

#[test]
fn opt_in_budgeted_sampling_flips_skewed_hub_orientation_and_cuts_db_hits() {
    let mut conn = connection();
    seed_skewed_hub_graph(&mut conn);

    // Without sampling: User {id: 1} has avg degree 0.5 < Post {id: 1} avg
    // degree 5.0, so the planner starts from User {id: 1} and walks all 500
    // FOLLOWS -> IN_CAT edges.
    let q_base = "PROFILE MATCH (u:User {id: 1})-[:FOLLOWS]->(t:Topic)-[:IN_CAT]->(c:Cat)<-[:TAG]-(p:Post {id: 1}) \
                  RETURN t.id AS tid, c.id AS cid ORDER BY tid";
    let baseline = with_plan_sample_budget(0, || conn.query(q_base).unwrap());
    let base_hits = tree_metric(plan(&baseline), |m| m.db_hits);
    let base_details = first_match_details(&baseline);
    assert!(
        base_details.contains("u:User(id)") && base_details.contains("MorselPipeline"),
        "baseline must anchor on u:User(id) via MorselPipeline: {base_details}"
    );

    // With opt-in budgeted sampling: User's uncertainty (~1,000x) triggers
    // fixed-seed walk probing, which sees deg(User 1) = 500 vs deg(Post 1) = 5
    // and flips to start from Post {id: 1}.
    let q_sampled =
        "PROFILE MATCH (u:User {id: 1})-[:FOLLOWS]->(t:Topic)-[:IN_CAT]->(c:Cat)<-[:TAG]-(p:Post {id: 1}) \
         RETURN t.id AS tid_s, c.id AS cid_s ORDER BY tid_s";
    let sampled = with_plan_sample_budget(1_000, || conn.query(q_sampled).unwrap());
    let sampled_hits = tree_metric(plan(&sampled), |m| m.db_hits);
    let sampled_details = first_match_details(&sampled);
    assert!(
        sampled_details.contains("p:Post(id)") && sampled_details.contains("MorselPipeline"),
        "sampled plan must flip anchor to p:Post(id) on MorselPipeline: {sampled_details}"
    );

    assert_eq!(baseline.rows, sampled.rows);
    assert_eq!(sampled.rows.len(), 5);
    assert!(
        sampled_hits * 10 < base_hits,
        "budgeted sampling must flip away from the 500-edge hub and cut db_hits by >10x \
         (baseline={base_hits}, sampled={sampled_hits})"
    );

    // Syntactic perturbation: clause WHERE + $params lands on the same flipped
    // MorselPipeline plan and matching db_hits.
    let q_param =
        "PROFILE MATCH (u:User)-[:FOLLOWS]->(t:Topic)-[:IN_CAT]->(c:Cat)<-[:TAG]-(p:Post) \
         WHERE u.id = $uid AND p.id = $pid \
         RETURN t.id AS tid_p, c.id AS cid_p ORDER BY tid_p";
    let params = BTreeMap::from([
        ("uid".to_string(), Value::Int(1)),
        ("pid".to_string(), Value::Int(1)),
    ]);
    let sampled_param =
        with_plan_sample_budget(1_000, || conn.query_with_params(q_param, params).unwrap());
    assert_eq!(sampled_param.rows, sampled.rows);
    let param_details = first_match_details(&sampled_param);
    assert!(
        param_details.contains("p:Post(id)") && param_details.contains("MorselPipeline"),
        "parameterized WHERE perturbation must also flip to p:Post(id) on MorselPipeline: {param_details}"
    );
    assert!(
        tree_metric(plan(&sampled_param), |m| m.db_hits) * 10 < base_hits,
        "parameterized WHERE perturbation must achieve the same >10x db_hits reduction"
    );

    // Fixed seed: repeated sampled plans are deterministic.
    let q_sampled_2 =
        "PROFILE MATCH (u:User {id: 1})-[:FOLLOWS]->(t:Topic)-[:IN_CAT]->(c:Cat)<-[:TAG]-(p:Post {id: 1}) \
         RETURN t.id AS tid_s2, c.id AS cid_s2 ORDER BY tid_s2";
    let sampled_2 = with_plan_sample_budget(1_000, || conn.query(q_sampled_2).unwrap());
    assert_eq!(
        tree_metric(plan(&sampled_2), |m| m.db_hits),
        sampled_hits,
        "fixed-seed sampling must produce identical db_hits across runs"
    );
}

#[test]
fn low_uncertainty_uniform_graph_keeps_static_orientation() {
    let mut conn = connection();
    conn.query("CREATE INDEX a_id FOR (a:A) ON (a.id)").unwrap();
    conn.query("CREATE INDEX c_id FOR (c:C) ON (c.id)").unwrap();
    conn.query(
        "UNWIND range(1, 20) AS i CREATE (:A {id: i})-[:R1]->(:B {id: i})<-[:R2]-(:C {id: i})",
    )
    .unwrap();

    // Uniform degree 1 on both sides -> uncertainty = 1.0 < 10.0: sampling is
    // gated off and static orientation (written A -> B <- C) is preserved.
    let q = "PROFILE MATCH (a:A {id: 1})-[:R1]->(b:B)<-[:R2]-(c:C {id: 1}) RETURN b.id AS bid";
    let res = with_plan_sample_budget(1_000, || conn.query(q).unwrap());
    assert_eq!(res.rows.len(), 1);
    let details = first_match_details(&res);
    assert!(
        details.contains("a:A(id)"),
        "low-uncertainty uniform graph must keep static written anchor a:A(id): {details}"
    );
}
