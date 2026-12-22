//! The wire module's unit tests: the envelope golden table, the dialect
//! gate, the folded census, and the row body builder — beside the code
//! they pin, as `http/tests.rs` sits beside the client.

use super::*;
use relate_model::VectorCoords;
use std::collections::BTreeMap;

/// Decode one encoded envelope through the shared seam, panicking with
/// the envelope — the one decode spelling this module's tests read
/// through (the decoder has one home, ADR-0743, so its test seam does
/// too).
fn decoded(encoded: &serde_json::Value) -> Value {
    relate::typed_response_value(encoded).unwrap_or_else(|e| panic!("{encoded:?}: {e}"))
}

/// Encode through the seam — the labelled panic, returning the whole
/// pair (envelope + gated dialect) so every row, envelope-asserting or
/// dialect-asserting, reads through the one spelling.
fn encoded(value: &Value) -> (serde_json::Value, TypedRequestVersion) {
    encode_value(value).unwrap_or_else(|e| panic!("encoding failed: {e}"))
}

/// The module's one decode-compare seam: decode through [`decoded`],
/// compare with a plain `assert!` — `assert_eq!` Debug-formats its
/// operands, and a formatted UUID reads as logged sensitive data to
/// code scanning, so the engine value is never formatted into a
/// message; the encoded envelope carries the identification. The
/// no-Debug rule lives here, once.
fn assert_decodes_to(encoded: &serde_json::Value, value: &Value) {
    assert!(decoded(encoded) == *value, "via {encoded}");
}

fn round_trips(value: Value) {
    let (encoded, _) = encoded(&value);
    assert_decodes_to(&encoded, &value);
}

fn temporal(kind: &str, iso: &str) -> relate::Temporal {
    relate_core::temporal::parse_iso(kind, iso).unwrap()
}

fn vector(kind: relate_core::VectorCoordKind, values: &[Value]) -> Value {
    Value::vector(
        kind,
        relate_core::pack_decoded_values(kind, values).unwrap(),
    )
}

/// Every encodable value round-trips through the pull decoder: push's
/// parameter envelopes are the exact inverse of ADR-0181's tag table.
#[test]
fn every_encodable_value_round_trips_through_the_decoder() {
    round_trips(Value::Null);
    round_trips(Value::Bool(true));
    round_trips(Value::Int(-42));
    round_trips(Value::Float(3.5));
    round_trips(Value::Float(1e300));
    round_trips(Value::String("hello".into()));
    round_trips(Value::List(
        vec![Value::Int(1), Value::String("x".into())].into(),
    ));
    let mut map = BTreeMap::new();
    map.insert("a".to_string(), Value::Bool(false));
    map.insert("b".to_string(), Value::Float(1.5));
    round_trips(Value::map(map));
    for iso in [
        ("date", "2024-05-06"),
        ("localtime", "12:34:56"),
        ("time", "12:34:56+01:00"),
        ("localdatetime", "2024-05-06T12:34:56"),
        ("datetime", "2024-05-06T12:34:56+01:00"),
        ("datetime", "2026-01-15T12:34:56[Europe/Berlin]"),
        ("duration", "P1Y2M3DT4H5M6.5S"),
    ] {
        round_trips(Value::temporal(temporal(iso.0, iso.1)));
    }
    round_trips(Value::point(PointValue::cartesian_2d(1.0, 2.5)));
    round_trips(Value::point(PointValue::cartesian_3d(1.0, 2.5, -3.0)));
    round_trips(Value::Uuid(0x1234u128));
}

/// The dialect the encoder gates, per tag: only UUID (v1.2, added in
/// Neo4j 2026.07) and VECTOR (v1.1, 2025.11) raise a value above the
/// base dialect, so a batch of base types reaches servers that reject
/// newer versions (Neo4j 2026.04 answers HTTP 415 to v1.2). The row
/// labels are static strings: a failing row is named without
/// formatting the value itself.
#[test]
fn the_encoder_gates_each_tags_dialect() {
    for (label, value, expected) in [
        ("Null", Value::Null, TypedRequestVersion::V1_0),
        ("Boolean", Value::Bool(true), TypedRequestVersion::V1_0),
        ("Integer", Value::Int(-42), TypedRequestVersion::V1_0),
        ("Float", Value::Float(3.5), TypedRequestVersion::V1_0),
        (
            "String",
            Value::String("hello".into()),
            TypedRequestVersion::V1_0,
        ),
        (
            "Temporal",
            Value::temporal(temporal("date", "2024-05-06")),
            TypedRequestVersion::V1_0,
        ),
        (
            "Point",
            Value::point(PointValue::cartesian_2d(1.0, 2.5)),
            TypedRequestVersion::V1_0,
        ),
        (
            "Vector",
            vector(relate_core::VectorCoordKind::Float32, &[Value::Float(1.0)]),
            TypedRequestVersion::V1_1,
        ),
        ("Uuid", Value::Uuid(0x1234u128), TypedRequestVersion::V1_2),
    ] {
        let (_, version) = encoded(&value);
        assert_eq!(version, expected, "{label}");
    }
}

/// Containers carry their elements' requirement: a `LIST<UUID>` or a
/// map holding a VECTOR raises the whole batch's dialect, the max
/// wins when both are present, and an empty container stays at the
/// base dialect.
#[test]
fn containers_carry_their_elements_dialect() {
    let uuid = Value::Uuid(0x1234u128);
    let vector = vector(relate_core::VectorCoordKind::Float64, &[Value::Float(1.0)]);
    let dialect = |value: &Value| encode_value(value).unwrap().1;
    assert_eq!(
        dialect(&Value::List(vec![Value::Int(1), uuid.clone()].into())),
        TypedRequestVersion::V1_2
    );
    assert_eq!(
        dialect(&Value::List(vec![Value::Int(1), vector.clone()].into())),
        TypedRequestVersion::V1_1
    );
    let mut mixed = BTreeMap::new();
    mixed.insert("v".to_string(), vector);
    mixed.insert("u".to_string(), uuid);
    assert_eq!(dialect(&Value::map(mixed)), TypedRequestVersion::V1_2);
    assert_eq!(
        dialect(&Value::List(vec![].into())),
        TypedRequestVersion::V1_0
    );
}

/// The per-version records compose the request media types and the
/// 415 hints — the facts the integration scenarios' error assertions
/// ride on, pinned here without a live server.
#[test]
fn the_dialect_records_compose_media_types_and_hints() {
    assert_eq!(TypedRequestVersion::V1_0.media_type(), TYPED_MEDIA_V1_0);
    assert_eq!(TypedRequestVersion::V1_1.media_type(), TYPED_MEDIA_V1_1);
    assert_eq!(TypedRequestVersion::V1_2.media_type(), TYPED_MEDIA_V1_2);
    let v1_0 = TypedRequestVersion::V1_0.rejection_hint();
    assert!(v1_0.contains("accepts no typed Query API requests"));
    let v1_1 = TypedRequestVersion::V1_1.rejection_hint();
    assert!(v1_1.contains("Vector values") && v1_1.contains("Neo4j 2025.11"));
    let v1_2 = TypedRequestVersion::V1_2.rejection_hint();
    assert!(v1_2.contains("UUID values") && v1_2.contains("Neo4j 2026.07"));
}

/// A row body carries exactly the maps its shape has: a keyed node
/// `key` + `props`, a created node `props`, a pair rel `start` + `end`
/// + `props`, a keyed rel all four.
#[test]
fn write_row_carries_the_maps_of_the_row_shape() {
    let map = |k: &str| BTreeMap::from([(k.to_string(), Value::Int(1))]);
    let fields = |row: PlanRow| -> Vec<String> {
        let (Json::Object(body), _) = write_row("e", &row).unwrap() else {
            panic!("a row body is an object");
        };
        let mut names: Vec<String> = body.keys().cloned().collect();
        names.sort();
        names
    };
    assert_eq!(
        fields(PlanRow::KeyedNode {
            key: map("k"),
            props: map("p"),
        }),
        ["key", "props"]
    );
    assert_eq!(fields(PlanRow::CreatedNode { props: map("p") }), ["props"]);
    assert_eq!(
        fields(PlanRow::PairRel {
            start: map("a"),
            end: map("b"),
            props: map("p"),
        }),
        ["end", "props", "start"]
    );
    assert_eq!(
        fields(PlanRow::KeyedRel {
            start: map("a"),
            end: map("b"),
            key: map("k"),
            props: map("p"),
        }),
        ["end", "key", "props", "start"]
    );
}

/// A row's typed request dialect is the max over exactly the maps it
/// encodes — every map of the shape, not just `props`: a rel whose
/// endpoint key is a UUID raises the batch even with base-type
/// properties, and a base-type row stays at v1.0 so it reaches
/// servers that reject newer typed-JSON versions (Neo4j 2026.04
/// answers HTTP 415 to v1.2).
#[test]
fn write_row_version_covers_every_map_of_the_shape() {
    let map = |k: &str| BTreeMap::from([(k.to_string(), Value::Int(1))]);
    let version = |row: PlanRow| write_row("e", &row).unwrap().1;
    // Base types only: the lowest dialect.
    assert_eq!(
        version(PlanRow::KeyedNode {
            key: map("k"),
            props: map("p"),
        }),
        TypedRequestVersion::V1_0
    );
    // A vector in the props: v1.1.
    let vector_props = BTreeMap::from([(
        "embedding".to_string(),
        vector(relate_core::VectorCoordKind::Float64, &[Value::Float(1.0)]),
    )]);
    assert_eq!(
        version(PlanRow::CreatedNode {
            props: vector_props.clone(),
        }),
        TypedRequestVersion::V1_1
    );
    // A UUID in an ENDPOINT key (not props): the whole row rides v1.2.
    let uuid_key = || {
        BTreeMap::from([(
            "id".to_string(),
            Value::Uuid(0x550e_8400_e29b_41d4_a716_4466_5544_0000),
        )])
    };
    assert_eq!(
        version(PlanRow::PairRel {
            start: uuid_key(),
            end: map("b"),
            props: map("p"),
        }),
        TypedRequestVersion::V1_2
    );
    // The max wins across maps: a keyed rel with a vector prop and a
    // UUID key needs v1.2.
    assert_eq!(
        version(PlanRow::KeyedRel {
            start: map("a"),
            end: map("b"),
            key: uuid_key(),
            props: vector_props,
        }),
        TypedRequestVersion::V1_2
    );
}

/// The non-finite float spellings the Query API accepts — `NaN`,
/// `Infinity`, `-Infinity` (a bare Rust `inf`/`-inf` answers HTTP 400,
/// verified against 2026.10) — pinned directly because NaN equality is
/// not a usable round-trip predicate. `str::parse::<f64>` accepts all
/// three, so the pull decoder round-trips them unchanged.
#[test]
fn nonfinite_floats_encode_to_the_query_api_spellings() {
    for (f, expected) in [
        (f64::NAN, "NaN"),
        (f64::INFINITY, "Infinity"),
        (f64::NEG_INFINITY, "-Infinity"),
    ] {
        let (encoded, _) = encoded(&Value::Float(f));
        assert_eq!(encoded["_value"], Json::String(expected.to_string()));
        let text = encoded["_value"].as_str().unwrap();
        // total_cmp: NaN compares equal to itself under the total order.
        assert_eq!(
            text.parse::<f64>().unwrap().total_cmp(&f),
            std::cmp::Ordering::Equal,
            "{expected}"
        );
    }
}

/// A VECTOR encodes as the ADR-0181 item 6 object — with the Query
/// API's closed `coordinatesType` vocabulary, one row per kind — and
/// decodes back with the declared coordinate kind. The encoder's
/// names are pinned against the canonical engine names deliberately:
/// `canonical_name()` spells `INTEGER8`/`INTEGER`/`FLOAT`, which the
/// server answers with 400 `Type INTEGER is not supported.` (verified
/// against 2026.10; only FLOAT32 agrees in both vocabularies).
#[test]
fn vector_coordinates_type_uses_the_query_api_vocabulary() {
    for (kind, coords, wire_name, wire_coords) in [
        (
            relate_core::VectorCoordKind::Int8,
            VectorCoords::from_int(vec![1, -5, 10]),
            "INT8",
            vec!["1", "-5", "10"],
        ),
        (
            relate_core::VectorCoordKind::Int16,
            VectorCoords::from_int(vec![1, 2]),
            "INT16",
            vec!["1", "2"],
        ),
        (
            relate_core::VectorCoordKind::Int32,
            VectorCoords::from_int(vec![1, 2]),
            "INT32",
            vec!["1", "2"],
        ),
        (
            relate_core::VectorCoordKind::Int64,
            VectorCoords::from_int(vec![1, 2, 3]),
            "INT64",
            vec!["1", "2", "3"],
        ),
        (
            relate_core::VectorCoordKind::Float32,
            VectorCoords::from_f32(vec![0.5, 1.5]),
            "FLOAT32",
            vec!["0.5", "1.5"],
        ),
        (
            relate_core::VectorCoordKind::Float64,
            VectorCoords::from_f64(vec![0.5, -1.25]),
            "FLOAT64",
            vec!["0.5", "-1.25"],
        ),
    ] {
        let value = Value::vector(kind, coords);
        let (encoded, _) = encoded(&value);
        assert_eq!(
            encoded,
            serde_json::json!({
                "$type": "Vector",
                "_value": {"coordinatesType": wire_name, "coordinates": wire_coords}
            }),
            "{kind:?}"
        );
        assert_decodes_to(&encoded, &value);
    }
}

/// One golden envelope per encodable kind, in the exact dialect the
/// Query API's typed request media type accepts (every spelling below
/// verified against neo4j 2026.10: the same bodies answer 202, and
/// each pre-fix divergence answered 400). This is the push side of
/// ADR-0181's tag table: a new kind or spelling change must update
/// this table and the server dialect together.
#[test]
fn every_kind_encodes_to_the_query_api_dialect() {
    let mut map = BTreeMap::new();
    map.insert("a".to_string(), Value::Bool(false));
    map.insert("b".to_string(), Value::Float(1.5));
    let table = [
        (
            Value::Null,
            serde_json::json!({"$type": "Null", "_value": null}),
        ),
        (
            Value::Bool(true),
            serde_json::json!({"$type": "Boolean", "_value": true}),
        ),
        (
            Value::Int(-42),
            serde_json::json!({"$type": "Integer", "_value": "-42"}),
        ),
        (
            Value::Float(3.5),
            serde_json::json!({"$type": "Float", "_value": "3.5"}),
        ),
        (
            Value::String("hello".into()),
            serde_json::json!({"$type": "String", "_value": "hello"}),
        ),
        (
            Value::List(vec![Value::Int(1), Value::String("x".into())].into()),
            serde_json::json!({"$type": "List", "_value": [
                {"$type": "Integer", "_value": "1"},
                {"$type": "String", "_value": "x"}
            ]}),
        ),
        (
            Value::map(map),
            serde_json::json!({"$type": "Map", "_value": {
                "a": {"$type": "Boolean", "_value": false},
                "b": {"$type": "Float", "_value": "1.5"}
            }}),
        ),
        (
            Value::temporal(temporal("date", "2024-05-06")),
            serde_json::json!({"$type": "Date", "_value": "2024-05-06"}),
        ),
        (
            Value::temporal(temporal("localtime", "12:34:56")),
            serde_json::json!({"$type": "LocalTime", "_value": "12:34:56"}),
        ),
        (
            Value::temporal(temporal("time", "12:34:56+01:00")),
            serde_json::json!({"$type": "Time", "_value": "12:34:56+01:00"}),
        ),
        (
            Value::temporal(temporal("localdatetime", "2024-05-06T12:34:56")),
            serde_json::json!({"$type": "LocalDateTime", "_value": "2024-05-06T12:34:56"}),
        ),
        (
            Value::temporal(temporal("datetime", "2024-05-06T12:34:56+01:00")),
            serde_json::json!({"$type": "OffsetDateTime", "_value": "2024-05-06T12:34:56+01:00"}),
        ),
        (
            Value::temporal(temporal("datetime", "2026-01-15T12:34:56[Europe/Berlin]")),
            serde_json::json!({"$type": "ZonedDateTime", "_value": "2026-01-15T12:34:56+01:00[Europe/Berlin]"}),
        ),
        (
            Value::temporal(temporal("duration", "P1Y2M3DT4H5M6.5S")),
            serde_json::json!({"$type": "Duration", "_value": "P1Y2M3DT4H5M6.5S"}),
        ),
        (
            Value::point(PointValue::cartesian_2d(1.2, 3.4)),
            serde_json::json!({"$type": "Point", "_value": "SRID=7203;POINT (1.2 3.4)"}),
        ),
        (
            Value::point(PointValue::cartesian_3d(1.0, 2.0, -3.0)),
            serde_json::json!({"$type": "Point", "_value": "SRID=9157;POINT Z (1.0 2.0 -3.0)"}),
        ),
        (
            Value::Uuid(0x1234u128),
            serde_json::json!({"$type": "UUID", "_value": "00000000-0000-0000-0000-000000001234"}),
        ),
        (
            Value::vector(
                relate_core::VectorCoordKind::Int8,
                VectorCoords::from_int(vec![1, -5, 10]),
            ),
            serde_json::json!({"$type": "Vector", "_value":
                    {"coordinatesType": "INT8", "coordinates": ["1", "-5", "10"]}}),
        ),
    ];
    for (value, expected) in table {
        // The expected envelope names the row (every golden row is
        // distinct), so a failure message never needs the engine
        // value's Debug — a Uuid formatted into a message reads as
        // cleartext logging of an identifier to code scanning.
        let (encoded, _) = encode_value(&value).unwrap_or_else(|e| panic!("{expected}: {e}"));
        assert_eq!(encoded, expected, "wrong envelope for {expected}");
    }
}

/// The wire tag always matches the payload's shape: a `Z` spelling
/// renders offset-only and travels as `OffsetDateTime` with the
/// offset-only `_value` that tag demands, mirroring the server's own
/// emission (its typed response for `RETURN datetime()` is
/// `OffsetDateTime …Z`; a `ZonedDateTime` envelope with an offset-only
/// `_value` answers HTTP 400 — verified against 2026.10, the REL8-2530
/// report), while a `[UTC]` zoned value keeps its named-zone id in the
/// rendering (`…Z[UTC]`) and travels as the `ZonedDateTime` that
/// bracketed payload demands. These are pinned as envelopes rather than
/// round-trips.
#[test]
fn zoned_datetime_envelopes_match_the_payload_shape() {
    let offset_only = Value::temporal(temporal("datetime", "2026-01-15T12:34:56Z"));
    let (envelope, _) = encoded(&offset_only);
    assert_eq!(
        envelope,
        serde_json::json!({"$type": "OffsetDateTime", "_value": "2026-01-15T12:34:56Z"}),
        "an offset-only spelling stays OffsetDateTime"
    );
    let utc_named = Value::temporal(temporal("datetime", "2026-01-15T12:34:56[UTC]"));
    let (envelope, _) = encoded(&utc_named);
    assert_eq!(
        envelope,
        serde_json::json!({"$type": "ZonedDateTime", "_value": "2026-01-15T12:34:56Z[UTC]"}),
        "a named zone id travels bracketed"
    );
}

/// The two half-precision vector kinds have no Query API
/// `coordinatesType`, and the server rejects a non-finite coordinate
/// outright (22NBG `Invalid vector coordinates`) — both fail loudly
/// here, never as a request.
#[test]
fn unrepresentable_vectors_fail_loudly() {
    for kind in [
        relate_core::VectorCoordKind::Float16,
        relate_core::VectorCoordKind::BFloat16,
    ] {
        let value = vector(kind, &[Value::Float(0.5)]);
        let err = encode_value(&value).unwrap_err().to_string();
        assert!(err.contains(kind.canonical_name()), "{err}");
        assert!(err.contains("coordinatesType"), "{err}");
    }
    // A non-finite coordinate is refused at the scalar seam too: the
    // constructors already reject it (VectorCoords::from_f64 panics on
    // `inf`), so this is fail-closed defense — a future constructor
    // change can never let one reach the request the server answers
    // 22NBG.
    for f in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let err = decimal_string(&Coord::F(f)).unwrap_err().to_string();
        assert!(err.contains("not finite"), "{err}");
    }
}

/// Values with no parameter representation fail loudly, never silently
/// as strings: elements in property position. A byte array encodes as a
/// `Base64` envelope (ADR-0915), the empty array included.
#[test]
fn unencodable_values_fail_loudly() {
    let db = relate::Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    let r = conn.query("CREATE (:P {name: 'x'}) RETURN 1").unwrap();
    drop(r);
    let node = conn.query("MATCH (n:P) RETURN n").unwrap().rows[0][0].clone();
    let err = encode_value(&node).unwrap_err().to_string();
    assert!(err.contains("property position"), "{err}");
    for (bytes, text) in [(vec![0u8, 255], "AP8="), (vec![], "")] {
        assert_eq!(
            encode_value(&Value::Bytes(bytes.into())).unwrap().0,
            serde_json::json!({"$type": "Base64", "_value": text})
        );
    }
}

/// Identifiers quote with backticks doubled; the empty name fails.
#[test]
fn identifiers_quote_with_backticks_doubled() {
    assert_eq!(quote_ident("Movie").unwrap(), "`Movie`");
    assert_eq!(quote_ident("weird label").unwrap(), "`weird label`");
    assert_eq!(quote_ident("with`tick").unwrap(), "`with``tick`");
    assert_eq!(quote_ident("n.name").unwrap(), "`n.name`");
    assert!(quote_ident("").is_err());
}

/// Property maps encode as one object of envelopes, and the failing
/// property's key is in the message.
#[test]
fn property_maps_carry_the_offending_key() {
    let mut props = BTreeMap::new();
    props.insert("ok".to_string(), Value::Int(1));
    // The property map is itself a Map envelope (every container in a
    // typed request body is).
    assert_eq!(
        encode_props(&props).unwrap().0,
        serde_json::json!({
            "$type": "Map",
            "_value": {"ok": {"$type": "Integer", "_value": "1"}}
        })
    );
    let db = relate::Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE (:P {name: 'x'})").unwrap();
    let node = conn.query("MATCH (n:P) RETURN n").unwrap().rows[0][0].clone();
    props.insert("blob".to_string(), node);
    let err = encode_props(&props).unwrap_err().to_string();
    assert!(err.contains("\"blob\""), "{err}");
    assert!(err.contains("property position"), "{err}");
}
