//! The `float16-coordinate-types` preview gate, ENABLED side (ADR-0371):
//! with the feature enabled the FLOAT16/BFLOAT16 vector coordinate types
//! work in the `vector()` constructor and in `VECTOR<…>` type
//! expressions, and stay distinct coordinate kinds. The scope is hidden
//! (ADR-0756): no preview source can name it, so this suite opts in
//! through the shared typed fixture, once per connection — sharing this
//! binary's process is safe: the closed side
//! (`float16_coordinate_types_closed.rs`) shares it, and no file in this binary sets
//! `RELATE_PREVIEW`.

use crate::common;

use relate::Value;

use relate::PreviewFeature;

#[test]
fn float16_and_bfloat16_vector_coordinate_kinds_are_distinct() {
    let mut c = common::fixtures::gated_connection(&[PreviewFeature::Float16CoordinateTypes]);
    let r = c
        .query(
            "RETURN VECTOR([1, 2, 3], 3, FLOAT16) IS :: VECTOR<FLOAT16>(3) AS a, \
             VECTOR([1, 2, 3], 3, FLOAT16) IS :: VECTOR<BFLOAT16> AS b, \
             VECTOR([257], 1, BFLOAT16) IS :: VECTOR<BFLOAT16>(1) AS d",
        )
        .unwrap();
    let [row] = &r.rows[..] else {
        panic!("expected one row, got {:?}", r.rows)
    };
    assert_eq!(
        row.as_slice(),
        [Value::Bool(true), Value::Bool(false), Value::Bool(true)]
    );
}

#[test]
fn bfloat16_orders_before_float16() {
    // CIP-200's coordinate-type order is BFLOAT16 < FLOAT16 (Neo4j's
    // `CypherTypeOrder`); VectorValueAcceptance's "Ordering of Vectors
    // amongst other types" pins the same relative order.
    let mut c = common::fixtures::gated_connection(&[PreviewFeature::Float16CoordinateTypes]);
    let r = c
        .query(
            "UNWIND [VECTOR([1.0, 2.0, 1.0, 4.0, 5.0], 5, FLOAT16), \
             VECTOR([1.0, 2.0, 1.0, 4.0, 5.0], 5, BFLOAT16)] AS x \
             RETURN x ORDER BY x",
        )
        .unwrap();
    let kinds: Vec<_> = r
        .rows
        .iter()
        .map(|row| match &row[0] {
            Value::Vector { coord, .. } => *coord,
            other => panic!("expected a vector, got {other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        [
            relate_core::VectorCoordKind::BFloat16,
            relate_core::VectorCoordKind::Float16
        ]
    );
}

#[test]
fn float16_coordinate_types_work_in_declared_property_types() {
    let mut c = common::fixtures::gated_connection(&[PreviewFeature::Float16CoordinateTypes]);
    c.query("CREATE CONSTRAINT v FOR (n:V) REQUIRE n.embedding IS :: VECTOR<FLOAT16>(3)")
        .expect("a FLOAT16-typed property constraint lowers behind the gate");
}

#[test]
fn float32_coordinates_need_no_opt_in() {
    // The gate covers only FLOAT16/BFLOAT16; the other coordinate kinds
    // stay on the dialect floor.
    // Ungated: the claim is about the dialect floor, so the fixture must
    // be the floor (a gated connection would admit it either way).
    let mut c = common::fixtures::connection();
    let r = c.query("RETURN VECTOR([1], 1, FLOAT32) AS v").unwrap();
    assert!(matches!(r.rows[0][0], Value::Vector { .. }));
}
