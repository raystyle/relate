//! Plan-shape and differential-parity tests for full-graph aggregate
//! capabilities (REL8-3261):
//! 1. One-hop group-count + top-k degree scan with UNIQUE/KEY constraints
//!    (and sound fallback when a UNIQUE property contains NULL).
//! 2. 3-hop grouped `avg` / `count` chains on `morsel_agg` without falling back
//!    to the row-materializing `chain` kernel.
//! 3. 2-hop head-hop degree-weighted batched `NodeBytecode` count fold
//!    (`HeadHopDegreePlan` + `WeightedCountSink`), including self-loop
//!    `DifferentRelationships` exactness.
//!
//! Each capability verifies both the base query and syntactic perturbations
//! (inline `WHERE` vs clause `WHERE`, `$param` vs literal, mirrored comparison,
//! reversed pattern direction).

use std::collections::BTreeMap;

use crate::common;

use common::plan::{find_node, plan, rung};
use common::rows::{run, run_with_params};
use relate::{Connection, Value};

fn build_social_graph() -> Connection {
    let mut c = common::fixtures::connection();
    run(
        &mut c,
        "CREATE CONSTRAINT person_id FOR (p:Person) REQUIRE p.personID IS UNIQUE",
    );

    // 2 countries, 3 states, 4 cities, 12 persons, plus directed FOLLOWS edges
    // including a self-loop on person 2 to exercise DifferentRelationships.
    run(
        &mut c,
        "CREATE
            (co1:Country {country: 'United States'}),
            (co2:Country {country: 'United Kingdom'}),
            (s1:State {state: 'California'})-[:STATE_IN]->(co1),
            (s2:State {state: 'Texas'})-[:STATE_IN]->(co1),
            (s3:State {state: 'England'})-[:STATE_IN]->(co2),
            (c1:City {city: 'San Francisco'})-[:CITY_IN]->(s1),
            (c2:City {city: 'Los Angeles'})-[:CITY_IN]->(s1),
            (c3:City {city: 'Austin'})-[:CITY_IN]->(s2),
            (c4:City {city: 'London'})-[:CITY_IN]->(s3),
            (p1:Person {personID: 1, name: 'Alice', age: 22})-[:LIVES_IN]->(c1),
            (p2:Person {personID: 2, name: 'Bob', age: 30})-[:LIVES_IN]->(c1),
            (p3:Person {personID: 3, name: 'Carol', age: 35})-[:LIVES_IN]->(c1),
            (p4:Person {personID: 4, name: 'Dave', age: 40})-[:LIVES_IN]->(c2),
            (p5:Person {personID: 5, name: 'Eve', age: 28})-[:LIVES_IN]->(c2),
            (p6:Person {personID: 6, name: 'Frank', age: 55})-[:LIVES_IN]->(c3),
            (p7:Person {personID: 7, name: 'Grace', age: 32})-[:LIVES_IN]->(c3),
            (p8:Person {personID: 8, name: 'Heidi', age: 60})-[:LIVES_IN]->(c3),
            (p9:Person {personID: 9, name: 'Ivan', age: 33})-[:LIVES_IN]->(c4),
            (p10:Person {personID: 10, name: 'Judy', age: 38})-[:LIVES_IN]->(c4),
            (p11:Person {personID: 11, name: 'Karl', age: 45})-[:LIVES_IN]->(c4),
            (p12:Person {personID: 12, name: 'Liam', age: 21})-[:LIVES_IN]->(c4),
            (p1)-[:FOLLOWS]->(p2),
            (p2)-[:FOLLOWS]->(p2),
            (p3)-[:FOLLOWS]->(p2),
            (p4)-[:FOLLOWS]->(p2),
            (p5)-[:FOLLOWS]->(p2),
            (p1)-[:FOLLOWS]->(p3),
            (p2)-[:FOLLOWS]->(p3),
            (p4)-[:FOLLOWS]->(p3),
            (p6)-[:FOLLOWS]->(p3),
            (p2)-[:FOLLOWS]->(p4),
            (p3)-[:FOLLOWS]->(p4),
            (p5)-[:FOLLOWS]->(p4),
            (p3)-[:FOLLOWS]->(p5),
            (p4)-[:FOLLOWS]->(p6),
            (p6)-[:FOLLOWS]->(p7),
            (p7)-[:FOLLOWS]->(p8),
            (p8)-[:FOLLOWS]->(p9),
            (p9)-[:FOLLOWS]->(p10),
            (p10)-[:FOLLOWS]->(p11),
            (p11)-[:FOLLOWS]->(p12),
            (p12)-[:FOLLOWS]->(p1)",
    );
    c
}

fn assert_matches(
    c: &mut Connection,
    query: &str,
    params: &BTreeMap<String, Value>,
    expected: &[Vec<Value>],
) {
    assert_eq!(
        run_with_params(c, query, params.clone()).rows,
        expected,
        "mismatch on `{query}`"
    );
}

fn assert_off_walker(c: &mut Connection, query: &str, params: &BTreeMap<String, Value>) {
    let profiled = format!("PROFILE {query}");
    let res = run_with_params(c, &profiled, params.clone());
    let tree = plan(&res);
    let expand = find_node(tree, "Expand").unwrap_or_else(|| {
        panic!("expected Expand operator in PROFILE for `{query}`, got: {tree:#?}")
    });
    let found_rung = rung(expand);
    assert!(
        found_rung.is_none(),
        "query `{query}` fell back to kernel `{found_rung:?}` instead of morsel fold; plan: {tree:#?}"
    );
}

#[test]
fn shape_a_one_hop_top_k_degree_scan_and_perturbations() {
    let mut c = build_social_graph();
    let empty = BTreeMap::new();

    let base = "MATCH (follower:Person)-[:FOLLOWS]->(person:Person) \
                RETURN person.personID AS personID, person.name AS name, count(*) AS numFollowers \
                ORDER BY numFollowers DESC LIMIT 3";
    let reversed = "MATCH (person:Person)<-[:FOLLOWS]-(follower:Person) \
                    RETURN person.personID AS personID, person.name AS name, count(*) AS numFollowers \
                    ORDER BY numFollowers DESC LIMIT 3";
    let inline_where = "MATCH (follower:Person)-[:FOLLOWS]->(person:Person WHERE person.age >= 20) \
                        RETURN person.personID AS personID, person.name AS name, count(*) AS numFollowers \
                        ORDER BY numFollowers DESC LIMIT 3";
    let clause_where = "MATCH (follower:Person)-[:FOLLOWS]->(person:Person) \
                        WHERE 20 <= person.age \
                        RETURN person.personID AS personID, person.name AS name, count(*) AS numFollowers \
                        ORDER BY numFollowers DESC LIMIT 3";

    let expected = run_with_params(&mut c, base, empty.clone()).rows;
    assert_eq!(expected.len(), 3);
    assert_eq!(expected[0][2], Value::Int(5)); // p2 has 5 followers
    assert_eq!(expected[1][2], Value::Int(4)); // p3 has 4 followers
    assert_eq!(expected[2][2], Value::Int(3)); // p4 has 3 followers

    for q in [base, reversed, inline_where, clause_where] {
        assert_matches(&mut c, q, &empty, &expected);
        assert_off_walker(&mut c, q, &empty);
    }

    // Soundness check: when two nodes share NULL on the UNIQUE property,
    // top-k must decline and post-merge their counts together.
    run(
        &mut c,
        "CREATE (u1:Person {name: 'Anon'}), (u2:Person {name: 'Anon'}) \
         WITH u1, u2 MATCH (p:Person) WHERE p.personID IN [1, 2, 3, 4] \
         CREATE (p)-[:FOLLOWS]->(u1), (p)-[:FOLLOWS]->(u2)",
    );
    let with_nulls = run_with_params(&mut c, base, empty).rows;
    assert_eq!(with_nulls[0][0], Value::Null);
    assert_eq!(with_nulls[0][1], Value::String("Anon".into()));
    assert_eq!(with_nulls[0][2], Value::Int(8));
}

#[test]
fn shape_b_three_hop_grouped_avg_and_perturbations() {
    let mut c = build_social_graph();
    let mut params = BTreeMap::new();
    params.insert("country".to_string(), Value::String("United States".into()));

    let base =
        "MATCH (p:Person)-[:LIVES_IN]->(c:City)-[:CITY_IN]->(s:State)-[:STATE_IN]->(co:Country) \
                WHERE co.country = $country \
                RETURN c.city AS city, avg(p.age) AS averageAge \
                ORDER BY averageAge LIMIT 5";
    let literal =
        "MATCH (p:Person)-[:LIVES_IN]->(c:City)-[:CITY_IN]->(s:State)-[:STATE_IN]->(co:Country) \
                   WHERE co.country = 'United States' \
                   RETURN c.city AS city, avg(p.age) AS averageAge \
                   ORDER BY averageAge LIMIT 5";
    let inline = "MATCH (p:Person)-[:LIVES_IN]->(c:City)-[:CITY_IN]->(s:State)-[:STATE_IN]->(co:Country {country: $country}) \
                  RETURN c.city AS city, avg(p.age) AS averageAge \
                  ORDER BY averageAge LIMIT 5";
    let reversed =
        "MATCH (co:Country)<-[:STATE_IN]-(s:State)<-[:CITY_IN]-(c:City)<-[:LIVES_IN]-(p:Person) \
                    WHERE $country = co.country \
                    RETURN c.city AS city, avg(p.age) AS averageAge \
                    ORDER BY averageAge LIMIT 5";

    let expected = run_with_params(&mut c, base, params.clone()).rows;
    assert_eq!(expected.len(), 3); // San Francisco, Los Angeles, Austin

    for q in [base, literal, inline, reversed] {
        assert_matches(&mut c, q, &params, &expected);
        assert_off_walker(&mut c, q, &params);
    }
}

#[test]
fn shape_c_three_hop_range_filter_grouped_count_and_perturbations() {
    let mut c = build_social_graph();
    let mut params = BTreeMap::new();
    params.insert("age_lower".to_string(), Value::Int(30));
    params.insert("age_upper".to_string(), Value::Int(40));

    let base = "MATCH (p:Person)-[:LIVES_IN]->(ci:City)-[:CITY_IN]->(s:State)-[:STATE_IN]->(country:Country) \
                WHERE p.age >= $age_lower AND p.age <= $age_upper \
                RETURN country.country AS countries, count(*) AS personCounts \
                ORDER BY personCounts DESC LIMIT 3";
    let literal = "MATCH (p:Person)-[:LIVES_IN]->(ci:City)-[:CITY_IN]->(s:State)-[:STATE_IN]->(country:Country) \
                   WHERE p.age >= 30 AND p.age <= 40 \
                   RETURN country.country AS countries, count(*) AS personCounts \
                   ORDER BY personCounts DESC LIMIT 3";
    let mirrored = "MATCH (p:Person)-[:LIVES_IN]->(ci:City)-[:CITY_IN]->(s:State)-[:STATE_IN]->(country:Country) \
                    WHERE $age_lower <= p.age AND $age_upper >= p.age \
                    RETURN country.country AS countries, count(*) AS personCounts \
                    ORDER BY personCounts DESC LIMIT 3";
    let reversed = "MATCH (country:Country)<-[:STATE_IN]-(s:State)<-[:CITY_IN]-(ci:City)<-[:LIVES_IN]-(p:Person WHERE p.age >= $age_lower AND p.age <= $age_upper) \
                    RETURN country.country AS countries, count(*) AS personCounts \
                    ORDER BY personCounts DESC LIMIT 3";

    let expected = run_with_params(&mut c, base, params.clone()).rows;
    assert_eq!(expected.len(), 2);
    assert_eq!(expected[0][0], Value::String("United States".into()));
    assert_eq!(expected[0][1], Value::Int(4)); // p2(30), p3(35), p4(40), p7(32)
    assert_eq!(expected[1][0], Value::String("United Kingdom".into()));
    assert_eq!(expected[1][1], Value::Int(2)); // p9(33), p10(38)

    for q in [base, literal, mirrored, reversed] {
        assert_matches(&mut c, q, &params, &expected);
        assert_off_walker(&mut c, q, &params);
    }
}

#[test]
fn shape_d_two_hop_head_hop_degree_batched_filter_and_perturbations() {
    let mut c = build_social_graph();
    let mut params = BTreeMap::new();
    params.insert("age_1".to_string(), Value::Int(50));
    params.insert("age_2".to_string(), Value::Int(25));

    // Reference count via explicit path binding (bypasses count fold).
    let oracle_q = "MATCH path = (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) \
                    WHERE b.age < $age_1 AND c.age > $age_2 \
                    RETURN count(path) AS numPaths";
    let oracle = run_with_params(&mut c, oracle_q, params.clone()).rows;

    let base = "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) \
                WHERE b.age < $age_1 AND c.age > $age_2 \
                RETURN count(*) AS numPaths";
    let literal = "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) \
                   WHERE b.age < 50 AND c.age > 25 \
                   RETURN count(*) AS numPaths";
    let inline = "MATCH (a:Person)-[:FOLLOWS]->(b:Person WHERE b.age < $age_1)-[:FOLLOWS]->(c:Person WHERE c.age > $age_2) \
                  RETURN count(*) AS numPaths";
    let mirrored = "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) \
                    WHERE $age_1 > b.age AND $age_2 < c.age \
                    RETURN count(*) AS numPaths";
    let reversed = "MATCH (c:Person)<-[:FOLLOWS]-(b:Person)<-[:FOLLOWS]-(a:Person) \
                    WHERE b.age < $age_1 AND c.age > $age_2 \
                    RETURN count(*) AS numPaths";

    for q in [base, literal, inline, mirrored, reversed] {
        assert_matches(&mut c, q, &params, &oracle);
        assert_off_walker(&mut c, q, &params);
    }
}

/// Regression: an ungrouped 1-hop `count(*)` with `ORDER BY ... LIMIT` must not
/// enter `try_run_one_hop_degree_top_k` (which is `SingleNode`-only and calls
/// `mark_single_node_unique`).
#[test]
fn ungrouped_one_hop_count_order_by_limit_regression() {
    let mut c = build_social_graph();
    let empty = BTreeMap::new();

    let unfiltered = "MATCH (follower:Person)-[:FOLLOWS]->(person:Person) \
                      RETURN count(*) AS total ORDER BY total DESC LIMIT 3";
    assert_matches(&mut c, unfiltered, &empty, &[vec![Value::Int(21)]]);
    assert_off_walker(&mut c, unfiltered, &empty);

    let filtered = "MATCH (follower:Person)-[:FOLLOWS]->(person:Person) \
                    WHERE person.age >= 20 \
                    RETURN count(*) AS total ORDER BY total ASC SKIP 0 LIMIT 1";
    let oracle = run_with_params(
        &mut c,
        "MATCH path = (follower:Person)-[:FOLLOWS]->(person:Person) \
         WHERE person.age >= 20 RETURN count(path) AS total",
        empty.clone(),
    )
    .rows;
    assert_matches(&mut c, filtered, &empty, &oracle);
    assert_off_walker(&mut c, filtered, &empty);
}
