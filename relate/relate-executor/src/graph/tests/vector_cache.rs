//! The vector index's catalog-detail and cache-slot lifecycle: the typed
//! detail a `CREATE VECTOR INDEX` stores, the malformed-detail refusals, and
//! the pair's lazily built companion retiring with its index.

use super::super::test_support::vector_doc;
use super::super::vector_companion::take_vector_companion_serves;
use super::vector_index_detail;
use super::*;
use relate_core::CancelToken;

/// A dropped vector index retires its pair's lazily built binary companion
/// (ADR-0424). A surviving slot would keep dirty-marking a pair no index
/// reads, and would hand a re-created index of another dimension a slot the
/// serve gate declines forever.
#[test]
fn drop_index_retires_the_pairs_companion_slot() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let id = vector_doc(&g, "Doc", "embedding", 4, 1.0);
    g.commit_write();
    let created = g.commit_ts();
    g.apply_redo(
        vec![RedoOp::CatalogIndexDetail {
            name: "vec_idx".into(),
            detail: vector_index_detail(),
            options: redo::props_json(&BTreeMap::new()),
        }],
        created + 1,
    )
    .unwrap();
    // The search snapshot is the store's head: a first build behind it
    // declines (a write could have landed unmarked).
    let ts = g.commit_ts();

    // The companion materializes on its pair's first search.
    assert!(g
        .with_vector_companion("Doc", "embedding", ts, 4, None, |c| Some(c.rows().count()))
        .unwrap()
        .is_some());
    let pair = (
        g.label_id("Doc").unwrap(),
        g.prop_key_id("embedding").unwrap(),
    );
    assert!(g.indexes.caches.vector_companions.contains_key(&pair));

    g.apply_redo(
        vec![RedoOp::DropIndex {
            name: "vec_idx".into(),
        }],
        ts + 1,
    )
    .unwrap();
    assert!(
        !g.indexes.caches.vector_companions.contains_key(&pair),
        "the companion slot drops with the index"
    );

    // A write after the drop neither re-creates the slot nor grows its dirty
    // map.
    g.begin_write().unwrap();
    g.set_property_node(id, "embedding", Value::Float(0.0))
        .unwrap();
    g.commit_write();
    assert!(g.indexes.caches.vector_companions.is_empty());
}

#[test]
fn apply_redo_catalog_index_detail_stores_the_typed_model() {
    let g = Graph::default();
    let detail = vector_index_detail();
    let op = RedoOp::CatalogIndexDetail {
        name: "vec_idx".into(),
        detail: detail.clone(),
        options: redo::props_json(&BTreeMap::from([(
            "indexConfig".to_string(),
            crate::test_support::value_map(&[("vector.dimensions", Value::Int(1536))]),
        )])),
    };
    g.apply_redo(vec![op], 1).unwrap();
    let theater = g.theater.lock().unwrap();
    assert_eq!(theater.index_details.get("vec_idx"), Some(&detail));
    assert_eq!(
        theater.index_options["vec_idx"]["indexConfig"],
        crate::test_support::value_map(&[("vector.dimensions", Value::Int(1536))])
    );
}

#[test]
fn apply_redo_malformed_index_detail_options_returns_err() {
    let g = Graph::default();
    let op = RedoOp::CatalogIndexDetail {
        name: "idx".into(),
        detail: crate::redo::IndexDetailSpec {
            kind: crate::redo::IndexKindSpec::Range,
            relationship: false,
            labels: vec!["L".into()],
            properties: vec!["p".into()],
            with_properties: vec![],
        },
        options: serde_json::json!("corrupted"),
    };
    assert!(g.apply_redo(vec![op], 1).is_err());
    // Nothing was silently stored: the decode failure aborts the op.
    let theater = g.theater.lock().unwrap();
    assert!(theater.index_details.is_empty());
    assert!(theater.index_options.is_empty());
}

#[test]
fn apply_redo_malformed_index_detail_option_value_returns_err() {
    let g = Graph::default();
    let op = RedoOp::CatalogIndexDetail {
        name: "idx".into(),
        detail: vector_index_detail(),
        options: serde_json::json!({"indexConfig": {"not": "tagged"}}),
    };
    assert!(g.apply_redo(vec![op], 1).is_err());
    assert!(g.theater.lock().unwrap().index_details.is_empty());
}

/// A slot built for one dimension is another index's (the pair was
/// dropped and re-created): a reader of the new dimension rebuilds it
/// instead of being declined forever.
#[test]
fn a_slot_of_another_dimension_is_rebuilt_for_the_reader() {
    let g = Graph::default();
    g.begin_write().unwrap();
    vector_doc(&g, "Doc", "emb", 4, 1.0);
    vector_doc(&g, "Doc", "emb", 4, 10.0);
    g.commit_write();
    let ts = g.commit_ts();

    let companion_rows = |dim: usize| {
        g.with_vector_companion("Doc", "emb", ts, dim, None, |c| Some(c.rows().count()))
            .unwrap()
    };

    assert_eq!(companion_rows(4), Some(2));
    assert_eq!(
        companion_rows(8),
        Some(0),
        "a different dimension rebuilds the slot (the dim-4 carrier is not a dim-8 row)"
    );
}

/// A cancelled statement aborts the build with the typed error and
/// publishes nothing: the slot holds no companion (no partial cache a
/// later reader could serve).
#[test]
fn a_cancelled_build_returns_the_typed_error_and_publishes_nothing() {
    const LABEL: &str = "DocCancelled";
    let g = Graph::default();
    g.begin_write().unwrap();
    for i in 0..8 {
        vector_doc(&g, LABEL, "emb", 4, i as f64);
    }
    g.commit_write();
    let ts = g.commit_ts();

    let token = CancelToken::new();
    token.cancel();
    let out = g.with_vector_companion(LABEL, "emb", ts, 4, Some(&token), |_| Some(()));
    assert!(
        matches!(out, Err(ref e) if e == &relate_core::Error::cancelled()),
        "the cancelled build returns the typed error, got {out:?}"
    );
    let lid = g.label_id(LABEL).unwrap();
    let kid = g.prop_key_id("emb").unwrap();
    let slot = g.indexes.caches.vector_companions.get(&(lid, kid)).unwrap();
    assert!(slot.holds_none(), "a cancelled build publishes nothing");
}

/// The served count is the scan's answers, not cache hits: a closure that
/// declines the companion (a query it cannot code) is not counted.
#[test]
fn a_declined_scan_is_not_counted_as_served() {
    const LABEL: &str = "DocDeclined";
    let g = Graph::default();
    g.begin_write().unwrap();
    vector_doc(&g, LABEL, "emb", 4, 1.0);
    vector_doc(&g, LABEL, "emb", 4, 10.0);
    g.commit_write();
    let ts = g.commit_ts();
    take_vector_companion_serves(LABEL);

    let declined: Option<()> = g
        .with_vector_companion(LABEL, "emb", ts, 4, None, |_| None)
        .unwrap();
    assert!(declined.is_none());
    assert_eq!(
        take_vector_companion_serves(LABEL),
        0,
        "a declined scan is not a serve"
    );

    let answered = g
        .with_vector_companion(LABEL, "emb", ts, 4, None, |c| Some(c.rows().count()))
        .unwrap();
    assert_eq!(answered, Some(2));
    assert_eq!(
        take_vector_companion_serves(LABEL),
        1,
        "an answered scan is one serve"
    );
}
