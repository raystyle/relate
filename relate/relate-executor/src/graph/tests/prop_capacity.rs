//! ADR-0908 / ADR-0909: a node's property heap is charged by its real size,
//! which for a packed record is its exact length. A restored store and a
//! live-built one hold the same bytes for the same properties, so they must
//! charge the same and keep `used_bytes` equal to the live-walk oracle
//! through every edit, and the admission estimate (a materialized node priced
//! as the record it would encode to) is never short of the real charge.

use super::*;
use crate::test_support::{ladder_probe_props as props, LADDER_PROBE_COUNTS as COUNTS};
use std::sync::Arc;

fn rows(counts: &[usize]) -> Vec<Node> {
    counts
        .iter()
        .enumerate()
        .map(|(id, &n)| {
            Node::new(
                id as NodeId,
                Arc::new(vec!["N".into()]),
                relate_core::PropertyMap::share(props(n)),
            )
        })
        .collect()
}

fn restored(counts: &[usize]) -> Graph {
    let g = Graph::default();
    g.load_checkpoint_nodes(&rows(counts)).unwrap();
    // As a reopen does: the restored rows become visible at ts 1.
    g.set_commit_ts(1);
    g.finish_restore();
    g
}

fn live_built(counts: &[usize]) -> Graph {
    let g = Graph::default();
    g.begin_write().unwrap();
    for &n in counts {
        g.create_node(vec!["N".into()], props(n)).unwrap();
    }
    g.commit_write();
    g
}

fn assert_walk_agrees(g: &Graph, what: &str) {
    assert_eq!(g.used_bytes(), g.accounted_bytes(), "{what}");
}

#[test]
fn a_restored_store_is_charged_what_a_live_built_one_is_and_the_counter_matches_the_walk() {
    let (r, l) = (restored(&COUNTS), live_built(&COUNTS));
    assert_walk_agrees(&r, "restored");
    assert_walk_agrees(&l, "live-built");
    // Was: the live-built store carried the reserved-ladder slack over the
    // restored one. A packed record is exactly sized however it was built.
    assert_eq!(l.used_bytes(), r.used_bytes());
}

#[test]
fn a_node_account_is_the_stored_records_exact_length() {
    for &n in &COUNTS {
        let exact = restored(&[n]).visible_node_account(0);
        let built = live_built(&[n]).visible_node_account(0);
        // Was: `ladder - exact == (reserved_len(n) - n) * slot`.
        assert_eq!(built, exact, "n = {n}");
    }
}

#[test]
fn a_restored_node_keeps_the_counter_on_the_walk_through_every_edit() {
    for (name, g) in [
        ("restored", restored(&[9, 9])),
        ("live", live_built(&[9, 9])),
    ] {
        assert_walk_agrees(&g, name);

        g.begin_write().unwrap();
        g.set_property_node(0, "added", Value::Int(1)).unwrap();
        g.commit_write();
        assert_walk_agrees(&g, &format!("{name}: add a property"));

        g.begin_write().unwrap();
        g.set_property_node(0, "k00", Value::String("overwritten".into()))
            .unwrap();
        g.commit_write();
        assert_walk_agrees(&g, &format!("{name}: overwrite an existing key"));

        g.begin_write().unwrap();
        g.set_property_node(0, "k01", Value::Null).unwrap();
        g.commit_write();
        assert_walk_agrees(&g, &format!("{name}: delete a property"));

        g.begin_write().unwrap();
        g.add_labels(1, &["Extra".to_string()]);
        g.set_property_node(1, "k00", Value::Int(-1)).unwrap();
        g.remove_labels(1, &["N".to_string()]);
        g.commit_write();
        assert_walk_agrees(&g, &format!("{name}: label edits and an overwrite"));
    }
}

#[test]
fn a_restored_node_edited_under_a_retained_version_keeps_the_counter_on_the_walk() {
    let g = restored(&[9]);
    // A pinned reader forces the next write to keep the old version.
    let pin = g.pin_now().unwrap();
    g.begin_write().unwrap();
    g.set_property_node(0, "added", Value::Int(1)).unwrap();
    g.commit_write();
    assert_walk_agrees(&g, "copy-on-write add");
    g.begin_write().unwrap();
    g.set_property_node(0, "k00", Value::Int(100)).unwrap();
    g.commit_write();
    assert_walk_agrees(&g, "copy-on-write overwrite");
    drop(pin);
}

#[test]
fn the_redo_apply_of_edits_keeps_a_restored_counter_on_the_walk() {
    let g = restored(&[9]);
    for op in [
        RedoOp::SetNodeProp {
            id: 0,
            key: "added".into(),
            value: Value::Int(1),
        },
        RedoOp::SetNodeProp {
            id: 0,
            key: "k02".into(),
            value: Value::Int(5),
        },
        RedoOp::RemoveNodeProp {
            id: 0,
            key: "k03".into(),
        },
    ] {
        g.apply_redo(vec![op], g.commit_ts() + 1).unwrap();
        assert_walk_agrees(&g, "redo edit");
    }
}

fn add_op() -> RedoOp {
    RedoOp::SetNodeProp {
        id: 0,
        key: "added".into(),
        value: Value::Int(1),
    }
}

/// Estimate vs the real counter move of one batch on node 0.
fn estimate_gap(g: &Graph, ops: Vec<RedoOp>) -> i64 {
    let before = g.used_bytes();
    let estimate = g.estimate_redo_delta(&ops).total;
    g.apply_redo(ops, g.commit_ts() + 1).unwrap();
    assert_walk_agrees(g, "after the apply");
    (g.used_bytes() as i64 - before as i64) - estimate
}

/// A first edit of a committed record spills a new version, priced whole
/// from the clone, so the estimate is exact for a restored record too.
#[test]
fn a_spilling_first_edit_of_a_restored_record_is_estimated_exactly() {
    for n in [8usize, 9, 17] {
        assert_eq!(estimate_gap(&restored(&[n]), vec![add_op()]), 0, "n = {n}");
        assert_eq!(
            estimate_gap(&live_built(&[n]), vec![add_op()]),
            0,
            "n = {n}"
        );
    }
}

/// With exactly sized packed records there is no first-growth shortfall for
/// the admission estimate to bound (ADR-0908 decision 4 priced the Vec
/// ladder's slack). The test pins "never short, counter exact once applied"
/// for restored and live-built records, at and off a power of two.
#[test]
fn a_restored_records_in_place_growth_is_never_underestimated() {
    let overwrite = || RedoOp::SetNodeProp {
        id: 0,
        key: "k00".into(),
        value: Value::Int(-1),
    };
    for n in [1usize, 5, 8, 9, 16, 17] {
        for (name, g) in [("restored", restored(&[n])), ("live", live_built(&[n]))] {
            // One batch: the overwrite spills, the add rewrites in place.
            assert!(
                estimate_gap(&g, vec![overwrite(), add_op()]) <= 0,
                "{name} n = {n}"
            );
        }
        for (name, g) in [("restored", restored(&[n])), ("live", live_built(&[n]))] {
            // Two statements of one transaction.
            g.begin_write().unwrap();
            g.set_property_node(0, "k00", Value::Int(-1)).unwrap();
            let before = g.used_bytes();
            let estimate = g.estimate_redo_delta(&[add_op()]).total;
            g.set_property_node(0, "added", Value::Int(1)).unwrap();
            let real = g.used_bytes() as i64 - before as i64;
            g.commit_write();
            assert!(
                real <= estimate,
                "{name} n = {n}: the estimate fell short of the real charge"
            );
            assert_walk_agrees(&g, "after the transaction");
        }
    }
}

#[test]
fn a_no_op_label_add_or_a_missing_node_charges_nothing() {
    for g in [restored(&[9]), live_built(&[9])] {
        let before = g.used_bytes();
        g.begin_write().unwrap();
        // The node already carries the label: an effect-free add.
        g.add_labels(0, &["N".to_string()]);
        // Nodes that do not exist: nothing to edit, nothing to charge.
        g.add_labels(99, &["N".to_string()]);
        g.set_property_node(99, "k", Value::Int(1)).unwrap();
        g.commit_write();
        assert_eq!(g.used_bytes(), before);
        assert_walk_agrees(&g, "after the no-ops");
    }
}
