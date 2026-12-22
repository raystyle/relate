//! `coords.rs`'s unit tests, a child of it so they keep its private
//! items in scope.

use super::*;

#[test]
fn f32_family_round_trips_losslessly() {
    let coords = VectorCoords::from_f32(vec![0.25f32, -1.5, 3.0]);
    assert_eq!(coords.len(), 3);
    assert_eq!(coords.coord_f64(0), 0.25);
    assert_eq!(coords.coord_f64(1), -1.5);
    assert_eq!(coords.coord_f64(2), 3.0);
}

#[test]
fn int_family_reads_as_f64_like_the_value_walk_did() {
    let coords = VectorCoords::from_int(vec![7i64, -2]);
    assert_eq!(coords.coord_f64(0), 7.0);
    assert_eq!(coords.coord_f64(1), -2.0);
    assert_eq!(coords.coord_at(0).to_string(), "7");
}

#[test]
fn display_keeps_the_int_float_distinction() {
    let ints = VectorCoords::from_int(vec![5]);
    let floats = VectorCoords::from_f32(vec![5.0]);
    assert_eq!(ints.coord_at(0).to_string(), "5");
    assert_eq!(floats.coord_at(0).to_string(), "5.0");
}

#[test]
fn equality_is_the_numeric_policy_like_the_value_walk() {
    assert_eq!(
        VectorCoords::from_f32(vec![0.5f32, 1.0]),
        VectorCoords::from_f32(vec![0.5f32, 1.0])
    );
    // The `Int` family equals its float spelling — the elementwise
    // numeric rule, not a variant-strict comparison.
    assert_eq!(
        VectorCoords::from_int(vec![1]),
        VectorCoords::from_f64(vec![1.0])
    );
}

/// ADR-0772: under the no-declaration kind, an in-range value FLOAT16
/// cannot hold exactly is narrowed at the producer boundary and stored
/// rounded, so it reads back changed. The packing rule itself stays
/// exact, and the out-of-range / non-finite cases stay typed errors.
#[test]
fn the_default_stored_kind_rounds_in_range_inexact_values_before_packing() {
    let kind = DEFAULT_STORED_VECTOR_KIND;
    let narrowed = kind.coerce(0.1).expect("0.1 is in FLOAT16 range");
    assert_eq!(narrowed, Coord::F(0.0999755859375));
    let packed = VectorCoords::from_coords(kind, [narrowed].into_iter())
        .expect("the narrowed coordinate conforms");
    assert_eq!(packed.coord_f64(0), 0.0999755859375);
    // Only the producer boundary rounds: packing the raw value refuses it.
    assert!(VectorCoords::from_coords(kind, [Coord::F(0.1)].into_iter()).is_none());
    assert!(kind.coerce(65520.0).is_err());
    assert!(kind.coerce(f64::NAN).is_err());
}

#[test]
fn try_from_coords_names_the_first_violation_and_picks_the_kinds_family() {
    use crate::value::VectorCoordKind;
    // Each float kind packs into its own family; the empty vector too.
    for (kind, family) in [
        (VectorCoordKind::Float16, VectorFamily::F16),
        (VectorCoordKind::BFloat16, VectorFamily::Bf16),
        (VectorCoordKind::Float32, VectorFamily::F32),
        (VectorCoordKind::Float64, VectorFamily::F64),
        (VectorCoordKind::Int8, VectorFamily::I64),
    ] {
        let empty = VectorCoords::try_from_coords(kind, std::iter::empty()).unwrap();
        assert_eq!(empty.family(), family, "{kind:?}");
        assert!(empty.is_empty());
    }
    // The reason is the canonical per-coordinate message, first violation.
    let err = VectorCoords::try_from_coords(
        VectorCoordKind::Float16,
        [Coord::F(0.5), Coord::F(1.0 / 3.0), Coord::F(f64::NAN)].into_iter(),
    )
    .unwrap_err();
    assert_eq!(
        err,
        PackError::Coordinate {
            index: 1,
            reason: "coordinate 0.3333333333333333 loses precision in FLOAT16".to_owned()
        }
    );
    // A float under an integer kind and a family mix are refused.
    assert!(
        VectorCoords::try_from_coords(VectorCoordKind::Int8, [Coord::F(0.5)].into_iter()).is_err()
    );
    assert!(
        VectorCoords::try_from_coords(
            VectorCoordKind::Float64,
            [Coord::F(0.5), Coord::I(1)].into_iter()
        )
        .unwrap_err()
            == PackError::MixedFamilies
    );
}

// ADR-0706 moved the shape/variant/range validation this test used to
// exercise at the encoder into the canonical `CypherValue::vector`
// constructor: a malformed Vector can no longer be *constructed*, so
// nothing downstream re-checks it. The dim-mismatch shape is gone
// entirely (the constructor derives `dim`); the range/precision/family
// rejections are the constructor's invariant asserts, covered below. The
// typed user-input rejections live at the coercion boundaries — the
// serde decoder's fail-closed paths and `vector()`'s error classes.
#[test]
#[should_panic(expected = "out of INTEGER8 range")]
fn vector_constructor_rejects_a_width_overflow() {
    CypherValue::vector(VectorCoordKind::Int8, VectorCoords::from_int(vec![128]));
}

#[test]
#[should_panic(expected = "family does not match kind")]
fn vector_constructor_rejects_an_f32_buffer_under_a_half_width_kind() {
    // ADR-0736: a FLOAT16 vector holds the 16-bit family, so an `f32`
    // buffer — even an exactly representable one — is a family mismatch.
    CypherValue::vector(VectorCoordKind::Float16, VectorCoords::from_f32(vec![1.0]));
}

#[test]
#[should_panic(expected = "non-finite")]
fn vector_constructor_rejects_a_non_finite_half_width_pattern() {
    // The 16-bit pattern cannot spell an out-of-range finite value (the
    // coercion boundary refuses 1e5 for FLOAT16 as a typed error); the
    // pattern that could sneak in is infinity (0x7c00).
    CypherValue::vector(
        VectorCoordKind::Float16,
        VectorCoords::from_f16_bits(vec![0x7c00u16]),
    );
}

#[test]
#[should_panic(expected = "non-finite")]
fn vector_constructor_rejects_a_nan_float64_coordinate() {
    CypherValue::vector(
        VectorCoordKind::Float64,
        VectorCoords::from_f64(vec![f64::NAN]),
    );
}

#[test]
#[should_panic(expected = "family does not match kind")]
fn vector_constructor_rejects_a_family_kind_mismatch() {
    CypherValue::vector(VectorCoordKind::Int64, VectorCoords::from_f64(vec![1.0]));
}

/// Each family arm accepts a conforming buffer and rejects a non-finite or
/// out-of-range coordinate, asserting that arm's own failure class.
#[test]
fn invariant_violation_walks_every_family_arm() {
    for (kind, ok, bad, expected) in [
        (
            VectorCoordKind::Float32,
            VectorCoords::from_f32(vec![0.5, -1.5]),
            VectorCoords::from_f32(vec![0.5, f32::NAN]),
            "non-finite FLOAT32",
        ),
        (
            VectorCoordKind::Float64,
            VectorCoords::from_f64(vec![0.5, -1.5]),
            VectorCoords::from_f64(vec![0.5, f64::INFINITY]),
            "non-finite FLOAT",
        ),
        (
            VectorCoordKind::Float16,
            VectorCoords::from_f16_bits(vec![0x3c00u16, 0xc100]),
            VectorCoords::from_f16_bits(vec![0x3c00u16, 0x7c00]),
            "non-finite FLOAT16",
        ),
        (
            VectorCoordKind::BFloat16,
            VectorCoords::from_bf16_bits(vec![0x3f80u16, 0xc020]),
            VectorCoords::from_bf16_bits(vec![0x3f80u16, 0x7f80]),
            "non-finite BFLOAT16",
        ),
        (
            VectorCoordKind::Int8,
            VectorCoords::from_int(vec![-3, 127]),
            VectorCoords::from_int(vec![0, 128]),
            "out of INTEGER8 range",
        ),
    ] {
        assert!(ok.invariant_violation(kind).is_ok(), "{kind:?} ok");
        let err = bad.invariant_violation(kind).unwrap_err();
        assert!(err.contains(expected), "{kind:?}: {err}");
    }
    // The Int family stays legal under a float kind at full range.
    assert!(VectorCoords::from_int(vec![i64::MAX])
        .invariant_violation(VectorCoordKind::Float32)
        .is_ok());
}

/// ADR-0772: the no-declaration kind is FLOAT16, so a producer that packs
/// under it lands in the two-byte family and its `f16` durable tag,
/// widening back losslessly. The values are exact binary16, so the
/// widening is bit-exact; the full durable round trip is the sibling
/// `a_half_width_vector_round_trips_through_its_own_tag`.
#[test]
fn an_undeclared_vector_stores_half_width() {
    assert_eq!(DEFAULT_STORED_VECTOR_KIND, VectorCoordKind::Float16);
    let coords = VectorCoords::from_coords(
        DEFAULT_STORED_VECTOR_KIND,
        [Coord::F(0.5), Coord::F(-1.25), Coord::F(3.0)].into_iter(),
    )
    .expect("half-width-exact coordinates");
    assert_eq!(coords.family(), VectorFamily::F16);
    assert!(coords.is_half_width());
    assert_eq!(coords.byte_len(), 2 * 3);
    assert_eq!(coords.to_f64_vec(), vec![0.5, -1.25, 3.0]);
    assert_eq!(coords.to_durable().0, "f16");
    // The declared kind is untouched: an explicit FLOAT32 stays four bytes.
    let declared = VectorCoords::from_coords(
        VectorCoordKind::Float32,
        [Coord::F(0.5), Coord::F(-1.25), Coord::F(3.0)].into_iter(),
    )
    .expect("f32-exact coordinates");
    assert_eq!(declared.family(), VectorFamily::F32);
    assert_eq!(declared.byte_len(), 4 * 3);
}

/// ADR-0736 §3 / ADR-0772: a coordinate outside the FLOAT16 range fails
/// with the typed per-coordinate error, never a saturation to infinity.
#[test]
fn an_undeclared_vector_refuses_out_of_range_coordinates() {
    let err = VectorCoords::try_from_coords(
        DEFAULT_STORED_VECTOR_KIND,
        [Coord::F(0.5), Coord::F(70_000.0)].into_iter(),
    )
    .unwrap_err();
    assert_eq!(
        err,
        PackError::Coordinate {
            index: 1,
            reason: "coordinate 70000 loses precision in FLOAT16".to_owned()
        }
    );
}
