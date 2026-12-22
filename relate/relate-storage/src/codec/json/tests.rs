use super::*;
use crate::memory_store_with_codec;
use crate::snapshot::get_object;
use relate_catalog::ConstraintDef;
use relate_core::temporal::parse_iso;
use relate_core::{Node, PointValue, Relationship, Temporal, Value, VectorCoordKind};
use relate_executor::RedoOp;
use relate_model::ConstraintType;
use std::collections::BTreeMap;

#[path = "tests/corrupt_reads.rs"]
mod corrupt_reads;
#[path = "tests/failed_writes.rs"]
mod failed_writes;
#[path = "tests/fixtures.rs"]
mod fixtures;
#[path = "tests/roundtrip.rs"]
mod roundtrip;

/// One crafted snapshot, loaded: the value encoding is stamped on the
/// text and resolved for the loader from the one argument — the fact
/// spelled once, never repeated as a second parameter — and the load
/// runs through the production text-level entry, so a test pins the
/// real sequence.
fn snapshot(property: serde_json::Value, encoding: Option<u64>) -> relate_core::Result<Graph> {
    let mut json = serde_json::json!({
        "nodes": [{"id": 1, "labels": ["N"], "properties": {"p": property}}],
        "relationships": [], "next_node_id": 2, "next_rel_id": 1
    });
    if let Some(version) = encoding {
        json["value_encoding"] = version.into();
    }
    raw_snapshot(&json.to_string())
}

/// Load one crafted raw text through the production text-level entry, so
/// the crafted-read tests assert on exactly the error a load produces.
fn raw_snapshot(text: &str) -> relate_core::Result<Graph> {
    let loaded = load_text::<Graph>(text, None, 0)?;
    Ok(loaded.graph)
}

// Persistence hardening merged from the storage-hardening branch: the typed
// checkpoint theater, legacy-unknown enforcement markers, and the boundary
// guards for exhausted timestamps and negative ID cursors.

/// ADR-0450: the JSON row carries the enforced label (the write side
/// sources it from the theater). A checkpoint roundtrip installs that value
/// into the catalog row instead of dropping it to `None`, so the reloaded
/// graph's constraint identity matches the stored one.
#[test]
fn json_checkpoint_roundtrip_preserves_the_enforced_label() {
    let target = memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    let graph = Graph::default();
    let def = ConstraintDef {
        name: "rule".into(),
        relationship: false,
        label: "Person".into(),
        properties: vec![],
        kind: "nodeLabelExistence".into(),
        property_type: None,
        enforced_label: Some("Verified".into()),
    };
    graph
        .apply_redo(
            vec![
                RedoOp::create_constraint(def.clone()),
                RedoOp::CatalogDerivedConstraint {
                    constraint: def.to_model(ConstraintType::NodeLabelExistence),
                },
            ],
            1,
        )
        .unwrap();
    crate::checkpoint_at(&target, &graph, 1, 1, None, &[]).unwrap();
    let loaded = load(&target).unwrap();
    let def = loaded
        .named_constraints()
        .into_iter()
        .find(|def| def.name == "rule")
        .expect("the roundtrip keeps the constraint");
    assert_eq!(def.enforced_label.as_deref(), Some("Verified"));
}

#[test]
fn json_typed_theater_requires_every_named_enforced_label() {
    let target = memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    let graph = Graph::default();
    graph
        .apply_redo(
            vec![
                RedoOp::create_constraint(ConstraintDef {
                    name: "rule".into(),
                    relationship: false,
                    label: "Person".into(),
                    properties: vec![],
                    kind: "nodeLabelExistence".into(),
                    property_type: None,
                    enforced_label: None,
                }),
                RedoOp::CatalogDerivedConstraint {
                    constraint: relate_model::Constraint {
                        name: "rule".into(),
                        label: "Person".into(),
                        properties: vec![],
                        constraint_type: ConstraintType::NodeLabelExistence,
                        property_type: None,
                        entity_type: "NODE".into(),
                        enforced_label: Some("Verified".into()),
                    },
                },
            ],
            1,
        )
        .unwrap();
    crate::checkpoint_at(&target, &graph, 1, 1, None, &[]).unwrap();
    let original: serde_json::Value =
        serde_json::from_slice(&get_object(&target, GRAPH_JSON).unwrap()).unwrap();
    assert_eq!(
        load(&target)
            .unwrap()
            .checkpoint_theater()
            .enforced_label("rule"),
        Some("Verified")
    );

    let mut incomplete = original.clone();
    incomplete["theater"]["derived_constraints"]
        .as_object_mut()
        .unwrap()
        .remove("rule");
    put_object(
        &target,
        GRAPH_JSON,
        &serde_json::to_vec(&incomplete).unwrap(),
    )
    .unwrap();
    assert!(matches!(load(&target), Err(Error::Storage(_))));

    let mut legacy = original;
    legacy.as_object_mut().unwrap().remove("theater");
    put_object(&target, GRAPH_JSON, &serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert_eq!(
        load(&target)
            .unwrap()
            .checkpoint_theater()
            .enforced_label("rule"),
        Some("Verified")
    );
}

#[test]
fn json_legacy_enforced_label_import_and_invalid_theater() {
    let target = memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    let legacy = serde_json::json!({
        "nodes": [], "relationships": [], "next_node_id": 0, "next_rel_id": 0,
        "constraints": [{"name":"rule", "label":"Person", "properties":[],
            "type":"nodeLabelExistence", "enforced_label":"Verified"}]
    });
    put_object(&target, GRAPH_JSON, &serde_json::to_vec(&legacy).unwrap()).unwrap();
    let imported = load(&target).unwrap();
    assert_eq!(
        imported.checkpoint_theater().enforced_label("rule"),
        Some("Verified")
    );
    crate::checkpoint_at(&target, &imported, 1, 0, None, &[]).unwrap();
    let mut mismatch: serde_json::Value =
        serde_json::from_slice(&get_object(&target, GRAPH_JSON).unwrap()).unwrap();
    mismatch["constraints"][0]["enforced_label"] = serde_json::json!("Other");
    put_object(&target, GRAPH_JSON, &serde_json::to_vec(&mismatch).unwrap()).unwrap();
    assert!(matches!(load(&target), Err(Error::Storage(_))));
    let mut corrupt = legacy.clone();
    corrupt["theater"] = serde_json::Value::Null;
    put_object(&target, GRAPH_JSON, &serde_json::to_vec(&corrupt).unwrap()).unwrap();
    assert!(matches!(load(&target), Err(Error::Storage(_))));

    let mut graph = legacy;
    graph.as_object_mut().unwrap().remove("constraints");
    put_object(&target, GRAPH_JSON, &serde_json::to_vec(&graph).unwrap()).unwrap();
    assert_eq!(load(&target).unwrap().named_constraints().len(), 0);
}

#[test]
fn load_rejects_max_manifest_timestamp_before_replay() {
    let target = memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    for has_graph in [false, true] {
        if has_graph {
            put_object(
                &target,
                GRAPH_JSON,
                br#"{"nodes":[],"relationships":[],"next_node_id":0,"next_rel_id":0}"#,
            )
            .unwrap();
        }
        for ts in [u64::MAX, u64::MAX - 1] {
            let manifest = Envelope {
                codec: SnapshotCodecKind::Json,
                checkpoint_lsn: 0,
                commit_ts: ts,
                query_engine: relate_engine_api::MEMORY_QUERY_ENGINE.to_owned(),
                write_engine: relate_engine_api::LOCAL_WRITE_ENGINE.to_owned(),
            };
            put_object(
                &target,
                "manifest.json",
                &serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            if ts == u64::MAX {
                let err = load(&target).unwrap_err();
                assert!(matches!(err, Error::Storage(_)), "{err}");
                assert!(err.to_string().contains("timestamp"), "{err}");
            } else {
                let graph = load(&target).unwrap();
                assert_eq!(graph.commit_ts(), if has_graph { ts } else { 0 });
            }
        }
    }
}

/// The publish-then-dirty fixture both rejection tests start from: a JSON
/// store with one published node — its `graph.json`/manifest bytes saved —
/// and one further node created but not committed (dirty).
fn published_then_dirty() -> (StoreTarget, Graph, Vec<u8>, Vec<u8>) {
    let target = memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    let graph = Graph::default();
    graph
        .create_node(vec!["First".into()], Default::default())
        .unwrap();
    crate::checkpoint_at(&target, &graph, 5, 1, None, &[]).unwrap();
    let body = get_object(&target, GRAPH_JSON).unwrap();
    let manifest = get_object(&target, "manifest.json").unwrap();
    graph
        .create_node(vec!["Second".into()], Default::default())
        .unwrap();
    assert_eq!(graph.dirty_node_ids().len(), 1);
    (target, graph, body, manifest)
}

/// A rejected dump publishes nothing: the stored bytes are the fixture's, the
/// dirty id survives, and the one live node is the one published.
fn assert_rejected_dump_published_nothing(
    target: &StoreTarget,
    graph: &Graph,
    body: &[u8],
    manifest: &[u8],
) {
    assert_eq!(get_object(target, GRAPH_JSON).unwrap(), body);
    assert_eq!(get_object(target, "manifest.json").unwrap(), manifest);
    assert_eq!(graph.dirty_node_ids().len(), 1);
    assert_eq!(load(target).unwrap().live_node_count(), 1);
}

#[test]
fn dump_rejects_max_timestamp_without_changing_snapshot() {
    let (target, graph, body, manifest) = published_then_dirty();

    let err = crate::checkpoint_at(&target, &graph, 6, u64::MAX, None, &[]).unwrap_err();
    assert!(matches!(err, Error::Storage(_)), "{err}");
    assert_rejected_dump_published_nothing(&target, &graph, &body, &manifest);
}

#[test]
fn dump_rejects_negative_next_ids_without_replacing_checkpoint() {
    let (target, graph, body, manifest) = published_then_dirty();

    for (node, rel) in [(-1, 0), (2, -1)] {
        graph.set_next_node_id(node);
        graph.set_next_rel_id(rel);
        let err = crate::checkpoint_at(&target, &graph, 6, 2, None, &[]).unwrap_err();
        assert!(matches!(err, Error::Storage(_)), "{err}");
        assert!(err.to_string().contains("next ID"), "{err}");
        assert_rejected_dump_published_nothing(&target, &graph, &body, &manifest);
    }
}

/// A constraint row written before `ConstraintDef` carried the enforced
/// label decodes it as `None` (the legacy identity-unknown policy), a
/// current row round-trips it, and a non-enforced row keeps the pre-field
/// byte shape (no `enforced_label` key).
#[test]
fn constraint_def_enforced_label_is_an_optional_durable_field() {
    let legacy: relate_catalog::ConstraintDef = serde_json::from_str(
        r#"{"name":"rule","relationship":false,"label":"Person","properties":[],"kind":"nodeLabelExistence","property_type":null}"#,
    )
    .unwrap();
    assert_eq!(legacy.enforced_label, None);

    let current = relate_catalog::ConstraintDef {
        enforced_label: Some("Verified".into()),
        ..legacy
    };
    let json = serde_json::to_string(&current).unwrap();
    assert!(json.contains(r#""enforced_label":"Verified""#));
    let decoded: relate_catalog::ConstraintDef = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, current);

    let unique = relate_catalog::ConstraintDef {
        name: "u".into(),
        relationship: false,
        label: "P".into(),
        properties: vec!["id".into()],
        kind: "unique".into(),
        property_type: None,
        enforced_label: None,
    };
    assert!(!serde_json::to_string(&unique)
        .unwrap()
        .contains("enforced_label"));
}

#[test]
fn preflight_stamp_strict_validation() {
    // Both absent -> Ok(None) (legacy)
    let legacy: load::Preflight = serde_json::from_str(r#"{"value_encoding": 2}"#).unwrap();
    assert_eq!(legacy.stamp().unwrap(), None);

    // Both present valid -> Ok(Some)
    let valid: load::Preflight =
        serde_json::from_str(r#"{"value_encoding": 2, "checkpoint_lsn": 5, "commit_ts": 100}"#)
            .unwrap();
    assert_eq!(
        valid.stamp().unwrap(),
        Some(PublishedStamp {
            checkpoint_lsn: 5,
            commit_ts: 100,
        })
    );

    // Mismatched: checkpoint_lsn without commit_ts -> Err
    let only_lsn: load::Preflight =
        serde_json::from_str(r#"{"value_encoding": 2, "checkpoint_lsn": 5}"#).unwrap();
    let err = only_lsn.stamp().unwrap_err();
    assert!(err.to_string().contains("without commit_ts"), "{err}");

    // Mismatched: commit_ts without checkpoint_lsn -> Err
    let only_ts: load::Preflight =
        serde_json::from_str(r#"{"value_encoding": 2, "commit_ts": 100}"#).unwrap();
    let err = only_ts.stamp().unwrap_err();
    assert!(err.to_string().contains("without checkpoint_lsn"), "{err}");

    // Explicit null for checkpoint_lsn -> parse error
    let Err(err) = serde_json::from_str::<load::Preflight>(
        r#"{"value_encoding": 2, "checkpoint_lsn": null, "commit_ts": 100}"#,
    ) else {
        panic!("expected parse error on null checkpoint_lsn");
    };
    assert!(err.to_string().contains("invalid type: null"), "{err}");

    // Explicit null for commit_ts -> parse error
    let Err(err) = serde_json::from_str::<load::Preflight>(
        r#"{"value_encoding": 2, "checkpoint_lsn": 5, "commit_ts": null}"#,
    ) else {
        panic!("expected parse error on null commit_ts");
    };
    assert!(err.to_string().contains("invalid type: null"), "{err}");

    // commit_ts == u64::MAX -> Err
    let max_ts: load::Preflight = serde_json::from_str(&format!(
        r#"{{"value_encoding": 2, "checkpoint_lsn": 5, "commit_ts": {}}}"#,
        u64::MAX
    ))
    .unwrap();
    let err = max_ts.stamp().unwrap_err();
    assert!(
        err.to_string().contains("manifest timestamp exhausted"),
        "{err}"
    );
}

#[test]
fn published_checkpoint_lsn_propagates_corrupt_graph_json_errors() {
    let target = memory_store_with_codec(SnapshotCodecKind::Json).unwrap();

    // Corrupt JSON in graph.json must not silently fall back
    crate::snapshot::put_object(&target, GRAPH_JSON, b"{corrupt json").unwrap();
    let err = published_checkpoint_lsn(&target).unwrap_err();
    assert!(
        err.to_string().contains("failed to parse graph JSON"),
        "{err}"
    );

    // Non-UTF-8 bytes in graph.json must not silently fall back
    crate::snapshot::put_object(&target, GRAPH_JSON, &[0xFF, 0xFE, 0xFD]).unwrap();
    let err = published_checkpoint_lsn(&target).unwrap_err();
    assert!(
        err.to_string().contains("corrupt graph.json UTF-8"),
        "{err}"
    );
}

#[test]
fn dump_embeds_checkpoint_lsn_and_commit_ts() {
    let target = memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    let graph = Graph::default();
    crate::checkpoint_at(&target, &graph, 42, 100, None, &[]).unwrap();
    let raw = crate::snapshot::get_object(&target, GRAPH_JSON).unwrap();
    let val: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(val["checkpoint_lsn"], 42);
    assert_eq!(val["commit_ts"], 100);
}
