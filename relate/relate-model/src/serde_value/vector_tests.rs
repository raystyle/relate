//! Packed-vector storage-form tests (ADR-0735): the packed buffer
//! `props_to_json` writes, both spellings decoding equal, and the malformed
//! shapes — split from `serde_value/tests.rs` for the file-size rule.

use super::*;
use indexmap::IndexMap;

fn packed_vector(kind: &str, json_values: serde_json::Value) -> serde_json::Value {
    let element_form = serde_json::json!({
        "__type": "vector", "coord": kind,
        "dim": json_values.as_array().unwrap().len(), "values": json_values,
    });
    let decoded = try_json_to_cypher_value(&element_form).unwrap();
    let props = IndexMap::from([("v".to_owned(), decoded)]);
    props_to_json(&props).unwrap().remove("v").unwrap()
}

#[test]
fn storage_encoding_writes_the_packed_buffer_and_interchange_keeps_elements() {
    let element_form = serde_json::json!({
        "__type": "vector", "coord": "FLOAT32", "dim": 3, "values": [0.5, -1.25, 3.0],
    });
    let decoded = try_json_to_cypher_value(&element_form).unwrap();
    // Interchange (`cypher_value_to_json`, `Serialize`) keeps the element
    // list: it renders the value, it does not persist it.
    assert_eq!(cypher_value_to_json(&decoded).unwrap(), element_form);
    // Storage (`props_to_json`) writes the family-tagged packed buffer.
    let packed = packed_vector("FLOAT32", serde_json::json!([0.5, -1.25, 3.0]));
    assert_eq!(packed["fam"], "f32");
    assert_eq!(packed["dim"], 3);
    assert!(packed.get("values").is_none());
    // One decoder reads both forms to equal values.
    assert_eq!(try_json_to_cypher_value(&packed).unwrap(), decoded);
}

#[test]
fn packed_storage_form_preserves_every_family_exactly() {
    for (kind, values) in [
        ("FLOAT32", serde_json::json!([0.25, -8.5])),
        ("FLOAT", serde_json::json!([0.1, -2.5e300])),
        ("INTEGER8", serde_json::json!([-3, 0, 127])),
        // The Int family under a float kind at full i64 range.
        (
            "FLOAT32",
            serde_json::json!([9_007_199_254_740_993_i64, i64::MAX, i64::MIN]),
        ),
    ] {
        let packed = packed_vector(kind, values.clone());
        let element_form = serde_json::json!({
            "__type": "vector", "coord": kind,
            "dim": values.as_array().unwrap().len(), "values": values,
        });
        assert_eq!(
            try_json_to_cypher_value(&packed).unwrap(),
            try_json_to_cypher_value(&element_form).unwrap(),
            "{kind}"
        );
    }
}

#[test]
fn malformed_packed_vectors_are_decode_errors_naming_the_field() {
    let good = packed_vector("FLOAT32", serde_json::json!([1.5, 2.5]));
    let with = |key: &str, value: serde_json::Value| {
        let mut bad = good.clone();
        bad[key] = value;
        try_json_to_cypher_value(&bad).unwrap_err()
    };
    assert!(with("b", serde_json::json!("%%%"))
        .to_string()
        .contains("$.b"));
    assert!(with("dim", serde_json::json!(3))
        .to_string()
        .contains("$.dim"));
    let reserved = with("fam", serde_json::json!("e4m3")).to_string();
    assert!(
        reserved.contains("reserved") && reserved.contains("$.fam"),
        "{reserved}"
    );
    let unknown = with("fam", serde_json::json!("nope")).to_string();
    assert!(
        unknown.contains("unknown") && unknown.contains("$.fam"),
        "{unknown}"
    );
    assert!(with("b", serde_json::json!(7))
        .to_string()
        .contains("expected string"));
    // `values` and the packed buffer are exclusive.
    let mut both = good.clone();
    both["values"] = serde_json::json!([1.5, 2.5]);
    assert!(try_json_to_cypher_value(&both)
        .unwrap_err()
        .to_string()
        .contains("both values and a packed buffer"));
    // A family tag without its buffer is a missing field, not an empty vector.
    let mut no_b = good;
    no_b.as_object_mut().unwrap().remove("b");
    assert!(try_json_to_cypher_value(&no_b).is_err());
}
