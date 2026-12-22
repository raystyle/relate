//! ADR-0768: a closed projection item evaluates once per run and every row
//! shares the answer; an item that reads the row, calls a nondeterministic
//! function or is never reached keeps the per-row evaluation it always had.

use std::sync::Arc;

use super::test_support::{assert_list_shared, clauses_of, exec_cypher, list_arc, try_exec_cypher};
use crate::eval::ClosedSlot;
use crate::graph::Graph;
use relate_core::Value;
use relate_ir::{Clause, Expr};

fn lower(text: &str) -> Expr {
    clauses_of(&format!("UNWIND [1] AS i RETURN {text} AS v"))
        .into_iter()
        .find_map(|clause| match clause {
            Clause::Return { items, .. } => items.first().map(|item| item.expr.clone()),
            _ => None,
        })
        .expect("a return item")
}

#[test]
fn the_gate_classifies_closed_and_row_reading_expressions() {
    for closed in [
        "[x IN range(1, 512) | 'a' + toString(x)]",
        "reduce(s = 0, x IN range(1, 10) | s + x)",
        "{a: range(1, 3), b: 'x'}",
        "size(range(1, 5)) + 1",
    ] {
        assert!(ClosedSlot::new(&lower(closed)).is_closed(), "{closed}");
    }
    for open in [
        "1",
        "'text'",
        "$p",
        "rand()",
        "[x IN range(1, 3) | rand()]",
        "randomUUID()",
        "timestamp()",
        "[x IN range(1, 3) | x + i]",
        "i + 1",
    ] {
        assert!(!ClosedSlot::new(&lower(open)).is_closed(), "{open}");
    }
}

#[test]
fn a_closed_comprehension_is_one_allocation_across_rows() {
    let g = Graph::default();
    for query in [
        // Plain projection over an UNWIND feed.
        "UNWIND range(1, 50) AS i WITH i, [x IN range(1, 64) | x * 2] AS l RETURN i, l",
        // The star landing.
        "UNWIND range(1, 50) AS i WITH *, [x IN range(1, 64) | x * 2] AS l RETURN i, l",
        // The terminal `RETURN`, plain and starred.
        "UNWIND range(1, 50) AS i RETURN i, [x IN range(1, 64) | x * 2] AS l",
        "UNWIND range(1, 50) AS i RETURN *, [x IN range(1, 64) | x * 2] AS l",
        // The same item behind a `WHERE` and an `ORDER BY`.
        "UNWIND range(1, 50) AS i WITH i, [x IN range(1, 64) | x * 2] AS l WHERE i > 0 RETURN i, l ORDER BY i",
    ] {
        let result = exec_cypher(&g, query);
        assert_eq!(result.rows.len(), 50, "{query}");
        assert_eq!(list_arc(&result.rows[0][1]).len(), 64);
        assert_list_shared(&result, 1, query);
    }
}

#[test]
fn an_item_reading_the_row_is_still_built_per_row() {
    let g = Graph::default();
    let result = exec_cypher(
        &g,
        "UNWIND range(1, 3) AS i WITH i, [x IN range(1, 2) | x + i] AS l RETURN i, l",
    );
    let lists: Vec<_> = result.rows.iter().map(|r| list_arc(&r[1])).collect();
    assert!(!Arc::ptr_eq(lists[0], lists[1]));
    assert_ne!(lists[0], lists[1]);
}

#[test]
fn a_nondeterministic_call_still_differs_per_row() {
    let g = Graph::default();
    let result = exec_cypher(
        &g,
        "UNWIND range(1, 20) AS i WITH i, randomUUID() AS u, [x IN range(1, 2) | rand()] AS r RETURN u, r",
    );
    let mut uuids: Vec<String> = result.rows.iter().map(|r| format!("{:?}", r[0])).collect();
    uuids.sort();
    uuids.dedup();
    assert_eq!(uuids.len(), 20, "randomUUID() must differ per row");
    let mut rands: Vec<String> = result.rows.iter().map(|r| format!("{:?}", r[1])).collect();
    rands.sort();
    rands.dedup();
    assert!(
        rands.len() > 1,
        "a comprehension over rand() must differ per row"
    );
}

#[test]
fn an_unreached_closed_expression_never_errors() {
    let g = Graph::default();
    // No input row reaches the item: the division by zero is never evaluated.
    let result = exec_cypher(
        &g,
        "UNWIND [] AS i WITH i, [x IN range(1, 3) | x / 0] AS l RETURN count(*) AS c",
    );
    assert_eq!(result.rows, vec![vec![Value::Int(0)]]);
    // A reached closed expression raises exactly what it raised before.
    let error = try_exec_cypher(
        &g,
        "UNWIND range(1, 3) AS i WITH i, [x IN range(1, 3) | x / 0] AS l RETURN i, l",
    )
    .err()
    .expect("division by zero is an error")
    .to_string();
    assert!(error.to_lowercase().contains("zero"), "{error}");
}

/// A `MATCH`→`WITH`→`MATCH` chain projects in batches; the closed item is
/// evaluated once for the run, so rows from different batches share one
/// allocation (ADR-0768: the slot lives as long as the run, not the batch).
#[test]
fn a_closed_item_is_shared_across_chain_batches() {
    // 701 nodes: three 256-row batches through the chain.
    let g = super::test_support::hub_out(700);
    let result = exec_cypher(
        &g,
        "MATCH (a) WITH a, [x IN range(1, 64) | x * 2] AS l MATCH (a) RETURN id(a) AS i, l",
    );
    assert!(result.rows.len() > 2 * 256, "{} rows", result.rows.len());
    assert_list_shared(&result, 1, "chain batches");
}

/// The match sink projects a `MATCH`'s rows through its own slots; a window
/// (`ORDER BY … LIMIT`) and the plain sink both share the closed item.
#[test]
fn a_closed_item_is_shared_on_the_match_sink_paths() {
    let g = super::test_support::hub_out(300);
    for query in [
        "MATCH (a) RETURN id(a) AS i, [x IN range(1, 64) | x * 2] AS l",
        "MATCH (a) RETURN id(a) AS i, [x IN range(1, 64) | x * 2] AS l ORDER BY i DESC LIMIT 100",
        "MATCH (a) WITH id(a) AS i, [x IN range(1, 64) | x * 2] AS l RETURN i, l",
    ] {
        let result = exec_cypher(&g, query);
        assert!(result.rows.len() >= 100, "{query}");
        assert_list_shared(&result, 1, query);
    }
}

/// A parameter is fixed for the statement, so an item built from one is
/// closed too: `$n` sizes one shared list for every row.
#[test]
fn a_parameter_dependent_item_is_closed() {
    let g = Graph::default();
    let params = std::collections::BTreeMap::from([("n".to_string(), Value::Int(8))]);
    let result = super::test_support::try_exec_cypher_params(
        &g,
        "UNWIND range(1, 30) AS i WITH i, [x IN range(1, $n) | x] AS l RETURN i, l",
        &params,
    )
    .expect("runs");
    assert_eq!(list_arc(&result.rows[0][1]).len(), 8);
    assert_list_shared(&result, 1, "parameter-sized list");
}
