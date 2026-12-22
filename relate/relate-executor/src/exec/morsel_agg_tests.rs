//! Unit and differential tests for composable morsel aggregate sink (ADR-0730).

use relate_core::Value;

use super::agg_fold::take_path_fold_bindings;
use super::test_support::{exec_cypher, Builder};
use crate::graph::Graph;

fn test_linear_graph() -> Graph {
    let b = Builder::new();
    // Build 5-hop paths: a -> b -> c -> d -> e -> f
    // Multiple paths with varying property values and nulls.
    for i in 0..10 {
        let a = b.node(&format!("a{i}"), &["A"]);
        let val_b = if i % 2 == 0 {
            Some(i as i64 * 10)
        } else {
            None
        };
        let b_node = b.prop_node(
            &format!("b{i}"),
            &["B"],
            &[
                ("val", val_b.map(Value::Int).unwrap_or(Value::Null)),
                ("grp", Value::String(if i < 5 { "g1" } else { "g2" }.into())),
            ],
        );
        let c = b.prop_node(
            &format!("c{i}"),
            &["C"],
            &[("score", Value::Int((i as i64 + 1) * 5))],
        );
        let d = b.node(&format!("d{i}"), &["D"]);
        let e = b.node(&format!("e{i}"), &["E"]);
        let f = b.prop_node(
            &format!("f{i}"),
            &["F"],
            &[("weight", Value::Int(i as i64 * 2))],
        );

        b.rel(a, b_node, "R", &[]);
        b.rel(b_node, c, "R", &[]);
        b.rel(c, d, "R", &[]);
        b.rel(d, e, "R", &[]);
        b.rel(e, f, "R", &[]);
    }
    b.done()
}

#[test]
fn morsel_agg_ungrouped_1_to_5_hops() {
    let g = test_linear_graph();

    // 1-hop
    let _ = take_path_fold_bindings();
    let r1 = exec_cypher(
        &g,
        "MATCH (a:A)-[:R]->(b:B) RETURN count(*) AS c, sum(b.val) AS s, min(b.val) AS mi, max(b.val) AS ma",
    );
    assert_eq!(
        r1.rows,
        vec![vec![
            Value::Int(10),
            Value::Int(200), // 0 + 20 + 40 + 60 + 80
            Value::Int(0),
            Value::Int(80),
        ]]
    );
    assert!(take_path_fold_bindings() >= 10);

    // 2-hop
    let r2 = exec_cypher(
        &g,
        "MATCH (a:A)-[:R]->()-[:R]->(c:C) RETURN count(*) AS c, sum(c.score) AS s, min(c.score) AS mi, max(c.score) AS ma",
    );
    assert_eq!(
        r2.rows,
        vec![vec![
            Value::Int(10),
            Value::Int(275), // sum of 5..50
            Value::Int(5),
            Value::Int(50),
        ]]
    );

    // 3-hop
    let r3 = exec_cypher(
        &g,
        "MATCH (a:A)-[:R]->()-[:R]->()-[:R]->(d:D) RETURN count(*) AS c",
    );
    assert_eq!(r3.rows, vec![vec![Value::Int(10)]]);

    // 5-hop
    let r5 = exec_cypher(
        &g,
        "MATCH (a:A)-[:R]->()-[:R]->()-[:R]->()-[:R]->()-[:R]->(f:F) \
         RETURN count(*) AS c, sum(f.weight) AS s, min(f.weight) AS mi, max(f.weight) AS ma",
    );
    assert_eq!(
        r5.rows,
        vec![vec![
            Value::Int(10),
            Value::Int(90), // sum of 0, 2, ..., 18 = 90
            Value::Int(0),
            Value::Int(18),
        ]]
    );
}

#[test]
fn morsel_agg_grouped_by_node_id_and_props() {
    let g = test_linear_graph();

    // Grouped by single NodeId slot
    let r_node = exec_cypher(
        &g,
        "MATCH (a:A)-[:R]->(b:B) RETURN a, count(*) AS c ORDER BY c DESC LIMIT 3",
    );
    assert_eq!(r_node.rows.len(), 3);
    for row in &r_node.rows {
        assert_eq!(row[1], Value::Int(1));
    }

    // Grouped by node property
    let r_prop = exec_cypher(
        &g,
        "MATCH (a:A)-[:R]->(b:B) RETURN b.grp AS grp, count(*) AS c, sum(b.val) AS s ORDER BY grp",
    );
    assert_eq!(
        r_prop.rows,
        vec![
            vec![Value::String("g1".into()), Value::Int(5), Value::Int(60)], // 0 + 20 + 40
            vec![Value::String("g2".into()), Value::Int(5), Value::Int(140)], // 60 + 80
        ]
    );
}

#[test]
fn morsel_agg_distinct_variants() {
    let b = Builder::new();
    let n1 = b.node("n1", &["User"]);
    let n2 = b.node("n2", &["User"]);
    let i1 = b.prop_node("i1", &["Item"], &[("score", Value::Int(10))]);
    let i2 = b.prop_node("i2", &["Item"], &[("score", Value::Int(10))]);
    let i3 = b.prop_node("i3", &["Item"], &[("score", Value::Int(20))]);

    b.rel(n1, i1, "BUYS", &[]);
    b.rel(n1, i2, "BUYS", &[]);
    b.rel(n2, i2, "BUYS", &[]);
    b.rel(n2, i3, "BUYS", &[]);

    let g = b.done();

    let res = exec_cypher(
        &g,
        "MATCH (u:User)-[:BUYS]->(i:Item) \
         RETURN count(i) AS ci, count(DISTINCT i) AS cdi, \
                count(i.score) AS cs, count(DISTINCT i.score) AS cds, \
                sum(i.score) AS sum_all, sum(DISTINCT i.score) AS sum_dist, \
                collect(DISTINCT i.score) AS col_dist",
    );
    assert_eq!(
        res.rows,
        vec![vec![
            Value::Int(4),
            Value::Int(3),
            Value::Int(4),
            Value::Int(2),
            Value::Int(50), // 10 + 10 + 10 + 20
            Value::Int(30), // 10 + 20
            Value::List(vec![Value::Int(10), Value::Int(20)].into()),
        ]]
    );
}

#[test]
fn morsel_agg_predicate_perturbations() {
    let g = test_linear_graph();

    // Base query
    let base = exec_cypher(
        &g,
        "MATCH (a:A)-[:R]->(b:B) WHERE b.val = 20 RETURN count(*) AS c",
    );
    assert_eq!(base.rows, vec![vec![Value::Int(1)]]);

    // OR predicate
    let or_res = exec_cypher(
        &g,
        "MATCH (a:A)-[:R]->(b:B) WHERE b.val = 20 OR b.val = 40 RETURN count(*) AS c, sum(b.val) AS s",
    );
    assert_eq!(or_res.rows, vec![vec![Value::Int(2), Value::Int(60)]]);

    // NOT predicate
    let not_res = exec_cypher(
        &g,
        "MATCH (a:A)-[:R]->(b:B) WHERE NOT (b.grp = \"g1\") RETURN count(*) AS c",
    );
    assert_eq!(not_res.rows, vec![vec![Value::Int(5)]]);

    // Reversed direction
    let rev_res = exec_cypher(
        &g,
        "MATCH (b:B)<-[:R]-(a:A) WHERE b.grp = \"g1\" RETURN count(*) AS c",
    );
    assert_eq!(rev_res.rows, vec![vec![Value::Int(5)]]);
}

#[test]
fn morsel_agg_empty_and_null_semantics() {
    let g = Graph::default();

    // Empty graph ungrouped
    let empty_ungrouped = exec_cypher(
        &g,
        "MATCH (a:A)-[:R]->(b:B) \
         RETURN count(*) AS c, count(b.val) AS cb, sum(b.val) AS s, \
                avg(b.val) AS a, min(b.val) AS mi, max(b.val) AS ma, collect(b.val) AS col",
    );
    assert_eq!(
        empty_ungrouped.rows,
        vec![vec![
            Value::Int(0),
            Value::Int(0),
            Value::Int(0), // Cypher sum() over empty set is 0
            Value::Null,
            Value::Null,
            Value::Null,
            Value::List(vec![].into()),
        ]]
    );

    // Empty graph grouped
    let empty_grouped = exec_cypher(
        &g,
        "MATCH (a:A)-[:R]->(b:B) RETURN a.id AS id, count(*) AS c",
    );
    assert!(empty_grouped.rows.is_empty());

    // Non-empty graph with all-null property values
    let b = Builder::new();
    let a1 = b.node("a1", &["A"]);
    let b1 = b.prop_node("b1", &["B"], &[("val", Value::Null)]);
    b.rel(a1, b1, "R", &[]);
    let g2 = b.done();

    let all_null_res = exec_cypher(
        &g2,
        "MATCH (a:A)-[:R]->(b:B) RETURN count(b.val) AS c, sum(b.val) AS s",
    );
    assert_eq!(all_null_res.rows, vec![vec![Value::Int(0), Value::Int(0)]]);
}

#[test]
fn morsel_agg_cyclic_patterns() {
    let b = Builder::new();
    let n0 = b.node("n0", &["N"]);
    let n1 = b.node("n1", &["N"]);
    let n2 = b.node("n2", &["N"]);

    b.rel(n0, n0, "LOOP", &[]); // self-loop
    b.rel(n1, n2, "E", &[]);
    b.rel(n2, n1, "E", &[]); // cycle n1 <-> n2

    let g = b.done();

    // Self loop
    let self_loop = exec_cypher(&g, "MATCH (x:N)-[:LOOP]->(x) RETURN count(*) AS c");
    assert_eq!(self_loop.rows, vec![vec![Value::Int(1)]]);

    // 2-hop cycle
    let cycle = exec_cypher(&g, "MATCH (a:N)-[:E]->(b:N)-[:E]->(a) RETURN count(*) AS c");
    assert_eq!(cycle.rows, vec![vec![Value::Int(2)]]);
}

#[test]
fn morsel_agg_comma_patterns_joined() {
    let b = Builder::new();
    let c1 = b.prop_node("c1", &["Comment"], &[("id", Value::Int(1))]);
    let c2 = b.prop_node("c2", &["Comment"], &[("id", Value::Int(2))]);
    let t1 = b.prop_node(
        "t1",
        &["Tag"],
        &[("name", Value::String("Copernicus".into()))],
    );
    let p1 = b.prop_node("p1", &["Place"], &[("name", Value::String("India".into()))]);

    b.rel(c1, t1, "HAS_TAG", &[]);
    b.rel(c1, p1, "IN_PLACE", &[]);
    b.rel(c2, t1, "HAS_TAG", &[]);
    b.rel(c2, p1, "IN_PLACE", &[]);

    let g = b.done();

    let res = exec_cypher(
        &g,
        "MATCH (c:Comment)-[:HAS_TAG]->(t:Tag), (c)-[:IN_PLACE]->(l:Place) \
         WHERE t.name = \"Copernicus\" \
         RETURN l.name AS name, count(c.id) AS count \
         ORDER BY count DESC",
    );
    assert_eq!(
        res.rows,
        vec![vec![Value::String("India".into()), Value::Int(2)]]
    );
}

#[test]
fn morsel_agg_comma_patterns_merges_labels_on_shared_node() {
    let b = Builder::new();
    let a = b.node("a", &["A"]);
    let b_node = b.node("b", &["B"]);
    // Hub node has BOTH H1 and H2 labels
    let h_both = b.node("h1", &["H1", "H2"]);
    // Another hub node has only H1
    let h_only1 = b.node("h2", &["H1"]);

    b.rel(a, h_both, "R1", &[]);
    b.rel(b_node, h_both, "R2", &[]);

    b.rel(a, h_only1, "R1", &[]);
    b.rel(b_node, h_only1, "R2", &[]);

    let g = b.done();

    // Query requires h to satisfy both :H1 and :H2
    let res = exec_cypher(
        &g,
        "MATCH (a:A)-[:R1]->(h:H1), (b:B)-[:R2]->(h:H2) RETURN count(*) AS c",
    );
    // Only h_both matches both labels, so exactly 1 path
    assert_eq!(res.rows, vec![vec![Value::Int(1)]]);
}

#[test]
fn morsel_agg_snw_q1_differential() {
    let b = Builder::new();
    let p1 = b.prop_node(
        "p1",
        &["Person"],
        &[
            ("personID", Value::Int(101)),
            ("name", Value::String("Alice".into())),
        ],
    );
    let p2 = b.prop_node(
        "p2",
        &["Person"],
        &[
            ("personID", Value::Int(102)),
            ("name", Value::String("Bob".into())),
        ],
    );
    let p3 = b.prop_node(
        "p3",
        &["Person"],
        &[
            ("personID", Value::Int(103)),
            ("name", Value::String("Charlie".into())),
        ],
    );
    let _p4 = b.prop_node(
        "p4",
        &["Person"],
        &[
            ("personID", Value::Int(104)),
            ("name", Value::String("Dave".into())),
        ],
    );

    let f1 = b.node("f1", &["Person"]);
    let f2 = b.node("f2", &["Person"]);
    let f3 = b.node("f3", &["Person"]);
    let f4 = b.node("f4", &["Person"]);

    // p1 has 3 followers (f1, f2, f3)
    b.rel(f1, p1, "FOLLOWS", &[]);
    b.rel(f2, p1, "FOLLOWS", &[]);
    b.rel(f3, p1, "FOLLOWS", &[]);

    // p2 has 2 followers (f1, f4)
    b.rel(f1, p2, "FOLLOWS", &[]);
    b.rel(f4, p2, "FOLLOWS", &[]);

    // p3 has 1 follower (f2)
    b.rel(f2, p3, "FOLLOWS", &[]);

    let g = b.done();

    let _ = take_path_fold_bindings();
    let query = "MATCH (f:Person)-[:FOLLOWS]->(p:Person) \
                 RETURN p.personID, p.name, count(f) AS c \
                 ORDER BY c DESC LIMIT 3";
    let res = exec_cypher(&g, query);

    assert!(take_path_fold_bindings() > 0, "morsel agg must be engaged");

    let oracle_query = "MATCH (f:Person)-[:FOLLOWS]->(p:Person) \
                        WITH f, p \
                        RETURN p.personID, p.name, count(f) AS c \
                        ORDER BY c DESC LIMIT 3";
    let oracle = exec_cypher(&g, oracle_query);

    assert_eq!(res.rows, oracle.rows);
    assert_eq!(
        res.rows,
        vec![
            vec![
                Value::Int(101),
                Value::String("Alice".into()),
                Value::Int(3),
            ],
            vec![Value::Int(102), Value::String("Bob".into()), Value::Int(2),],
            vec![
                Value::Int(103),
                Value::String("Charlie".into()),
                Value::Int(1),
            ],
        ]
    );
}

#[test]
fn morsel_agg_colliding_property_tuples_merge() {
    let b = Builder::new();
    // Two distinct Person nodes sharing (personID=101, name="Alice")
    let p1a = b.prop_node(
        "p1a",
        &["Person"],
        &[
            ("personID", Value::Int(101)),
            ("name", Value::String("Alice".into())),
            ("weight", Value::Int(10)),
            ("score", Value::Float(2.5)),
        ],
    );
    let p1b = b.prop_node(
        "p1b",
        &["Person"],
        &[
            ("personID", Value::Int(101)),
            ("name", Value::String("Alice".into())),
            ("weight", Value::Int(20)),
            ("score", Value::Float(7.5)),
        ],
    );

    // Two distinct Person nodes sharing (personID=Null, name=Null)
    let p2a = b.prop_node(
        "p2a",
        &["Person"],
        &[
            ("personID", Value::Null),
            ("name", Value::Null),
            ("weight", Value::Int(5)),
            ("score", Value::Float(1.0)),
        ],
    );
    let p2b = b.prop_node(
        "p2b",
        &["Person"],
        &[
            ("personID", Value::Null),
            ("name", Value::Null),
            ("weight", Value::Null),
            ("score", Value::Null),
        ],
    );

    // Distinct Person node with unique properties
    let p3 = b.prop_node(
        "p3",
        &["Person"],
        &[
            ("personID", Value::Int(103)),
            ("name", Value::String("Bob".into())),
            ("weight", Value::Int(100)),
            ("score", Value::Float(50.0)),
        ],
    );

    let f1 = b.node("f1", &["Person"]);
    let f2 = b.node("f2", &["Person"]);
    let f3 = b.node("f3", &["Person"]);
    let f4 = b.node("f4", &["Person"]);

    b.rel(f1, p1a, "FOLLOWS", &[]);
    b.rel(f2, p1a, "FOLLOWS", &[]);
    b.rel(f3, p1b, "FOLLOWS", &[]);

    b.rel(f1, p2a, "FOLLOWS", &[]);
    b.rel(f4, p2b, "FOLLOWS", &[]);

    b.rel(f2, p3, "FOLLOWS", &[]);

    let g = b.done();

    let _ = take_path_fold_bindings();
    let query = "MATCH (f:Person)-[:FOLLOWS]->(p:Person) \
                 RETURN p.personID AS pid, p.name AS name, \
                        count(*) AS c_star, \
                        count(f) AS c_f, \
                        sum(p.weight) AS sum_w, \
                        avg(p.score) AS avg_s, \
                        min(p.weight) AS min_w, \
                        max(p.weight) AS max_w, \
                        collect(p.weight) AS col_w \
                 ORDER BY c_star DESC, pid, name";
    let res = exec_cypher(&g, query);
    assert!(take_path_fold_bindings() > 0, "morsel agg must be engaged");

    let oracle_query = "MATCH (f:Person)-[:FOLLOWS]->(p:Person) \
                        WITH f, p \
                        RETURN p.personID AS pid, p.name AS name, \
                               count(*) AS c_star, \
                               count(f) AS c_f, \
                               sum(p.weight) AS sum_w, \
                               avg(p.score) AS avg_s, \
                               min(p.weight) AS min_w, \
                               max(p.weight) AS max_w, \
                               collect(p.weight) AS col_w \
                        ORDER BY c_star DESC, pid, name";
    let oracle = exec_cypher(&g, oracle_query);

    assert_eq!(res.rows, oracle.rows);
}

#[test]
fn morsel_agg_distinct_with_node_prop_fallback_to_general() {
    let b = Builder::new();
    // Two distinct Person nodes sharing name="Shared"
    let p1 = b.prop_node(
        "p1",
        &["Person"],
        &[("name", Value::String("Shared".into()))],
    );
    let p2 = b.prop_node(
        "p2",
        &["Person"],
        &[("name", Value::String("Shared".into()))],
    );

    let f1 = b.node("f1", &["Person"]);
    let f2 = b.node("f2", &["Person"]);

    // f1 follows BOTH p1 and p2!
    b.rel(f1, p1, "FOLLOWS", &[]);
    b.rel(f1, p2, "FOLLOWS", &[]);
    // f2 follows p2
    b.rel(f2, p2, "FOLLOWS", &[]);

    let g = b.done();

    // With DISTINCT f, the distinct set must span across both p1 and p2 (count = 2, f1 and f2)
    let query = "MATCH (f:Person)-[:FOLLOWS]->(p:Person) \
                 RETURN p.name, count(DISTINCT f) AS c";
    let res = exec_cypher(&g, query);

    let oracle_query = "MATCH (f:Person)-[:FOLLOWS]->(p:Person) \
                        WITH f, p \
                        RETURN p.name, count(DISTINCT f) AS c";
    let oracle = exec_cypher(&g, oracle_query);

    assert_eq!(res.rows, oracle.rows);
    assert_eq!(
        res.rows,
        vec![vec![Value::String("Shared".into()), Value::Int(2)]]
    );
}

#[test]
fn morsel_agg_mixed_node_and_node_prop_keys() {
    let b = Builder::new();
    let p1 = b.prop_node(
        "p1",
        &["Person"],
        &[("name", Value::String("SameName".into()))],
    );
    let p2 = b.prop_node(
        "p2",
        &["Person"],
        &[("name", Value::String("SameName".into()))],
    );

    let f1 = b.node("f1", &["Person"]);
    let f2 = b.node("f2", &["Person"]);
    let f3 = b.node("f3", &["Person"]);

    b.rel(f1, p1, "FOLLOWS", &[]);
    b.rel(f2, p1, "FOLLOWS", &[]);
    b.rel(f3, p2, "FOLLOWS", &[]);

    let g = b.done();

    let _ = take_path_fold_bindings();
    let query = "MATCH (f:Person)-[:FOLLOWS]->(p:Person) \
                 RETURN p, p.name, count(f) AS c \
                 ORDER BY c DESC";
    let res = exec_cypher(&g, query);
    assert!(take_path_fold_bindings() > 0, "morsel agg must be engaged");

    let oracle_query = "MATCH (f:Person)-[:FOLLOWS]->(p:Person) \
                        WITH f, p \
                        RETURN p, p.name, count(f) AS c \
                        ORDER BY c DESC";
    let oracle = exec_cypher(&g, oracle_query);

    assert_eq!(res.rows, oracle.rows);
    assert_eq!(res.rows.len(), 2);
    assert_eq!(res.rows[0][2], Value::Int(2));
    assert_eq!(res.rows[1][2], Value::Int(1));
}

#[test]
fn rel8_1531_two_hop_fixed_endpoint_csr_intersect_pokec_q07_parity_and_self_loop() {
    let b = Builder::new();
    let u1 = b.prop_node("u1", &["User"], &[("ID", Value::Int(5867))]);
    let u2 = b.prop_node("u2", &["User"], &[("ID", Value::Int(1891))]);
    let mut mids = Vec::new();
    for i in 0..40 {
        let m = b.prop_node(&format!("m{i}"), &["User"], &[("ID", Value::Int(i))]);
        mids.push(m);
    }
    // u1 knows 0..30; u2 knows 20..40 -> 10 common friends (20..30), plus parallel edge on m25.
    for &m in &mids[0..30] {
        b.rel(u1, m, "KNOWS", &[]);
    }
    for &m in &mids[20..40] {
        b.rel(u2, m, "KNOWS", &[]);
    }
    b.rel(u2, mids[25], "KNOWS", &[]);
    // Also attach noise edges from mids to other nodes to verify O(deg(u1)+deg(u2)) avoids expanding them.
    for i in 0..30 {
        b.rel(mids[i], mids[(i + 1) % 40], "KNOWS", &[]);
    }
    let g = b.done();
    super::test_support::exec_autocommit(&g, "CREATE INDEX user_id FOR (u:User) ON (u.ID)")
        .expect("index");

    // Pokec q07: directed common friends count (with parallel edge multiplicity = 11)
    let _ = super::morsel_two_hop_intersect::take_two_hop_intersect_engagements();
    let q07 = "MATCH (:User {ID: 5867})-[:KNOWS]->(f:User)<-[:KNOWS]-(:User {ID: 1891}) \
               RETURN count(f) AS common";
    let q07_oracle = "MATCH (a:User {ID: 5867})-[:KNOWS]->(f:User)<-[:KNOWS]-(b:User {ID: 1891}) \
                      WITH a, f, b RETURN count(f) AS common";
    assert_eq!(exec_cypher(&g, q07).rows, exec_cypher(&g, q07_oracle).rows);
    assert_eq!(exec_cypher(&g, q07).rows, vec![vec![Value::Int(11)]]);
    assert!(
        super::morsel_two_hop_intersect::take_two_hop_intersect_engagements() >= 1,
        "Pokec q07 shape must engage bidirectional 2-hop CSR intersection"
    );

    // Same-endpoint (DifferentRelationships must exclude rid0 == rid1)
    let q_same = "MATCH (:User {ID: 5867})-[:KNOWS]->(f:User)<-[:KNOWS]-(:User {ID: 5867}) \
                  RETURN count(f) AS c";
    let q_same_oracle =
        "MATCH (a:User {ID: 5867})-[:KNOWS]->(f:User)<-[:KNOWS]-(b:User {ID: 5867}) \
         WITH a, f, b RETURN count(f) AS c";
    assert_eq!(
        exec_cypher(&g, q_same).rows,
        exec_cypher(&g, q_same_oracle).rows
    );
    assert_eq!(exec_cypher(&g, q_same).rows, vec![vec![Value::Int(0)]]);

    // Undirected common neighbors with DISTINCT
    let q_undir = "MATCH (:User {ID: 5867})-[:KNOWS]-(f:User)-[:KNOWS]-(:User {ID: 1891}) \
                   RETURN count(DISTINCT f) AS mutual";
    let q_undir_oracle =
        "MATCH (a:User {ID: 5867})-[:KNOWS]-(f:User)-[:KNOWS]-(b:User {ID: 1891}) \
         WITH a, f, b RETURN count(DISTINCT f) AS mutual";
    assert_eq!(
        exec_cypher(&g, q_undir).rows,
        exec_cypher(&g, q_undir_oracle).rows
    );

    // Pokec q48: UNWIND pairs with row-dependent indexed endpoints {ID: pr[0]} / {ID: pr[1]}
    let _ = super::morsel_two_hop_intersect::take_two_hop_intersect_engagements();
    let q48 = "UNWIND [[5867, 1891], [5867, 5867]] AS pr \
               MATCH (x:User {ID: pr[0]})-[:KNOWS]-(m:User)-[:KNOWS]-(y:User {ID: pr[1]}) \
               RETURN pr[0] AS a, pr[1] AS b, count(DISTINCT m) AS mutual \
               ORDER BY a, b";
    let q48_oracle = "UNWIND [[5867, 1891], [5867, 5867]] AS pr \
                      MATCH (x:User {ID: pr[0]})-[r0:KNOWS]-(m:User)-[r1:KNOWS]-(y:User {ID: pr[1]}) \
                      RETURN pr[0] AS a, pr[1] AS b, count(DISTINCT m) AS mutual \
                      ORDER BY a, b";
    assert_eq!(exec_cypher(&g, q48).rows, exec_cypher(&g, q48_oracle).rows);
    assert_eq!(
        exec_cypher(&g, q48).rows,
        vec![vec![Value::Int(5867), Value::Int(1891), Value::Int(10)]]
    );
    assert!(
        super::morsel_two_hop_intersect::take_two_hop_intersect_engagements() >= 2,
        "Pokec q48 shape must engage bidirectional 2-hop CSR intersection per UNWIND row"
    );
}

#[test]
fn morsel_agg_with_snw_q02_degree_fold_and_db_hits_o_of_v() {
    let b = Builder::new();
    let city = b.prop_node(
        "c1",
        &["City"],
        &[
            ("city", Value::String("Berlin".into())),
            ("state", Value::String("BE".into())),
            ("country", Value::String("DE".into())),
        ],
    );
    let mut persons = Vec::new();
    for i in 0..80 {
        let p = b.prop_node(
            &format!("p{i}"),
            &["Person"],
            &[("name", Value::String(format!("Person-{i}").into()))],
        );
        b.rel(p, city, "LIVES_IN", &[]);
        persons.push(p);
    }
    // Dense FOLLOWS edges: person 42 gets 79 followers; others get <= 25.
    for i in 0..80 {
        if i != 42 {
            b.rel(persons[i], persons[42], "FOLLOWS", &[]);
        }
        for step in 1..=20 {
            let target = (i + step) % 80;
            if target != 42 {
                b.rel(persons[i], persons[target], "FOLLOWS", &[]);
            }
        }
    }
    let g = b.done();

    let query = "MATCH (follower:Person)-[:FOLLOWS]->(person:Person) \
                 WITH person, count(follower) AS followers \
                 ORDER BY followers DESC LIMIT 1 \
                 MATCH (person)-[:LIVES_IN]->(city:City) \
                 RETURN person.name AS name, followers AS numFollowers, \
                        city.city AS city, city.state AS state, city.country AS country";

    let _ = take_path_fold_bindings();
    let res = exec_cypher(&g, query);
    assert!(
        take_path_fold_bindings() > 0,
        "SNW q02 WITH must route through MorselAgg"
    );

    let oracle_query = "MATCH (follower:Person)-[:FOLLOWS]->(person:Person) \
                        WITH follower, person \
                        WITH person, count(follower) AS followers \
                        ORDER BY followers DESC LIMIT 1 \
                        MATCH (person)-[:LIVES_IN]->(city:City) \
                        RETURN person.name AS name, followers AS numFollowers, \
                               city.city AS city, city.state AS state, city.country AS country";
    let oracle = exec_cypher(&g, oracle_query);
    assert_eq!(res.rows, oracle.rows);
    assert_eq!(
        res.rows,
        vec![vec![
            Value::String("Person-42".into()),
            Value::Int(79),
            Value::String("Berlin".into()),
            Value::String("BE".into()),
            Value::String("DE".into()),
        ]]
    );

    // PROFILE DbHits for the folded 1-hop MATCH...WITH must be O(|V|) (~80),
    // not O(|E|) (~1,679).
    let records = super::test_support::profiled(&g, query);
    let first_hits =
        records[0].reads.hops + records[0].reads.neighbor_walks + records[0].reads.node_reads;
    assert!(
        first_hits < 500,
        "expected O(|V|) degree-count db_hits (<500), got {first_hits}"
    );
}

#[test]
fn morsel_agg_with_order_skip_limit_where_and_subquery_scope() {
    let b = Builder::new();
    let p1 = b.prop_node("p1", &["Person"], &[("name", Value::String("A".into()))]);
    let p2 = b.prop_node("p2", &["Person"], &[("name", Value::String("B".into()))]);
    let p3 = b.prop_node("p3", &["Person"], &[("name", Value::String("C".into()))]);
    let f1 = b.node("f1", &["Person"]);
    let f2 = b.node("f2", &["Person"]);
    let f3 = b.node("f3", &["Person"]);
    // p1: 3, p2: 2, p3: 1
    b.rel(f1, p1, "FOLLOWS", &[]);
    b.rel(f2, p1, "FOLLOWS", &[]);
    b.rel(f3, p1, "FOLLOWS", &[]);
    b.rel(f1, p2, "FOLLOWS", &[]);
    b.rel(f2, p2, "FOLLOWS", &[]);
    b.rel(f1, p3, "FOLLOWS", &[]);
    let g = b.done();

    // 1. WITH ... ORDER BY ... SKIP ... LIMIT ... WHERE ...
    // Cypher evaluates WHERE after SKIP/LIMIT!
    let q_where = "MATCH (f:Person)-[:FOLLOWS]->(p:Person) \
                   WITH p, count(f) AS c ORDER BY c DESC SKIP 1 LIMIT 2 WHERE c >= 2 \
                   RETURN p.name AS name, c";
    let q_where_oracle = "MATCH (f:Person)-[:FOLLOWS]->(p:Person) \
                          WITH f, p \
                          WITH p, count(f) AS c ORDER BY c DESC SKIP 1 LIMIT 2 WHERE c >= 2 \
                          RETURN p.name AS name, c";
    assert_eq!(
        exec_cypher(&g, q_where).rows,
        exec_cypher(&g, q_where_oracle).rows
    );
    assert_eq!(
        exec_cypher(&g, q_where).rows,
        vec![vec![Value::String("B".into()), Value::Int(2)]]
    );

    // 2. LIMIT 0 returns empty rows cleanly.
    let q_lim0 = "MATCH (f:Person)-[:FOLLOWS]->(p:Person) \
                  WITH p, count(f) AS c ORDER BY c DESC LIMIT 0 \
                  RETURN p.name, c";
    assert!(exec_cypher(&g, q_lim0).rows.is_empty());

    // 3. Importing CALL subquery preserves outer scope bindings across folded WITH.
    let q_call = "UNWIND [10, 20] AS tag \
                  CALL { \
                    WITH tag \
                    MATCH (f:Person)-[:FOLLOWS]->(p:Person) \
                    WITH p, count(f) AS c ORDER BY c DESC LIMIT 1 \
                    RETURN p.name AS top, c \
                  } \
                  RETURN tag, top, c ORDER BY tag";
    assert_eq!(
        exec_cypher(&g, q_call).rows,
        vec![
            vec![Value::Int(10), Value::String("A".into()), Value::Int(3)],
            vec![Value::Int(20), Value::String("A".into()), Value::Int(3)],
        ]
    );

    // 4. Write-only tail after folded WITH must leave QueryResult empty (0 cols, 0 rows).
    let write_res = super::test_support::exec_autocommit(
        &g,
        "MATCH (f:Person)-[:FOLLOWS]->(p:Person) \
         WITH p, count(f) AS c ORDER BY c DESC LIMIT 1 \
         CREATE (:Audit {cnt: c})",
    )
    .expect("write query succeeds");
    assert!(write_res.columns.is_empty());
    assert!(write_res.rows.is_empty());
    assert_eq!(
        exec_cypher(&g, "MATCH (a:Audit) RETURN a.cnt").rows,
        vec![vec![Value::Int(3)]]
    );
}

#[test]
fn rel8_317_pokec_q38_q39_q14_constant_anchor_and_optional_antijoin_parity() {
    let b = Builder::new();
    let seed = b.prop_node("u0", &["User"], &[("ID", Value::Int(5867))]);
    let mut friends = Vec::new();
    let mut strangers = Vec::new();
    for i in 1..=12 {
        let f = b.prop_node(&format!("f{i}"), &["User"], &[("ID", Value::Int(i))]);
        b.rel(seed, f, "KNOWS", &[]);
        if i % 3 == 0 {
            // Reciprocated friendship (q14)
            b.rel(f, seed, "KNOWS", &[]);
        }
        friends.push(f);
    }
    for i in 100..120 {
        let s = b.prop_node(&format!("s{i}"), &["User"], &[("ID", Value::Int(i))]);
        strangers.push(s);
    }
    // Friends point to other friends (already known by seed) and strangers (not known by seed).
    for (idx, &f) in friends.iter().enumerate() {
        b.rel(f, friends[(idx + 1) % friends.len()], "KNOWS", &[]);
        b.rel(f, strangers[idx % strangers.len()], "KNOWS", &[]);
        b.rel(f, strangers[(idx + 3) % strangers.len()], "KNOWS", &[]);
    }
    let g = b.done();

    // q38: constant-anchor NOT EXISTS inside 2-hop grouped MorselAgg
    let q38 = "MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User)-[:KNOWS]->(fof:User) \
               WHERE fof <> u AND NOT EXISTS { (u)-[:KNOWS]->(fof) } \
               RETURN fof.ID AS id, count(*) AS via ORDER BY via DESC, id LIMIT 10";
    let q38_oracle = "MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User)-[:KNOWS]->(fof:User) \
                      WITH u, f, fof \
                      WHERE fof <> u AND NOT EXISTS { (u)-[:KNOWS]->(fof) } \
                      RETURN fof.ID AS id, count(*) AS via ORDER BY via DESC, id LIMIT 10";
    assert_eq!(exec_cypher(&g, q38).rows, exec_cypher(&g, q38_oracle).rows);

    // q39: OPTIONAL MATCH ... WITH fof, k WHERE k IS NULL fused into NOT (u)-[:KNOWS]->(fof)
    let q39 = "MATCH (u:User {ID: 5867})-[:KNOWS]->(:User)-[:KNOWS]->(fof:User) \
               WHERE fof <> u \
               OPTIONAL MATCH (u)-[k:KNOWS]->(fof) \
               WITH fof, k \
               WHERE k IS NULL \
               RETURN count(DISTINCT fof) AS strangers";
    let q39_oracle = "MATCH (u:User {ID: 5867})-[:KNOWS]->(:User)-[:KNOWS]->(fof:User) \
                      WHERE fof <> u AND NOT EXISTS { (u)-[:KNOWS]->(fof) } \
                      RETURN count(DISTINCT fof) AS strangers";
    assert_eq!(exec_cypher(&g, q39).rows, exec_cypher(&g, q39_oracle).rows);

    // q14: constant-anchor pattern predicate (f)-[:KNOWS]->(u)
    let q14 = "MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User) \
               WHERE (f)-[:KNOWS]->(u) \
               RETURN count(f) AS reciprocated";
    assert_eq!(exec_cypher(&g, q14).rows, vec![vec![Value::Int(4)]]);
}
