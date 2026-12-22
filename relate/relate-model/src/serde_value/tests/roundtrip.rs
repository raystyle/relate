//! Round-trip pins: every value family crosses encode→decode intact,
//! with its exact tagged wire shape.

use super::*;

#[test]
#[allow(clippy::approx_constant)]
fn test_roundtrip_simple() {
    let values = vec![
        CypherValue::Null,
        CypherValue::Bool(true),
        CypherValue::Int(42),
        CypherValue::Float(3.14),
        CypherValue::Str("hello".into()),
    ];
    for val in values {
        let json = cypher_value_to_json(&val).unwrap();
        let back = try_json_to_cypher_value(&json).unwrap();
        assert_eq!(format!("{val:?}"), format!("{:?}", back));
    }
}

/// The `uuid` tag is V2-only (ADR-0747): the tag and marker 4 shipped
/// together, so a legacy file's `__type: "uuid"` object is user data and
/// decodes as the map it always was.
#[test]
fn the_uuid_tag_is_not_a_legacy_tag() {
    let json =
        serde_json::json!({"__type": "uuid", "value": "550e8400-e29b-41d4-a716-446655440000"});
    let legacy = try_json_to_cypher_value_legacy(&json).unwrap();
    assert_eq!(legacy.type_name(), "MAP");
    assert!(matches!(
        try_json_to_cypher_value_v2(&json).unwrap(),
        CypherValue::Uuid(_)
    ));
}

#[test]
fn uuid_roundtrips_under_its_durable_tag() {
    // ADR-0747: the durable tag is `__type: "uuid"` with the canonical
    // hyphenated text — the exact wire bytes pinned, not just the round
    // trip.
    let val = CypherValue::Uuid(0x550e8400_e29b_41d4_a716_446655440000);
    let json = cypher_value_to_json(&val).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"__type": "uuid", "value": "550e8400-e29b-41d4-a716-446655440000"})
    );
    let back = try_json_to_cypher_value(&json).unwrap();
    assert_eq!(back, val);
    // The strict parse: both hex cases decode, extras name the path.
    let upper =
        serde_json::json!({"__type": "uuid", "value": "550E8400-E29B-41D4-A716-446655440000"});
    assert_eq!(try_json_to_cypher_value(&upper).unwrap(), val);
    for bad in [
        "550e8400e29b41d4a716446655440000",
        "550e8400-e29b-41d4-a716-4466554400000",
        "",
    ] {
        let err = try_json_to_cypher_value(&serde_json::json!({
            "__type": "uuid", "value": bad
        }))
        .unwrap_err();
        assert!(err.to_string().contains("$.value"), "{err}");
    }
    // A uuid inside a property map and a list crosses at depth too.
    let props = IndexMap::from([
        ("u".into(), CypherValue::Uuid(1)),
        ("xs".into(), CypherValue::List(vec![CypherValue::Uuid(2)])),
    ]);
    let map = CypherValue::Map(props);
    let back = try_json_to_cypher_value(&cypher_value_to_json(&map).unwrap()).unwrap();
    assert_eq!(back, map);
}

#[test]
fn test_roundtrip_date() {
    let val = CypherValue::Date(NaiveDate::from_ymd_opt(2024, 3, 14).unwrap());
    let json = cypher_value_to_json(&val).unwrap();
    let back = try_json_to_cypher_value(&json).unwrap();
    assert_eq!(format!("{val:?}"), format!("{:?}", back));
}

#[test]
fn test_roundtrip_point() {
    let val = CypherValue::Point(PointValue::wgs84_2d(-73.98, 40.75));
    let json = cypher_value_to_json(&val).unwrap();
    let back = try_json_to_cypher_value(&json).unwrap();
    match &back {
        CypherValue::Point(p) => {
            assert_eq!(p.srid, 4326);
            assert!((p.x - (-73.98)).abs() < 1e-10);
        }
        _ => panic!("expected Point"),
    }
}

#[test]
fn test_roundtrip_geometry() {
    let val = CypherValue::Geometry(GeometryValue::Polygon {
        rings: vec![vec![
            [0.0, 0.0],
            [4.0, 0.0],
            [4.0, 3.0],
            [0.0, 3.0],
            [0.0, 0.0],
        ]],
        srid: 7203,
    });
    let json = cypher_value_to_json(&val).unwrap();
    let back = try_json_to_cypher_value(&json).unwrap();
    match &back {
        CypherValue::Geometry(GeometryValue::Polygon { rings, srid }) => {
            assert_eq!(*srid, 7203);
            assert_eq!(rings.len(), 1);
            assert_eq!(rings[0].len(), 5);
            assert!((rings[0][0][0] - 0.0).abs() < 1e-10);
            assert!((rings[0][1][0] - 4.0).abs() < 1e-10);
        }
        _ => panic!("expected Polygon geometry, got {back:?}"),
    }
}

#[test]
fn test_roundtrip_list_map() {
    let mut map = IndexMap::new();
    map.insert("key".into(), CypherValue::Int(1));
    let val = CypherValue::Map(map);
    let json = cypher_value_to_json(&val).unwrap();
    let back = try_json_to_cypher_value(&json).unwrap();
    match &back {
        CypherValue::Map(m) => {
            assert_eq!(m.get("key"), Some(&CypherValue::Int(1)));
        }
        _ => panic!("expected Map"),
    }
}

#[test]
fn datetime_near_local_range_limits_roundtrips_with_offset() {
    for (utc, seconds) in [
        (NaiveDateTime::MAX - Duration::hours(1), 3600),
        (NaiveDateTime::MIN + Duration::hours(1), -3600),
    ] {
        let offset = FixedOffset::east_opt(seconds).unwrap();
        let value = CypherValue::DateTime(offset.from_utc_datetime(&utc), None);
        let json = cypher_value_to_json(&value).unwrap();
        assert_eq!(try_json_to_cypher_value_v2(&json).unwrap(), value, "{json}");
        assert_eq!(
            serde_json::from_value::<CypherValue>(json.clone()).unwrap(),
            value
        );
        assert_eq!(serde_json::to_value(&value).unwrap(), json);
    }
}

#[test]
fn minute_aligned_time_and_datetime_keep_v2_shape_and_instant() {
    let time = NaiveTime::from_hms_nano_opt(12, 34, 56, 789_000_000).unwrap();
    let local = NaiveDate::from_ymd_opt(2024, 3, 14)
        .unwrap()
        .and_hms_nano_opt(12, 34, 56, 789_000_000)
        .unwrap();
    for (seconds, text) in [(9_000, "+02:30"), (-9_000, "-02:30"), (0, "+00:00")] {
        let offset = FixedOffset::east_opt(seconds).unwrap();
        let zoned_time = CypherValue::Time(time, Some(offset));
        let time_json = cypher_value_to_json(&zoned_time).unwrap();
        assert_eq!(
            time_json,
            serde_json::json!({"__type":"time", "value":"12:34:56.789", "offset":text})
        );
        assert_eq!(try_json_to_cypher_value_v2(&time_json).unwrap(), zoned_time);
        assert_eq!(serde_json::to_value(&zoned_time).unwrap(), time_json);

        let original = offset.from_local_datetime(&local).single().unwrap();
        for name in [None, Some("Europe/Stockholm".to_string())] {
            let datetime = CypherValue::DateTime(original, name.clone());
            let json = cypher_value_to_json(&datetime).unwrap();
            assert_eq!(json["__type"], "datetime");
            assert_eq!(json["value"], format!("2024-03-14T12:34:56.789{text}"));
            match &name {
                Some(name) => assert_eq!(json["timezone"], *name),
                None => assert!(json.get("timezone").is_none()),
            }
            let CypherValue::DateTime(decoded, decoded_name) =
                try_json_to_cypher_value_v2(&json).unwrap()
            else {
                panic!("expected DateTime")
            };
            assert_eq!(decoded.offset(), original.offset());
            assert_eq!(decoded.naive_local(), original.naive_local());
            assert_eq!(decoded.timestamp(), original.timestamp());
            assert_eq!(
                decoded.timestamp_subsec_nanos(),
                original.timestamp_subsec_nanos()
            );
            assert_eq!(decoded_name, name);
            assert_eq!(serde_json::to_value(&datetime).unwrap(), json);
        }
    }
    let unzoned = CypherValue::Time(time, None);
    let json = cypher_value_to_json(&unzoned).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"__type":"time", "value":"12:34:56.789"})
    );
    assert_eq!(try_json_to_cypher_value_v2(&json).unwrap(), unzoned);
}

#[test]
fn escaped_user_maps_round_trip_recursively() {
    let mut inner = IndexMap::new();
    inner.insert("__type".into(), CypherValue::Str("point".into()));
    inner.insert("x".into(), CypherValue::Int(1));
    let mut outer = IndexMap::new();
    outer.insert("lookalike".into(), CypherValue::Map(inner.clone()));
    outer.insert(
        "other".into(),
        CypherValue::List(vec![CypherValue::Map(inner.clone())]),
    );
    let json = cypher_value_to_json(&CypherValue::Map(inner.clone())).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"__type":"map","value":{"__type":"point","x":1}})
    );
    assert_eq!(
        try_json_to_cypher_value_v2(&json).unwrap(),
        CypherValue::Map(inner)
    );
    let json = cypher_value_to_json(&CypherValue::Map(outer.clone())).unwrap();
    assert_eq!(json["lookalike"]["__type"], "map");
    assert_eq!(json["other"][0]["__type"], "map");
    assert_eq!(
        serde_json::from_value::<CypherValue>(json).unwrap(),
        CypherValue::Map(outer)
    );
    let mut complex_key = IndexMap::new();
    complex_key.insert(
        "__type".into(),
        CypherValue::Date(NaiveDate::from_ymd_opt(2024, 3, 14).unwrap()),
    );
    let json = cypher_value_to_json(&CypherValue::Map(complex_key.clone())).unwrap();
    assert_eq!(json["value"]["__type"]["__type"], "date");
    assert_eq!(
        try_json_to_cypher_value(&json).unwrap(),
        CypherValue::Map(complex_key)
    );
}

#[test]
fn legacy_tags_and_unknown_maps_remain_readable() {
    let legacy = [
        serde_json::json!({"__type":"date","value":"2024-03-14"}),
        serde_json::json!({"__type":"time","value":"12:30:00","offset":"-00:30"}),
        serde_json::json!({"__type":"datetime","value":"2024-03-14T12:30:00+02:00","timezone":"Europe/Stockholm"}),
        serde_json::json!({"__type":"localdatetime","value":"2024-03-14T12:30:00"}),
        serde_json::json!({"__type":"duration","months":1,"days":2,"seconds":3,"nanoseconds":4}),
        serde_json::json!({"__type":"point","srid":4326,"x":1.0,"y":2.0}),
        serde_json::json!({"__type":"geometry","geometry_type":"GeometryCollection","srid":7203,"geometries":[{"__type":"geometry","geometry_type":"MultiPoint","srid":7203,"coordinates":[[1,2]]}]}),
        serde_json::json!({"__type":"vector","coord":"FLOAT32","dim":1,"values":[1.5]}),
    ];
    for json in legacy {
        let value = try_json_to_cypher_value_legacy(&json).unwrap();
        assert_eq!(try_json_to_cypher_value(&json).unwrap(), value);
        assert_eq!(
            try_json_to_cypher_value(&cypher_value_to_json(&value).unwrap()).unwrap(),
            value
        );
    }
    let historical_map = serde_json::json!({"__type":"map","value":{"x":1}});
    assert_eq!(
        try_json_to_cypher_value_legacy(&historical_map).unwrap(),
        CypherValue::Map(IndexMap::from([
            ("__type".into(), CypherValue::Str("map".into())),
            (
                "value".into(),
                CypherValue::Map(IndexMap::from([("x".into(), CypherValue::Int(1))]))
            )
        ]))
    );
    assert_eq!(
        try_json_to_cypher_value_v2(&historical_map).unwrap(),
        CypherValue::Map(IndexMap::from([("x".into(), CypherValue::Int(1))]))
    );
    let unknown = serde_json::json!({"__type":"future","payload":true});
    assert!(matches!(
        try_json_to_cypher_value(&unknown),
        Ok(CypherValue::Map(_))
    ));
    assert!(matches!(
        try_json_to_cypher_value(&serde_json::json!({"__type":7,"value":true})),
        Ok(CypherValue::Map(_))
    ));
    // Known tags fail in both versions rather than being coerced to maps.
    let malformed = serde_json::json!({"__type":"point","x":1});
    assert!(try_json_to_cypher_value(&malformed).is_err());
    assert!(try_json_to_cypher_value_legacy(&malformed).is_err());
}

#[test]
fn valid_geometry_and_vector_shapes_round_trip() {
    let geometries = [
        GeometryValue::LineString {
            coordinates: vec![[1.0, 2.0]],
            srid: 7203,
        },
        GeometryValue::Polygon {
            rings: vec![vec![[1.0, 2.0]]],
            srid: 7203,
        },
        GeometryValue::MultiPoint {
            points: vec![[1.0, 2.0]],
            srid: 7203,
        },
        GeometryValue::MultiLineString {
            lines: vec![vec![[1.0, 2.0]]],
            srid: 7203,
        },
        GeometryValue::MultiPolygon {
            polygons: vec![vec![vec![[1.0, 2.0]]]],
            srid: 7203,
        },
    ];
    for geometry in geometries {
        let value = CypherValue::Geometry(geometry);
        let json = cypher_value_to_json(&value).unwrap();
        assert_eq!(try_json_to_cypher_value_legacy(&json).unwrap(), value);
    }
    for (coord, item) in [
        (VectorCoordKind::Int8, CypherValue::Int(-128)),
        (VectorCoordKind::Int16, CypherValue::Int(32767)),
        (VectorCoordKind::Int32, CypherValue::Int(i32::MAX.into())),
        (VectorCoordKind::Int64, CypherValue::Int(i64::MAX)),
        (VectorCoordKind::Float32, CypherValue::Float(1.5)),
        (VectorCoordKind::Float64, CypherValue::Float(1.25)),
    ] {
        let coords = match (&item, coord) {
            (CypherValue::Int(n), _) => VectorCoords::from_int(vec![*n]),
            (CypherValue::Float(f), VectorCoordKind::Float64) => VectorCoords::from_f64(vec![*f]),
            (CypherValue::Float(f), _) => VectorCoords::from_f32(vec![*f as f32]),
            _ => unreachable!("the table holds one coordinate per kind"),
        };
        let value = CypherValue::vector(coord, coords);
        assert_eq!(
            try_json_to_cypher_value(&cypher_value_to_json(&value).unwrap()).unwrap(),
            value
        );
    }
}

#[test]
fn canonical_spatial_vector_and_escaped_map_json_shapes() {
    let point = CypherValue::Point(PointValue::cartesian_3d(1.5, -2.25, 3.0));
    assert_eq!(
        cypher_value_to_json(&point).unwrap(),
        serde_json::json!({
            "__type": "point", "srid": 9157, "x": 1.5, "y": -2.25, "z": 3.0,
        })
    );
    let geometry = CypherValue::Geometry(GeometryValue::GeometryCollection {
        geometries: vec![GeometryValue::LineString {
            coordinates: vec![[1.5, -2.25]],
            srid: 7203,
        }],
        srid: 7203,
    });
    assert_eq!(
        cypher_value_to_json(&geometry).unwrap(),
        serde_json::json!({
            "__type": "geometry", "geometry_type": "GeometryCollection", "srid": 7203,
            "geometries": [{"__type": "geometry", "geometry_type": "LineString",
                "srid": 7203, "coordinates": [[1.5, -2.25]]}],
        })
    );
    let vector = CypherValue::vector(
        VectorCoordKind::Float32,
        VectorCoords::from_f32(vec![-0.0f32, 1.5]),
    );
    let encoded = cypher_value_to_json(&vector).unwrap();
    assert_eq!(
        encoded,
        serde_json::json!({
            "__type": "vector", "coord": "FLOAT32", "dim": 2, "values": [-0.0, 1.5],
        })
    );
    assert_eq!(
        encoded["values"][0].as_f64().unwrap().to_bits(),
        (-0.0f64).to_bits()
    );

    let map = CypherValue::Map(IndexMap::from([
        ("__type".into(), CypherValue::Str("point".into())),
        ("nested".into(), geometry),
    ]));
    let encoded = cypher_value_to_json(&map).unwrap();
    assert_eq!(encoded["__type"], "map");
    assert_eq!(
        encoded["value"]["nested"]["geometry_type"],
        "GeometryCollection"
    );
    assert_eq!(try_json_to_cypher_value(&encoded).unwrap(), map);
}

#[test]
fn vector_float_kind_integer_coordinates_survive_the_durable_form() {
    // An integer coordinate under a float kind is
    // legal at full `i64` range and stays in the `Int` family, so the
    // durable form must carry it exactly — a width chosen by the kind (an
    // f32 buffer for FLOAT32) would corrupt it. Any compact encoding
    // selects its width by family, and this pin holds it to that.
    for exact in [9_007_199_254_740_993_i64, i64::MAX, i64::MIN] {
        let json = serde_json::json!({
            "__type": "vector", "coord": "FLOAT32", "dim": 1, "values": [exact],
        });
        let decoded = try_json_to_cypher_value(&json).unwrap();
        let reencoded = cypher_value_to_json(&decoded).unwrap();
        assert_eq!(reencoded["values"][0].as_i64(), Some(exact));
        assert_eq!(try_json_to_cypher_value(&reencoded).unwrap(), decoded);
    }
}
