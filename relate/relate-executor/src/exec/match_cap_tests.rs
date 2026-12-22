//! Tests for `match_cap` non-deterministic `SKIP`/`LIMIT` bound handling.

use std::collections::BTreeMap;

use relate_core::Value;
use relate_ir::Clause;

use super::match_cap::match_limit_cap;
use super::test_support::{build, clauses_of, count_of, exec_cypher};
use crate::overlay::ExecGraph;

/// REL8-3911: `SKIP` / `LIMIT` containing `rand()` must be evaluated once by
/// the projection clause, not once by a pre-projection `MATCH` cap and a
/// second time by `WITH`/`RETURN` (which dropped all rows whenever the second
/// `SKIP` exceeded the first).
#[test]
fn rand_skip_limit_evaluates_once_and_never_returns_empty() {
    let g = build(&[&["N"][..]; 10], &[]).graph;

    let with_query = "MATCH (n) WITH n SKIP toInteger(rand() * 10) LIMIT 1 RETURN count(*) AS c";
    for run in 0..200 {
        let res = exec_cypher(&g, with_query);
        assert_eq!(
            res.rows,
            vec![vec![Value::Int(1)]],
            "run {run}: WITH SKIP rand() LIMIT 1 over 10 nodes must always yield 1 row"
        );
    }

    let return_query = "MATCH (n) RETURN n.id AS id SKIP toInteger(rand() * 10) LIMIT 1";
    for run in 0..200 {
        let res = exec_cypher(&g, return_query);
        assert_eq!(
            res.rows.len(),
            1,
            "run {run}: RETURN SKIP rand() LIMIT 1 over 10 nodes must always yield 1 row"
        );
    }

    let both_rand =
        "MATCH (n) WITH n SKIP toInteger(rand() * 5) LIMIT toInteger(rand() * 5) + 1 RETURN count(*) AS c";
    for run in 0..100 {
        let res = exec_cypher(&g, both_rand);
        let count = count_of(&res);
        assert!(
            (1..=5).contains(&count),
            "run {run}: expected 1..=5 rows, got {count}"
        );
    }
}

/// Direct gate contract: `match_limit_cap` declines volatile `SKIP`/`LIMIT`
/// bounds while keeping row-invariant bounds eligible.
#[test]
fn match_caps_decline_volatile_skip_and_limit_bounds() {
    let g = build(&[&["N"][..]; 10], &[]).graph;
    let view = ExecGraph::read(&g);
    let params = BTreeMap::from([("k".to_string(), Value::Int(2))]);

    for (cypher, expect_cap) in [
        (
            "MATCH (n) WITH n SKIP toInteger(rand() * 10) LIMIT 1 RETURN n",
            false,
        ),
        (
            "MATCH (n) RETURN n SKIP toInteger(rand() * 10) LIMIT 1",
            false,
        ),
        ("MATCH (n) RETURN n LIMIT toInteger(rand() * 5) + 1", false),
        ("MATCH (n) WITH n SKIP 2 LIMIT 1 RETURN n", true),
        ("MATCH (n) RETURN n LIMIT $k", true),
    ] {
        let clauses = clauses_of(cypher);
        let Clause::Match {
            patterns,
            where_clause,
            ..
        } = &clauses[0]
        else {
            panic!("expected leading MATCH: {cypher}");
        };
        let cap = match_limit_cap(
            &clauses[1..],
            patterns,
            where_clause.as_ref(),
            &view,
            &params,
            None,
        )
        .expect("cap gate");
        assert_eq!(cap.is_some(), expect_cap, "{cypher}");
    }
}
