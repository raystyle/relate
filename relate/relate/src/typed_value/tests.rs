use serde_json::json;

use super::*;
use crate::Temporal;

/// The envelope the request fold's tests wrap payloads in.
fn tagged(tag: &str, value: Json) -> Json {
    json!({ "$type": tag, "_value": value })
}

/// The request fold through the table (typed_param_value over an
/// envelope), the shape the HTTP route's 400 assertions share.
fn request_tag(tag: &str, value: Json) -> Result<Value, TypedValueError> {
    typed_param_value(&tagged(tag, value))
}

/// The response fold through the table.
fn response_tag(tag: &str, value: Json) -> Result<Value, TypedValueError> {
    typed_response_value(&tagged(tag, value))
}

/// The tags both folds bind identically: the scalar table, one value
/// per tag family (the pull fixture pins the full vocabulary in
/// `relate-load`; these are the facade's own representative pins).
#[test]
fn the_table_binds_the_engine_value_each_tag_names() {
    assert_eq!(request_tag("Integer", json!("42")).unwrap(), Value::Int(42));
    assert_eq!(
        request_tag("Float", json!("1.5")).unwrap(),
        Value::Float(1.5)
    );
    assert_eq!(
        request_tag("Boolean", json!(true)).unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        request_tag("String", json!("x")).unwrap(),
        Value::String("x".into())
    );
    assert_eq!(request_tag("Null", json!(null)).unwrap(), Value::Null);
    // The fix's headline tags: temporals, UUID, and a Vector that
    // honors its coordinate kind (ADR-0743 item 3).
    let date = request_tag("Date", json!("2024-01-01")).unwrap();
    assert!(matches!(date, Value::Temporal(_)), "{date:?}");
    let duration = request_tag("Duration", json!("P14DT16H12M")).unwrap();
    assert!(matches!(duration, Value::Temporal(_)), "{duration:?}");
    let uuid = request_tag("UUID", json!("550e8400-e29b-41d4-a716-446655440000")).unwrap();
    assert!(matches!(uuid, Value::Uuid(_)), "{uuid:?}");
    let vector = request_tag(
        "Vector",
        json!({"coordinatesType": "INT8", "coordinates": ["1", "2"]}),
    )
    .unwrap();
    let Value::Vector { coord, .. } = &vector else {
        panic!("expected a vector, got {vector:?}");
    };
    assert_eq!(*coord, VectorCoordKind::Int8, "{vector:?}");
    // Both folds agree on every tag.
    for (tag, payload) in [
        ("Integer", json!("42")),
        ("Date", json!("2024-01-01")),
        ("UUID", json!("550e8400-e29b-41d4-a716-446655440000")),
        (
            "Vector",
            json!({"coordinatesType": "INT8", "coordinates": ["1", "2"]}),
        ),
    ] {
        assert_eq!(
            request_tag(tag, payload.clone()).unwrap(),
            response_tag(tag, payload).unwrap(),
            "{tag}"
        );
    }
}

/// A wire datetime whose zone id is a `GMT`/`UTC`-prefixed fixed-offset
/// spelling (`GMT+03:00` — the zone id a peer engine renders) decodes in
/// both folds: the typed-value codec is a value-decode seam, never the
/// Cypher literal's acceptance gate (`datetime('…[GMT+03:00]')` the
/// literal is rejected; the wire value is not). The decoded value keeps
/// its zone id and renders it back.
#[test]
fn a_prefixed_zone_wire_datetime_decodes_in_both_folds() {
    let payload = json!("2025-03-10T00:00:00+03:00[GMT+03:00]");
    for tag in ["ZonedDateTime", "OffsetDateTime"] {
        let decoded = request_tag(tag, payload.clone()).unwrap();
        let Value::Temporal(t) = &decoded else {
            panic!("expected a datetime for tag {tag}");
        };
        let Temporal::DateTime { offset, zone, .. } = &**t else {
            panic!("expected a datetime for tag {tag}");
        };
        assert_eq!(*offset, 10_800, "{tag}");
        assert_eq!(zone.as_deref(), Some("GMT+03:00"), "{tag}");
        assert_eq!(
            response_tag(tag, payload.clone()).unwrap(),
            decoded,
            "{tag}"
        );
    }
}

/// A non-finite Float is a real float under exactly the three
/// documented spellings (REL8-2033, ADR-0743 item 5) — never the
/// STRING a plain JSON fold would bind, and never a liberal alias.
#[test]
fn non_finite_floats_bind_only_under_their_three_spellings() {
    for (spelling, expected) in [
        ("NaN", f64::NAN),
        ("Infinity", f64::INFINITY),
        ("-Infinity", f64::NEG_INFINITY),
    ] {
        let decoded = request_tag("Float", json!(spelling)).unwrap();
        let Value::Float(f) = decoded else {
            panic!("{spelling}: expected a float, got {decoded:?}");
        };
        assert!(
            f == expected || (f.is_nan() && expected.is_nan()),
            "{spelling}: got {f}"
        );
    }
    for liberal in ["inf", "INF", "+Infinity", "1e999"] {
        let err = request_tag("Float", json!(liberal)).unwrap_err();
        assert!(
            matches!(err, TypedValueError::Malformed { ref tag, .. } if tag == "Float"),
            "{liberal}: {err:?}"
        );
    }
}

/// The payload shapes converge on ADR-0181 items 4–6: numeric payloads
/// are strings, a Point is the EWKT string, a Vector carries its
/// coordinatesType — a JSON number, the legacy `{coordinates, crs}`
/// Point object, or a Vector without its kind is malformed (and was a
/// silent lossy bind on the request side before ADR-0743).
#[test]
fn payload_shapes_outside_the_wire_contract_are_malformed() {
    for (tag, payload) in [
        ("Integer", json!(123)),
        ("Integer", json!("abc")),
        ("Integer", json!(null)),
        ("Float", json!(1.5)),
        ("Float", json!("abc")),
        ("String", json!(7)),
        (
            "Vector",
            json!({"coordinatesType": "FLOAT64", "coordinates": [1.0]}),
        ),
        ("Vector", json!({"coordinates": ["1.0"]})),
        (
            "Vector",
            json!({"coordinatesType": "NOPE", "coordinates": ["1.0"]}),
        ),
        // The wire's six names only: a wider `from_alias` spelling
        // (the `vector()` constructor's keyword vocabulary) and a kind
        // with no wire name are not wire payloads — the real server
        // answers them 400.
        (
            "Vector",
            json!({"coordinatesType": "INTEGER8", "coordinates": ["1"]}),
        ),
        (
            "Vector",
            json!({"coordinatesType": "FLOAT16", "coordinates": ["1.0"]}),
        ),
        (
            "Point",
            json!({"coordinates": [1.0, 2.0], "crs": {"srid": 7203}}),
        ),
        ("Point", json!(5)),
        ("Date", json!("not a date")),
        ("UUID", json!("not-a-uuid")),
        ("Null", json!("x")),
        ("Boolean", json!("true")),
        ("List", json!({"not": "an array"})),
        ("Map", json!(["not", "an object"])),
    ] {
        let err = request_tag(tag, payload.clone()).unwrap_err();
        assert!(
            matches!(&err, TypedValueError::Malformed { tag: t, .. } if t == tag),
            "{tag} {payload}: {err:?}"
        );
        // The response fold refuses the same shapes.
        assert!(
            response_tag(tag, payload).is_err(),
            "{tag}: the response fold accepted a malformed payload"
        );
    }
}

/// Graph entities, byte arrays, the server's own refusal marker, and
/// an unknown tag fail naming the tag under one spelling — the request
/// fold's 400 and the pull path's failure read the same.
#[test]
fn unrepresentable_tags_fail_naming_the_tag() {
    for tag in ["Node", "Relationship", "Path", "Unsupported", "Wat"] {
        let err = request_tag(tag, json!("payload")).unwrap_err();
        assert!(
            matches!(&err, TypedValueError::Unsupported { tag: t } if t == tag),
            "{tag}: {err:?}"
        );
        assert_eq!(
            err,
            response_tag(tag, json!("payload")).unwrap_err(),
            "{tag}"
        );
    }
}

/// A non-string `$type` on an otherwise exact envelope is an unusable
/// envelope — refused as `Untagged`, the one spelling both folds give
/// the same malformation (ADR-0743 item 2), never a silent user map.
#[test]
fn a_non_string_type_on_an_exact_envelope_is_unusable_in_both_folds() {
    let request = typed_param_value(&json!({"$type": 5, "_value": 1})).unwrap_err();
    let response = typed_response_value(&json!({"$type": 5, "_value": 1})).unwrap_err();
    assert!(matches!(request, TypedValueError::Untagged), "{request:?}");
    assert_eq!(request, response);
}

/// The request fold's positional policy (ADR-0425): plain values fold
/// plain beside envelopes, a user map stays a map, and containers
/// recurse — while the response fold requires an envelope at every
/// position.
#[test]
fn the_request_fold_tolerates_plain_values_the_response_fold_refuses() {
    // Plain leaves and mixed containers.
    assert_eq!(typed_param_value(&json!(5)).unwrap(), Value::Int(5));
    assert_eq!(
        typed_param_value(&json!([1, {"$type": "Integer", "_value": "2"}])).unwrap(),
        Value::List(vec![Value::Int(1), Value::Int(2)].into())
    );
    // The ambiguity rule: only exactly `{$type, _value}` is typed.
    let user_map =
        typed_param_value(&json!({"$type": "Integer", "_value": "10", "other": 1})).unwrap();
    let Value::Map(entries) = &user_map else {
        panic!("expected a map, got {user_map:?}");
    };
    assert_eq!(entries.len(), 3);
    // An envelope nested inside a user map still decodes.
    let nested =
        typed_param_value(&json!({"m": {"$type": "Date", "_value": "2024-01-01"}})).unwrap();
    let Value::Map(entries) = &nested else {
        panic!("expected a map, got {nested:?}");
    };
    assert!(matches!(entries["m"], Value::Temporal(_)));
    // A plain leaf that the plain fold refuses carries its error.
    let err = typed_param_value(&json!(u64::MAX)).unwrap_err();
    assert!(matches!(err, TypedValueError::Plain(_)), "{err:?}");
    // The response fold refuses every non-envelope position.
    for value in [json!("2015-03-26"), json!(42), json!(null), json!([1, 2])] {
        assert!(
            matches!(
                typed_response_value(&value).unwrap_err(),
                TypedValueError::Untagged
            ),
            "{value}"
        );
    }
    // A string `$type` without `_value` is malformed naming the tag.
    let err = typed_response_value(&json!({"$type": "Date"})).unwrap_err();
    assert!(
        matches!(err, TypedValueError::Malformed { ref tag, .. } if tag == "Date"),
        "{err:?}"
    );
}
