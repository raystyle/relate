//! The declared indexes' read counters (ADR-0957): one count per lookup at
//! every serving site, none for the lazy postings, the planner's
//! cardinality reads or a lookup that declines.

use std::collections::BTreeMap;

use crate::graph::index_reads::IndexReadStats;
use crate::graph::*;
use crate::redo::IndexKindSpec;
use relate_core::Value;
use relate_test_support::values::point;

fn stats(g: &Graph, kind: IndexKindSpec, label: &str, key: &str) -> IndexReadStats {
    g.index_read_stats("ix", kind, false, &[label.to_string()], &[key.to_string()])
        .expect("the index is published")
}

fn graph_with(label: &str, key: &str, values: impl IntoIterator<Item = Value>) -> Graph {
    let g = Graph::default();
    g.begin_write().unwrap();
    for v in values {
        g.create_node(vec![label.into()], BTreeMap::from([(key.into(), v)]))
            .unwrap();
    }
    g.commit_write();
    g
}

#[test]
fn a_range_index_counts_each_comparison_and_equality_seek_once() {
    let g = graph_with("N", "x", (1..=5).map(Value::Int));
    g.materialize_range_index("N", "x");
    let before = stats(&g, IndexKindSpec::Range, "N", "x");
    assert_eq!(before.count, 0);
    assert_eq!(before.last_read, None);

    let labels = vec!["N".to_string()];
    let gt = RangeSeek::cmp(relate_ir::BinaryOp::Gt, Value::Int(2)).unwrap();
    g.lookup_range_seek(&labels, "x", &gt, g.commit_ts())
        .unwrap();
    assert_eq!(stats(&g, IndexKindSpec::Range, "N", "x").count, 1);

    // An equality probe of one value is one read.
    g.lookup_nodes(&labels, &BTreeMap::from([("x".into(), Value::Int(3))]))
        .unwrap();
    assert_eq!(stats(&g, IndexKindSpec::Range, "N", "x").count, 2);

    let after = stats(&g, IndexKindSpec::Range, "N", "x");
    assert!(after.last_read.is_some_and(|t| t >= after.since));
}

#[test]
fn an_in_list_over_a_range_index_is_one_read_whatever_its_length() {
    let g = graph_with("N", "x", (1..=5).map(Value::Int));
    g.materialize_range_index("N", "x");
    let labels = vec!["N".to_string()];
    let values = EqualityValues::List(std::sync::Arc::new(vec![
        Value::Int(1),
        Value::Int(2),
        Value::Int(3),
    ]));
    g.lookup_equality_seek(&labels, "x", &values, g.commit_ts())
        .unwrap();
    assert_eq!(stats(&g, IndexKindSpec::Range, "N", "x").count, 1);
}

#[test]
fn a_text_index_counts_prefix_and_contains_seeks() {
    let g = graph_with(
        "C",
        "name",
        ["needle-here", "other"].map(|s| Value::String(s.into())),
    );
    g.materialize_text_index("C", "name");
    let labels = ["C".to_string()];
    g.lookup_string_contains_at(&labels, "name", "needle", g.commit_ts())
        .unwrap();
    assert_eq!(stats(&g, IndexKindSpec::Text, "C", "name").count, 1);
}

#[test]
fn a_point_index_counts_one_read_per_spatial_seek() {
    let g = graph_with("P", "loc", [point(4326, 0.0, 0.0), point(4326, 40.0, 40.0)]);
    g.materialize_point_index("P", "loc");
    let seek = SpatialSeek::Distance {
        origin: point(4326, 0.0, 0.0),
        max: 1_000.0,
        inclusive: true,
    };
    g.lookup_spatial_seek(&["P".into()], "loc", &seek, g.commit_ts())
        .unwrap();
    assert_eq!(stats(&g, IndexKindSpec::Point, "P", "loc").count, 1);
}

#[test]
fn the_planners_cardinality_probes_are_not_reads() {
    let g = graph_with("N", "x", (1..=5).map(Value::Int));
    g.materialize_range_index("N", "x");
    let lid = g.interner.label_id("N").unwrap();
    let kid = g.interner.key_id("x").unwrap();
    g.range_equality_count(lid, kid, &Value::Int(2)).unwrap();
    assert_eq!(stats(&g, IndexKindSpec::Range, "N", "x").count, 0);
}

#[test]
fn a_pair_without_a_declared_index_reports_no_counter() {
    let g = graph_with("N", "x", [Value::Int(1)]);
    assert!(g
        .index_read_stats(
            "ix",
            IndexKindSpec::Range,
            false,
            &["N".into()],
            &["x".into()]
        )
        .is_none());
    // A vector or lookup index has no per-lookup read to count.
    g.materialize_range_index("N", "x");
    assert!(g
        .index_read_stats(
            "ix",
            IndexKindSpec::Vector,
            false,
            &["N".into()],
            &["x".into()]
        )
        .is_none());
    // A relationship index never reads a same-named node index's counter.
    assert!(g
        .index_read_stats(
            "ix",
            IndexKindSpec::Range,
            true,
            &["N".into()],
            &["x".into()]
        )
        .is_none());
    // A composite pair is not one pair.
    assert!(g
        .index_read_stats(
            "ix",
            IndexKindSpec::Range,
            false,
            &["N".into()],
            &["x".into(), "y".into()]
        )
        .is_none());
}

#[test]
fn the_index_served_aggregates_and_walks_each_count_one_read() {
    let g = graph_with("N", "x", (1..=5).map(Value::Int));
    g.materialize_range_index("N", "x");
    let reads = || stats(&g, IndexKindSpec::Range, "N", "x").count;

    g.range_extremum_at("N", "x", Extremum::Min, g.commit_ts())
        .unwrap();
    assert_eq!(reads(), 1, "a min/max read");

    g.ordered_posted_walk_from(
        "N",
        "x",
        Extremum::Min,
        g.commit_ts(),
        OrderedWalkStart::Open,
    )
    .unwrap();
    assert_eq!(reads(), 2, "an index-ordered walk, once at its start");

    g.for_each_posted_value_at("N", "x", g.commit_ts(), |_| Ok(()))
        .unwrap()
        .unwrap();
    assert_eq!(reads(), 3, "a fold over the posted values");

    let gt = RangeSeek::cmp(relate_ir::BinaryOp::Gt, Value::Int(2)).unwrap();
    g.count_range_seek_arms(&[vec!["N".to_string()]], "x", &gt, g.commit_ts(), || Ok(()))
        .unwrap()
        .unwrap();
    assert_eq!(reads(), 4, "a streaming count");
}

#[test]
fn an_aborted_write_keeps_the_reads_an_index_served() {
    use crate::redo::IndexDetailSpec;

    let g = graph_with("N", "x", (1..=3).map(Value::Int));
    g.theater.lock().unwrap().index_details.insert(
        "n_x".into(),
        IndexDetailSpec {
            kind: IndexKindSpec::Range,
            relationship: false,
            labels: vec!["N".into()],
            properties: vec!["x".into()],
            with_properties: Vec::new(),
        },
    );
    g.materialize_range_index("N", "x");
    let labels = vec!["N".to_string()];
    let gt = RangeSeek::cmp(relate_ir::BinaryOp::Gt, Value::Int(1)).unwrap();
    g.lookup_range_seek(&labels, "x", &gt, g.commit_ts())
        .unwrap();
    let before = stats(&g, IndexKindSpec::Range, "N", "x");
    assert_eq!(before.count, 1);

    // The abort rebuilds every index's postings from the live graph.
    g.begin_write().unwrap();
    g.create_node(
        vec!["N".into()],
        BTreeMap::from([("x".into(), Value::Int(9))]),
    )
    .unwrap();
    g.abort_write();

    assert_eq!(
        stats(&g, IndexKindSpec::Range, "N", "x"),
        before,
        "the rebuilt index keeps its count, last read and start"
    );
    // The rebuilt index still serves, and still counts.
    g.lookup_range_seek(&labels, "x", &gt, g.commit_ts())
        .unwrap();
    assert_eq!(stats(&g, IndexKindSpec::Range, "N", "x").count, 2);
}

#[test]
fn a_fulltext_counter_follows_the_catalog_and_survives_a_rebuild() {
    let g = Graph::default();
    let detail = crate::redo::IndexDetailSpec {
        kind: IndexKindSpec::Fulltext,
        relationship: false,
        labels: vec!["Doc".into(), "Page".into()],
        properties: vec!["body".into()],
        with_properties: Vec::new(),
    };
    // Not applied yet (a pending create): nothing to count into.
    g.record_fulltext_read("ft");
    assert!(g.fulltext_read_stats("ft").is_none());

    // A restored catalog installs the detail without replay; the rebuild's
    // reconcile gives the index its counter.
    g.theater
        .lock()
        .unwrap()
        .index_details
        .insert("ft".into(), detail);
    g.rebuild_indexes();
    assert_eq!(g.fulltext_read_stats("ft").unwrap().count, 0);
    g.record_fulltext_read("ft");
    g.record_fulltext_read("ft");
    let before = g.fulltext_read_stats("ft").unwrap();
    assert_eq!(before.count, 2);
    assert!(before.last_read.is_some());

    g.rebuild_indexes();
    assert_eq!(g.fulltext_read_stats("ft"), Some(before), "history kept");

    // A counter no catalog index owns is retired by the same reconcile.
    g.theater.lock().unwrap().index_details.remove("ft");
    g.rebuild_indexes();
    assert!(g.fulltext_read_stats("ft").is_none());
}
