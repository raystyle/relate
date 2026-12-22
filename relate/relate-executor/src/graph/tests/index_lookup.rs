//! The equality seek's route contract: the store arm's regression home
//! (a Scan route declines to the caller's one scan, never a scan per
//! list member) and its siblings as they land.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::NaiveDate;
use relate_core::{NodeId, PropertyMap, Temporal, Value};

use super::super::redo::RedoOp;
use super::super::{EqualityValues, Graph};

#[test]
fn a_scan_route_in_list_seek_declines_to_the_callers_one_scan() {
    // The store arm's regression, pinned: a label-less `IN`-list seek
    // over a key no index covers (the Scan route) must decline (`None`)
    // so the caller scans ONCE — the per-value fallback loop would turn
    // it into one full scan per list member, and the pre-store pre-check
    // declined exactly here. No store is attached (the default build's
    // every path); the store arm's consult returns `None` first.
    let g = Graph::default();
    g.begin_write().unwrap();
    let ops: Vec<_> = (0..3)
        .map(|i| RedoOp::CreateNode {
            id: i,
            labels: Arc::new(vec!["P".into()]),
            properties: PropertyMap::share(BTreeMap::from([("k".to_string(), Value::Int(i))])),
        })
        .collect();
    g.apply_redo(ops, 1).unwrap();
    let ts = g.commit_ts();
    let values = vec![Value::Int(0), Value::Int(1), Value::Int(2)];
    assert!(g.lookup_equality_upto(&[], "k", &values, ts, 10).is_none());
}

#[test]
fn an_unaddressable_in_list_answers_empty_without_building_the_pair() {
    let g = Graph::default();
    g.begin_write().unwrap();
    g.create_node(
        vec!["C".into()],
        BTreeMap::from([("k".into(), Value::Int(1))]),
    )
    .unwrap();
    g.commit_write();
    let lid = g.interner.label_id("C").unwrap();
    let kid = g.interner.key_id("k").unwrap();
    let labels = ["C".to_string()];
    let ts = g.commit_ts();
    let empty = EqualityValues::List(Arc::new(Vec::new()));
    let nan = EqualityValues::One(Value::Float(f64::NAN));
    let one = EqualityValues::One(Value::Int(1));
    assert!(g
        .equality_postings_values(&labels, "k", &empty, ts)
        .is_empty());
    assert!(g
        .equality_postings_values(&labels, "k", &nan, ts)
        .is_empty());
    assert!(!g.prop_pair_built((lid, kid)), "no probe, no build");
    assert_eq!(g.equality_postings_values(&labels, "k", &one, ts).len(), 1);
    assert!(g.prop_pair_built((lid, kid)));
}

#[test]
fn single_prop_upto_declared_range_index_and_lazy_postings() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let a = g
        .create_node(
            vec!["Person".into()],
            BTreeMap::from([("id".into(), Value::Int(10))]),
        )
        .unwrap();
    let b = g
        .create_node(
            vec!["Person".into()],
            BTreeMap::from([("id".into(), Value::Int(20))]),
        )
        .unwrap();
    let c = g
        .create_node(
            vec!["Item".into()],
            BTreeMap::from([("sku".into(), Value::String("ABC".into()))]),
        )
        .unwrap();
    g.commit_write();

    g.materialize_range_index("Person", "id");
    let ts = g.commit_ts();

    // Declared range index lookup
    assert_eq!(
        g.lookup_single_prop_upto_at("Person", "id", &Value::Int(10), ts, None),
        vec![a]
    );
    assert_eq!(
        g.lookup_single_prop_upto_at("Person", "id", &Value::Int(20), ts, None),
        vec![b]
    );
    assert_eq!(
        g.lookup_single_prop_upto_at("Person", "id", &Value::Int(30), ts, None),
        Vec::<NodeId>::new()
    );

    // Lazy postings lookup (no declared index)
    assert_eq!(
        g.lookup_single_prop_upto_at("Item", "sku", &Value::String("ABC".into()), ts, None),
        vec![c]
    );
    assert_eq!(
        g.lookup_single_prop_upto_at("Item", "sku", &Value::String("XYZ".into()), ts, None),
        Vec::<NodeId>::new()
    );
}

#[test]
fn single_prop_upto_null_nan_uninterned() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let _ = g
        .create_node(
            vec!["User".into()],
            BTreeMap::from([("x".into(), Value::Int(1))]),
        )
        .unwrap();
    g.commit_write();
    let ts = g.commit_ts();

    assert!(g
        .lookup_single_prop_upto_at("User", "x", &Value::Null, ts, None)
        .is_empty());
    assert!(g
        .lookup_single_prop_upto_at("User", "x", &Value::Float(f64::NAN), ts, None)
        .is_empty());
    assert!(g
        .lookup_single_prop_upto_at("UnknownLabel", "x", &Value::Int(1), ts, None)
        .is_empty());
    assert!(g
        .lookup_single_prop_upto_at("User", "unknownKey", &Value::Int(1), ts, None)
        .is_empty());
}

#[test]
fn single_prop_upto_mvcc_superseded_and_deleted_visibility() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let n = g
        .create_node(
            vec!["V".into()],
            BTreeMap::from([("val".into(), Value::Int(10))]),
        )
        .unwrap();
    g.commit_write();
    let ts1 = g.commit_ts();

    g.begin_write().unwrap();
    g.set_property_node(n, "val", Value::Int(20)).unwrap();
    g.commit_write();
    let ts2 = g.commit_ts();

    g.begin_write().unwrap();
    g.delete_node(n, false).unwrap();
    g.commit_write();
    let ts3 = g.commit_ts();

    assert_eq!(
        g.lookup_single_prop_upto_at("V", "val", &Value::Int(10), ts1, None),
        vec![n]
    );
    assert!(g
        .lookup_single_prop_upto_at("V", "val", &Value::Int(20), ts1, None)
        .is_empty());

    assert!(g
        .lookup_single_prop_upto_at("V", "val", &Value::Int(10), ts2, None)
        .is_empty());
    assert_eq!(
        g.lookup_single_prop_upto_at("V", "val", &Value::Int(20), ts2, None),
        vec![n]
    );

    assert!(g
        .lookup_single_prop_upto_at("V", "val", &Value::Int(20), ts3, None)
        .is_empty());
}

#[test]
fn single_prop_upto_cypher_equality_numeric_coercion() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let n1 = g
        .create_node(
            vec!["Num".into()],
            BTreeMap::from([("val".into(), Value::Int(1))]),
        )
        .unwrap();
    let n2 = g
        .create_node(
            vec!["Num".into()],
            BTreeMap::from([("val".into(), Value::Float(2.0))]),
        )
        .unwrap();
    g.commit_write();
    let ts = g.commit_ts();

    assert_eq!(
        g.lookup_single_prop_upto_at("Num", "val", &Value::Float(1.0), ts, None),
        vec![n1]
    );
    assert_eq!(
        g.lookup_single_prop_upto_at("Num", "val", &Value::Int(2), ts, None),
        vec![n2]
    );
}

#[test]
fn single_prop_upto_zoned_datetime_dst_overlap_fallback() {
    let g = Graph::default();
    let zoned = Value::temporal(Temporal::DateTime {
        utc: NaiveDate::from_ymd_opt(2026, 1, 1)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap(),
        offset: 3600,
        zone: Some("Europe/Stockholm".to_string()),
    });
    g.begin_write().unwrap();
    let n = g
        .create_node(
            vec!["Event".into()],
            BTreeMap::from([("time".into(), zoned.clone())]),
        )
        .unwrap();
    g.commit_write();
    let ts = g.commit_ts();

    assert_eq!(
        g.lookup_single_prop_upto_at("Event", "time", &zoned, ts, None),
        vec![n]
    );
}

#[test]
fn single_prop_upto_cap_early_stop() {
    let g = Graph::default();
    g.begin_write().unwrap();
    for _ in 0..5 {
        g.create_node(
            vec!["User".into()],
            BTreeMap::from([("role".into(), Value::String("admin".into()))]),
        )
        .unwrap();
    }
    g.commit_write();
    let ts = g.commit_ts();

    // cap = Some(1) stops once more than 1 matches (i.e. len == 2)
    let capped =
        g.lookup_single_prop_upto_at("User", "role", &Value::String("admin".into()), ts, Some(1));
    assert_eq!(capped.len(), 2);

    // cap = None returns all 5
    let all =
        g.lookup_single_prop_upto_at("User", "role", &Value::String("admin".into()), ts, None);
    assert_eq!(all.len(), 5);
}
