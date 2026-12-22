//! ADR-0864: a kind's promoted columns are decided once per checkpoint from
//! its global property counts — every file of the kind takes the same
//! decision, a key the store already promotes stays down to a quarter of the
//! rows, and the walk route counts what the graph's own counters count.

use super::super::*;
use super::harness::checkpoint_at;
use super::harness::*;
use crate::codec::parquet::previous_shard_columns;
use crate::memory_store;
use relate_core::Value;
use relate_engine_api::GraphExport;
use relate_executor::Graph;
use relate_model::EntityKind;
use std::collections::BTreeMap;
use std::sync::Arc;

/// An incremental checkpoint at `target_bytes`.
fn checkpoint_incremental(
    store: &StoreTarget,
    graph: &Graph,
    lsn: u64,
    ts: u64,
    target_bytes: u64,
) {
    crate::snapshot::native::checkpoint_at_with_rewrite(
        store,
        graph,
        lsn,
        ts,
        target_bytes,
        None,
        crate::codec::cut::Rewrite::Incremental,
    )
    .unwrap();
}

/// A part's promoted column names, from its footer.
fn column_names(store: &StoreTarget, part: &ShardPart) -> Vec<String> {
    previous_shard_columns(
        Arc::clone(&store.vfs),
        &part.path,
        Kind::Node,
        part.id_lo..part.id_hi,
    )
    .unwrap()
    .into_iter()
    .map(|(key, _)| key)
    .collect()
}

fn node_props(
    id: i64,
    len: usize,
    with: impl Fn(i64) -> Option<(&'static str, Value)>,
) -> BTreeMap<String, Value> {
    let mut props = text(len);
    if let Some((key, value)) = with(id) {
        props.insert(key.to_owned(), value);
    }
    props
}

/// `total` nodes, each with the shared text payload and the property
/// `with` picks for it; one committed write.
fn stage(graph: &Graph, total: i64, with: impl Fn(i64) -> Option<(&'static str, Value)>) -> u64 {
    graph.begin_write().unwrap();
    for id in 0..total {
        graph
            .create_node(vec!["Item".into()], node_props(id, 120, &with))
            .unwrap();
    }
    apply_commit(graph)
}

#[test]
fn every_file_of_a_kind_takes_the_same_column_decision() {
    let store = memory_store();
    let graph = Graph::default();
    // `b` is on the upper 60% of ids: under the per-part rule the low files
    // would hold no `b` column and the high files would.
    let ts = stage(&graph, 3000, |id| {
        (id >= 1200).then_some(("b", Value::Int(id)))
    });
    checkpoint_at(&store, &graph, 0, ts, 120_000).unwrap();
    let parts = manifest(&store).node_parts;
    assert!(parts.len() > 2, "several files: {parts:?}");
    let sets: Vec<Vec<String>> = parts
        .iter()
        .map(|part| column_names(&store, part))
        .collect();
    assert!(
        sets.iter().all(|set| set == &sets[0]),
        "one decision for the kind: {sets:?}"
    );
    assert!(
        sets[0].contains(&"b".to_string()),
        "60% of the rows: {sets:?}"
    );
    assert_reopens_as(&store, &graph);
}

#[test]
fn a_promoted_key_keeps_its_column_in_a_new_part_down_to_a_quarter() {
    let store = memory_store();
    let graph = Graph::default();
    // 60% of 1000 nodes carry `k`: promoted.
    let ts = stage(&graph, 1000, |id| {
        (id < 600).then_some(("k", Value::Int(id)))
    });
    // A small file target keeps the first checkpoint's parts full, so the
    // later window cannot be merged into one of them and inherit its columns
    // by carrying: the new part's columns are the kind's decision alone.
    const TARGET: u64 = 60_000;
    checkpoint_at(&store, &graph, 0, ts, TARGET).unwrap();
    let first = manifest(&store).node_parts;
    assert!(first.len() > 2, "several full parts: {first:?}");
    assert!(column_names(&store, &first[0]).contains(&"k".to_string()));

    // 1000 more nodes without `k`: the kind is now at 30% — under the
    // promotion share, over the demotion share. The new part is written
    // under the previous decision and keeps the column.
    // A gap of consumed ids first (created and deleted in one write), so the
    // new nodes land in a window of their own, away from the last part.
    graph.begin_write().unwrap();
    let filler: Vec<_> = (0..6000)
        .map(|_| graph.create_node(vec![], BTreeMap::new()).unwrap())
        .collect();
    for id in filler {
        graph.delete_node(id, true).unwrap();
    }
    apply_commit(&graph);
    let ts = stage(&graph, 1000, |_| None);
    // An incremental checkpoint merges nothing: the new window is its own
    // unit, so its columns are the kind's decision alone.
    checkpoint_incremental(&store, &graph, 0, ts, TARGET);
    let parts = manifest(&store).node_parts;
    let new_part = parts
        .iter()
        .find(|part| part.id_lo >= 1000)
        .expect("a part holding only new ids");
    assert!(
        column_names(&store, new_part).contains(&"k".to_string()),
        "the kind's 30% is over the quarter a promoted key keeps"
    );

    // Control: a fresh store at the same 30% never promotes it.
    let fresh_store = memory_store();
    let fresh = Graph::default();
    let ts = stage(&fresh, 1000, |id| {
        (id < 300).then_some(("k", Value::Int(id)))
    });
    checkpoint_at(&fresh_store, &fresh, 0, ts, 10 << 20).unwrap();
    let fresh_parts = manifest(&fresh_store).node_parts;
    assert!(!column_names(&fresh_store, &fresh_parts[0]).contains(&"k".to_string()));
    assert_reopens_as(&store, &graph);
}

/// The two routes the writer counts by — the graph's own counters and one
/// walk over the live rows — are the same counts, vectors, lists and a key
/// removed from some rows included.
#[test]
fn the_walk_route_counts_what_the_counters_count() {
    use relate_core::VectorCoordKind;
    use relate_model::VectorCoords;
    let graph = Graph::default();
    graph.begin_write().unwrap();
    for id in 0..5000i64 {
        let mut props = text(40);
        if id % 3 == 0 {
            props.insert("n".into(), Value::Int(id));
        }
        if id % 7 == 0 {
            props.insert(
                "emb".into(),
                Value::vector(
                    VectorCoordKind::Float32,
                    VectorCoords::F32(Arc::from(vec![0.5f32, id as f32])),
                ),
            );
        }
        if id % 11 == 0 {
            props.insert("l".into(), Value::List(Arc::new(vec![Value::Int(1)])));
        }
        graph.create_node(vec!["Item".into()], props).unwrap();
    }
    apply_commit(&graph);
    graph.begin_write().unwrap();
    for id in (0..5000i64).step_by(5) {
        graph.set_property_node(id, "n", Value::Null).unwrap();
    }
    let ts = apply_commit(&graph);
    let ids = graph.all_node_ids_at(ts);
    let walked = super::super::coalesce::walk_counts(&graph, ts, Kind::Node, &ids);
    assert_eq!(
        GraphExport::global_property_counts(&graph, EntityKind::Node).unwrap(),
        walked
    );
}

/// ADR-0864: a small kind derives a cap far over the old fixed 32, so a
/// store whose every node carries 100 keys promotes all 100 as columns (the
/// old cap left 68 in the residual), and the file round-trips.
#[test]
fn a_small_store_promotes_more_than_the_old_fixed_cap() {
    let store = memory_store();
    let graph = Graph::default();
    graph.begin_write().unwrap();
    for id in 0..400i64 {
        let mut props = BTreeMap::new();
        for key in 0..100 {
            props.insert(format!("k{key:03}"), Value::Int(id + key));
        }
        graph.create_node(vec!["Wide".into()], props).unwrap();
    }
    let ts = apply_commit(&graph);
    checkpoint_at(&store, &graph, 0, ts, 10 << 20).unwrap();
    let parts = manifest(&store).node_parts;
    let columns = column_names(&store, &parts[0]);
    assert_eq!(
        columns.len(),
        100,
        "every dense key is a column: {columns:?}"
    );
    assert_reopens_as(&store, &graph);
}

/// The same keys on a store past the file-rows floor take the derived cap
/// (about 130), still over 32, never the whole 512.
#[test]
fn a_large_kinds_cap_is_the_derived_one() {
    let cap = Kind::Node.column_cap(300_000);
    assert!(cap > 32 && cap < 512, "{cap}");
}
