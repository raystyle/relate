//! ADR-0822: `vector()`'s coordinate kind is optional. An omitted kind is
//! the default stored kind (FLOAT16, ADR-0772), its coordinates round at
//! ingest, a declared kind is honored exactly, and a plain list write stays
//! a list.

use common::fixtures::connection;
use common::rows::{err_text, scalar_one};
use common::values::{default_kind_vector, params, string};

use crate::common;

/// The two-argument constructor stores a `VECTOR` of the default kind.
#[test]
fn the_two_argument_constructor_stores_the_default_kind() {
    let mut c = connection();
    assert_eq!(
        scalar_one(&mut c, "RETURN valueType(vector([0.1, 0.2], 2)) AS t"),
        string("VECTOR<FLOAT16 NOT NULL>(2) NOT NULL")
    );
    assert_eq!(
        scalar_one(&mut c, "RETURN vector([0.1, 0.2], 2) AS v"),
        default_kind_vector(&[0.1, 0.2])
    );
}

/// Each coordinate is narrowed to binary16 (nearest-even) at ingest: `0.1`
/// stores as `0.0999755859375`, which is neither the input nor the FLOAT32
/// value.
#[test]
fn the_omitted_kind_rounds_each_coordinate_at_ingest() {
    let mut c = connection();
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN vector([0.1], 1) = vector([0.0999755859375], 1) AS eq"
        ),
        relate::Value::Bool(true)
    );
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN vector([0.1], 1) = vector([0.1], 1, FLOAT32) AS eq"
        ),
        relate::Value::Bool(false)
    );
}

/// A declared kind is honored exactly.
#[test]
fn a_declared_kind_is_honored_exactly() {
    let mut c = connection();
    assert_eq!(
        scalar_one(&mut c, "RETURN valueType(vector([0.1], 1, FLOAT32)) AS t"),
        string("VECTOR<FLOAT32 NOT NULL>(1) NOT NULL")
    );
    assert_eq!(
        scalar_one(&mut c, "RETURN vector([0.1], 1, FLOAT32) AS v"),
        relate::Value::vector(
            relate_core::VectorCoordKind::Float32,
            relate_model::VectorCoords::from_f32(vec![0.1])
        )
    );
}

/// A non-finite coordinate is the typed non-finite rejection; a finite
/// coordinate outside binary16's range is the typed inexact-coordinate
/// rejection — never a saturation or a silent widening.
#[test]
fn the_omitted_kind_rejects_non_finite_and_out_of_range_coordinates() {
    let mut c = connection();
    let overflow = err_text(c.query("RETURN vector([70000.0], 1) AS v"));
    assert!(
        overflow.contains("InvalidVectorCoordinates"),
        "expected the typed inexact-coordinate rejection, got {overflow}"
    );
    let nan_param = params(&[(
        "p",
        relate::Value::List(vec![relate::Value::Float(f64::NAN)].into()),
    )]);
    let non_finite = err_text(c.query_with_params("RETURN vector($p, 1) AS v", nan_param));
    assert!(
        non_finite.contains("must be finite"),
        "expected the typed non-finite rejection, got {non_finite}"
    );
}

/// A plain list write is not inferred into a vector (ADR-0822 §3): the
/// stored property stays a `LIST<FLOAT>` and keeps list semantics.
#[test]
fn a_list_write_stays_a_list() {
    let mut c = connection();
    assert_eq!(
        scalar_one(
            &mut c,
            "CREATE (n:N {e: [0.1, 0.2]}) RETURN valueType(n.e) AS t"
        ),
        string("LIST<FLOAT NOT NULL> NOT NULL")
    );
    assert_eq!(
        scalar_one(
            &mut c,
            "CREATE (m:M {e: [0.1, 0.2]}) RETURN m.e = [0.1, 0.2] AS eq"
        ),
        relate::Value::Bool(true)
    );
}
