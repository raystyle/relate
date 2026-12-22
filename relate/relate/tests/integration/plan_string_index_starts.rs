//! ADR-0902: a `STARTS WITH`, `CONTAINS` or `ENDS WITH` start the funnel
//! serves from an index is named for that index in `EXPLAIN` and
//! `PROFILE`, priced at the index's count, and keeps the executed
//! strategy and batch-chain facts of the scan it replaces; a start the
//! funnel cannot serve from an index stays a `NodeByLabelScan`.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::connection;
use common::plan::{find_node, metrics, plan, strategy_of};
use common::rows::{run, run_with_params};
use relate::{Connection, Value};

const SEEK: &str = "NodeIndexSeekByRange";
const CONTAINS: &str = "NodeIndexContainsScan";
const ENDS_WITH: &str = "NodeIndexEndsWithScan";
const SCAN: &str = "NodeByLabelScan";

/// 20 000 `:P` nodes with a TEXT-indexed `name`, a RANGE-indexed `code`
/// and an unindexed `tag` — big enough for the morsel pipeline.
fn seeded() -> Connection {
    let mut conn = connection();
    run(&mut conn, "CREATE TEXT INDEX FOR (n:P) ON (n.name)");
    run(&mut conn, "CREATE RANGE INDEX FOR (n:P) ON (n.code)");
    run(
        &mut conn,
        "UNWIND range(1, 20000) AS i \
         CREATE (:P {name: 'name' + toString(i), code: 'c' + toString(i), tag: 't' + toString(i)})",
    );
    conn
}

/// The one operator a statement's plan names for its `:P` start.
fn start_operator(conn: &mut Connection, statement: &str) -> String {
    let result = run(conn, &format!("EXPLAIN {statement}"));
    [SEEK, CONTAINS, ENDS_WITH, SCAN]
        .into_iter()
        .find(|op| find_node(plan(&result), op).is_some())
        .unwrap_or_else(|| panic!("no start operator in {:?}", plan(&result)))
        .to_string()
}

#[test]
fn each_string_predicate_names_the_index_that_serves_it() {
    let mut conn = seeded();
    for (statement, operator) in [
        ("MATCH (n:P) WHERE n.code STARTS WITH 'c199' RETURN n", SEEK),
        (
            "MATCH (n:P) WHERE n.name CONTAINS 'e1999' RETURN n",
            CONTAINS,
        ),
        (
            "MATCH (n:P) WHERE n.name ENDS WITH '1999' RETURN n",
            ENDS_WITH,
        ),
    ] {
        assert_eq!(
            start_operator(&mut conn, statement),
            operator,
            "{statement}"
        );
    }
}

#[test]
fn a_prefix_on_a_text_only_pair_is_served_by_its_trigrams() {
    let mut conn = seeded();
    let result = run(
        &mut conn,
        "EXPLAIN MATCH (n:P) WHERE n.name STARTS WITH 'name199' RETURN n",
    );
    let node = find_node(plan(&result), SEEK).expect("the TEXT index serves the prefix");
    assert!(node.details.starts_with("TEXT INDEX n:P(name)"), "{node:?}");
    let rows = run(
        &mut conn,
        "MATCH (n:P) WHERE n.name STARTS WITH 'name199' RETURN count(n) AS c",
    )
    .rows;
    // name199, name1990..name1999, name19900..name19999.
    assert_eq!(rows, vec![vec![Value::Int(111)]]);
}

#[test]
fn perturbations_land_on_the_same_operator() {
    let mut conn = seeded();
    let mut params = BTreeMap::new();
    params.insert("needle".to_string(), Value::String("e1999".into()));
    let result = run_with_params(
        &mut conn,
        "EXPLAIN MATCH (n:P) WHERE n.name CONTAINS $needle RETURN n",
        params,
    );
    assert!(
        find_node(plan(&result), CONTAINS).is_some(),
        "$param needle: {:?}",
        plan(&result)
    );
    for statement in [
        // Inline predicate.
        "MATCH (n:P WHERE n.name CONTAINS 'e1999') RETURN n",
        // Another conjunct beside it.
        "MATCH (n:P) WHERE n.name CONTAINS 'e1999' AND n.tag <> 'x' RETURN n",
        // The mirrored comparison list spells the same conjunct twice.
        "MATCH (n:P) WHERE n.name CONTAINS 'e1999' AND n.name CONTAINS 'name' RETURN n",
    ] {
        assert_eq!(
            start_operator(&mut conn, statement),
            CONTAINS,
            "{statement}"
        );
    }
}

#[test]
fn a_start_the_funnel_cannot_serve_stays_a_scan() {
    let mut conn = seeded();
    for statement in [
        // No index on the property.
        "MATCH (n:P) WHERE n.tag CONTAINS 'e1999' RETURN n",
        // The wrong index kind for the predicate.
        "MATCH (n:P) WHERE n.code ENDS WITH '99' RETURN n",
        "MATCH (n:P) WHERE n.code CONTAINS '99' RETURN n",
        // A needle too short for a trigram.
        "MATCH (n:P) WHERE n.name STARTS WITH 'na' RETURN n",
        // A disjunction across a served and an unserved property.
        "MATCH (n:P) WHERE n.name CONTAINS 'e1999' OR n.tag = 'x' RETURN n",
        // A needle the funnel cannot resolve before the run.
        "MATCH (n:P) WHERE n.name CONTAINS n.tag RETURN n",
    ] {
        assert_eq!(start_operator(&mut conn, statement), SCAN, "{statement}");
    }
}

#[test]
fn the_estimate_follows_the_index_not_the_label() {
    let mut conn = seeded();
    let result = run(
        &mut conn,
        "EXPLAIN MATCH (n:P) WHERE n.name CONTAINS 'e1999' RETURN n",
    );
    let node = find_node(plan(&result), CONTAINS).expect("the TEXT start is named");
    let rows = node.estimated_rows().expect("an estimate");
    assert!(
        rows < 100,
        "the trigram count, not the 20 000 labels: {rows}"
    );
}

#[test]
fn a_named_start_keeps_its_morsel_and_batch_facts() {
    let mut conn = seeded();
    let result = run(
        &mut conn,
        "PROFILE MATCH (n:P) WHERE n.name CONTAINS 'e1999' RETURN count(n) AS c",
    );
    let node = find_node(plan(&result), CONTAINS).expect("the TEXT start is named");
    assert_eq!(strategy_of(node), Some("MorselPipeline"), "{node:?}");
    assert!(
        metrics(node).expect("PROFILE metrics").batched,
        "the batch chain's marker survives the rename: {node:?}"
    );
    assert_eq!(result.rows, vec![vec![Value::Int(11)]]);
}
