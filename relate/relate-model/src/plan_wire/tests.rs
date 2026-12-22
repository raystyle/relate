use super::*;
use crate::wire::plan_test_fixtures::{
    args_mut, assert_panics_with, fused_seek_wire_node, plan_seek_wire_node, plan_wire_node,
};
use crate::wire::{EstimateProvenance, FusedChildWire, PlanFusedMetricsWire};

#[test]
fn an_uncounted_rows_decodes_to_none() {
    let mut node = plan_wire_node("Match", 0, Some(1), vec![]);
    args_mut(&mut node).shift_remove(plan_keys::ROWS);
    let wire = plan_node_wire(&node);
    let metrics = wire.metrics().expect("a PROFILE node");
    assert_eq!(metrics.rows, None);
    assert_eq!(metrics.time_ns, 1);
    let counted = plan_wire_node("Match", 1, Some(1), vec![]);
    assert_eq!(
        plan_node_wire(&counted)
            .metrics()
            .expect("a PROFILE node")
            .rows,
        Some(1)
    );
}

#[test]
#[should_panic(expected = "rides the PROFILE metric block")]
fn rows_without_the_metric_block_fails_the_parse() {
    let mut node = plan_wire_node("Match", 0, None, vec![]);
    args_mut(&mut node).insert(plan_keys::ROWS.to_string(), CypherValue::Int(1));
    let _ = plan_node_wire(&node);
}

#[test]
#[should_panic(
    expected = "plan wire KernelHops is a non-negative integer when KernelRung is chain"
)]
fn a_chain_rung_without_its_hop_count_fails_the_parse() {
    let mut node = plan_wire_node("Match", 0, Some(1), vec![]);
    args_mut(&mut node).insert(
        plan_keys::KERNEL_RUNG.to_string(),
        CypherValue::Str("chain".into()),
    );
    let _ = plan_node_wire(&node);
}

#[test]
fn the_vector_scan_group_decodes_to_the_typed_triple() {
    let mut node = plan_wire_node("Match", 0, Some(1), vec![]);
    for (key, count) in plan_keys::VECTOR_SCAN_GROUP_KEYS.into_iter().zip([0, 5, 1]) {
        args_mut(&mut node).insert(key.to_string(), CypherValue::Int(count));
    }
    let wire = plan_node_wire(&node);
    let scans = wire.metrics().expect("a PROFILE node").vector_scan;
    assert_eq!(
        (scans.value_scan, scans.companion, scans.filter_first),
        (0, 5, 1)
    );
}

#[test]
fn a_node_without_the_vector_scan_group_decodes_to_zeros() {
    let node = plan_wire_node("Match", 0, Some(1), vec![]);
    let wire = plan_node_wire(&node);
    let scans = wire.metrics().expect("a PROFILE node").vector_scan;
    assert_eq!(
        (scans.value_scan, scans.companion, scans.filter_first),
        (0, 0, 0)
    );
    let [value, companion, filter_first] = plan_keys::VECTOR_SCAN_GROUP_KEYS;
    assert_ne!(value, companion);
    assert_ne!(value, filter_first);
    assert_ne!(companion, filter_first);
}

#[test]
#[should_panic(expected = "are an all-or-none group")]
fn half_a_vector_scan_group_fails_the_parse() {
    let mut node = plan_wire_node("Match", 0, Some(1), vec![]);
    args_mut(&mut node).insert(
        plan_keys::VECTOR_SCAN_VALUE.to_string(),
        CypherValue::Int(1),
    );
    let _ = plan_node_wire(&node);
}

#[test]
fn subtree_totals_map_the_tree() {
    let expand = plan_wire_node("Expand", 3, Some(5), vec![]);
    let filter = plan_wire_node("Filter", 2, Some(2), vec![expand]);
    let scan = plan_wire_node("NodeByLabelScan", 1, Some(3), vec![]);
    let root = plan_wire_node("ProduceResults", 0, Some(10), vec![scan, filter]);
    let totals = plan_subtree_totals(&root);
    assert_eq!(totals[&0], 20, "the root's total covers the pipeline");
    assert_eq!(totals[&2], 7, "the filter's total heads the expand");
    assert_eq!(totals[&1], 3, "a leaf's total equals its own time");
    let explain = plan_subtree_totals(&plan_wire_node("ProduceResults", 0, None, vec![]));
    assert_eq!(explain[&0], 0);
}

#[test]
fn the_seek_operators_ride_the_wire_form() {
    let seek = plan_seek_wire_node(
        "NodeIndexSeekByRange",
        "RANGE INDEX n:User(age) WHERE age > 5, WHERE filter",
        5,
        1,
    );
    let point = plan_seek_wire_node(
        "NodeIndexSeek",
        "RANGE INDEX n:Person(name) WHERE name = 'Alice'",
        1,
        2,
    );
    let root = plan_wire_node("ProduceResults", 0, None, vec![seek, point]);
    let wire = plan_node_wire(&root);
    assert_eq!(wire.operator_type, "ProduceResults");
    assert_eq!(wire.estimate, None);
    let window = plan_node_wire(&wire.children[0]);
    assert_eq!(window.operator_type, "NodeIndexSeekByRange");
    assert_eq!(
        window.details,
        "RANGE INDEX n:User(age) WHERE age > 5, WHERE filter"
    );
    assert_eq!(
        window.estimate,
        Some(RowEstimate {
            rows: 5,
            provenance: EstimateProvenance::Measured,
        })
    );
    let read = plan_node_wire(&wire.children[1]);
    assert_eq!(read.operator_type, "NodeIndexSeek");
    assert_eq!(
        read.details,
        "RANGE INDEX n:Person(name) WHERE name = 'Alice'"
    );
    assert_eq!(
        read.estimate,
        Some(RowEstimate {
            rows: 1,
            provenance: EstimateProvenance::Measured,
        })
    );
}

#[test]
fn plan_node_roles_decode_mutually_exclusively() {
    let explain = plan_wire_node("Match", 1, None, vec![]);
    let explain_wire = plan_node_wire(&explain);
    assert_eq!(explain_wire.role, PlanNodeRole::Executed { metrics: None });
    assert!(explain_wire.is_executed_child());
    assert!(explain_wire.metrics().is_none());

    let profiled = plan_wire_node("Match", 2, Some(7), vec![]);
    let profiled_wire = plan_node_wire(&profiled);
    assert!(matches!(
        profiled_wire.role,
        PlanNodeRole::Executed { metrics: Some(_) }
    ));
    assert!(profiled_wire.is_executed_child());
    assert_eq!(profiled_wire.metrics().expect("a PROFILE node").time_ns, 7);

    let fused = fused_seek_wire_node(3, 2, 40, 3);
    let fused_wire = plan_node_wire(&fused);
    assert_eq!(
        fused_wire.role,
        PlanNodeRole::FusedChild(FusedChildWire {
            parent: 2,
            metrics: Some(PlanFusedMetricsWire {
                seek_ns: 40,
                node_reads: 3,
            }),
        })
    );
    assert!(!fused_wire.is_executed_child());
    assert!(fused_wire.metrics().is_none());

    let mut body = plan_wire_node("Create", 4, None, vec![]);
    args_mut(&mut body).insert(plan_keys::BODY_OF.to_string(), CypherValue::Int(0));
    let body_wire = plan_node_wire(&body);
    assert_eq!(body_wire.role, PlanNodeRole::BatchedBody { parent: 0 });
    assert!(!body_wire.is_executed_child());
    assert!(body_wire.metrics().is_none());

    let root = plan_wire_node("CallSubquery", 0, Some(10), vec![fused, body, profiled]);
    let root_wire = plan_node_wire(&root);
    let executed_ids: Vec<i64> = root_wire.executed_children().map(|c| c.id).collect();
    assert_eq!(executed_ids, vec![2]);
}

#[test]
#[should_panic(expected = "carries both FusedInto and BodyOf")]
fn node_with_both_fused_and_body_of_fails_the_parse() {
    let mut node = fused_seek_wire_node(2, 1, 40, 3);
    args_mut(&mut node).insert(plan_keys::BODY_OF.to_string(), CypherValue::Int(1));
    let _ = plan_node_wire(&node);
}

#[test]
#[should_panic(expected = "beside BodyOf")]
fn batched_body_with_metric_block_fails_the_parse() {
    let mut node = plan_wire_node("Create", 2, Some(5), vec![]);
    args_mut(&mut node).insert(plan_keys::BODY_OF.to_string(), CypherValue::Int(1));
    let _ = plan_node_wire(&node);
}

#[test]
#[should_panic(expected = "only on a PROFILE node")]
fn batched_body_with_stray_profile_flag_fails_the_parse() {
    let mut node = plan_wire_node("Create", 2, None, vec![]);
    let args = args_mut(&mut node);
    args.insert(plan_keys::BODY_OF.to_string(), CypherValue::Int(1));
    args.insert(plan_keys::BATCHED.to_string(), CypherValue::Bool(true));
    let _ = plan_node_wire(&node);
}

#[test]
#[should_panic(expected = "only on a PROFILE node")]
fn fused_child_with_stray_profile_flag_fails_the_parse() {
    let mut node = fused_seek_wire_node(2, 1, 40, 3);
    args_mut(&mut node).insert(plan_keys::BATCHED.to_string(), CypherValue::Bool(true));
    let _ = plan_node_wire(&node);
}

#[test]
#[should_panic(expected = "carries EstimatedRows only with EstimateProvenance")]
fn estimated_rows_without_provenance_fails_the_parse() {
    let mut node = plan_wire_node("Match", 0, None, vec![]);
    args_mut(&mut node).insert(plan_keys::ESTIMATED_ROWS.to_string(), CypherValue::Int(5));
    let _ = plan_node_wire(&node);
}

#[test]
#[should_panic(expected = "carries EstimateProvenance only with EstimatedRows")]
fn estimate_provenance_without_rows_fails_the_parse() {
    let mut node = plan_wire_node("Match", 0, None, vec![]);
    args_mut(&mut node).insert(
        plan_keys::ESTIMATE_PROVENANCE.to_string(),
        CypherValue::Str("measured".into()),
    );
    let _ = plan_node_wire(&node);
}

#[test]
fn every_profile_metric_group_is_rejected_on_an_explain_node() {
    let PlanMetricsWire {
        rows: _,
        time_ns: _,
        db_hits: _,
        memory_bytes: _,
        expression_built_bytes: _,
        peak_working_set_bytes: _,
        reads: _,
        phases: _,
        start: _,
        kernel: _,
        batched: _,
        zone_skips: _,
        frontier: _,
        frontier_decline: _,
        memo: _,
        intx: _,
        expand_into: _,
        hash_join: _,
        vector_scan: _,
        fulltext_scan: _,
        combine: _,
    } = PlanMetricsWire::default();

    let tables: &[(&[&str], &str)] = &[
        (&[plan_keys::ROWS], "rides the PROFILE metric block"),
        (
            &plan_keys::METRIC_BLOCK_REQUIRED,
            "are an all-or-none group, got a partial group",
        ),
        (&plan_keys::PHASES_AND_READS_KEYS, "only on a PROFILE node"),
    ];
    for (keys, expected) in tables.iter().copied().chain(
        plan_keys::PROFILE_ONLY_GROUPS
            .iter()
            .map(|group| (*group, "only on a PROFILE node")),
    ) {
        for &key in keys {
            let mut node = plan_wire_node("Match", 0, None, vec![]);
            args_mut(&mut node).insert(key.to_string(), CypherValue::Int(1));
            assert_panics_with(
                || {
                    let _ = plan_node_wire(&node);
                },
                expected,
            );
        }
    }
}
