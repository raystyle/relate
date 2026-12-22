use super::fixtures::graph_with_typed_and_user_maps;
use super::*;

fn assert_json_snapshot_roundtrip(store: &StoreTarget, reopened: &StoreTarget) {
    let graph = graph_with_typed_and_user_maps();
    crate::checkpoint(store, &graph, None).unwrap();
    let raw = crate::snapshot::get_object(store, GRAPH_JSON).unwrap();
    let data: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(data["value_encoding"], 4);
    assert_eq!(data["nodes"][0]["properties"]["point"]["__type"], "point");
    assert_eq!(data["nodes"][0]["properties"]["vector"]["__type"], "vector");
    assert_eq!(data["nodes"][0]["properties"]["vector"]["coord"], "FLOAT32");
    // The packed buffer (ADR-0735): family tag, dimension, base64 of the
    // little-endian bytes — not a JSON number per coordinate.
    let vector = &data["nodes"][0]["properties"]["vector"];
    assert_eq!(vector["fam"], "f32");
    assert_eq!(vector["dim"], 2);
    assert!(vector.get("values").is_none());
    // Two f32 coordinates are 8 bytes: 12 base64 characters.
    assert_eq!(vector["b"].as_str().unwrap().len(), 12);
    assert_eq!(
        data["nodes"][1]["properties"]["payload"][0]["__type"],
        "map"
    );
    assert_eq!(
        data["nodes"][1]["properties"]["payload"][0]["value"]["__type"],
        "point"
    );
    assert_eq!(
        data["relationships"][0]["properties"]["payload"]["__type"],
        "map"
    );
    assert_eq!(
        data["relationships"][0]["properties"]["payload"]["value"]["duration"]["__type"],
        "duration"
    );

    let (loaded, _wal) = crate::open_store::<relate_executor::Graph>(reopened).unwrap();
    for id in [1, 2] {
        assert_eq!(
            loaded.node(id).unwrap().properties(),
            graph.node(id).unwrap().properties()
        );
    }
    assert_eq!(
        loaded.rel(3).unwrap().properties(),
        graph.rel(3).unwrap().properties()
    );
}

#[test]
fn json_snapshot_roundtrip_native_vfs() {
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().to_str().unwrap();
    let store = crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Json)).unwrap();
    let reopened = store.clone();
    assert_json_snapshot_roundtrip(&store, &reopened);
}

#[test]
fn json_snapshot_roundtrip_memory_vfs() {
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    assert_json_snapshot_roundtrip(&store, &store.clone());
}

/// An unstamped write carries the current marker (ADR-0120 §8: the
/// format follows the content) — the one write-marker derivation, on
/// the row model, through the write-side struct a dump always fills.
#[test]
fn an_unstamped_write_carries_the_current_marker() {
    let empty = Graph::default();
    let (data, marker) = graph_to_data(&empty, 0, 0, empty.checkpoint_theater(), None).unwrap();
    assert_eq!(
        marker,
        crate::version::PublishedMarker::ValueEncoding(
            crate::version::value_encoding::CURRENT_VERSION
        )
    );
    assert_eq!(
        data.value_encoding,
        crate::version::value_encoding::CURRENT_VERSION
    );
}

/// The write side's vocabulary is the read side's vocabulary: every key a
/// fully-populated `GraphData` serializes is a key the streaming visitor
/// knows, and no other — a field the write side gains without a matching
/// row in the visitor's field list fails here, not as a silent skip on
/// the read side.
#[test]
fn the_read_vocabulary_is_the_write_vocabulary() {
    let graph = graph_with_typed_and_user_maps();
    let (data, _) =
        graph_to_data(&graph, 0, 0, graph.checkpoint_theater(), Some(ONTOLOGY_DOC)).unwrap();
    let value = serde_json::to_value(&data).unwrap();
    let mut written: Vec<&str> = value
        .as_object()
        .expect("GraphData serializes to a JSON object")
        .keys()
        .map(String::as_str)
        .collect();
    written.sort_unstable();
    let mut read: Vec<&str> = load::FIELDS.to_vec();
    read.sort_unstable();
    assert_eq!(written, read);
}

const ONTOLOGY_DOC: &str = r#"{"version":1,"classes":[{"name":"Person"}]}"#;

#[test]
fn ontology_document_roundtrips_inline_at_value_encoding_5() {
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    let graph = graph_with_typed_and_user_maps();
    crate::checkpoint(&store, &graph, Some(ONTOLOGY_DOC)).unwrap();

    let raw = crate::snapshot::get_object(&store, GRAPH_JSON).unwrap();
    let data: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    // The format follows the content (ADR-0120 §8): the inline ontology
    // writes encoding 5.
    assert_eq!(data["value_encoding"], 5);
    assert_eq!(data["ontology"], ONTOLOGY_DOC);
    // The manifest.json envelope is unchanged (ADR-0120 §6).
    let envelope: serde_json::Value =
        serde_json::from_slice(&crate::snapshot::get_object(&store, "manifest.json").unwrap())
            .unwrap();
    assert!(envelope.get("ontology").is_none());
    assert_eq!(envelope["codec"], "json");

    let LoadedSnapshot::<relate_executor::Graph> {
        graph: loaded,
        ontology,
        marker,
        ..
    } = load_with_checkpoint_lsn::<relate_executor::Graph>(&store).unwrap();
    assert_eq!(ontology.as_deref(), Some(ONTOLOGY_DOC));
    assert_eq!(marker, crate::version::SnapshotMarker::Current);
    assert_eq!(loaded.live_node_count(), graph.live_node_count());

    // Without an ontology the same graph stays at encoding 4 with no field.
    let bare = crate::memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    crate::checkpoint(&bare, &graph, None).unwrap();
    let raw = crate::snapshot::get_object(&bare, GRAPH_JSON).unwrap();
    let data: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(data["value_encoding"], 4);
    assert!(data.get("ontology").is_none());
    let LoadedSnapshot::<relate_executor::Graph> {
        ontology, marker, ..
    } = load_with_checkpoint_lsn::<relate_executor::Graph>(&bare).unwrap();
    assert_eq!(ontology, None);
    assert_eq!(marker, crate::version::SnapshotMarker::Current);
}

#[test]
fn bytes_property_roundtrips_at_value_encoding_7() {
    // ADR-0915: a byte array persists under its `bytes` tag (padded base64),
    // and the checkpoint stamps marker 7 — format follows content, outranking
    // the uuid and ontology dimensions. Content without one keeps its marker.
    const UUID: u128 = 0x550e8400_e29b_41d4_a716_446655440000;
    let graph = super::fixtures::graph_with(
        std::collections::BTreeMap::from([
            ("b".into(), Value::Bytes(vec![0, 255].into())),
            ("empty".into(), Value::Bytes(Vec::new().into())),
            ("u".into(), Value::Uuid(UUID)),
        ]),
        Default::default(),
        Default::default(),
    );
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    crate::checkpoint(&store, &graph, Some(ONTOLOGY_DOC)).unwrap();
    let raw = crate::snapshot::get_object(&store, GRAPH_JSON).unwrap();
    let data: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(
        data["value_encoding"],
        serde_json::Value::from(crate::version::value_encoding::BYTES_VERSION)
    );
    assert_eq!(
        data["nodes"][0]["properties"]["b"],
        serde_json::json!({"__type": "bytes", "value": "AP8="})
    );
    assert_eq!(
        data["nodes"][0]["properties"]["empty"],
        serde_json::json!({"__type": "bytes", "value": ""})
    );

    let LoadedSnapshot::<relate_executor::Graph> {
        graph: loaded,
        marker,
        ..
    } = load_with_checkpoint_lsn::<relate_executor::Graph>(&store).unwrap();
    assert_eq!(marker, crate::version::SnapshotMarker::Current);
    let node = loaded.node(1).unwrap();
    let props = node.properties();
    assert_eq!(props["b"], Value::Bytes(vec![0, 255].into()));
    assert_eq!(props["empty"], Value::Bytes(Vec::new().into()));
    assert_eq!(props["u"], Value::Uuid(UUID));
}

#[test]
fn uuid_property_roundtrips_at_value_encoding_6() {
    // ADR-0747: a UUID property persists under its `uuid` tag, and the
    // checkpoint stamps marker 4 — format follows content, outranking the
    // ontology dimension.
    const UUID: u128 = 0x550e8400_e29b_41d4_a716_446655440000;
    let graph = super::fixtures::graph_with(
        std::collections::BTreeMap::from([
            ("u".into(), Value::Uuid(UUID)),
            ("nested".into(), Value::List(vec![Value::Uuid(UUID)].into())),
        ]),
        Default::default(),
        Default::default(),
    );
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    crate::checkpoint(&store, &graph, None).unwrap();
    let raw = crate::snapshot::get_object(&store, GRAPH_JSON).unwrap();
    let data: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(
        data["value_encoding"],
        serde_json::Value::from(crate::version::value_encoding::UUID_VERSION)
    );
    assert_eq!(
        data["nodes"][0]["properties"]["u"],
        serde_json::json!({"__type": "uuid", "value": "550e8400-e29b-41d4-a716-446655440000"})
    );
    assert_eq!(
        data["nodes"][0]["properties"]["nested"][0],
        serde_json::json!({"__type": "uuid", "value": "550e8400-e29b-41d4-a716-446655440000"})
    );

    let LoadedSnapshot::<relate_executor::Graph> {
        graph: loaded,
        marker,
        ..
    } = load_with_checkpoint_lsn::<relate_executor::Graph>(&store).unwrap();
    assert_eq!(marker, crate::version::SnapshotMarker::Current);
    assert_eq!(loaded.node(1).unwrap().properties()["u"], Value::Uuid(UUID));
    assert_eq!(
        loaded.node(1).unwrap().properties()["nested"],
        Value::List(vec![Value::Uuid(UUID)].into())
    );

    // The uuid dimension outranks ontology: a uuid-bearing checkpoint
    // with an ontology still stamps the uuid marker, and both facts
    // reload.
    let both = crate::memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    crate::checkpoint(&both, &graph, Some(ONTOLOGY_DOC)).unwrap();
    let raw = crate::snapshot::get_object(&both, GRAPH_JSON).unwrap();
    let data: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(
        data["value_encoding"],
        serde_json::Value::from(crate::version::value_encoding::UUID_VERSION)
    );
    assert_eq!(data["ontology"], ONTOLOGY_DOC);
    let LoadedSnapshot::<relate_executor::Graph> {
        graph: loaded,
        ontology,
        marker,
        ..
    } = load_with_checkpoint_lsn::<relate_executor::Graph>(&both).unwrap();
    assert_eq!(ontology.as_deref(), Some(ONTOLOGY_DOC));
    assert_eq!(marker, crate::version::SnapshotMarker::Current);
    assert_eq!(loaded.node(1).unwrap().properties()["u"], Value::Uuid(UUID));
}

/// The durable form's `graph.json`, parsed.
fn graph_json(target: &StoreTarget) -> serde_json::Value {
    serde_json::from_slice(&crate::snapshot::get_object(target, GRAPH_JSON).unwrap()).unwrap()
}

/// A writable open over a content-mismatched store with nothing to
/// publish migrates nothing and leaves `graph.json` at `encoding_before`;
/// the first checkpoint then normalizes the marker. Returns the ontology
/// document a reload sees after that checkpoint.
fn open_untouched_then_publish(target: &StoreTarget, encoding_before: u64) -> Option<String> {
    let crate::OpenedStore { store, report } = crate::open_store_with_report::<
        relate_executor::Graph,
    >(
        target, relate_core::Error::WAL_PAYLOAD_CAP_BYTES
    )
    .unwrap();
    assert!(
        report.migrations.migration().is_none(),
        "nothing to publish, nothing migrated: {}",
        report.migrations
    );
    assert_eq!(
        graph_json(target)["value_encoding"],
        encoding_before,
        "left as it is until a checkpoint"
    );
    crate::checkpoint_with_lsn(
        target,
        &store.graph,
        store.wal.lsn,
        store.ontology.as_deref(),
    )
    .unwrap();
    drop(store);
    load_with_checkpoint_lsn::<relate_executor::Graph>(target)
        .unwrap()
        .ontology
}

/// A fresh durable JSON store under `dir/name`, checkpointed empty with
/// `ontology`.
fn json_store(dir: &std::path::Path, name: &str, ontology: Option<&str>) -> StoreTarget {
    let uri = dir.join(name);
    let target =
        crate::parse_uri_with_options(uri.to_str().unwrap(), None, Some(SnapshotCodecKind::Json))
            .unwrap();
    crate::checkpoint(&target, &Graph::default(), ontology).unwrap();
    target
}

/// Content-mismatched markers (ADR-0120 §8) are readable; a writable open
/// with nothing to publish leaves them as they are, and the first
/// checkpoint on a durable store normalizes the marker to the content's
/// version without losing the document. The crafted stores edit the
/// durable form the way a writer that maintains the ADR-0481 mirror would
/// — content and `.relate/schema/` mirror moving together — because the
/// open-time drift guard (ADR-0481 §4) refuses a durable form whose
/// schema content and mirror disagree, before any migration runs.
///
/// Encoding 4 with an ontology document migrates to 5.
#[test]
fn encoding_four_with_an_ontology_normalizes_to_five_at_the_first_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let target = json_store(dir.path(), "two-with-ontology", None);
    crate::tests::rewrite_json_object(&target, GRAPH_JSON, |v| {
        v["ontology"] = serde_json::Value::from(ONTOLOGY_DOC);
    });
    // A durable-form edit without its mirror is drift the guard refuses
    // (ADR-0481 §4), naming the mirror file the content outgrew — the
    // refusal fires before the migration could normalize anything.
    let Err(refused) = crate::open_store_with_report::<relate_executor::Graph>(
        &target,
        relate_core::Error::WAL_PAYLOAD_CAP_BYTES,
    ) else {
        panic!("an ontology the mirror does not carry opened the store")
    };
    assert!(refused.to_string().contains("ontology.json"), "{refused}");
    // The mirror-maintaining writer's shape: the document's mirror file
    // lands beside the content that carries it.
    crate::snapshot::put_object(
        &target,
        crate::schema_files::ONTOLOGY_JSON_FILE,
        ONTOLOGY_DOC.as_bytes(),
    )
    .unwrap();
    let ontology = open_untouched_then_publish(&target, 4);
    assert_eq!(ontology.as_deref(), Some(ONTOLOGY_DOC));
    let data = graph_json(&target);
    assert_eq!(data["value_encoding"], 5);
    assert_eq!(data["ontology"], ONTOLOGY_DOC);
}

/// Encoding 5 without the document normalizes to 4 at the first checkpoint
/// (the converse of the test above).
#[test]
fn encoding_five_without_an_ontology_normalizes_to_four_at_the_first_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let target = json_store(dir.path(), "three-without-ontology", Some(ONTOLOGY_DOC));
    crate::tests::rewrite_json_object(&target, GRAPH_JSON, |v| {
        v.as_object_mut().unwrap().remove("ontology");
    });
    // The mirror moves with the content (ADR-0481 §4): the document's
    // mirror file goes with the field that carried it.
    target
        .vfs()
        .remove_file(crate::schema_files::ONTOLOGY_JSON_FILE)
        .unwrap();
    assert_eq!(open_untouched_then_publish(&target, 5), None);
    let data = graph_json(&target);
    assert_eq!(data["value_encoding"], 4);
    assert!(data.get("ontology").is_none());
}

/// The streaming install is order-free (ADR-0555's tail validates ids and
/// builds adjacency at the restore close): a `graph.json` whose arrays and
/// meta arrive in any order — relationships before the nodes they
/// reference, the meta fields trailing both arrays — loads to the same
/// graph the writer's field order loads.
#[test]
fn snapshot_field_order_is_free_in_the_streaming_load() {
    let text = r#"{
        "relationships": [{"id": 3, "type": "R", "start_node": 1, "end_node": 2, "properties": {}}],
        "nodes": [
            {"id": 1, "labels": ["N"], "properties": {"p": 1}},
            {"id": 2, "labels": ["N"], "properties": {"p": 2}}
        ],
        "indexes": [], "constraints": [],
        "next_node_id": 3, "next_rel_id": 4,
        "graph_type": null, "read_only": false,
        "ontology": null, "value_encoding": 4
    }"#;
    let graph = raw_snapshot(text).unwrap();
    assert_eq!(graph.live_node_count(), 2);
    assert_eq!(graph.node(1).unwrap().properties()["p"], Value::Int(1));
    // The relationship installed before the nodes it references: its row
    // is live with its endpoints intact.
    let rel = graph.rel(3).unwrap();
    assert_eq!((rel.start, rel.end), (1, 2));
    // The declared next ids seed the allocators through the same floor
    // the installed rows raised: the bump never lowers what a row set.
    assert_eq!(graph.next_node_id(), 3);
    assert_eq!(graph.next_rel_id(), 4);
}

/// The header selects the property codec the rows decode with: a
/// marker-less (encoding 1) load keeps the `__type` map tag as ordinary
/// user data, the stamped v2 load decodes it as a map value.
#[test]
fn snapshot_header_selects_legacy_or_escaped_map_decoding() {
    let bytes = serde_json::json!({"__type":"map","value":{"x":1}});
    let legacy = snapshot(bytes.clone(), None).unwrap();
    let node = legacy.node_at(1, 1).unwrap();
    let Value::Map(map) = &node.properties()["p"] else {
        panic!("expected map")
    };
    assert_eq!(map["__type"], Value::String("map".into()));
    assert_eq!(
        map["value"],
        Value::map(BTreeMap::from([("x".into(), Value::Int(1))]))
    );

    let v2 = snapshot(bytes, Some(2)).unwrap();
    let node = v2.node_at(1, 1).unwrap();
    let Value::Map(map) = &node.properties()["p"] else {
        panic!("expected map")
    };
    assert_eq!(map.len(), 1);
    assert_eq!(map["x"], Value::Int(1));
}
