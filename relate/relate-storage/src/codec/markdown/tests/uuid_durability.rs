//! ADR-0747's durability claim for this codec: a UUID property
//! round-trips under the `uuid` tag and the sidecar stamps
//! `value_encoding` 6 — format follows content.

use super::*;

#[test]
fn uuid_property_roundtrips_at_value_encoding_6() {
    const BITS: u128 = 0x550e_8400_e29b_41d4_a716_4466_5544_0000;
    let store = crate::memory_store_with_codec(crate::codec::SnapshotCodecKind::Markdown).unwrap();
    let graph = person_graph();
    // One UUID property, beside the temporal ones the main round-trip
    // already covers.
    graph
        .load_checkpoint_node(Node::new(
            90,
            Arc::new(vec!["Person".into()]),
            props(&[("name", string("U")), ("id", Value::Uuid(BITS))]),
        ))
        .unwrap();
    crate::checkpoint(&store, &graph, None).unwrap();

    // The sidecar's marker follows the content: the registry's uuid
    // marker, never the plain 2.
    let sidecar = read_manifest(&store).unwrap().unwrap();
    assert_eq!(
        sidecar.value_encoding,
        Some(crate::version::value_encoding::UUID_VERSION),
        "{sidecar:?}"
    );

    // The property reloads as the UUID kind, not a string.
    let (loaded, _wal) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    let node = loaded.node(90).unwrap();
    assert_eq!(node.properties().get("id"), Some(&Value::Uuid(BITS)));
}
