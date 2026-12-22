//! ADR-0681: the `CALL { … } IN TRANSACTIONS` observability tests — the
//! body's operators as the `CallSubquery` node's plan children (a plain
//! `CALL { … }` body renders the same way since ADR-0901, pinned in
//! `plan_body_children.rs`) and PROFILE's batch facts on the operator
//! (the committed counters of a clean run, the rolled-back count of a
//! failed batch under `ON ERROR CONTINUE`). Split from
//! `call_in_transactions.rs` (its statement-semantics tests) so neither
//! file carries the whole in-transactions corpus across the 1 000-line
//! split line.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::plan::{find_node, plan};
use common::rows::{first_column_ints, scalar};

/// REL8-2047: the batched call's body renders as the `CallSubquery`
/// operator's plan children — what each batch runs, visible in EXPLAIN
/// before any row runs — behind the pipeline's data-flow child. The
/// pre-order id rule holds across the new subtree: the operator precedes
/// every body child.
#[test]
fn explain_renders_the_batched_body_as_plan_children() {
    let mut c = connection();
    let result = c
        .query(
            "EXPLAIN UNWIND range(1, 10) AS id \
             CALL (id) { CREATE (:BC {i: id}) } \
             IN TRANSACTIONS OF 3 ROWS",
        )
        .unwrap();
    let node = find_node(plan(&result), "CallSubquery").expect("the batched call");
    let operators: Vec<&str> = node
        .children
        .iter()
        .map(|child| child.operator.as_str())
        .collect();
    let body = node
        .children
        .iter()
        .find(|child| child.operator == "Create")
        .expect("the body's CREATE renders as a plan child");
    assert!(
        node.id < body.id,
        "the operator precedes its body children: {node:?}"
    );
    assert!(
        operators.first() == Some(&"Unwind"),
        "the pipeline's data-flow child stays first: {operators:?}"
    );
    assert_eq!(
        body.details, "(:BC)",
        "the body child carries its own details: {body:?}"
    );
    // REL8-2047's role marker: the body subtree names its `CallSubquery`
    // parent, so a walk tells it from the data-flow child — the body
    // operators run inside the batch, so they are not executed children
    // of the statement's own pipeline.
    assert_eq!(
        body.body_of(),
        Some(node.id),
        "the body child names its parent operator"
    );
    assert!(
        node.executed_children()
            .all(|child| child.operator != "Create"),
        "the body subtree is not an executed child"
    );
}

/// REL8-2047: PROFILE reports the batch facts on the `CallSubquery`
/// operator — the counters and the per-batch peaks. A clean run commits
/// every batch and peaks above zero wherever the batch did work.
#[test]
fn profile_reports_the_batch_facts() {
    let mut c = connection();
    let result = c
        .query(
            "PROFILE UNWIND range(1, 9) AS id \
             CALL (id) { CREATE (:PBF {i: id}) } \
             IN TRANSACTIONS OF 3 ROWS",
        )
        .unwrap();
    let node = find_node(plan(&result), "CallSubquery").expect("the batched call");
    let metrics = node.metrics.as_ref().expect("PROFILE stamps the operator");
    assert_eq!(metrics.intx.batches, 3, "nine rows in batches of three");
    assert_eq!(metrics.intx.committed, 3);
    assert_eq!(metrics.intx.rolled_back, 0);
    assert!(metrics.intx.peak_input_rows_bytes > 0, "{metrics:?}");
    assert!(metrics.intx.peak_output_rows_bytes > 0, "{metrics:?}");
    assert!(metrics.intx.peak_scratch_bytes > 0, "{metrics:?}");
    assert!(metrics.intx.peak_wal_bytes > 0, "{metrics:?}");
    assert_eq!(
        scalar(&mut c, "MATCH (n:PBF) RETURN count(n)"),
        Value::Int(9),
        "the profiled run created every row"
    );
}

/// REL8-2047: a batch that fails under `ON ERROR CONTINUE` reports as
/// rolled back while the batches around it commit — the counters name the
/// per-batch failure the `REPORT STATUS` rows describe.
#[test]
fn profile_reports_rolled_back_batches() {
    let mut c = connection();
    let result = c
        .query(
            "PROFILE UNWIND range(1, 9) AS id \
             CALL (id) { CREATE (:RBF {i: id, boom: 1 / (5 - id)}) } \
             IN TRANSACTIONS OF 3 ROWS ON ERROR CONTINUE",
        )
        .unwrap();
    let node = find_node(plan(&result), "CallSubquery").expect("the batched call");
    let metrics = node.metrics.as_ref().expect("PROFILE stamps the operator");
    assert_eq!(metrics.intx.batches, 3);
    assert_eq!(metrics.intx.committed, 2, "the two clean batches commit");
    assert_eq!(metrics.intx.rolled_back, 1, "the id=5 batch rolls back");
    // The rolled-back batch's rows never landed; the committed ones did.
    assert_eq!(
        scalar(&mut c, "MATCH (n:RBF) RETURN count(n)"),
        Value::Int(6)
    );
}

/// REL8-2706: after `ON ERROR BREAK` the body's work is done — the
/// residual rows the contract still emits are the drain's, so the batch
/// counters are identical whether the break leaves 1,000 or 10,000 rows
/// behind, and `count(*)` still sees every one of them.
#[test]
fn on_error_break_residual_rows_run_no_further_batches() {
    let facts = |c: &mut relate::Connection, n: i64| {
        let result = c
            .query(&format!(
                "PROFILE UNWIND range(1, {n}) AS x \
                 CALL (x) {{ RETURN 1/0 AS y }} \
                 IN TRANSACTIONS OF 1 ROW ON ERROR BREAK \
                 REPORT STATUS AS s RETURN count(*)"
            ))
            .unwrap();
        let node = find_node(plan(&result), "CallSubquery").expect("the batched call");
        let metrics = node.metrics.as_ref().expect("PROFILE stamps the operator");
        (
            metrics.intx.batches,
            metrics.intx.committed,
            metrics.intx.rolled_back,
            first_column_ints(&result),
        )
    };
    let mut c = connection();
    let (batches, committed, rolled_back, small_count) = facts(&mut c, 1_000);
    assert_eq!(batches, 1, "one batch ran before the break");
    assert_eq!(committed, 0);
    assert_eq!(rolled_back, 1, "its failure rolled back once");
    assert_eq!(small_count, vec![1_000], "every residual row reported");
    let (large_batches, large_committed, large_rolled_back, large_count) = facts(&mut c, 10_000);
    assert_eq!(large_count, vec![10_000]);
    assert_eq!(
        (batches, committed, rolled_back),
        (large_batches, large_committed, large_rolled_back),
        "the break's residual cost is independent of the range left behind"
    );
}
