use std::collections::{BTreeMap, HashSet};
use std::ops::ControlFlow;
use std::sync::Arc;

use relate_core::{NodeId, PropertyMap};

use crate::exec::test_support::write_scratch;
use crate::graph::{Graph, NodeScanRange, DEFAULT_SCAN_CHUNK};
use crate::overlay::ExecGraph;
use crate::redo::RedoOp;

fn create_node_op(id: NodeId, labels: &[&str]) -> RedoOp {
    RedoOp::CreateNode {
        id,
        labels: Arc::new(labels.iter().map(|l| (*l).to_string()).collect()),
        properties: Arc::new(PropertyMap::new()),
    }
}

fn collect_overlay(
    view: &ExecGraph<'_>,
    range: NodeScanRange,
    chunk_size: usize,
    label_id: Option<relate_names::LabelId>,
) -> Vec<NodeId> {
    let mut out = Vec::new();
    view.for_each_node_chunk_in_range(range, chunk_size, label_id, |chunk| {
        // Re-entrancy check: borrowing the scratch via `view.node` /
        // `view.is_deleted_node` must never panic with BorrowMutError/BorrowError.
        for &id in chunk {
            assert!(!view.is_deleted_node(id));
            assert!(view.node(id).is_some());
        }
        out.extend_from_slice(chunk);
        Ok(ControlFlow::Continue(()))
    })
    .unwrap();
    out
}

#[test]
fn partitions_union_matches_all_node_ids_with_zero_duplicates() {
    let g = Graph::default();
    let ops: Vec<RedoOp> = (0..100).map(|i| create_node_op(i, &["A"])).collect();
    g.apply_redo(ops, 1).unwrap();
    g.apply_redo(
        vec![RedoOp::DeleteNode { id: 10 }, RedoOp::DeleteNode { id: 50 }],
        2,
    )
    .unwrap();
    // Overflow side-map node.
    g.apply_redo(vec![create_node_op(100_000_000, &["A"])], 3)
        .unwrap();

    let read_view = ExecGraph::read(&g);
    let expected = read_view.all_node_ids();

    for parts in 1..=8 {
        let ranges = read_view.node_scan_partitions(parts);
        let mut combined = Vec::new();
        let mut seen = HashSet::new();
        for range in ranges {
            let chunk_ids = collect_overlay(&read_view, range, 17, None);
            for id in chunk_ids {
                assert!(seen.insert(id), "duplicate id {id} for parts={parts}");
                combined.push(id);
            }
        }
        combined.sort_unstable();
        assert_eq!(combined, expected, "parts={parts}");
    }
}

#[test]
fn overlay_uncommitted_mutations_match_all_node_ids_and_nodes_with_label() {
    let g = Graph::default();
    let ops = vec![
        create_node_op(0, &["Keep"]),
        create_node_op(1, &["Keep"]),
        create_node_op(2, &["Keep"]),
        create_node_op(3, &["Other"]),
    ];
    g.apply_redo(ops, 1).unwrap();

    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);

    // Uncommitted CREATE (kept)
    let created_keep = view
        .create_node(vec!["Keep".into()], BTreeMap::new())
        .unwrap();
    // Uncommitted CREATE + DELETE
    let created_and_deleted = view
        .create_node(vec!["Keep".into()], BTreeMap::new())
        .unwrap();
    view.delete_node(created_and_deleted, false);
    // Uncommitted DELETE of committed node 1
    view.delete_node(1, false);
    // Uncommitted REMOVE label :Keep from committed node 2
    view.remove_labels(2, &["Keep".into()]);
    // Uncommitted SET label :Keep on committed node 3
    view.add_labels(3, &["Keep".into()]);

    // Unfiltered full-store chunk scan matches all_node_ids().
    let mut streamed_all = Vec::new();
    view.for_each_node_chunk(2, |chunk| {
        for &id in chunk {
            assert!(view.node(id).is_some());
        }
        streamed_all.extend_from_slice(chunk);
        Ok(ControlFlow::Continue(()))
    })
    .unwrap();
    streamed_all.sort_unstable();
    let expected_all = view.all_node_ids();
    assert_eq!(streamed_all, expected_all);
    assert!(streamed_all.contains(&created_keep));
    assert!(!streamed_all.contains(&created_and_deleted));
    assert!(!streamed_all.contains(&1));

    // Label-filtered partitioned scan matches live_node_ids_with_label("Keep") identically.
    let keep_lid = g.label_id("Keep").unwrap();
    for parts in 1..=4 {
        let mut streamed_keep = Vec::new();
        let mut seen = HashSet::new();
        for range in view.node_scan_partitions(parts) {
            for id in collect_overlay(&view, range, 2, Some(keep_lid)) {
                assert!(seen.insert(id), "duplicate label id {id} for parts={parts}");
                streamed_keep.push(id);
            }
        }
        streamed_keep.sort_unstable();
        let mut expected_keep = view.live_node_ids_with_label("Keep");
        expected_keep.sort_unstable();
        assert_eq!(streamed_keep, expected_keep, "parts={parts}");
        assert!(streamed_keep.contains(&0));
        assert!(!streamed_keep.contains(&1));
        assert!(!streamed_keep.contains(&2));
        assert!(streamed_keep.contains(&3));
        assert!(streamed_keep.contains(&created_keep));
    }

    // Early break stops immediately.
    let mut chunks_seen = 0usize;
    view.for_each_node_chunk(DEFAULT_SCAN_CHUNK, |_| {
        chunks_seen += 1;
        Ok(ControlFlow::Break(()))
    })
    .unwrap();
    assert_eq!(chunks_seen, 1);
}
