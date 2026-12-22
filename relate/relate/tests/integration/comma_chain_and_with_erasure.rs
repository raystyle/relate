//! Integration tests for `REL8-2351`: pass-through `WITH` erasure between
//! `MATCH` clauses (`passthrough_with.rs`) and comma-pattern-to-chain merge
//! (`comma_chain_merge.rs`), verifying both differential correctness and
//! `PROFILE` plan-shape parity across syntactic perturbations.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::{snw_q5_params, snw_q7_params, social_graph};
use common::plan::{find_nodes, plan};
use common::rows::{run, run_with_params};
use relate::{Connection, Value};

fn assert_single_morsel_expand(
    c: &mut Connection,
    query: &str,
    params: &BTreeMap<String, Value>,
    expected_rows: &[Vec<Value>],
) {
    let result = run_with_params(c, &format!("PROFILE {query}"), params.clone());
    assert_eq!(result.rows, expected_rows, "row mismatch for `{query}`");
    let tree = plan(&result);
    let expands = find_nodes(tree, "Expand");
    assert_eq!(
        expands.len(),
        1,
        "expected single collapsed Expand for `{query}`, got: {tree:#?}"
    );
    assert!(
        expands[0].details.contains("MorselPipeline"),
        "expected MorselPipeline strategy for `{query}`, got: {}",
        expands[0].details
    );
}

#[test]
fn snw_q5_with_and_comma_variants_collapse_to_morsel_pipeline() {
    let mut c = social_graph();
    let params = snw_q5_params();
    let expected = vec![vec![Value::Int(2)]];
    for q in [
        "MATCH (p:Person)-[:HAS_INTEREST]->(i:Interest) \
         WHERE toLower(i.interest) = toLower($interest) AND toLower(p.gender) = toLower($gender) \
         WITH p, i \
         MATCH (p)-[:LIVES_IN]->(c:City) \
         WHERE c.city = $city AND c.country = $country \
         RETURN count(p) AS numPersons",
        "MATCH (p:Person)-[:HAS_INTEREST]->(i:Interest), (p)-[:LIVES_IN]->(c:City) \
         WHERE toLower(i.interest) = toLower($interest) AND toLower(p.gender) = toLower($gender) \
           AND c.city = $city AND c.country = $country \
         RETURN count(p) AS numPersons",
        "MATCH (i:Interest)<-[:HAS_INTEREST]-(p:Person), (c:City)<-[:LIVES_IN]-(p) \
         WHERE toLower($interest) = toLower(i.interest) AND toLower($gender) = toLower(p.gender) \
           AND c.city = $city AND c.country = $country \
         RETURN count(p) AS numPersons",
        "MATCH (p:Person WHERE toLower(p.gender) = toLower($gender))-[:HAS_INTEREST]->(i:Interest WHERE toLower(i.interest) = toLower($interest)), \
               (p)-[:LIVES_IN]->(c:City {city: $city, country: $country}) \
         RETURN count(p) AS numPersons",
    ] {
        assert_single_morsel_expand(&mut c, q, &params, &expected);
    }
}

#[test]
fn snw_q7_three_hop_with_and_comma_variants_collapse_to_morsel_pipeline() {
    let mut c = social_graph();
    let params = snw_q7_params();
    let expected = vec![
        vec![Value::String("California".into()), Value::Int(1)],
        vec![Value::String("Texas".into()), Value::Int(1)],
    ];
    for q in [
        "MATCH (p:Person)-[:LIVES_IN]->(:City)-[:CITY_IN]->(s:State) \
         WHERE p.age >= $age_lower AND p.age <= $age_upper AND s.country = $country \
         WITH p, s \
         MATCH (p)-[:HAS_INTEREST]->(i:Interest) \
         WHERE toLower(i.interest) = toLower($interest) \
         RETURN s.state AS state, count(p) AS numPersons ORDER BY state",
        "MATCH (p:Person)-[:LIVES_IN]->(:City)-[:CITY_IN]->(s:State), \
               (p)-[:HAS_INTEREST]->(i:Interest) \
         WHERE p.age >= $age_lower AND p.age <= $age_upper AND s.country = $country \
           AND toLower(i.interest) = toLower($interest) \
         RETURN s.state AS state, count(p) AS numPersons ORDER BY state",
        "MATCH (i:Interest)<-[:HAS_INTEREST]-(p:Person), \
               (s:State)<-[:CITY_IN]-(:City)<-[:LIVES_IN]-(p) \
         WHERE $age_lower <= p.age AND $age_upper >= p.age AND $country = s.country \
           AND toLower($interest) = toLower(i.interest) \
         RETURN s.state AS state, count(p) AS numPersons ORDER BY state",
    ] {
        assert_single_morsel_expand(&mut c, q, &params, &expected);
    }
}

#[test]
fn overlapping_rel_types_across_with_preserve_relationship_uniqueness() {
    let mut c = common::fixtures::connection();
    run(&mut c, "CREATE (a:N {id: 1})-[:KNOWS]->(b:N {id: 2})");

    // Same relationship type `:KNOWS` across two MATCHes separated by WITH must
    // allow traversing the same edge again (per-MATCH uniqueness scope).
    let res = run(
        &mut c,
        "MATCH (a:N)-[:KNOWS]->(b:N) WITH b MATCH (b)<-[:KNOWS]-(c:N) RETURN c.id AS cid",
    );
    assert_eq!(res.rows, vec![vec![Value::Int(1)]]);
}

#[test]
fn passthrough_with_carrying_rel_var_and_return_star_are_not_erased() {
    let mut c = common::fixtures::connection();
    run(
        &mut c,
        "CREATE (a:N {id: 1})-[:R]->(b:N {id: 2}), (a)-[:S]->(c:N {id: 3})",
    );

    // Downstream `RETURN *` must not see `b` which was dropped by `WITH a`.
    let res = run(
        &mut c,
        "MATCH (a:N)-[:R]->(b:N) WITH a MATCH (a)-[:S]->(c:N) RETURN *",
    );
    assert_eq!(res.header.columns, vec!["a", "c"]);
}
