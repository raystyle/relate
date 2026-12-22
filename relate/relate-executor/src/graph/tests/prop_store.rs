//! The property-store seam: the default store answers point reads through the
//! trait, and the public point read dispatches into it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use relate_core::{NodeId, Value};

use super::super::{Graph, PropStore, PublishedRow, ViewScratch};

/// A store that carries exactly one key, so a test can tell which attach the
/// graph published.
#[derive(Debug)]
struct OneKey(relate_names::PropKeyId);

impl PropStore for OneKey {
    fn point(&self, _ts: u64, _id: NodeId, _kid: relate_names::PropKeyId) -> Option<Value> {
        None
    }

    fn carries(&self, kid: relate_names::PropKeyId) -> bool {
        kid == self.0
    }

    fn serves_at(&self, _ts: u64) -> bool {
        true
    }

    // A test store holds no versions: publications change nothing it serves.
    fn on_publication(&self, _ts: u64, _rows: &[PublishedRow]) {}
}

/// A store double that records every publication batch handed to `on_publication`.
#[derive(Debug, Default)]
struct Capture(Mutex<Vec<(u64, Vec<PublishedRow>)>>);

impl PropStore for Capture {
    fn point(&self, _ts: u64, _id: NodeId, _kid: relate_names::PropKeyId) -> Option<Value> {
        None
    }

    fn carries(&self, _kid: relate_names::PropKeyId) -> bool {
        false
    }

    fn serves_at(&self, _ts: u64) -> bool {
        false
    }

    fn on_publication(&self, ts: u64, rows: &[PublishedRow]) {
        self.0.lock().unwrap().push((ts, rows.to_vec()));
    }
}

#[test]
fn default_store_answers_point_through_the_trait() {
    let graph = Graph::default();
    graph.begin_write().unwrap();
    let ann = graph
        .create_node(
            vec!["P".into()],
            BTreeMap::from([
                ("age".into(), Value::Int(30)),
                ("name".into(), Value::String("ann".into())),
            ]),
        )
        .unwrap();
    let bare = graph
        .create_node(vec!["P".into()], BTreeMap::new())
        .unwrap();
    graph.commit_write();

    let ts = graph.commit_ts();
    let age = graph.interner.key_id("age").unwrap();
    let store: &dyn PropStore = &graph;

    // point, and the public read path that dispatches into it
    assert_eq!(store.point(ts, ann, age), Some(Value::Int(30)));
    assert_eq!(store.point(ts, bare, age), None);
    assert_eq!(graph.node_prop_at(ann, ts, "age"), Some(Value::Int(30)));
    assert_eq!(
        graph.node_prop_id_at(ann, ts, age),
        store.point(ts, ann, age)
    );
}

#[test]
fn a_second_attach_reports_the_drop_and_keeps_the_first_store() {
    let graph = Graph::default();
    assert!(
        graph.attach_prop_store(Arc::new(OneKey(relate_names::PropKeyId::from_raw(1)))),
        "first attach wins"
    );
    assert!(
        !graph.attach_prop_store(Arc::new(OneKey(relate_names::PropKeyId::from_raw(2)))),
        "the second attach reports that its store was dropped"
    );
    let published = graph
        .attached_prop_store()
        .expect("the first store stays published");
    assert!(published.carries(relate_names::PropKeyId::from_raw(1)));
    assert!(
        !published.carries(relate_names::PropKeyId::from_raw(2)),
        "the second store was not published"
    );
}

/// A graph of divergent records: differing key sets and orders, strings,
/// an empty node, and one 300-property node (escape count header, two-byte
/// key ids). Returns the graph, its node ids and a key id never stored.
fn divergent_graph() -> (Graph, Vec<NodeId>, Vec<relate_names::PropKeyId>) {
    let graph = Graph::default();
    graph.begin_write().unwrap();
    let mut ids = Vec::new();
    let mut make = |props: Vec<(String, Value)>| {
        ids.push(
            graph
                .create_node(vec!["P".into()], props.into_iter().collect())
                .unwrap(),
        );
    };
    make(vec![
        ("a".into(), Value::Int(1)),
        ("b".into(), Value::String("x".into())),
        ("c".into(), Value::Bool(true)),
    ]);
    make(vec![
        ("c".into(), Value::Bool(false)),
        ("a".into(), Value::Int(-5)),
    ]);
    make(vec![]);
    make(vec![
        ("a".into(), Value::Int(i64::MAX)),
        ("b".into(), Value::String("y".repeat(300).into())),
        ("d".into(), Value::Float(1.5)),
    ]);
    make((0..300).map(|i| (format!("k{i}"), Value::Int(i))).collect());
    make(vec![
        ("a".into(), Value::Int(9)),
        ("k299".into(), Value::Int(3)),
    ]);
    graph.commit_write();
    let kids = ["a", "b", "c", "d", "k0", "k299"]
        .into_iter()
        .map(|k| graph.interner.key_id(k).unwrap())
        .collect();
    (graph, ids, kids)
}

#[test]
fn batch_views_equal_per_key_reads_over_divergent_records() {
    let (graph, ids, kids) = divergent_graph();
    let ts = graph.commit_ts();
    let absent = relate_names::PropKeyId::from_raw(u32::MAX - 1);
    let mut all_kids: Vec<Option<relate_names::PropKeyId>> =
        kids.iter().copied().map(Some).collect();
    all_kids.push(None);
    all_kids.push(Some(absent));
    // A missing node id reads as no value, like a deleted one.
    let mut rows = ids.clone();
    rows.push(NodeId::MAX);
    let mut home = ViewScratch::default();
    for batch in [&rows[..], &rows[1..4], &rows[..0], &rows[..]] {
        let mut outs = vec![vec![None; batch.len()]; all_kids.len()];
        graph.point_batches_through(None, ts, batch, &all_kids, &mut outs, &mut home);
        for (kid, out) in all_kids.iter().zip(&outs) {
            let expected: Vec<Option<Value>> = batch
                .iter()
                .map(|&id| kid.and_then(|kid| graph.node_prop_row(id, ts, kid)))
                .collect();
            assert_eq!(out, &expected, "key {kid:?}");
        }
    }
    // A key the attached store carries is read through the store seam, the
    // rest through the shared views.
    graph.attach_prop_store(Arc::new(OneKey(kids[0])));
    let store = graph.attached_prop_store().cloned().unwrap();
    let mut outs = vec![vec![None; rows.len()]; kids.len()];
    let some: Vec<Option<relate_names::PropKeyId>> = kids.iter().copied().map(Some).collect();
    graph.point_batches_through(Some(store.as_ref()), ts, &rows, &some, &mut outs, &mut home);
    for (kid, out) in kids.iter().zip(&outs) {
        let expected: Vec<_> = rows
            .iter()
            .map(|&id| graph.node_prop_row(id, ts, *kid))
            .collect();
        assert_eq!(out, &expected, "key {kid:?}");
    }
}

#[test]
fn a_batch_of_int_properties_allocates_nothing_per_row() {
    let graph = Graph::default();
    graph.begin_write().unwrap();
    let ids: Vec<NodeId> = (0..1024)
        .map(|i| {
            graph
                .create_node(
                    vec!["P".into()],
                    BTreeMap::from([
                        ("age".into(), Value::Int(i)),
                        ("flag".into(), Value::Bool(i % 2 == 0)),
                    ]),
                )
                .unwrap()
        })
        .collect();
    graph.commit_write();
    let ts = graph.commit_ts();
    let kids = [
        Some(graph.interner.key_id("age").unwrap()),
        Some(graph.interner.key_id("flag").unwrap()),
    ];
    let mut outs = vec![vec![None; ids.len()]; 2];
    let mut home = ViewScratch::default();
    // The first batch grows the scratch; the next ones reuse it.
    graph.point_batches_through(None, ts, &ids, &kids, &mut outs, &mut home);
    let grown = home.capacity();
    assert!(grown >= ids.len());
    let ((), allocs, _) = crate::test_support::allocations(|| {
        graph.point_batches_through(None, ts, &ids, &kids, &mut outs, &mut home);
    });
    assert_eq!(
        allocs, 0,
        "no allocation for a warmed batch of int/bool props"
    );
    assert_eq!(home.capacity(), grown, "the scratch is reused, not regrown");
    assert_eq!(outs[0][5], Some(Value::Int(5)));
    assert_eq!(outs[1][5], Some(Value::Bool(false)));
}

#[test]
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn publication_feed_emits_live_and_deleted_variants() {
    let graph = Graph::default();
    let capture = Arc::new(Capture::default());
    assert!(graph.attach_prop_store(capture.clone()));

    graph.begin_write().unwrap();
    let id = graph
        .create_node(
            vec!["P".into()],
            BTreeMap::from([("k".into(), Value::Int(7))]),
        )
        .unwrap();
    graph.commit_write();

    graph.begin_write().unwrap();
    graph.delete_node(id, false).unwrap();
    graph.commit_write();

    let feed = capture.0.lock().unwrap();
    assert_eq!(feed.len(), 2);
    assert!(matches!(
        &feed[0].1[..],
        [PublishedRow::Live { id: row_id, labels, props }]
            if *row_id == id && labels.len() == 1 && props.len() == 1
    ));
    assert_eq!(feed[1].1, vec![PublishedRow::Deleted { id }]);
    assert_eq!(feed[1].1[0].id(), id);
}
