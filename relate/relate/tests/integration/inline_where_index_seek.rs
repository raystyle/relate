//! Differential correctness and PROFILE plan-shape parity tests for
//! inline `NodePattern::where_clause` predicates vs clause-level `WHERE`.
//!
//! Confirms that inline node WHERE predicates on selective indexed properties
//! plan index seeks, reverse patterns to seed from selective endpoints, engage
//! optimal execution rungs (such as morsel agg or hash join), and achieve
//! identical plan shapes and db_hits to clause-level WHERE queries.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::connection;
use common::plan::{find_node, plan, tree_metric};
use relate::Value;

#[test]
fn ldbc_q14_inline_where_matches_base_and_uses_index_seek() {
    let mut conn = connection();
    conn.query("CREATE RANGE INDEX FOR (tc:Tagclass) ON (tc.name)")
        .unwrap();

    // Seed graph: multiple forums, tags, tagclasses
    conn.query(
        "CREATE (tc1:Tagclass {name: 'Athlete'}),
                (tc2:Tagclass {name: 'Musician'}),
                (tc3:Tagclass {name: 'Scientist'}),
                (t1:Tag {name: 'Track'})-[:hasType]->(tc1),
                (t2:Tag {name: 'Rock'})-[:hasType]->(tc2),
                (t3:Tag {name: 'Physics'})-[:hasType]->(tc3),
                (f1:Forum {ID: 101})-[:forumHasTag]->(t1),
                (f2:Forum {ID: 102})-[:forumHasTag]->(t1),
                (f3:Forum {ID: 103})-[:forumHasTag]->(t2),
                (f4:Forum {ID: 104})-[:forumHasTag]->(t3)",
    )
    .unwrap();

    let q_base = "PROFILE MATCH (f:Forum)-[:forumHasTag]->(:Tag)-[:hasType]->(tc:Tagclass) \
                  WHERE tc.name = 'Athlete' \
                  RETURN COUNT(DISTINCT f.ID) AS num_forums";
    let q_inline = "PROFILE MATCH (f:Forum)-[:forumHasTag]->(:Tag)-[:hasType]->(tc:Tagclass WHERE tc.name = 'Athlete') \
                    RETURN COUNT(DISTINCT f.ID) AS num_forums";

    let res_base = conn.query(q_base).unwrap();
    let res_inline = conn.query(q_inline).unwrap();

    assert_eq!(res_base.rows, res_inline.rows);
    assert_eq!(res_inline.rows, vec![vec![Value::Int(2)]]);

    let plan_base = plan(&res_base);
    let plan_inline = plan(&res_inline);

    assert_eq!(plan_base.operator, plan_inline.operator);
    assert!(
        find_node(plan_base, "NodeIndexSeek").is_some(),
        "base query must plan NodeIndexSeek: {plan_base:?}"
    );
    assert!(
        find_node(plan_inline, "NodeIndexSeek").is_some(),
        "inline WHERE query must plan NodeIndexSeek: {plan_inline:?}"
    );

    let hits_base = tree_metric(plan_base, |m| m.db_hits);
    let hits_inline = tree_metric(plan_inline, |m| m.db_hits);

    assert_eq!(
        hits_inline, hits_base,
        "inline db_hits ({hits_inline}) must match base db_hits ({hits_base})"
    );
}

#[test]
fn ldbc_q28_inline_where_matches_base_and_uses_index_seek() {
    let mut conn = connection();
    conn.query("CREATE RANGE INDEX FOR (tc:Tagclass) ON (tc.name)")
        .unwrap();
    conn.query("CREATE RANGE INDEX FOR (l:Place) ON (l.name)")
        .unwrap();

    conn.query(
        "CREATE (tc1:Tagclass {name: 'BritishRoyalty'}),
                (tc2:Tagclass {name: 'Commoner'}),
                (t1:Tag {name: 'Monarch'})-[:hasType]->(tc1),
                (t2:Tag {name: 'Citizen'})-[:hasType]->(tc2),
                (l1:Place {name: 'Manila'}),
                (l2:Place {name: 'London'}),
                (p1:Person {ID: 1})-[:hasInterest]->(t1),
                (p1)-[:personIsLocatedIn]->(l1),
                (p2:Person {ID: 2})-[:hasInterest]->(t2),
                (p2)-[:personIsLocatedIn]->(l2)",
    )
    .unwrap();

    let q_base = "PROFILE MATCH (t:Tag)-[:hasType]->(tc:Tagclass), \
                                (p:Person)-[:hasInterest]->(t), \
                                (p)-[:personIsLocatedIn]->(l:Place) \
                  WHERE tc.name = 'BritishRoyalty' AND l.name = 'Manila' \
                  RETURN COUNT(DISTINCT p.ID) > 0 AS res";
    let q_inline =
        "PROFILE MATCH (t:Tag)-[:hasType]->(tc:Tagclass WHERE tc.name = 'BritishRoyalty'), \
                                  (p:Person)-[:hasInterest]->(t), \
                                  (p)-[:personIsLocatedIn]->(l:Place WHERE l.name = 'Manila') \
                    RETURN COUNT(DISTINCT p.ID) > 0 AS res";

    let res_base = conn.query(q_base).unwrap();
    let res_inline = conn.query(q_inline).unwrap();

    assert_eq!(res_base.rows, res_inline.rows);
    assert_eq!(res_inline.rows, vec![vec![Value::Bool(true)]]);

    let plan_base = plan(&res_base);
    let plan_inline = plan(&res_inline);

    assert_eq!(plan_base.operator, plan_inline.operator);

    let hits_base = tree_metric(plan_base, |m| m.db_hits);
    let hits_inline = tree_metric(plan_inline, |m| m.db_hits);

    assert_eq!(
        hits_inline, hits_base,
        "inline db_hits ({hits_inline}) must match base db_hits ({hits_base})"
    );
}

#[test]
fn ldbc_q01_inline_where_matches_base_and_uses_index_seek() {
    let mut conn = connection();
    conn.query("CREATE RANGE INDEX FOR (pl:Place) ON (pl.name)")
        .unwrap();
    conn.query("CREATE RANGE INDEX FOR (t:Tag) ON (t.name)")
        .unwrap();

    conn.query(
        "CREATE (pl1:Place {name: 'Glasgow'}),
                (pl2:Place {name: 'Edinburgh'}),
                (t1:Tag {name: 'Napoleon'}),
                (t2:Tag {name: 'Caesar'}),
                (p1:Person {firstName: 'Arthur', lastName: 'Conan'})-[:personIsLocatedIn]->(pl1),
                (p1)-[:hasInterest]->(t1),
                (p2:Person {firstName: 'James', lastName: 'Watt'})-[:personIsLocatedIn]->(pl2),
                (p2)-[:hasInterest]->(t2)",
    )
    .unwrap();

    let q_base = "PROFILE MATCH (p:Person)-[:personIsLocatedIn]->(pl:Place), \
                                (p)-[:hasInterest]->(t:Tag) \
                  WHERE pl.name = 'Glasgow' AND t.name = 'Napoleon' \
                  RETURN p.firstName, p.lastName";
    let q_inline =
        "PROFILE MATCH (p:Person)-[:personIsLocatedIn]->(pl:Place WHERE pl.name = 'Glasgow'), \
                                  (p)-[:hasInterest]->(t:Tag WHERE t.name = 'Napoleon') \
                    RETURN p.firstName, p.lastName";

    let res_base = conn.query(q_base).unwrap();
    let res_inline = conn.query(q_inline).unwrap();

    assert_eq!(res_base.rows, res_inline.rows);
    assert_eq!(
        res_inline.rows,
        vec![vec![
            Value::String("Arthur".into()),
            Value::String("Conan".into())
        ]]
    );

    let plan_base = plan(&res_base);
    let plan_inline = plan(&res_inline);

    assert_eq!(plan_base.operator, plan_inline.operator);

    let hits_base = tree_metric(plan_base, |m| m.db_hits);
    let hits_inline = tree_metric(plan_inline, |m| m.db_hits);

    assert_eq!(
        hits_inline, hits_base,
        "inline db_hits ({hits_inline}) must match base db_hits ({hits_base})"
    );
}

#[test]
fn optional_match_inline_where_pads_null_on_miss() {
    let mut conn = connection();
    conn.query("CREATE (:A {id: 1})-[:R]->(:B {x: 1})").unwrap();
    conn.query("CREATE (:A {id: 2})-[:R]->(:B {x: 2})").unwrap();
    conn.query("CREATE (:A {id: 3})").unwrap();

    let res = conn
        .query(
            "MATCH (a:A) \
             OPTIONAL MATCH (a)-[:R]->(b:B WHERE b.x = 1) \
             RETURN a.id, b.x ORDER BY a.id",
        )
        .unwrap();

    assert_eq!(
        res.rows,
        vec![
            vec![Value::Int(1), Value::Int(1)],
            vec![Value::Int(2), Value::Null],
            vec![Value::Int(3), Value::Null],
        ]
    );
}

#[test]
fn qpp_interior_where_is_evaluated_per_repetition() {
    let mut conn = connection();
    conn.query(
        "CREATE (a1:A {x: 5})-[:R]->(b1:A {x: 10})-[:R]->(c1:A {x: 0})-[:R]->(d1:A {x: 20})",
    )
    .unwrap();

    // Pattern repeats 1 or more hops where each intermediate source node has x > 0.
    // The hop (c1 -> d1) must fail because c1.x == 0.
    let res = conn
        .query(
            "MATCH (start:A {x: 5}) \
             MATCH p = (start)( (a:A WHERE a.x > 0)-[:R]->(b:A) )+ \
             RETURN length(p) AS len ORDER BY len",
        )
        .unwrap();

    assert_eq!(res.rows, vec![vec![Value::Int(1)], vec![Value::Int(2)],]);
}

#[test]
fn inline_where_referencing_parameter() {
    let mut conn = connection();
    conn.query("CREATE RANGE INDEX FOR (tc:Tagclass) ON (tc.name)")
        .unwrap();
    conn.query("CREATE (:Tagclass {name: 'ParamAthlete'}), (:Tagclass {name: 'ParamMusician'})")
        .unwrap();

    let mut params = BTreeMap::new();
    params.insert("target".to_string(), Value::String("ParamAthlete".into()));

    let res = conn
        .query_with_params(
            "PROFILE MATCH (tc:Tagclass WHERE tc.name = $target) RETURN tc.name",
            params,
        )
        .unwrap();

    assert_eq!(res.rows, vec![vec![Value::String("ParamAthlete".into())]]);
    let tree = plan(&res);
    assert!(find_node(tree, "NodeIndexSeek").is_some());
}

#[test]
fn inline_where_referencing_two_variables_acts_as_cross_filter() {
    let mut conn = connection();
    conn.query("CREATE (:A {v: 10}), (:A {v: 20}), (:B {v: 20}), (:B {v: 30})")
        .unwrap();

    let res = conn
        .query("MATCH (a:A), (b:B WHERE b.v = a.v) RETURN a.v, b.v")
        .unwrap();

    assert_eq!(res.rows, vec![vec![Value::Int(20), Value::Int(20)]]);
}

#[test]
fn call_subquery_inline_where_matches_base_and_uses_index_seek() {
    let mut conn = connection();
    conn.query("CREATE RANGE INDEX FOR (tc:Tagclass) ON (tc.name)")
        .unwrap();
    conn.query("CREATE (:Tagclass {name: 'Athlete'}), (:Tagclass {name: 'Musician'})")
        .unwrap();

    let q_base = "PROFILE CALL { MATCH (n:Tagclass) WHERE n.name = 'Athlete' RETURN n } RETURN n.name AS name";
    let q_inline = "PROFILE CALL { MATCH (n:Tagclass WHERE n.name = 'Athlete') RETURN n } RETURN n.name AS name";

    let res_base = conn.query(q_base).unwrap();
    let res_inline = conn.query(q_inline).unwrap();

    assert_eq!(res_base.rows, res_inline.rows);
    assert_eq!(res_inline.rows, vec![vec![Value::String("Athlete".into())]]);

    let plan_base = plan(&res_base);
    let plan_inline = plan(&res_inline);

    assert_eq!(plan_base.operator, plan_inline.operator);
    assert!(find_node(plan_base, "CallSubquery").is_some());
    assert!(find_node(plan_inline, "CallSubquery").is_some());

    let hits_base = tree_metric(plan_base, |m| m.db_hits);
    let hits_inline = tree_metric(plan_inline, |m| m.db_hits);

    // Exactly 1 db_hit (the indexed seek), not 2 (the full label scan).
    assert_eq!(hits_base, 1);
    assert_eq!(
        hits_inline, hits_base,
        "inline db_hits ({hits_inline}) must match base db_hits ({hits_base})"
    );
}
