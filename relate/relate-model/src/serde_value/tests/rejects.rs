//! Fail-closed pins: malformed tags, oversized integers, non-finite
//! numbers, inexact vectors and graph entities are refused with the
//! offending path, never repaired.

use super::*;

#[test]
fn typed_decode_rejects_missing_wrong_and_out_of_range_fields() {
    let bad = [
        (
            serde_json::json!({"__type":"date","value":"2024-99-01"}),
            "$.value",
        ),
        (
            serde_json::json!({"__type":"time","value":"nonsense"}),
            "$.value",
        ),
        (
            serde_json::json!({"__type":"datetime","value":"yesterday"}),
            "$.value",
        ),
        (
            serde_json::json!({"__type":"localdatetime","value":"today"}),
            "$.value",
        ),
        (
            serde_json::json!({"__type":"duration","months":1,"days":0,"seconds":0}),
            "$.nanoseconds",
        ),
        (
            serde_json::json!({"__type":"duration","months":1.5,"days":0,"seconds":0,"nanoseconds":0}),
            "$.months",
        ),
        (
            serde_json::json!({"__type":"point","srid":4294967295u64,"x":1,"y":2}),
            "$.srid",
        ),
        (
            serde_json::json!({"__type":"point","srid":4326,"x":1}),
            "$.y",
        ),
        (
            serde_json::json!({"__type":"point","srid":4326,"x":1,"y":2,"z":null}),
            "$.z",
        ),
        (
            serde_json::json!({"__type":"point","srid":4326,"x":1,"y":2,"unexpected":0}),
            "$.unexpected",
        ),
        (
            serde_json::json!({"__type":"geometry","geometry_type":"LineString","srid":7203,"coordinates":[[1,2,3]]}),
            "$.coordinates[0]",
        ),
        (
            serde_json::json!({"__type":"geometry","geometry_type":"MultiPolygon","srid":7203,"coordinates":[[[[1,2]],null]]}),
            "$.coordinates[0][1]",
        ),
        (
            serde_json::json!({"__type":"geometry","geometry_type":"GeometryCollection","srid":7203,"geometries":[{"__type":"point","srid":4326,"x":1,"y":2}]}),
            "$.geometries[0]",
        ),
        (
            serde_json::json!({"__type":"geometry","geometry_type":"unknown","srid":7203,"coordinates":[]}),
            "$.geometry_type",
        ),
        (
            serde_json::json!({"__type":"vector","coord":"INTEGER8","dim":1,"values":[128]}),
            "$.values[0]",
        ),
        (
            serde_json::json!({"__type":"vector","coord":"FLOAT32","dim":1,"values":[1.0e100]}),
            "$.values[0]",
        ),
        // An integer JSON number under a float kind decodes into the Int
        // family since ADR-0706 — the encoder writes exactly this shape
        // for one, so rejecting it made a checkpoint unreadable. The
        // still-rejected float-kind shape is a non-number entry.
        (
            serde_json::json!({"__type":"vector","coord":"FLOAT","dim":1,"values":["1"]}),
            "$.values[0]",
        ),
        (
            serde_json::json!({"__type":"vector","coord":"INTEGER","dim":0,"values":[1]}),
            "$.dim",
        ),
        (
            serde_json::json!({"__type":"vector","coord":"INTEGER64","dim":1,"values":[1]}),
            "$.coord",
        ),
        (
            serde_json::json!({"__type":"map","value":{"a":1},"extra":2}),
            "$.extra",
        ),
        (serde_json::json!({"__type":"map","value":[]}), "$.value"),
    ];
    for (json, path) in bad {
        assert_eq!(
            try_json_to_cypher_value(&json).unwrap_err().path,
            path,
            "{json}"
        );
        assert!(serde_json::from_value::<CypherValue>(json).is_err());
    }
    let nested =
        serde_json::json!({"profile":{"history":[0,{"__type":"point","srid":7203,"x":1}]}});
    assert_eq!(
        try_json_to_cypher_value(&nested).unwrap_err().path,
        "$.profile.history[1].y"
    );
    let props = serde_json::json!({"location":{"__type":"point","srid":7203,"x":1}});
    assert_eq!(
        try_json_to_props(props.as_object().unwrap())
            .unwrap_err()
            .path,
        "$.location.y"
    );
}

#[test]
fn oversized_json_integers_fail_instead_of_changing_type() {
    let huge = serde_json::json!(u64::MAX);
    assert_eq!(try_json_to_cypher_value_v2(&huge).unwrap_err().path, "$");
    assert_eq!(
        try_json_to_cypher_value_legacy(&huge).unwrap_err().path,
        "$"
    );
    assert!(serde_json::from_value::<CypherValue>(huge).is_err());

    let nested = serde_json::json!({"data":{"__type":"map","value":{"count":u64::MAX}}});
    assert_eq!(
        try_json_to_cypher_value_v2(&nested).unwrap_err().path,
        "$.data.count"
    );
    let props = serde_json::json!({"count":u64::MAX});
    assert_eq!(
        try_json_to_props_v2(props.as_object().unwrap())
            .unwrap_err()
            .path,
        "$.count"
    );
    assert_eq!(
        try_json_to_props_legacy(props.as_object().unwrap())
            .unwrap_err()
            .path,
        "$.count"
    );
    assert_eq!(try_json_to_param_value(&props).unwrap_err().path, "$.count");
}

#[test]
fn parameter_maps_never_infer_persistence_tags() {
    let input =
        serde_json::json!({"__type":"point","x":1,"nested":[{"__type":"duration","months":1}]});
    let CypherValue::Map(map) = try_json_to_param_value(&input).unwrap() else {
        panic!("expected map")
    };
    assert_eq!(map["__type"], CypherValue::Str("point".into()));
    assert_eq!(map["x"], CypherValue::Int(1));
    assert!(
        matches!(&map["nested"], CypherValue::List(items) if matches!(&items[0], CypherValue::Map(_)))
    );

    // Even a complete point and a v2 map envelope are plain parameter data.
    let point = serde_json::json!({"__type":"point","srid":4326,"x":1,"y":2});
    let envelope = serde_json::json!({"__type":"map","value":{"nested":point}});
    let CypherValue::Map(params) = try_json_to_param_value(&envelope).unwrap() else {
        panic!("expected parameter map")
    };
    assert_eq!(params["__type"], CypherValue::Str("map".into()));
    assert!(matches!(&params["value"], CypherValue::Map(value)
        if matches!(&value["nested"], CypherValue::Map(point)
            if point["__type"] == CypherValue::Str("point".into()))));
    assert!(matches!(
        try_json_to_cypher_value_v2(&envelope).unwrap(),
        CypherValue::Map(_)
    ));
    assert!(matches!(
        try_json_to_cypher_value_legacy(&envelope).unwrap(),
        CypherValue::Map(_)
    ));

    let malformed = serde_json::json!({"items":[{"__type":"point","x":1}]});
    assert!(try_json_to_param_value(&malformed).is_ok());
    assert_eq!(
        try_json_to_cypher_value_v2(&malformed).unwrap_err().path,
        "$.items[0].srid"
    );
    assert_eq!(
        try_json_to_cypher_value_legacy(&malformed)
            .unwrap_err()
            .path,
        "$.items[0].srid"
    );
}

#[test]
fn float32_exact_preserves_finite_bits_only() {
    for value in [0.0, -0.0, 1.5, f32::MIN_POSITIVE as f64] {
        assert!(float32_exact(value), "{value:?}");
        let encoded = cypher_value_to_json(&CypherValue::vector(
            VectorCoordKind::Float32,
            VectorCoords::from_f32(vec![value as f32]),
        ))
        .unwrap();
        let CypherValue::Vector { coords, .. } = try_json_to_cypher_value(&encoded).unwrap() else {
            panic!("expected vector")
        };
        assert_eq!(coords.coord_f64(0).to_bits(), value.to_bits());
    }
    for value in [0.1, f64::MAX, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        assert!(!float32_exact(value), "{value:?}");
    }
    assert_eq!(
        try_json_to_cypher_value(&serde_json::json!({
            "__type":"vector", "coord":"FLOAT32", "dim":1, "values":[0.1]
        }))
        .unwrap_err()
        .path,
        "$.values[0]"
    );
}

#[test]
fn persistence_encoder_rejects_non_finite_and_graph_entities_at_nested_paths() {
    let bad = [
        (CypherValue::Float(f64::NAN), "$"),
        (
            CypherValue::Point(PointValue {
                srid: 4326,
                x: 1.0,
                y: f64::INFINITY,
                z: None,
            }),
            "$.y",
        ),
        (
            CypherValue::Point(PointValue {
                srid: 4979,
                x: 1.0,
                y: 2.0,
                z: Some(f64::NAN),
            }),
            "$.z",
        ),
        (
            CypherValue::Geometry(GeometryValue::MultiPolygon {
                polygons: vec![vec![vec![[1.0, f64::NEG_INFINITY]]]],
                srid: 7203,
            }),
            "$.coordinates[0][0][0][1]",
        ),
        (
            CypherValue::Geometry(GeometryValue::GeometryCollection {
                geometries: vec![GeometryValue::LineString {
                    coordinates: vec![[f64::NAN, 2.0]],
                    srid: 7203,
                }],
                srid: 7203,
            }),
            "$.geometries[0].coordinates[0][0]",
        ),
        (
            CypherValue::Node {
                id: 1,
                labels: vec![],
                properties: IndexMap::new(),
            },
            "$",
        ),
        (
            CypherValue::Relationship {
                id: 1,
                start_id: 1,
                end_id: 2,
                rel_type: "R".into(),
                properties: IndexMap::new(),
            },
            "$",
        ),
        (
            CypherValue::Path {
                nodes: vec![],
                relationships: vec![],
            },
            "$",
        ),
    ];
    for (value, path) in bad {
        assert_eq!(
            cypher_value_to_json(&value).unwrap_err().path,
            path,
            "{value:?}"
        );
        assert!(serde_json::to_value(&value).is_err(), "{value:?}");
        assert!(serde_json::to_string(&value).is_err(), "{value:?}");
    }
    let nested = CypherValue::Map(IndexMap::from([(
        "payload".into(),
        CypherValue::List(vec![CypherValue::Float(f64::NAN)]),
    )]));
    assert_eq!(
        cypher_value_to_json(&nested).unwrap_err().path,
        "$.payload[0]"
    );
    assert_eq!(
        props_to_json(&IndexMap::from([("bad".into(), nested)]))
            .unwrap_err()
            .path,
        "$.bad.payload[0]"
    );
}

// The `CypherValue::vector` constructor-invariant rejections (ADR-0706,
// ADR-0736) live beside the invariant in `vector/coords.rs`.
