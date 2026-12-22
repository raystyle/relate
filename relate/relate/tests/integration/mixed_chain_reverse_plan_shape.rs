//! Plan-shape and differential correctness pins for reversing right-bound mixed
//! fixed + variable-length chains (REL8-3445, GitHub #1815).

use std::collections::BTreeMap;

use relate::{Database, PlanNode, QueryResult, Value};

fn seed_taxonomy_graph(n_products: usize) -> Database {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();

    conn.execute("CREATE INDEX ing_id FOR (i:Ingredient) ON (i.id)")
        .unwrap();

    // 4-level ingredient taxonomy: 10 roots -> 20 -> 40 -> 80 = 150 ingredients.
    let mut ids = Vec::new();
    let mut edges = Vec::new();
    let level_sizes = [10usize, 20, 40, 80];
    for (depth, &size) in level_sizes.iter().enumerate() {
        for k in 0..size {
            let id = format!("i{depth}-{k}");
            if depth > 0 {
                let parent_k = k % level_sizes[depth - 1];
                let parent = format!("i{}-{parent_k}", depth - 1);
                edges.push(Value::map(BTreeMap::from([
                    ("c".to_string(), Value::String(id.clone().into())),
                    ("p".to_string(), Value::String(parent.into())),
                ])));
            }
            ids.push(Value::String(id.into()));
        }
    }
    conn.query_with_params(
        "UNWIND $ids AS id CREATE (:Ingredient {id: id})",
        BTreeMap::from([("ids".to_string(), Value::List(ids.into()))]),
    )
    .unwrap();
    conn.query_with_params(
        "UNWIND $rows AS r \
         MATCH (c:Ingredient {id: r.c}), (p:Ingredient {id: r.p}) \
         CREATE (c)-[:IS_A]->(p)",
        BTreeMap::from([("rows".to_string(), Value::List(edges.into()))]),
    )
    .unwrap();

    // Create products, each linked to 2 leaf ingredients deterministically.
    let mut prods = Vec::with_capacity(n_products);
    for p in 0..n_products {
        let leaf1 = format!("i3-{}", p % 80);
        let leaf2 = format!("i3-{}", (p * 7 + 3) % 80);
        prods.push(Value::map(BTreeMap::from([
            ("id".to_string(), Value::Int(p as i64)),
            ("a".to_string(), Value::String(leaf1.into())),
            ("b".to_string(), Value::String(leaf2.into())),
        ])));
    }
    conn.query_with_params(
        "UNWIND $rows AS r \
         MATCH (a:Ingredient {id: r.a}), (b:Ingredient {id: r.b}) \
         CREATE (p:Product {id: r.id})-[:HAS_INGREDIENT]->(a), (p)-[:HAS_INGREDIENT]->(b)",
        BTreeMap::from([("rows".to_string(), Value::List(prods.into()))]),
    )
    .unwrap();

    // One active recall touching two level-1 ingredients.
    conn.execute(
        "MATCH (i1:Ingredient {id: 'i1-0'}), (i2:Ingredient {id: 'i1-1'}) \
         CREATE (r:Recall {flag: true})-[:CONCERNS]->(i1), (r)-[:CONCERNS]->(i2)",
    )
    .unwrap();

    db
}

fn total_db_hits(node: &PlanNode) -> u64 {
    let own = node.metrics.as_ref().map_or(0, |m| m.db_hits);
    own + node.children.iter().map(total_db_hits).sum::<u64>()
}

fn single_int(res: &QueryResult) -> i64 {
    assert_eq!(res.rows.len(), 1, "expected 1 row, got {:?}", res.rows);
    match &res.rows[0][0] {
        Value::Int(n) => *n,
        other => panic!("expected Int, got {other:?}"),
    }
}

#[test]
fn right_bound_mixed_chain_after_fixed_hop_matches_reversed_plan_and_db_hits() {
    let db = seed_taxonomy_graph(500);
    let mut conn = db.connect().unwrap();

    let head = "MATCH (:Recall {flag: true})-[:CONCERNS]->(i:Ingredient) WITH DISTINCT i ";
    let from_i = format!(
        "PROFILE {head}MATCH (i)<-[:IS_A*0..3]-(:Ingredient)<-[:HAS_INGREDIENT]-(p:Product) \
         RETURN count(DISTINCT p) AS n"
    );
    let towards_i = format!(
        "PROFILE {head}MATCH (p:Product)-[:HAS_INGREDIENT]->(:Ingredient)-[:IS_A*0..3]->(i) \
         RETURN count(DISTINCT p) AS n"
    );
    let towards_i_qpp = format!(
        "PROFILE {head}MATCH (p:Product)-[:HAS_INGREDIENT]->(:Ingredient)-[:IS_A]->{{0,3}}(i) \
         RETURN count(DISTINCT p) AS n"
    );

    let res_from = conn.query(&from_i).unwrap();
    let res_towards = conn.query(&towards_i).unwrap();
    let res_qpp = conn.query(&towards_i_qpp).unwrap();

    let expected = single_int(&res_from);
    assert!(expected > 0, "taxonomy query must match products");
    assert_eq!(single_int(&res_towards), expected);
    assert_eq!(single_int(&res_qpp), expected);

    let plan_from = &res_from.plan.as_ref().expect("PROFILE plan").root;
    let plan_towards = &res_towards.plan.as_ref().expect("PROFILE plan").root;
    let plan_qpp = &res_qpp.plan.as_ref().expect("PROFILE plan").root;

    let hits_from = total_db_hits(plan_from);
    let hits_towards = total_db_hits(plan_towards);
    let hits_qpp = total_db_hits(plan_qpp);

    // Without reversal, scanning all 500 Products + their 1000 HAS_INGREDIENT
    // edges + IS_A expansions costs thousands of db_hits. With reversal, both
    // towards-i spellings seed from `i` and match `from_i`'s db_hits exactly.
    assert_eq!(
        hits_towards, hits_from,
        "towards-i must reverse to the same plan/db_hits as from-i ({hits_towards} vs {hits_from})"
    );
    assert_eq!(
        hits_qpp, hits_from,
        "postfixed quantifier towards-i must match from-i db_hits ({hits_qpp} vs {hits_from})"
    );
}
