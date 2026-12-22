//! Tests for `DistinctLimitCap` (`WITH/RETURN DISTINCT … LIMIT`).

use std::collections::BTreeMap;

use relate_core::Value;

use super::match_cap::distinct_limit_cap;
use super::test_support::{clauses_of, exec_cypher};
use crate::graph::Graph;
use crate::overlay::ExecGraph;

/// REL8-3761 / GitHub #2104: `WITH/RETURN DISTINCT` over a volatile expression
/// (`rand()`, `randomUUID()`) must not arm `DistinctLimitCap`, so MATCH does
/// not stop early on one random sample before the projection resamples and
/// loses guaranteed distinct values.
#[test]
fn distinct_limit_cap_volatile_expression_preserves_guaranteed_values() {
    let g = Graph::default();
    g.begin_write().unwrap();
    for i in 1..=128_i64 {
        g.create_node(
            vec!["D".into()],
            BTreeMap::from([("i".into(), Value::Int(i))]),
        )
        .unwrap();
    }
    g.commit_write();

    let query = "MATCH (n:D) \
                 WITH DISTINCT CASE WHEN n.i = 127 THEN true WHEN n.i = 128 THEN false \
                 ELSE rand() < 0.5 END AS k LIMIT 2 \
                 RETURN count(*) AS capped";
    for run in 0..30 {
        let res = exec_cypher(&g, query);
        assert_eq!(
            res.rows,
            vec![vec![Value::Int(2)]],
            "run {run}: guaranteed true & false must both survive LIMIT 2"
        );
    }
}

/// Direct gate contract for `distinct_limit_cap`: volatile projection items
/// decline while row-stable expressions remain eligible.
#[test]
fn distinct_limit_cap_declines_volatile_expressions() {
    let g = Graph::default();
    let view = ExecGraph::read(&g);
    let params = BTreeMap::new();
    for (cypher, expect_cap) in [
        (
            "MATCH (n:D) RETURN DISTINCT randomUUID() AS u LIMIT 2",
            false,
        ),
        (
            "MATCH (n:D) WITH DISTINCT rand() < 0.5 AS k LIMIT 2 RETURN k",
            false,
        ),
        (
            "MATCH (n:D) WITH DISTINCT n.i AS k LIMIT toInteger(rand() * 5) + 1 RETURN k",
            false,
        ),
        ("MATCH (n:D) WITH DISTINCT n.i AS k LIMIT 2 RETURN k", true),
    ] {
        let clauses = clauses_of(cypher);
        let cap = distinct_limit_cap(&clauses[1..], &view, &params).expect("cap gate");
        assert_eq!(cap.is_some(), expect_cap, "{cypher}");
    }
}
