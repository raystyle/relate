use super::fixtures::graph_with_typed_and_user_maps;
use super::*;

fn assert_corrupt_snapshots_fail_open(store: &StoreTarget, reopened: &StoreTarget) {
    let graph = graph_with_typed_and_user_maps();
    crate::checkpoint(store, &graph, None).unwrap();
    let original: serde_json::Value =
        serde_json::from_slice(&crate::snapshot::get_object(store, GRAPH_JSON).unwrap()).unwrap();

    for legacy in [false, true] {
        let mut baseline = original.clone();
        if legacy {
            baseline.as_object_mut().unwrap().remove("value_encoding");
            // In version 1 the previously unknown `map` tag is ordinary data.
            baseline["nodes"][1]["properties"]["payload"] =
                serde_json::json!({"__type":"map","value":{"x":1}});
            let mut legacy_rel =
                baseline["relationships"][0]["properties"]["payload"]["value"].clone();
            legacy_rel["nested"][0] = serde_json::json!({"__type":"custom","v":1});
            baseline["relationships"][0]["properties"]["payload"] = legacy_rel;
            let bytes = serde_json::to_vec(&baseline).unwrap();
            put_object(store, GRAPH_JSON, &bytes).unwrap();
            let (loaded, _wal) = crate::open_store::<relate_executor::Graph>(reopened).unwrap();
            let node = loaded.node(2).unwrap();
            let Value::Map(map) = &node.properties()["payload"] else {
                panic!("legacy map tag must remain ordinary data")
            };
            assert_eq!(map["__type"], Value::String("map".into()));
            assert_eq!(
                map["value"],
                Value::map(BTreeMap::from([("x".into(), Value::Int(1))]))
            );
            assert_eq!(
                loaded.node(1).unwrap().properties()["point"],
                graph.node(1).unwrap().properties()["point"]
            );
            let loaded_rel = loaded.rel(3).unwrap();
            let original_rel = graph.rel(3).unwrap();
            let Value::Map(loaded_map) = &loaded_rel.properties()["payload"] else {
                panic!("legacy relationship payload must be a map")
            };
            let Value::Map(original_map) = &original_rel.properties()["payload"] else {
                panic!("original relationship payload must be a map")
            };
            assert_eq!(loaded_map["duration"], original_map["duration"]);
        }

        for (node_property, bad_value, expected) in [
            (
                true,
                serde_json::json!({"__type":"point","srid":4326,"x":1.5}),
                "node 2: invalid graph property $.payload[0].y",
            ),
            (
                false,
                serde_json::json!({"__type":"duration","months":1,"days":2,"nanoseconds":3}),
                "relationship 3: invalid graph property $.payload.nested[0].seconds",
            ),
            (
                false,
                serde_json::json!({"__type":"geometry","srid":4326,"geometry_type":"GeometryCollection","geometries":[{"__type":"geometry","srid":4326,"geometry_type":"LineString","coordinates":[[1]]}]}),
                "relationship 3: invalid graph property $.payload.nested[0].geometries[0].coordinates[0]",
            ),
        ] {
            let mut corrupted = baseline.clone();
            if node_property {
                corrupted["nodes"][1]["properties"]["payload"] =
                    serde_json::json!([bad_value]);
            } else {
                let payload = &mut corrupted["relationships"][0]["properties"]["payload"];
                let path = if legacy {
                    &mut payload["nested"][0]
                } else {
                    &mut payload["value"]["nested"][0]
                };
                *path = bad_value;
            }
            let corrupt_bytes = serde_json::to_vec(&corrupted).unwrap();
            put_object(store, GRAPH_JSON, &corrupt_bytes).unwrap();
            for _ in 0..2 {
                let err = crate::open_store::<relate_executor::Graph>(reopened).err().expect("corrupt snapshot must fail open");
                assert!(matches!(err, Error::Storage(_)), "{err}");
                assert!(err.to_string().contains(expected), "{err}");
            }
            assert_eq!(crate::snapshot::get_object(store, GRAPH_JSON).unwrap(), corrupt_bytes);
        }
    }
}

#[test]
fn json_snapshot_rejects_corrupt_values_native_vfs() {
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().to_str().unwrap();
    let store = crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Json)).unwrap();
    let reopened = store.clone();
    assert_corrupt_snapshots_fail_open(&store, &reopened);
}

#[test]
fn json_snapshot_rejects_corrupt_values_memory_vfs() {
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    assert_corrupt_snapshots_fail_open(&store, &store.clone());
}

fn assert_geometry_snapshots_fail_open(store: &StoreTarget, reopened: &StoreTarget) {
    let graph = graph_with_typed_and_user_maps();
    crate::checkpoint(store, &graph, None).unwrap();
    let original: serde_json::Value =
        serde_json::from_slice(&crate::snapshot::get_object(store, GRAPH_JSON).unwrap()).unwrap();
    let manifest = crate::snapshot::get_object(store, "manifest.json").unwrap();
    let geometry = serde_json::json!({
        "__type": "geometry", "srid": 4326,
        "geometry_type": "LineString", "coordinates": [[1.5, -2.25], [3.0, 4.0]]
    });

    for legacy in [true, false] {
        let mut baseline = original.clone();
        if legacy {
            baseline.as_object_mut().unwrap().remove("value_encoding");
            // The v2 escaped point-looking map is not a valid v1 map.
            baseline["nodes"][1]["properties"]["payload"] = serde_json::json!({"safe": [1]});
            baseline["relationships"][0]["properties"]["payload"] =
                serde_json::json!({"__type": "custom", "items": [1]});
        }
        let baseline_bytes = serde_json::to_vec(&baseline).unwrap();
        put_object(store, GRAPH_JSON, &baseline_bytes).unwrap();
        let (loaded, _wal) = crate::open_store::<relate_executor::Graph>(reopened).unwrap();
        assert_eq!(
            loaded.node(1).unwrap().properties(),
            graph.node(1).unwrap().properties(),
            "Point and Vector must remain readable in both versions"
        );
        if legacy {
            assert_eq!(
                loaded.node(2).unwrap().properties()["payload"],
                Value::map(BTreeMap::from([(
                    "safe".into(),
                    Value::List(vec![Value::Int(1)].into())
                )]))
            );
            assert_eq!(
                loaded.rel(3).unwrap().properties()["payload"],
                Value::map(BTreeMap::from([
                    ("__type".into(), Value::String("custom".into())),
                    ("items".into(), Value::List(vec![Value::Int(1)].into())),
                ]))
            );
        } else {
            assert_eq!(
                loaded.node(2).unwrap().properties(),
                graph.node(2).unwrap().properties()
            );
            assert_eq!(
                loaded.rel(3).unwrap().properties(),
                graph.rel(3).unwrap().properties()
            );
        }

        for (location, payload, expected) in [
            (
                "node",
                geometry.clone(),
                "node 2: invalid graph property $.payload: unsupported Geometry",
            ),
            (
                "node",
                serde_json::json!({"items": [{"inner": geometry}]}),
                "node 2: invalid graph property $.payload.items[0].inner: unsupported Geometry",
            ),
            (
                "relationship",
                if legacy {
                    serde_json::json!({"__type": "custom", "items": [geometry]})
                } else {
                    serde_json::json!({
                        "__type": "map", "value": {
                            "__type": "point", "items": [geometry]
                        }
                    })
                },
                "relationship 3: invalid graph property $.payload.items[0]: unsupported Geometry",
            ),
        ] {
            let mut with_geometry = baseline.clone();
            if location == "node" {
                with_geometry["nodes"][1]["properties"]["payload"] = payload;
            } else {
                with_geometry["relationships"][0]["properties"]["payload"] = payload;
            }
            let bytes = serde_json::to_vec(&with_geometry).unwrap();
            put_object(store, GRAPH_JSON, &bytes).unwrap();
            for _ in 0..2 {
                let err = crate::open_store::<relate_executor::Graph>(reopened)
                    .err()
                    .expect("valid Geometry must fail the whole graph load");
                assert!(matches!(err, Error::Storage(_)), "{err}");
                assert!(err.to_string().contains(expected), "{err}");
            }
            assert_eq!(
                crate::snapshot::get_object(store, GRAPH_JSON).unwrap(),
                bytes
            );
            assert_eq!(
                crate::snapshot::get_object(store, "manifest.json").unwrap(),
                manifest
            );
        }
    }
}

#[test]
fn json_snapshot_rejects_geometry_v1_v2_native_vfs() {
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().to_str().unwrap();
    let store = crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Json)).unwrap();
    let reopened = store.clone();
    assert_geometry_snapshots_fail_open(&store, &reopened);
}

#[test]
fn json_snapshot_rejects_geometry_v1_v2_memory_vfs() {
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    assert_geometry_snapshots_fail_open(&store, &store.clone());
}

/// ADR-0747: a `uuid` tag's text is parsed strictly — a malformed value
/// is refused loudly at the named property path through the load, never
/// a silent fallback to a user map or a string.
#[test]
fn load_rejects_malformed_uuid_at_the_named_property_path() {
    let err = corrupt_open_err(serde_json::json!({
        "value_encoding": 2,
        "nodes": [{"id": 1, "labels": ["N"], "properties":
            {"u": {"__type": "uuid", "value": "not-a-uuid"}}}],
        "relationships": [], "next_node_id": 2, "next_rel_id": 1
    }));
    assert!(err.contains("invalid graph property $.u.value"), "{err}");
}

/// A malformed nested tag refuses under both codecs, naming the row and
/// the property path.
#[test]
fn snapshot_rejects_malformed_nested_tags() {
    let bad = serde_json::json!({"nested":[{"__type":"point","srid":7203,"x":1}]});
    let err = snapshot(bad.clone(), None).err().unwrap().to_string();
    assert!(
        err.contains("node 1: invalid graph property $.p.nested[0].y"),
        "{err}"
    );
    assert!(snapshot(bad, Some(2)).is_err());
}

/// Write one crafted snapshot as a memory store's `graph.json` and
/// return the open's error string — the corrupt-open recipe every
/// crafted refusal scenario runs.
fn corrupt_open_err(text: serde_json::Value) -> String {
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    crate::snapshot::put_object(&store, GRAPH_JSON, text.to_string().as_bytes()).unwrap();
    load_with_checkpoint_lsn::<relate_executor::Graph>(&store)
        .err()
        .expect("the corrupt snapshot must refuse")
        .to_string()
}

/// The registry classification is the one value_encoding gate; the
/// first marker past the declared vocabulary is unreadable and the load
/// fails naming it (derived, never hand-written).
#[test]
fn snapshot_rejects_an_unreadable_marker() {
    let unreadable = crate::version::value_encoding::BYTES_VERSION + 1;
    assert_eq!(
        crate::version::value_encoding::classify(unreadable, false),
        crate::version::Classification::Unreadable(unreadable)
    );
    let err = corrupt_open_err(serde_json::json!({
        "value_encoding": unreadable,
        "nodes": [], "relationships": [], "next_node_id": 0, "next_rel_id": 0
    }));
    assert!(
        err.contains(&format!("unsupported graph value encoding: {unreadable}")),
        "{err}"
    );
}

/// An explicit null marker is damaged schema, not an absent marker: the
/// preflight keeps the strict marker decode and the open refuses it
/// through the parse-failure wrap.
#[test]
fn snapshot_rejects_an_explicit_null_marker() {
    let err = corrupt_open_err(serde_json::json!({
        "value_encoding": null,
        "nodes": [], "relationships": [], "next_node_id": 1, "next_rel_id": 1
    }));
    assert!(
        err.contains("failed to parse graph JSON: invalid type: null, expected u64"),
        "{err}"
    );
}

/// The marker gates everything else (ADR-0114 Decision 2): a broken
/// marker names itself even when a later field is broken too — the
/// gate's refusal is immediate, not deferred behind the text's own
/// grammar.
#[test]
fn the_marker_gate_wins_over_a_later_field_defect() {
    let unreadable = crate::version::value_encoding::BYTES_VERSION + 1;
    let err = corrupt_open_err(serde_json::json!({
        "value_encoding": unreadable,
        "nodes": "not an array", "relationships": [], "next_node_id": 0, "next_rel_id": 0
    }));
    assert!(
        err.contains(&format!("unsupported graph value encoding: {unreadable}")),
        "{err}"
    );
}

/// The visitor refuses the way the derived `GraphData` refused — one
/// table of refusals, so a red run names the class it hit: duplicate
/// keys, missing required fields (the row arrays included), an invalid
/// row id, trailing content.
#[test]
fn snapshot_refusals_keep_the_derived_spellings() {
    let refusals = [
        (
            r#"{"nodes": [], "nodes": [], "relationships": [], "next_node_id": 1, "next_rel_id": 1}"#,
            "failed to parse graph JSON: duplicate field `nodes`",
        ),
        (
            r#"{"nodes": [], "relationships": [], "next_rel_id": 1}"#,
            "failed to parse graph JSON: missing field `next_node_id`",
        ),
        // The derived reader required both row arrays; the stream
        // requires them too — a graph.json without them is not an empty
        // store.
        (
            r#"{"relationships": [], "next_node_id": 1, "next_rel_id": 1}"#,
            "failed to parse graph JSON: missing field `nodes`",
        ),
        (
            r#"{"nodes": [], "next_node_id": 1, "next_rel_id": 1}"#,
            "failed to parse graph JSON: missing field `relationships`",
        ),
        (
            r#"{"nodes": [{"id": -1, "labels": [], "properties": {}}], "relationships": [], "next_node_id": 1, "next_rel_id": 1}"#,
            "node",
        ),
        (
            r#"{"nodes": [], "relationships": [], "next_node_id": 1, "next_rel_id": 1} trailing"#,
            "failed to parse graph JSON: trailing characters",
        ),
    ];
    for (text, expected) in refusals {
        let err = raw_snapshot(text).err().unwrap().to_string();
        assert!(err.contains(expected), "text {text}: {err}");
    }
}
