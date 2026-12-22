//! ADR-0915's durability claim for this codec: a byte-array property
//! round-trips under the `bytes` tag and the sidecar stamps
//! `value_encoding` 7 — format follows content.

use super::*;

#[test]
fn bytes_property_roundtrips_at_value_encoding_7() {
    let store = crate::memory_store_with_codec(crate::codec::SnapshotCodecKind::Markdown).unwrap();
    let graph = person_graph();
    graph
        .load_checkpoint_node(Node::new(
            91,
            Arc::new(vec!["Person".into()]),
            props(&[
                ("name", string("B")),
                ("blob", Value::Bytes(vec![0, 1, 255].into())),
                ("none", Value::Bytes(Vec::new().into())),
            ]),
        ))
        .unwrap();
    crate::checkpoint(&store, &graph, None).unwrap();

    let sidecar = read_manifest(&store).unwrap().unwrap();
    assert_eq!(
        sidecar.value_encoding,
        Some(crate::version::value_encoding::BYTES_VERSION),
        "{sidecar:?}"
    );

    let (loaded, _wal) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    let node = loaded.node(91).unwrap();
    assert_eq!(
        node.properties().get("blob"),
        Some(&Value::Bytes(vec![0, 1, 255].into()))
    );
    assert_eq!(
        node.properties().get("none"),
        Some(&Value::Bytes(Vec::new().into()))
    );
}
