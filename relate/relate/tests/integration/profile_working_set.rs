//! ADR-0871: `PROFILE` reports peak working-set bytes per operator
//! (`peak_working_set_bytes` / `PeakWorkingSetBytes`) and per statement
//! (`statement_peak_working_set_bytes` / `StatementPeakWorkingSetBytes`)
//! from the executor's existing ADR-0463 `WorkspaceCharge` / `TokenLedger`
//! meter, with and without a configured admission pool.

use crate::common;

use common::fixtures::{connection, workspace_capped};
use common::plan::{find_nodes_where, metrics, plan};
use relate::{query_result_to_wire, PlanNode, Value};
use relate_model::wire::{metric_i64, plan_keys};

fn operator_peaks(root: &PlanNode) -> Vec<(String, u64)> {
    find_nodes_where(root, |n| metrics(n).is_some())
        .into_iter()
        .filter_map(|n| metrics(n).map(|m| (n.operator.clone(), m.peak_working_set_bytes)))
        .collect()
}

fn max_operator_peak(node: &PlanNode) -> u64 {
    operator_peaks(node)
        .into_iter()
        .map(|(_, p)| p)
        .max()
        .unwrap_or(0)
}

#[test]
fn explain_omits_peak_working_set_fields() {
    let mut conn = connection();
    let result = conn
        .query("EXPLAIN UNWIND range(1, 200) AS i RETURN i % 10 AS k, collect(i) AS xs")
        .expect("EXPLAIN succeeds");
    let root = plan(&result);
    assert_eq!(root.statement_peak_working_set_bytes, None);

    let wire_val = root.to_value();
    let Value::Map(map) = &wire_val else {
        panic!("plan value is a map");
    };
    let Value::Map(args) = map.get("args").expect("args") else {
        panic!("args is a map");
    };
    assert!(
        !args.contains_key(plan_keys::STATEMENT_PEAK_WORKING_SET_BYTES),
        "EXPLAIN must not emit StatementPeakWorkingSetBytes"
    );
    assert!(
        !args.contains_key(plan_keys::PEAK_WORKING_SET_BYTES),
        "EXPLAIN must not emit PeakWorkingSetBytes"
    );

    let doc = &query_result_to_wire(&result).expect("wire envelope")["plan"];
    assert!(
        doc.get("statement_peak_working_set_bytes").is_none(),
        "EXPLAIN agent plan omits statement_peak_working_set_bytes"
    );
}

#[test]
fn profile_without_admission_pool_reports_operator_and_statement_peaks() {
    let mut conn = connection();
    let result = conn
        .query("PROFILE UNWIND range(1, 500) AS i RETURN i % 50 AS k, collect(i) AS xs")
        .expect("PROFILE succeeds");
    let root = plan(&result);

    let stmt_peak = root
        .statement_peak_working_set_bytes
        .expect("PROFILE without admission pool reports statement_peak_working_set_bytes");
    assert!(
        stmt_peak > 0,
        "expected nonzero statement peak, got {stmt_peak}"
    );

    let max_op = max_operator_peak(root);
    assert!(
        max_op > 0,
        "expected at least one operator with nonzero peak_working_set_bytes: {root:?}"
    );
    assert!(
        stmt_peak >= max_op,
        "statement peak ({stmt_peak}) must be >= max operator peak ({max_op})"
    );

    // Wire roundtrip: PlanNode::to_value -> plan_node_wire -> agent_plan::plan_document.
    let wire_val = root.to_value();
    let Value::Map(map) = &wire_val else {
        panic!("plan value is a map");
    };
    let Value::Map(args) = map.get("args").expect("args") else {
        panic!("args is a map");
    };
    let expected_i64 = metric_i64(u128::from(stmt_peak));
    assert_eq!(
        args.get(plan_keys::STATEMENT_PEAK_WORKING_SET_BYTES),
        Some(&Value::Int(expected_i64)),
        "root args carry exact StatementPeakWorkingSetBytes"
    );

    let doc = &query_result_to_wire(&result).expect("wire envelope")["plan"];
    assert_eq!(
        doc.get("statement_peak_working_set_bytes")
            .and_then(|v| v.as_i64()),
        Some(expected_i64),
        "agent_plan carries statement_peak_working_set_bytes"
    );
}

#[test]
fn profile_with_admission_pool_reports_working_set_alongside_receipt() {
    let mut conn = workspace_capped(64 << 20);
    let result = conn
        .query("PROFILE UNWIND range(1, 500) AS i RETURN i % 50 AS k, collect(i) AS xs")
        .expect("PROFILE with admission pool succeeds");
    let root = plan(&result);

    let stmt_peak = root
        .statement_peak_working_set_bytes
        .expect("PROFILE with admission pool reports statement_peak_working_set_bytes");
    assert!(stmt_peak > 0);
    assert!(max_operator_peak(root) > 0);

    // Existing ADR-0501 admission receipt remains intact alongside ADR-0871.
    let wire_val = root.to_value();
    let Value::Map(map) = &wire_val else {
        panic!("plan value is a map");
    };
    let Value::Map(args) = map.get("args").expect("args") else {
        panic!("args is a map");
    };
    assert!(
        args.contains_key(plan_keys::PEAK_LOGICAL_BYTES),
        "admission receipt PeakLogicalBytes must remain present"
    );
    assert_eq!(
        args.get(plan_keys::STATEMENT_PEAK_WORKING_SET_BYTES),
        Some(&Value::Int(metric_i64(u128::from(stmt_peak))))
    );
}

#[test]
fn breaker_working_set_scales_while_streamed_window_stays_bounded() {
    let mut conn = connection();

    // Streamed ordered top-k window: once N exceeds the 1024-row batch size,
    // working set stays bounded and independent of N.
    let small_stream = conn
        .query("PROFILE UNWIND range(1, 2000) AS i WITH i AS v ORDER BY v DESC LIMIT 5 RETURN v")
        .expect("small streamed PROFILE");
    let large_stream = conn
        .query("PROFILE UNWIND range(1, 20000) AS i WITH i AS v ORDER BY v DESC LIMIT 5 RETURN v")
        .expect("large streamed PROFILE");
    let small_stream_peak = plan(&small_stream)
        .statement_peak_working_set_bytes
        .expect("streamed PROFILE reports statement_peak_working_set_bytes");
    let large_stream_peak = plan(&large_stream)
        .statement_peak_working_set_bytes
        .expect("streamed PROFILE reports statement_peak_working_set_bytes");
    assert!(
        large_stream_peak <= small_stream_peak.saturating_add(4096),
        "streamed top-k peak should stay bounded: N=2000 -> {small_stream_peak} B, N=20000 -> {large_stream_peak} B"
    );

    // Unlimited sort breaker: working set scales with input cardinality N.
    let small_sort = conn
        .query("PROFILE UNWIND range(1, 200) AS i RETURN i ORDER BY i DESC")
        .expect("small sort PROFILE");
    let large_sort = conn
        .query("PROFILE UNWIND range(1, 4000) AS i RETURN i ORDER BY i DESC")
        .expect("large sort PROFILE");
    let small_sort_peak = plan(&small_sort)
        .statement_peak_working_set_bytes
        .expect("sort PROFILE reports statement_peak_working_set_bytes");
    let large_sort_peak = plan(&large_sort)
        .statement_peak_working_set_bytes
        .expect("sort PROFILE reports statement_peak_working_set_bytes");
    assert!(
        large_sort_peak > small_sort_peak.saturating_mul(5),
        "unlimited sort peak should scale with input count: N=200 -> {small_sort_peak} B, N=4000 -> {large_sort_peak} B"
    );
}

#[test]
fn downstream_operator_reports_delta_above_upstream_baseline() {
    let mut conn = connection();
    // Upstream WITH ORDER BY retains all 2000 rows; downstream RETURN v LIMIT 5
    // retains only its 5-row page and must not inherit the upstream sort's
    // working set as its own peak.
    let result = conn
        .query("PROFILE UNWIND range(1, 2000) AS i WITH i AS v ORDER BY v DESC RETURN v LIMIT 5")
        .expect("PROFILE succeeds");
    let root = plan(&result);
    let peaks = operator_peaks(root);

    let max_peak = peaks.iter().map(|(_, p)| *p).max().unwrap_or(0);
    assert!(
        max_peak > 10_000,
        "expected upstream sort breaker to retain > 10 KiB, got {peaks:?}"
    );
    let root_peak = root
        .metrics
        .as_ref()
        .expect("root metrics")
        .peak_working_set_bytes;
    assert!(
        root_peak < max_peak / 4,
        "downstream LIMIT 5 root ({root_peak} B) must not inherit upstream breaker ({max_peak} B): {peaks:?}"
    );
}
