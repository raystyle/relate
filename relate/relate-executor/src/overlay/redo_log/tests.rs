use std::collections::BTreeMap;

use relate_core::Value;

use super::*;
use crate::redo::CatalogName;

fn node(id: i64) -> RedoOp {
    RedoOp::create_node(id, Vec::new(), BTreeMap::new())
}

fn drop_index(name: &str) -> RedoOp {
    RedoOp::DropIndex { name: name.into() }
}

fn set_prop(id: i64, key: &str, value: Value) -> RedoOp {
    RedoOp::set_node_prop(id, key.to_string(), value)
}

fn remove_prop(id: i64, key: &str) -> RedoOp {
    RedoOp::remove_node_prop(id, key.to_string())
}

fn delete_node(id: i64) -> RedoOp {
    RedoOp::delete_node(id)
}

fn assert_unfolded_create(log: &RedoLog, id: i64, expected_total_len: usize) -> Vec<RedoOp> {
    assert_eq!(log.len(), expected_total_len);
    let ops = log.materialize();
    assert_eq!(ops.len(), expected_total_len);
    match &ops[0] {
        RedoOp::CreateNode {
            id: actual_id,
            properties,
            ..
        } => {
            assert_eq!(*actual_id, NodeId::from(id));
            assert!(properties.is_empty());
        }
        other => panic!("expected empty CreateNode, got {other:?}"),
    }
    ops
}

#[test]
fn catalog_ops_are_the_catalog_entries_in_log_order() {
    let mut log = RedoLog::default();
    log.push(node(1));
    log.push(drop_index("a"));
    log.push(node(2));
    log.push(drop_index("b"));
    let catalog: Vec<&RedoOp> = log.catalog_ops().collect();
    assert_eq!(catalog, [&drop_index("a"), &drop_index("b")]);
}

#[test]
fn the_cursor_moves_only_when_marked() {
    let mut log = RedoLog::default();
    log.push(node(1));
    log.push(node(2));
    let (ops, end) = log.unvalidated();
    assert_eq!((ops.len(), end), (2, 2));
    // Not marked (the validation failed): the same slice again.
    assert_eq!(log.unvalidated(), (vec![node(1), node(2)], 2));
    log.mark_validated(end);
    assert_eq!(log.unvalidated(), (vec![], 2));
    log.push(node(3));
    assert_eq!(log.unvalidated(), (vec![node(3)], 3));
}

#[test]
fn take_resets_the_catalog_positions_and_the_cursor() {
    let mut log = RedoLog::default();
    log.push(drop_index("a"));
    log.push(node(1));
    let (_, end) = log.unvalidated();
    log.mark_validated(end);
    assert_eq!(log.take(), [drop_index("a"), node(1)]);
    assert_eq!(log.catalog_ops().count(), 0);
    log.push(node(2));
    assert_eq!(log.unvalidated(), (vec![node(2)], 1));
}

#[test]
fn mentions_reads_create_nodes_in_place_and_borrows_other_ops() {
    let mut props = BTreeMap::new();
    props.insert("k".to_string(), Value::Int(1));
    let mut log = RedoLog::default();
    log.push(RedoOp::create_node(1, vec!["L".to_string()], props));
    log.push(RedoOp::create_rel(
        7,
        1,
        2,
        "T".to_string(),
        BTreeMap::new(),
    ));
    log.push(drop_index("a"));
    assert!(log.mentions(CatalogName::Label("L")));
    assert!(log.mentions(CatalogName::PropertyKey("k")));
    assert!(log.mentions(CatalogName::RelType("T")));
    assert!(!log.mentions(CatalogName::Label("missing")));
    assert!(!log.mentions(CatalogName::RelType("L")));
    assert!(!log.mentions(CatalogName::PropertyKey("a")));
}

#[test]
fn a_create_node_slot_stays_within_two_pointers_of_the_inline_record() {
    // id + two Arcs is 24 bytes. The discriminant may round the slot up,
    // and it must stay well under the 160-byte catalog-sized `RedoOp`.
    assert!(std::mem::size_of::<super::LiveRedo>() <= 32);
}

#[test]
#[should_panic(expected = "mark_validated")]
#[cfg(debug_assertions)]
fn marking_past_the_log_is_an_invariant_violation() {
    let mut log = RedoLog::default();
    log.push(node(1));
    log.mark_validated(2);
}

#[test]
#[should_panic(expected = "rollback cursor")]
fn a_rollback_cursor_past_the_log_fails_loudly() {
    // A `truncate` past the end silently drops nothing, which would leave the
    // failed batch's ops in the log; the rollback contract break panics in
    // every profile instead (an `assert`, not a `debug_assert`).
    let mut log = RedoLog::default();
    log.push(node(1));
    let cursor = log.cursor();
    log.restore_cursor(RedoCursor { len: 2, ..cursor });
}

#[test]
fn set_node_prop_folds_into_same_statement_create_node() {
    let mut log = RedoLog::default();

    // Adjacent hot case
    log.push(node(1));
    log.push(set_prop(1, "a", Value::Int(10)));
    log.push(set_prop(1, "b", Value::Int(20)));
    assert_eq!(log.len(), 1);

    // Non-adjacent multi-node case
    log.push(node(2));
    log.push(node(3));
    log.push(set_prop(2, "x", Value::String("hello".into())));
    log.push(set_prop(3, "y", Value::String("world".into())));
    assert_eq!(log.len(), 3);

    // Overwrite property: a: 10 -> a: 99
    log.push(set_prop(1, "a", Value::Int(99)));
    assert_eq!(log.len(), 3);

    // Null SetNodeProp is NOT folded, preserving mentions(PropertyKey)
    log.push(set_prop(1, "b", Value::Null));
    assert_eq!(log.len(), 4);

    // RemoveNodeProp is NOT folded, preserving mentions(PropertyKey)
    log.push(remove_prop(2, "x"));
    assert_eq!(log.len(), 5);

    assert!(log.mentions(crate::redo::CatalogName::PropertyKey("b")));
    assert!(log.mentions(crate::redo::CatalogName::PropertyKey("x")));

    let materialized = log.materialize();
    assert_eq!(materialized.len(), 5);

    match &materialized[0] {
        RedoOp::CreateNode { id, properties, .. } => {
            assert_eq!(*id, NodeId::from(1i64));
            assert_eq!(properties.get("a"), Some(&Value::Int(99)));
            assert_eq!(properties.get("b"), Some(&Value::Int(20)));
        }
        other => panic!("expected CreateNode, got {other:?}"),
    }

    match &materialized[1] {
        RedoOp::CreateNode { id, properties, .. } => {
            assert_eq!(*id, NodeId::from(2i64));
            assert_eq!(properties.get("x"), Some(&Value::String("hello".into())));
        }
        other => panic!("expected CreateNode, got {other:?}"),
    }

    match &materialized[2] {
        RedoOp::CreateNode { id, properties, .. } => {
            assert_eq!(*id, NodeId::from(3i64));
            assert_eq!(properties.get("y"), Some(&Value::String("world".into())));
        }
        other => panic!("expected CreateNode, got {other:?}"),
    }

    assert_eq!(materialized[3], set_prop(1, "b", Value::Null));
    assert_eq!(materialized[4], remove_prop(2, "x"));
}

#[test]
fn does_not_fold_into_different_node() {
    let mut log = RedoLog::default();
    log.push(node(1));
    log.push(set_prop(2, "a", Value::Int(1)));

    let ops = assert_unfolded_create(&log, 1, 2);
    assert_eq!(ops[1], set_prop(2, "a", Value::Int(1)));
}

#[test]
fn does_not_fold_past_validated_cursor() {
    let mut log = RedoLog::default();
    log.push(node(1));
    let (_, end) = log.unvalidated();
    log.mark_validated(end);

    log.push(set_prop(1, "a", Value::Int(1)));
    let ops = assert_unfolded_create(&log, 1, 2);
    assert_eq!(ops[1], set_prop(1, "a", Value::Int(1)));
}

#[test]
fn does_not_fold_past_rollback_cursor_and_restores_cleanly() {
    let mut log = RedoLog::default();
    log.push(node(1));
    let cursor = log.cursor();

    log.push(set_prop(1, "a", Value::Int(1)));
    assert_eq!(log.len(), 2);

    log.restore_cursor(cursor);
    let _ = assert_unfolded_create(&log, 1, 1);
}

#[test]
fn does_not_fold_past_catalog_op() {
    let mut log = RedoLog::default();
    log.push(node(1));
    log.push(drop_index("idx"));
    log.push(set_prop(1, "a", Value::Int(1)));

    let ops = assert_unfolded_create(&log, 1, 3);
    assert_eq!(ops[1], drop_index("idx"));
    assert_eq!(ops[2], set_prop(1, "a", Value::Int(1)));
}

#[test]
fn does_not_fold_after_delete_node() {
    let mut log = RedoLog::default();
    log.push(node(1));
    log.push(delete_node(1));
    log.push(set_prop(1, "a", Value::Int(1)));

    let ops = assert_unfolded_create(&log, 1, 3);
    assert_eq!(ops[1], delete_node(1));
    assert_eq!(ops[2], set_prop(1, "a", Value::Int(1)));
}

#[test]
fn restoring_a_deleted_node_restores_its_fold_entry() {
    let mut log = RedoLog::default();
    log.push(node(1));
    let cursor = log.cursor();

    log.push(delete_node(1));
    assert_eq!(log.len(), 2);

    log.restore_cursor(cursor);
    assert_eq!(log.len(), 1);

    log.push(set_prop(1, "a", Value::Int(42)));
    assert_eq!(log.len(), 1);

    let ops = log.materialize();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        RedoOp::CreateNode { id, properties, .. } => {
            assert_eq!(*id, NodeId::from(1i64));
            assert_eq!(properties.get("a"), Some(&Value::Int(42)));
        }
        other => panic!("expected CreateNode, got {other:?}"),
    }
}

#[test]
fn set_after_remove_does_not_reorder_before_remove() {
    let mut log = RedoLog::default();
    log.push(node(1));
    log.push(set_prop(1, "a", Value::Int(1)));
    assert_eq!(log.len(), 1);

    // Removing retires the node's fold entry so a subsequent set replays in order.
    log.push(remove_prop(1, "a"));
    log.push(set_prop(1, "a", Value::Int(2)));
    assert_eq!(log.len(), 3);

    let ops = log.materialize();
    assert_eq!(
        ops[0],
        RedoOp::create_node(1, Vec::new(), BTreeMap::from([("a".into(), Value::Int(1))]))
    );
    assert_eq!(ops[1], remove_prop(1, "a"));
    assert_eq!(ops[2], set_prop(1, "a", Value::Int(2)));
}

#[test]
fn create_only_and_set_only_logs_never_allocate_fold_map() {
    let mut create_only = RedoLog::default();
    for id in 1..=128 {
        create_only.push(node(id));
    }
    assert!(matches!(
        create_only.state.fold.state,
        FoldState::Lazy { unsealed_start: 0 }
    ));
    assert_eq!(create_only.state.fold.resident_bytes(), 0);

    let mut set_only = RedoLog::default();
    for id in 1..=128 {
        set_only.push(set_prop(id, "k", Value::Int(id)));
    }
    assert!(matches!(set_only.state.fold.state, FoldState::Empty));
    assert_eq!(set_only.state.fold.resident_bytes(), 0);
}

#[test]
fn lazy_materialization_honors_prior_retirements_and_seal_clears_targets() {
    let mut log = RedoLog::default();
    log.push(node(1));
    log.push(node(2));
    // Retired while still in Lazy state before any additive SetNodeProp arrives.
    log.push(remove_prop(1, "a"));
    assert!(matches!(
        log.state.fold.state,
        FoldState::Lazy { unsealed_start: 0 }
    ));

    // First additive SetNodeProp materializes the index from ops[0..]:
    // node 1 was retired by remove_prop so it does not fold; node 2 still folds.
    log.push(set_prop(1, "a", Value::Int(1)));
    log.push(set_prop(2, "b", Value::Int(2)));
    assert_eq!(log.state.fold.state, FoldState::Indexed);
    let bytes_before_seal = log.state.fold.resident_bytes();
    assert!(bytes_before_seal > 0);
    assert_eq!(log.len(), 4);

    let ops = log.materialize();
    assert_eq!(ops[0], node(1));
    assert_eq!(
        ops[1],
        RedoOp::create_node(2, Vec::new(), BTreeMap::from([("b".into(), Value::Int(2))]))
    );
    assert_eq!(ops[2], remove_prop(1, "a"));
    assert_eq!(ops[3], set_prop(1, "a", Value::Int(1)));

    // Sealing returns to Empty and clears targets in place while keeping the
    // retained IdMap capacity charged consistently across seal().
    let (_, end) = log.unvalidated();
    log.mark_validated(end);
    assert_eq!(log.state.fold.state, FoldState::Empty);
    assert!(log.state.fold.nodes.is_empty());
    assert_eq!(log.state.fold.resident_bytes(), bytes_before_seal);
}

#[test]
fn cursor_restores_validated_watermark_together() {
    let mut log = RedoLog::default();
    assert!(log.validated_catalog().is_none());
    log.push(node(1));
    let before = log.cursor();
    let (_, end) = log.unvalidated();
    let cat = ValidatedCatalog::new(vec![relate_catalog::ConstraintDef {
        name: "uniq_person_id".into(),
        relationship: false,
        label: "Person".into(),
        properties: vec!["id".into()],
        kind: "unique".into(),
        property_type: None,
        enforced_label: None,
    }]);
    log.remember_validated_catalog(cat.clone());
    log.mark_validated(end);
    assert_eq!(log.validated_catalog(), Some(&cat));
    assert_eq!(log.unvalidated(), (vec![], 1));

    log.push(node(2));
    log.restore_cursor(before);
    assert!(log.validated_catalog().is_none());
    assert_eq!(log.unvalidated(), (vec![node(1)], 1));
}

#[test]
fn cursor_only_mark_does_not_fabricate_catalog() {
    let mut log = RedoLog::default();
    log.push(node(1));
    let (_, end) = log.unvalidated();
    log.mark_validated(end);
    assert!(log.validated_catalog().is_none());
    assert_eq!(log.unvalidated(), (vec![], 1));
}
