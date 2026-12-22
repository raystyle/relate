//! `PROFILE` plan-shape and differential walker-parity tests for bounded
//! var-length / 1-hop QPP unrolling into `morsel_agg` (REL8-3275).
//!
//! Covers:
//! - `*1..2` grouped `avg` (q03 shape) and grouped `count` (q04 shape)
//! - Syntactic perturbations: inline `WHERE` vs clause `WHERE`, `$param` vs
//!   literal, `OR`/`NOT`/2-property predicates, reversed direction, postfix
//!   `->{1,2}`, and QPP `(()-[:FOLLOWS]->()){1,2}`
//! - Longer ranges (`*1..3`, `*2..3`, `*1..4`), prefix+varlen chains, and
//!   cyclic `(a)-[:FOLLOWS*1..2]->(a)` over a multigraph with self-loops,
//!   parallel edges, and reciprocal pairs (`DifferentRelationships` parity)
//! - Clean declines (`*1..5`, `*1..`, `*0..2`, named rel, named path)

use std::collections::BTreeMap;

use crate::common;

use common::plan::{find_node, plan, rung};
use common::rows::{run, run_with_params};
use relate::{Connection, KernelRung, Value};

fn build_multigraph() -> Connection {
    let mut c = common::fixtures::connection();
    run(
        &mut c,
        "CREATE
            (us:Country {country: 'US'}),
            (uk:Country {country: 'UK'}),
            (de:Country {country: 'DE'}),
            (p1:Person {id: 1, age: 25, active: true, country: 'US'})-[:IN_COUNTRY]->(us),
            (p2:Person {id: 2, age: 35, active: true, country: 'US'})-[:IN_COUNTRY]->(us),
            (p3:Person {id: 3, age: 45, active: false, country: 'UK'})-[:IN_COUNTRY]->(uk),
            (p4:Person {id: 4, age: 30, active: true, country: 'UK'})-[:IN_COUNTRY]->(uk),
            (p5:Person {id: 5, age: 50, active: true, country: 'DE'})-[:IN_COUNTRY]->(de),
            (p6:Person {id: 6, age: 20, active: false, country: 'DE'})-[:IN_COUNTRY]->(de),
            (p1)-[:FOLLOWS]->(p2),
            (p1)-[:FOLLOWS]->(p2),
            (p2)-[:FOLLOWS]->(p2),
            (p2)-[:FOLLOWS]->(p3),
            (p3)-[:FOLLOWS]->(p2),
            (p3)-[:FOLLOWS]->(p4),
            (p4)-[:FOLLOWS]->(p5),
            (p5)-[:FOLLOWS]->(p6),
            (p6)-[:FOLLOWS]->(p1),
            (p2)-[:FOLLOWS]->(p5),
            (p4)-[:FOLLOWS]->(p1)",
    );
    c
}

/// Assert `query` produces `expected_rows` AND folds into `morsel_agg`
/// (`Expand` carries no fallback `KernelRung`).
fn assert_folded(
    c: &mut Connection,
    query: &str,
    params: &BTreeMap<String, Value>,
    expected_rows: &[Vec<Value>],
) {
    let profiled = format!("PROFILE {query}");
    let res = run_with_params(c, &profiled, params.clone());
    assert_eq!(res.rows, expected_rows, "row mismatch on `{query}`");
    let tree = plan(&res);
    let expand = find_node(tree, "Expand").unwrap_or_else(|| {
        panic!("expected Expand operator in PROFILE for `{query}`, got: {tree:#?}")
    });
    let found_rung = rung(expand);
    assert!(
        found_rung.is_none(),
        "query `{query}` declined morsel_agg_varlen to `{found_rung:?}`; plan: {tree:#?}"
    );
}

#[test]
fn bounded_varlen_grouped_avg_and_perturbations_fold_with_walker_parity() {
    let mut c = build_multigraph();
    let empty = BTreeMap::new();
    let mut params = BTreeMap::new();
    params.insert("minAge".to_string(), Value::Int(28));

    // Reference via named relationship `r` (always declines to the walker).
    let expected = run(
        &mut c,
        "MATCH (p:Person)-[r:FOLLOWS*1..2]->(t:Person) \
         WHERE p.age > 28 \
         RETURN t.country AS country, avg(p.age) AS avgAge \
         ORDER BY country",
    )
    .rows;
    assert!(!expected.is_empty(), "fixture must produce non-empty rows");

    for (query, qparams) in [
        // Base clause WHERE
        (
            "MATCH (p:Person)-[:FOLLOWS*1..2]->(t:Person) \
             WHERE p.age > 28 \
             RETURN t.country AS country, avg(p.age) AS avgAge \
             ORDER BY country",
            &empty,
        ),
        // Inline WHERE
        (
            "MATCH (p:Person WHERE p.age > 28)-[:FOLLOWS*1..2]->(t:Person) \
             RETURN t.country AS country, avg(p.age) AS avgAge \
             ORDER BY country",
            &empty,
        ),
        // $param predicate
        (
            "MATCH (p:Person)-[:FOLLOWS*1..2]->(t:Person) \
             WHERE p.age > $minAge \
             RETURN t.country AS country, avg(p.age) AS avgAge \
             ORDER BY country",
            &params,
        ),
        // Mirrored comparison
        (
            "MATCH (p:Person)-[:FOLLOWS*1..2]->(t:Person) \
             WHERE 28 < p.age \
             RETURN t.country AS country, avg(p.age) AS avgAge \
             ORDER BY country",
            &empty,
        ),
        // Reversed pattern direction
        (
            "MATCH (t:Person)<-[:FOLLOWS*1..2]-(p:Person) \
             WHERE p.age > 28 \
             RETURN t.country AS country, avg(p.age) AS avgAge \
             ORDER BY country",
            &empty,
        ),
        // Postfix quantifier spelling
        (
            "MATCH (p:Person)-[:FOLLOWS]->{1,2}(t:Person) \
             WHERE p.age > 28 \
             RETURN t.country AS country, avg(p.age) AS avgAge \
             ORDER BY country",
            &empty,
        ),
        // Equivalent 1-hop QPP spelling
        (
            "MATCH (p:Person) (()-[:FOLLOWS]->()){1,2} (t:Person) \
             WHERE p.age > 28 \
             RETURN t.country AS country, avg(p.age) AS avgAge \
             ORDER BY country",
            &empty,
        ),
    ] {
        assert_folded(&mut c, query, qparams, &expected);
    }
}

#[test]
fn bounded_varlen_grouped_count_or_not_and_two_prop_predicates() {
    let mut c = build_multigraph();
    let empty = BTreeMap::new();

    let expected = run(
        &mut c,
        "MATCH (p:Person)-[r:FOLLOWS*1..2]->(t:Person) \
         WHERE (p.age >= 30 OR p.country = 'DE') AND NOT (t.active = false) \
         RETURN t.country AS country, count(t) AS cnt \
         ORDER BY country",
    )
    .rows;
    assert!(!expected.is_empty());

    assert_folded(
        &mut c,
        "MATCH (p:Person)-[:FOLLOWS*1..2]->(t:Person) \
         WHERE (p.age >= 30 OR p.country = 'DE') AND NOT (t.active = false) \
         RETURN t.country AS country, count(t) AS cnt \
         ORDER BY country",
        &empty,
        &expected,
    );
}

#[test]
fn bounded_varlen_ranges_prefix_and_cyclic_match_walker_on_multigraph() {
    let mut c = build_multigraph();
    let empty = BTreeMap::new();

    for (ref_q, fast_q) in [
        // *1..3 grouped count
        (
            "MATCH (p:Person)-[r:FOLLOWS*1..3]->(t:Person) \
             RETURN t.country AS c, count(*) AS cnt ORDER BY c",
            "MATCH (p:Person)-[:FOLLOWS*1..3]->(t:Person) \
             RETURN t.country AS c, count(*) AS cnt ORDER BY c",
        ),
        // *2..3 ungrouped sum + count
        (
            "MATCH (p:Person)-[r:FOLLOWS*2..3]->(t:Person) \
             RETURN count(*) AS cnt, sum(t.age) AS totalAge",
            "MATCH (p:Person)-[:FOLLOWS*2..3]->(t:Person) \
             RETURN count(*) AS cnt, sum(t.age) AS totalAge",
        ),
        // *1..4 grouped count
        (
            "MATCH (p:Person {id: 1})-[r:FOLLOWS*1..4]->(t:Person) \
             RETURN t.country AS c, count(t) AS cnt ORDER BY c",
            "MATCH (p:Person {id: 1})-[:FOLLOWS*1..4]->(t:Person) \
             RETURN t.country AS c, count(t) AS cnt ORDER BY c",
        ),
        // Prefix fixed hop + bounded varlen (total max = 3 <= 6)
        (
            "MATCH (p:Person)-[r:FOLLOWS*1..2]->(t:Person)-[:IN_COUNTRY]->(co:Country) \
             WHERE p.age >= 30 \
             RETURN co.country AS country, avg(p.age) AS avgAge ORDER BY country",
            "MATCH (p:Person)-[:FOLLOWS*1..2]->(t:Person)-[:IN_COUNTRY]->(co:Country) \
             WHERE p.age >= 30 \
             RETURN co.country AS country, avg(p.age) AS avgAge ORDER BY country",
        ),
        // Cyclic bounded varlen (self-loops + 2-cycles under DifferentRelationships)
        (
            "MATCH (p:Person)-[r:FOLLOWS*1..2]->(p) \
             RETURN p.id AS id, count(*) AS cnt ORDER BY id",
            "MATCH (p:Person)-[:FOLLOWS*1..2]->(p) \
             RETURN p.id AS id, count(*) AS cnt ORDER BY id",
        ),
        // Undirected bounded varlen (must respect DifferentRelationships on reciprocal/parallel edges)
        (
            "MATCH (p:Person {id: 2})-[r:FOLLOWS*1..2]-(t:Person) \
             RETURN t.id AS id, count(*) AS cnt ORDER BY id",
            "MATCH (p:Person {id: 2})-[:FOLLOWS*1..2]-(t:Person) \
             RETURN t.id AS id, count(*) AS cnt ORDER BY id",
        ),
    ] {
        let expected = run(&mut c, ref_q).rows;
        assert_folded(&mut c, fast_q, &empty, &expected);
    }
}

fn assert_declined(c: &mut Connection, query: &str, expected_rung: Option<KernelRung>) {
    let res = run(c, &format!("PROFILE {query}"));
    let tree = plan(&res);
    let expand = find_node(tree, "Expand").unwrap_or_else(|| {
        panic!("expected Expand operator in PROFILE for `{query}`, got: {tree:#?}")
    });
    assert_eq!(
        rung(expand),
        expected_rung,
        "expected `{query}` to decline to `{expected_rung:?}`; plan: {tree:#?}"
    );
}

#[test]
fn unsupported_varlen_shapes_decline_cleanly_to_walker() {
    let mut c = build_multigraph();
    for query in [
        // max > 4
        "MATCH (p:Person {id: 1})-[:FOLLOWS*1..5]->(t:Person) RETURN t.country, count(t)",
        // unbounded
        "MATCH (p:Person {id: 1})-[:FOLLOWS*1..]->(t:Person) RETURN t.country, count(t)",
        // min == 0
        "MATCH (p:Person {id: 1})-[:FOLLOWS*0..2]->(t:Person) RETURN t.country, count(t)",
        // named rel
        "MATCH (p:Person {id: 1})-[r:FOLLOWS*1..2]->(t:Person) RETURN t.country, count(t)",
        // named path (materialized via nodes(path), so path elision cannot drop it)
        "MATCH path = (p:Person {id: 1})-[:FOLLOWS*1..2]->(t:Person) RETURN t.country, count(nodes(path))",
        // collect(...) is non-parallel-mergeable and declines cleanly to Walker
        "MATCH (p:Person {id: 1})-[:FOLLOWS*1..2]->(t:Person) RETURN t.country, collect(t.id)",
    ] {
        assert_declined(&mut c, query, Some(KernelRung::Walker));
    }
    // count(DISTINCT t) is non-parallel-mergeable and declines cleanly to FrontierNfa
    assert_declined(
        &mut c,
        "MATCH (p:Person {id: 1})-[:FOLLOWS*1..2]->(t:Person) RETURN t.country, count(DISTINCT t)",
        Some(KernelRung::FrontierNfa),
    );
}
