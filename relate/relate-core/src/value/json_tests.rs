//! The JSON value codec's tests: the tagged form (the WAL/checkpoint
//! durable codec — the round-trip, the malformed-payload and
//! entity/byte-array rejections, the stored-temporal decode admission)
//! and the plain form beside it (extracted from `tests.rs` when the
//! catch-all outgrew one concern).

use super::*;

use std::sync::Arc;

#[test]
fn tagged_roundtrip() {
    let v = Value::List(vec![Value::Int(1), Value::String("a".into())].into());
    let j = v.to_json_tagged();
    assert_eq!(Value::from_json_tagged(&j).unwrap(), v);

    let point = Value::point(PointValue::cartesian_3d(1.0, 2.0, 3.0));
    assert_eq!(
        Value::from_json_tagged(&point.to_json_tagged()).unwrap(),
        point
    );
    let vector = Value::vector(VectorCoordKind::Int32, VectorCoords::from_int(vec![1, 2]));
    assert_eq!(
        Value::from_json_tagged(&vector.to_json_tagged()).unwrap(),
        vector
    );
}

/// A stored datetime whose zone id is a `GMT`/`UTC`-prefixed fixed-offset
/// spelling decodes: the tagged form (the WAL's value codec) replays what
/// a write seam accepted — the map constructor, the wire, or an earlier
/// version's literal — and never re-applies the Cypher literal's
/// zone-spelling gate. A rejection here locks the whole store out at
/// open.
#[test]
fn tagged_temporal_decode_admits_a_stored_prefixed_zone_id() {
    let j = serde_json::json!({"t": "datetime", "v": "2025-03-10T00:00+03:00[GMT+03:00]"});
    let v = Value::from_json_tagged(&j).unwrap();
    assert_eq!(v.to_json_tagged(), j);
}

#[test]
fn from_json_tagged_rejects_malformed_payloads() {
    use serde_json::json;
    // Tag without a matching `v` payload must not silently default.
    assert!(Value::from_json_tagged(&json!({"t": "bool"})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "int"})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "int", "v": "nope"})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "float"})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "float", "v": "1.5"})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "string"})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "list"})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "list", "v": {}})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "map"})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "map", "v": []})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "point"})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "point", "v": {"srid": 4326}})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "vector", "coord": "float32"})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "vector", "v": []})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "date"})).is_err());
    assert!(Value::from_json_tagged(&json!({"t": "date", "v": 7})).is_err());
    // Unknown tags are errors, not Null.
    assert!(Value::from_json_tagged(&json!({"t": "bogus", "v": 1})).is_err());
    assert!(Value::from_json_tagged(&json!({"v": 1})).is_err());
    assert!(Value::from_json_tagged(&json!(7)).is_err());
    // Well-formed payloads still decode.
    assert_eq!(
        Value::from_json_tagged(&json!({"t": "int", "v": 7})).unwrap(),
        Value::Int(7)
    );
    assert!(matches!(
        Value::from_json_tagged(&json!({"t": "float", "v": "NaN"})).unwrap(),
        Value::Float(f) if f.is_nan()
    ));
    assert_eq!(
        Value::from_json_tagged(&json!({"t": "list", "v": []})).unwrap(),
        Value::List(vec![].into())
    );
    assert_eq!(
        Value::from_json_tagged(&json!({"t": "map", "v": {}})).unwrap(),
        Value::Map(Default::default())
    );
    assert!(matches!(
        Value::from_json_tagged(&json!({"t": "point", "v": {"srid": 4326, "x": 1.0, "y": 2.0}}))
            .unwrap(),
        Value::Point(_)
    ));
}

#[test]
fn from_json_scalars_keeps_type_tags_as_map_keys() {
    use serde_json::json;
    let wire = json!({"_type": "node", "id": 5, "nested": {"_type": "point", "x": 1}});
    let Value::Map(m) = Value::from_json_scalars(&wire) else {
        panic!("scalars decoder returned a non-map");
    };
    assert_eq!(m.get("_type"), Some(&Value::String("node".into())));
    assert_eq!(m.get("id"), Some(&Value::Int(5)));
    let Value::Map(nested) = m.get("nested").unwrap() else {
        panic!("nested object was not a map");
    };
    assert_eq!(nested.get("_type"), Some(&Value::String("point".into())));
    assert!(matches!(
        Value::from_json_plain(&json!({"_type": "node", "id": 5})),
        Value::Node(_)
    ));
}

// The tagged WAL/checkpoint encoder rejects graph entities instead of
// silently writing a null tag; `to_json_tagged` maps that internal
// error to Null.
#[test]
fn tagged_encoder_rejects_graph_entities() {
    let node = Value::from_node(Node::new(
        1,
        Arc::new(vec!["L".into()]),
        crate::PropertyMap::share(BTreeMap::new()),
    ));
    let rel = Value::from_relationship(Relationship::new(
        2,
        1,
        1,
        "R".into(),
        crate::PropertyMap::share(BTreeMap::new()),
    ));
    let path = Value::from_path(Path {
        nodes: vec![],
        rels: vec![],
    });
    for v in [&node, &rel, &path] {
        let err = serde_json::to_value(v).expect_err("entity must not encode");
        assert_eq!(
            err.to_string(),
            "graph entity is not a persistence property"
        );
        assert_eq!(v.to_json_tagged(), serde_json::Value::Null);
    }
    // Nested inside a property container, the error propagates.
    let nested = Value::List(vec![node].into());
    assert!(serde_json::to_value(&nested).is_err());
}

// The Path arm renders each element through the node/relationship
// helpers directly; the output shape is unchanged.
#[test]
fn to_json_plain_path_renders_elements_directly() {
    let node = Node::new(
        1,
        Arc::new(vec!["L".into()]),
        crate::PropertyMap::share(BTreeMap::from([("name".into(), Value::String("x".into()))])),
    );
    let rel = Relationship::new(
        2,
        1,
        1,
        "R".into(),
        crate::PropertyMap::share(BTreeMap::new()),
    );
    let path = Value::from_path(Path {
        nodes: vec![node],
        rels: vec![rel],
    });
    assert_eq!(
        path.to_json_plain(),
        serde_json::json!({
            "_type": "path",
            "nodes": [
                {"_type": "node", "id": 1, "labels": ["L"], "properties": {"name": "x"}}
            ],
            "relationships": [
                {"_type": "relationship", "id": 2, "start": 1, "end": 1, "type": "R",
                 "properties": {}}
            ],
        })
    );
}

// The single `_type` probe: unknown tags and a "vector" with an
// invalid coordinate type fall through to a plain map.
#[test]
fn from_json_plain_falls_through_to_map() {
    use serde_json::json;
    let Value::Map(m) = Value::from_json_plain(&json!({"_type": "bogus", "id": 1})) else {
        panic!("unknown _type did not fall through to a map");
    };
    assert_eq!(m.get("id"), Some(&Value::Int(1)));
    assert_eq!(m.get("_type"), Some(&Value::String("bogus".into())));
    let Value::Map(m) =
        Value::from_json_plain(&json!({"_type": "vector", "coordinateType": "bogus"}))
    else {
        panic!("invalid vector did not fall through to a map");
    };
    assert_eq!(m.get("_type"), Some(&Value::String("vector".into())));
}

// ADR-0915: a byte array encodes under the `bytes` tag as standard padded
// base64 and decodes back byte for byte, the empty array and every byte
// value included.
#[test]
fn tagged_bytes_roundtrip_as_padded_base64() {
    for raw in [
        vec![],
        vec![0],
        vec![0, 255],
        vec![1, 2, 3],
        (0..=255).collect(),
    ] {
        let value = Value::Bytes(raw.into());
        let json = value.to_json_tagged();
        assert_eq!(json["t"], "bytes");
        assert_eq!(Value::from_json_tagged(&json).unwrap(), value);
        let streamed = serde_json::to_string(&value).unwrap();
        assert_eq!(streamed, serde_json::to_string(&json).unwrap());
    }
    assert_eq!(
        Value::Bytes(vec![0, 255].into()).to_json_tagged(),
        serde_json::json!({"t": "bytes", "v": "AP8="})
    );
}

// The decode is strict: a missing pad, a character outside the alphabet,
// non-canonical trailing bits and a non-string payload are all refused.
#[test]
fn tagged_bytes_decode_is_strict() {
    for bad in [
        serde_json::json!({"t": "bytes", "v": "AP8"}),
        serde_json::json!({"t": "bytes", "v": "AP-="}),
        serde_json::json!({"t": "bytes", "v": "AP9="}),
        serde_json::json!({"t": "bytes", "v": [0, 255]}),
        serde_json::json!({"t": "bytes"}),
    ] {
        assert!(Value::from_json_tagged(&bad).is_err(), "{bad}");
    }
}
