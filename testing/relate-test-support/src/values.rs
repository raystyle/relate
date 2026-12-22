//! Shared [`Value`] fixtures: the one constructor per value kind the
//! engine's test suites repeat.

use relate_core::{PointValue, Value};

/// A 2D `Value::Point` (no height) on the given SRID.
pub fn point(srid: i32, x: f64, y: f64) -> Value {
    Value::point(PointValue {
        srid,
        x,
        y,
        z: None,
    })
}

/// `base` wrapped in `depth` nested lists: the one spelling of the
/// wrap-in-N-lists loop the nesting-limit tests share.
pub fn wrapped_in_lists(base: Value, depth: usize) -> Value {
    let mut value = base;
    for _ in 0..depth {
        value = Value::List(vec![value].into());
    }
    value
}

/// Assert that `s` is a canonical lowercase hyphenated RFC 9562 version-4
/// UUID string (8-4-4-4-12 lowercase hex, version nibble `4`, variant bits
/// `10` / hex digit `8`–`b`) by round-tripping through the model crate's
/// strict parser, formatter, and bit-layout accessors. Returns the parsed
/// 128-bit value.
pub fn assert_uuid_v4_string(s: &str) -> u128 {
    let parsed = relate_model::uuid::uuid_parse(s).expect("UUID string must parse");
    assert_eq!(
        relate_model::uuid::uuid_hyphenated(parsed),
        s,
        "UUID string must be canonical lowercase 8-4-4-4-12 hex: {s}"
    );
    assert_eq!(
        relate_model::uuid::version(parsed),
        Some(relate_model::uuid::UuidVersion::V4),
        "UUID version nibble must be 4: {s}"
    );
    assert!(
        relate_model::uuid::is_rfc9562_variant(parsed),
        "UUID variant bits must be RFC 9562 (10): {s}"
    );
    parsed
}
