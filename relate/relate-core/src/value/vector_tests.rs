//! Tagged-vector codec tests (ADR-0735): the packed buffer, the element-list
//! spelling every earlier store wrote, and the malformed shapes — split from
//! `value/tests.rs` for the file-size rule (the `point_tests.rs` convention).

use super::*;

#[test]
fn tagged_vector_is_the_packed_buffer_and_the_element_form_still_decodes() {
    use serde_json::json;
    let v = Value::vector(
        VectorCoordKind::Float32,
        VectorCoords::from_f32(vec![0.5f32, -1.25, 3.0]),
    );
    let text = serde_json::to_string(&v).unwrap();
    // Streamed bytes and the tree form are one encoding.
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&text).unwrap(),
        v.to_json_tagged()
    );
    let tree = v.to_json_tagged();
    assert_eq!(tree["fam"], "f32");
    assert_eq!(tree["dim"], 3);
    assert!(tree["v"].is_string());
    assert_eq!(Value::from_json_tagged(&tree).unwrap(), v);
    // The text is ~4/3 of the buffer plus a fixed frame, not 30+ bytes per
    // coordinate.
    let big = Value::vector(
        VectorCoordKind::Float32,
        VectorCoords::from_f32(vec![0.123_456_79f32; 384]),
    );
    let len = serde_json::to_string(&big).unwrap().len();
    assert!(len < 384 * 4 * 4 / 3 + 128, "{len}");
    // The element-list form every earlier store wrote decodes to an equal value.
    let old = json!({"t": "vector", "coord": "FLOAT32", "v": [
        {"t": "float", "v": 0.5}, {"t": "float", "v": -1.25}, {"t": "float", "v": 3.0},
    ]});
    assert_eq!(Value::from_json_tagged(&old).unwrap(), v);
}

#[test]
fn tagged_vector_int_family_under_a_float_kind_survives_at_full_range() {
    for n in [(1i64 << 53) + 1, i64::MAX, i64::MIN] {
        let v = Value::vector(VectorCoordKind::Float32, VectorCoords::from_int(vec![n]));
        let back = Value::from_json_tagged(&v.to_json_tagged()).unwrap();
        let Value::Vector { coords, .. } = back else {
            panic!("vector")
        };
        assert!(matches!(coords, VectorCoords::Int(ref xs) if xs[..] == [n]));
    }
}

#[test]
fn malformed_tagged_vectors_are_storage_errors() {
    use serde_json::json;
    let ok = |extra: serde_json::Value| {
        let mut o =
            json!({"t": "vector", "coord": "FLOAT32", "dim": 1, "fam": "f32", "v": "AAAAAA=="});
        for (k, v) in extra.as_object().unwrap() {
            o[k] = v.clone();
        }
        Value::from_json_tagged(&o)
    };
    assert!(ok(json!({})).is_ok());
    assert!(ok(json!({"v": "%%%"})).is_err()); // not base64
    assert!(ok(json!({"dim": 2})).is_err()); // dim mismatch
    assert!(ok(json!({"fam": "e5m2"})).is_err()); // reserved FP8
    assert!(ok(json!({"fam": "bogus"})).is_err());
    assert!(ok(json!({"v": "AAAA"})).is_err()); // truncated buffer
    assert!(ok(json!({"v": "AADAfw=="})).is_err()); // NaN bits are not a coordinate
    assert!(ok(json!({"v": 7})).is_err());
    let mut missing_fam = json!({"t": "vector", "coord": "FLOAT32", "dim": 1, "v": "AAAAAA=="});
    assert!(Value::from_json_tagged(&missing_fam).is_err());
    missing_fam["fam"] = json!("f32");
    missing_fam.as_object_mut().unwrap().remove("dim");
    assert!(Value::from_json_tagged(&missing_fam).is_err());
}

#[test]
fn a_half_width_tagged_vector_is_two_bytes_per_coordinate_and_round_trips() {
    // ADR-0736: FLOAT16 / BFLOAT16 write their own tag and 2 raw bytes per
    // coordinate, and read back into the same 2-byte family.
    for (kind, fam, coords) in [
        (
            VectorCoordKind::Float16,
            "f16",
            VectorCoords::from_f16_bits(vec![0x3c00u16, 0xc000, 0x7bff]),
        ),
        (
            VectorCoordKind::BFloat16,
            "bf16",
            VectorCoords::from_bf16_bits(vec![0x3f80u16, 0xc000, 0x4380]),
        ),
    ] {
        let v = Value::vector(kind, coords);
        let tree = v.to_json_tagged();
        assert_eq!(tree["fam"], fam);
        assert_eq!(tree["dim"], 3);
        // 6 bytes of payload -> 8 base64 characters.
        assert_eq!(tree["v"].as_str().unwrap().len(), 8);
        let back = Value::from_json_tagged(&tree).unwrap();
        assert_eq!(back, v);
        let Value::Vector { coords, .. } = back else {
            panic!("vector")
        };
        assert!(coords.is_half_width());
        assert_eq!(coords.byte_len(), 6);
    }
}

#[test]
fn a_store_written_with_an_f32_buffer_under_a_half_width_kind_still_reads() {
    use serde_json::json;
    // The tag table before the half-width families held FLOAT16 as `f32`:
    // 1.0 and -2.0 as little-endian binary32.
    let old = json!({"t": "vector", "coord": "FLOAT16", "dim": 2, "fam": "f32",
        "v": "AACAPwAAAMA="});
    let v = Value::from_json_tagged(&old).unwrap();
    let Value::Vector { coord, coords } = &v else {
        panic!("vector")
    };
    assert_eq!(*coord, VectorCoordKind::Float16);
    assert!(coords.is_half_width());
    assert_eq!(coords.to_f64_vec(), vec![1.0, -2.0]);
    // 1e5 is an f32 but outside FLOAT16: the legacy form cannot smuggle it in.
    let big = json!({"t": "vector", "coord": "FLOAT16", "dim": 1, "fam": "f32",
        "v": "AFDDRw=="});
    assert!(Value::from_json_tagged(&big).is_err());
}
