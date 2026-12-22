//! Vector value helpers: construction, arithmetic, norms, and distances.

use relate_core::{Error, ErrorKind, Result, Value, VectorCoordKind};
use relate_ir::VectorMetric;

use crate::vector_config::{vector_dimension, VECTOR_DIMENSIONS_MAX, VECTOR_DIMENSIONS_MIN};
use crate::vector_similarity::{value_coords, CandidateCoords};
use relate_model::{CoordError, VectorCoords, DEFAULT_STORED_VECTOR_KIND};

/// Why a list/VECTOR argument is not a valid vector. The faults stay
/// distinct because live Neo4j 2026.10.1 classes them differently: a null
/// or non-finite coordinate is an `ArgumentError`-class invalid vector, a
/// wrong-typed argument keeps the `TypeError` class.
enum CoordFault {
    NullCoordinate,
    NonFinite,
    NotNumeric,
}

/// The coordinate list as floats, in one pass over the canonical
/// [`value_coords`] accessor. The fault is reported as a typed
/// [`CoordFault`] rather than a bare `None`, so a caller never re-scans the
/// value to recover which class the rejection carries.
fn as_floats(v: &Value) -> std::result::Result<Vec<f64>, CoordFault> {
    let Some(coords) = value_coords(v) else {
        return Err(CoordFault::NotNumeric);
    };
    // A packed VECTOR (ADR-0706) is homogeneous and finite by
    // construction, so none of the fault classes can arise from it — its
    // coordinates widen in one pass. A plain list keeps the classified
    // walk: a null, a wrong type or a non-finite entry is live's
    // invalid-vector classification.
    match coords {
        CandidateCoords::Vector(packed) => Ok(packed.to_f64_vec()),
        CandidateCoords::List(values) => {
            let mut out = Vec::with_capacity(values.len());
            // A null anywhere wins over every other fault, and a
            // wrong-typed entry over a non-finite one, matching live's
            // invalid-vector classification.
            let (mut null, mut not_numeric, mut non_finite) = (false, false, false);
            for value in values {
                match value {
                    Value::Int(i) => out.push(*i as f64),
                    // A NaN or infinite coordinate is not a valid vector
                    // (live 2026.10.1: 22N38, the `ArgumentError` class).
                    Value::Float(f) => {
                        non_finite |= !f.is_finite();
                        out.push(*f);
                    }
                    Value::Null => null = true,
                    _ => not_numeric = true,
                }
            }
            let fault = if null {
                Some(CoordFault::NullCoordinate)
            } else if not_numeric {
                Some(CoordFault::NotNumeric)
            } else if non_finite {
                Some(CoordFault::NonFinite)
            } else {
                None
            };
            match fault {
                Some(fault) => Err(fault),
                None => Ok(out),
            }
        }
    }
}

/// The `vector()` coordinate source: a borrowed list (the common literal
/// path, never copied into a second buffer) or the floats a coordinate text
/// parsed to. Both answer the one question the construction asks, by index.
enum Coords<'a> {
    List(&'a [Value]),
    Parsed(Vec<f64>),
}

impl Coords<'_> {
    fn len(&self) -> usize {
        match self {
            Self::List(items) => items.len(),
            Self::Parsed(floats) => floats.len(),
        }
    }

    /// The `i`th coordinate as a number, `None` when a list entry is not one.
    fn number_at(&self, i: usize) -> Option<f64> {
        match self {
            Self::List(items) => items[i].as_number(),
            Self::Parsed(floats) => Some(floats[i]),
        }
    }
}

pub(crate) fn vector_construct(vals: &[Value]) -> Result<Value> {
    // The two-or-three-argument count is the registry row's contract,
    // enforced before any argument is evaluated (ADR-0822 §1).
    if vals.iter().any(Value::is_null) {
        return Ok(Value::Null);
    }
    // Both sources are read through [`Coords`]: a coordinate text parses
    // straight to floats, a list stays borrowed. A non-number is reported
    // only after the dimension checks below.
    let numbers = match &vals[0] {
        Value::List(items) => Coords::List(items),
        Value::String(s) => Coords::Parsed(
            VectorCoordKind::parse_coordinates(s)
                .ok_or_else(|| Error::ty("InvalidVectorCoordinates"))?,
        ),
        _ => return Err(Error::ty("vector() requires a numeric list")),
    };
    let dim = vals[1]
        .as_int()
        .ok_or_else(|| Error::ty("vector() dimension must be an integer"))?;
    // Live Neo4j 2026.10.1 splits the two dimension faults: a dimension
    // outside the vector bound is the ArgumentError class (22N38), an
    // in-bound dimension that disagrees with the coordinate count is the
    // TypeError class (22G03).
    let Some(dimension) = vector_dimension(dim) else {
        return Err(Error::argument_value_kind(
            ErrorKind::NumberOutOfRange,
            format!(
                "vector() dimension is outside the range {VECTOR_DIMENSIONS_MIN} to \
                 {VECTOR_DIMENSIONS_MAX}"
            ),
        ));
    };
    if dimension != numbers.len() {
        return Err(Error::ty("vector() dimension does not match list"));
    }
    // An omitted kind is the stored default (ADR-0822 §1, ADR-0772 §1), so
    // a two-argument construction is a FLOAT16 vector whose coordinates
    // round at ingest through the same `coerce` a declared kind uses. A
    // declared kind is honored exactly.
    let coord = match vals.get(2) {
        Some(kind) => {
            let coord_name = kind
                .as_string()
                .ok_or_else(|| Error::ty("vector() coordinate type must be a keyword"))?
                .to_ascii_uppercase();
            VectorCoordKind::from_alias(&coord_name)
                .ok_or_else(|| Error::ty("unknown vector coordinate type"))?
        }
        None => DEFAULT_STORED_VECTOR_KIND,
    };
    let ns = (0..numbers.len())
        .map(|i| {
            numbers
                .number_at(i)
                .ok_or_else(|| Error::ty("vector() coordinates must be numbers"))
        })
        .collect::<Result<Vec<f64>>>()?;
    // The producer loop is the model's one coerce-then-pack spelling
    // (ADR-0706): `coerce_f64s` owns the per-kind value rules and the
    // family selection, so this boundary keeps only the per-reason message.
    let coords = VectorCoords::coerce_f64s(coord, ns).map_err(|(_, reason)| match reason {
        CoordError::NonFinite => Error::ty("vector() coordinates must be finite numbers"),
        CoordError::Overflow => Error::ty("Overflow"),
        CoordError::Inexact => Error::ty("InvalidVectorCoordinates"),
    })?;
    Ok(Value::vector(coord, coords))
}

pub(crate) fn vector_dimension_count(vals: &[Value]) -> Result<Value> {
    Ok(match plain_vector(vals.first().unwrap_or(&Value::Null))? {
        Some(xs) => Value::Int(xs.len() as i64),
        None => Value::Null,
    })
}

pub(crate) fn plain_vector(value: &Value) -> Result<Option<Vec<f64>>> {
    match value {
        Value::Null => Ok(None),
        // A stored vector's coordinates are numeric by construction; a
        // fault is the same classed rejection a similarity call raises,
        // never a silent NULL.
        Value::Vector { .. } => as_floats(value).map(Some).map_err(|fault| match fault {
            CoordFault::NotNumeric => Error::invalid_argument_type("expected a VECTOR"),
            CoordFault::NullCoordinate | CoordFault::NonFinite => {
                invalid_vector("not a valid vector")
            }
        }),
        _ => Err(Error::invalid_argument_type("expected a VECTOR")),
    }
}

#[expect(
    clippy::redundant_type_annotations,
    reason = "annotation kept for readers"
)]
pub(crate) fn vector_metric(a: &[f64], b: &[f64], metric: VectorMetric) -> Result<f64> {
    let round = |v: f64| v as f32 as f64;
    Ok(match metric {
        VectorMetric::Euclidean => round(
            a.iter()
                .zip(b)
                .map(|(x, y)| (x - y).powi(2))
                .sum::<f64>()
                .sqrt(),
        ),
        VectorMetric::EuclideanSquared => {
            round(a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum())
        }
        VectorMetric::Manhattan => round(a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum()),
        VectorMetric::Cosine => {
            let dot: f64 = a.iter().zip(b).map(|(x, y)| x * y).sum();
            let na: f64 = a.iter().map(|x| x * x).sum::<f64>().sqrt();
            let nb: f64 = b.iter().map(|x| x * x).sum::<f64>().sqrt();
            round(1.0 - round(dot / (na * nb)))
        }
        VectorMetric::Dot => round(-a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>()),
        VectorMetric::Hamming => a.iter().zip(b).filter(|(x, y)| x != y).count() as f64,
    })
}

pub(crate) fn vector_distance_metric(vals: &[Value; 2], metric: VectorMetric) -> Result<Value> {
    // The two fixed operands are the form row's structural contract (it
    // strips the metric literal before calling here), so this target
    // carries no second user-facing arity error.
    match (plain_vector(&vals[0])?, plain_vector(&vals[1])?) {
        (None, _) | (_, None) => Ok(Value::Null),
        (Some(a), Some(b)) => {
            if a.len() != b.len() {
                return Err(dimension_mismatch());
            }
            Ok(Value::Float(vector_metric(&a, &b, metric)?))
        }
    }
}

pub(crate) fn vector_norm_metric(val: &Value, metric: VectorMetric) -> Result<Value> {
    // The single fixed operand is the form row's structural contract (see
    // [`vector_distance_metric`]).
    if !matches!(metric, VectorMetric::Euclidean | VectorMetric::Manhattan) {
        return Err(Error::syntax("UnknownDistanceMetric"));
    }
    match plain_vector(val)? {
        None => Ok(Value::Null),
        Some(a) => {
            let zero = vec![0.0; a.len()];
            Ok(Value::Float(vector_metric(&a, &zero, metric)?))
        }
    }
}

/// The `ArgumentError` class of a similarity/distance argument fault
/// (`InvalidArgumentValue`): live Neo4j 2026.10.1 reports an empty or
/// zero vector, a NaN or infinite coordinate, a null coordinate and a
/// dimension mismatch under 22N38, while a wrong-typed argument stays the
/// `TypeError` class.
fn invalid_vector(detail: &str) -> Error {
    Error::argument_value_kind(ErrorKind::InvalidArgumentValue, detail)
}

fn dimension_mismatch() -> Error {
    invalid_vector("vectors must have same dimensions")
}

/// The numeric coordinates of a similarity call's two arguments, or its
/// classed rejection: a null or non-finite coordinate is the
/// `ArgumentError`-class invalid vector, a wrong-typed argument keeps the
/// `TypeError` class. `wrong_type` is the caller's message for the latter.
fn similarity_coords(a: &Value, b: &Value, wrong_type: &str) -> Result<(Vec<f64>, Vec<f64>)> {
    match (as_floats(a), as_floats(b)) {
        (Ok(x), Ok(y)) => Ok((x, y)),
        (Err(CoordFault::NullCoordinate | CoordFault::NonFinite), _)
        | (_, Err(CoordFault::NullCoordinate | CoordFault::NonFinite)) => {
            Err(invalid_vector("not a valid vector"))
        }
        _ => Err(Error::ty(wrong_type)),
    }
}

#[expect(
    clippy::redundant_type_annotations,
    reason = "annotation kept for readers"
)]
pub(crate) fn vector_cosine(vals: &[Value]) -> Result<Value> {
    let (Some(a), Some(b)) = (vals.first(), vals.get(1)) else {
        return Err(Error::ty("vector.similarity.cosine needs two lists"));
    };
    if a.is_null() || b.is_null() {
        return Ok(Value::Null);
    }
    let (x, y) = similarity_coords(a, b, "vector.similarity.cosine needs numeric lists")?;
    if x.len() != y.len() || x.is_empty() {
        return Err(dimension_mismatch());
    }
    // A non-finite coordinate was already rejected as a `CoordFault`;
    // cosine keeps only its zero-vector rule: the one rejection of a vector
    // whose coordinates are all zero.
    if x.iter().all(|f| *f == 0.0) || y.iter().all(|f| *f == 0.0) {
        return Err(invalid_vector("not a valid vector"));
    }
    let dot: f64 = x.iter().zip(&y).map(|(a, b)| a * b).sum();
    let nx: f64 = x.iter().map(|a| a * a).sum::<f64>().sqrt();
    let ny: f64 = y.iter().map(|a| a * a).sum::<f64>().sqrt();
    // Not the zero-vector rule above (every such vector was rejected): a
    // nonzero vector whose squared coordinates underflow has a zero norm
    // and a defined similarity of zero.
    if nx == 0.0 || ny == 0.0 {
        return Ok(Value::Float(0.0));
    }
    let raw = (dot / (nx * ny)) as f32 as f64;
    Ok(Value::Float(((1.0 + raw) / 2.0) as f32 as f64))
}

pub(crate) fn vector_euclidean(vals: &[Value]) -> Result<Value> {
    let (Some(a), Some(b)) = (vals.first(), vals.get(1)) else {
        return Err(Error::ty("vector.similarity.euclidean needs two lists"));
    };
    if a.is_null() || b.is_null() {
        return Ok(Value::Null);
    }
    let (x, y) = similarity_coords(a, b, "vector.similarity.euclidean needs numeric lists")?;
    if x.len() != y.len() {
        return Err(dimension_mismatch());
    }
    if x.is_empty() {
        return Err(invalid_vector("not a valid vector"));
    }
    let d2: f64 = x.iter().zip(&y).map(|(a, b)| (a - b) * (a - b)).sum();
    Ok(Value::Float((1.0 / (1.0 + d2)) as f32 as f64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use relate_model::VectorCoords;

    fn list(xs: &[f64]) -> Value {
        Value::List(
            xs.iter()
                .map(|x| Value::Float(*x))
                .collect::<Vec<_>>()
                .into(),
        )
    }

    fn construct(items: Value, dim: i64, coord: &str) -> Result<Value> {
        vector_construct(&[items, Value::Int(dim), Value::String(coord.into())])
    }

    /// The two-argument form: the kind is omitted and resolves to the
    /// stored default (ADR-0822 §1).
    fn construct_default_kind(items: Value, dim: i64) -> Result<Value> {
        vector_construct(&[items, Value::Int(dim)])
    }

    #[test]
    fn omitted_kind_is_the_default_stored_kind_and_rounds_at_ingest() {
        let kind = relate_model::DEFAULT_STORED_VECTOR_KIND;
        assert_eq!(kind, VectorCoordKind::Float16);
        let rounded = kind.narrow_float(0.1).expect("0.1 is in range");
        // The rounding ADR-0772 §3 states: binary16 nearest-even.
        assert_eq!(rounded, 0.0999755859375);
        assert_eq!(
            construct_default_kind(list(&[0.1]), 1).unwrap(),
            Value::vector(
                kind,
                VectorCoords::from_coords(kind, [relate_model::Coord::F(rounded)].into_iter())
                    .expect("the coerced coordinate conforms")
            )
        );
    }

    #[test]
    fn omitted_kind_rejects_non_finite_and_out_of_range_coordinates() {
        assert!(construct_default_kind(list(&[f64::NAN]), 1).is_err());
        assert!(construct_default_kind(list(&[f64::INFINITY]), 1).is_err());
        // 70,000 is finite in f64 but overflows binary16's +-65504 range.
        assert!(construct_default_kind(list(&[70_000.0]), 1).is_err());
    }

    #[test]
    fn declared_kind_is_honored_exactly() {
        // A declared FLOAT32 keeps the exact f64-matching value where the
        // default half-width kind would round it.
        let v = construct(list(&[0.1]), 1, "FLOAT32").unwrap();
        assert_eq!(
            v,
            Value::vector(VectorCoordKind::Float32, VectorCoords::from_f32(vec![0.1]))
        );
        assert_ne!(v, construct_default_kind(list(&[0.1]), 1).unwrap());
    }

    #[test]
    fn integer_coord_coerces_nan_to_zero() {
        let v = construct(list(&[f64::NAN, 2.0]), 2, "INT8").unwrap();
        assert_eq!(
            v,
            Value::vector(VectorCoordKind::Int8, VectorCoords::from_int(vec![0, 2]))
        );
    }

    #[test]
    fn integer_coord_rejects_out_of_range_and_non_finite() {
        assert!(construct(list(&[128.0]), 1, "INT8").is_err());
        assert!(construct(list(&[f64::INFINITY]), 1, "INT64").is_err());
    }

    /// Live Neo4j 2026.10 truncates toward zero before the width test, so
    /// a fractional coordinate just inside a bound is the truncated
    /// integer, not an overflow; INT64's upper bound is `i64::MAX as f64`
    /// (2^63), so exactly 2^63 is in range and clamps to `i64::MAX`.
    #[test]
    fn integer_coord_truncates_toward_zero_within_the_kind_width() {
        let one = |coord: &str, n: f64| construct(list(&[n]), 1, coord);
        let int = |coord, value| Value::vector(coord, VectorCoords::from_int(vec![value]));
        assert_eq!(one("INT8", 127.9).unwrap(), int(VectorCoordKind::Int8, 127));
        assert_eq!(
            one("INT8", -128.9).unwrap(),
            int(VectorCoordKind::Int8, -128)
        );
        assert!(one("INT8", 128.0).is_err());
        assert!(one("INT8", -129.0).is_err());
        assert_eq!(
            one("INT64", 9_223_372_036_854_775_808.0).unwrap(),
            int(VectorCoordKind::Int64, i64::MAX)
        );
        assert!(one("INT64", 9.3e18).is_err());
        assert_eq!(
            one("INT64", -9_223_372_036_854_775_808.0).unwrap(),
            int(VectorCoordKind::Int64, i64::MIN)
        );
    }

    #[test]
    fn float32_coord_narrows_but_must_stay_finite() {
        let v = construct(list(&[1.5]), 1, "FLOAT32").unwrap();
        assert_eq!(
            v,
            Value::vector(VectorCoordKind::Float32, VectorCoords::from_f32(vec![1.5]))
        );
        // 1e300 is a finite f64 but overflows f32.
        assert!(construct(list(&[1e300]), 1, "FLOAT32").is_err());
        assert!(construct(list(&[f64::NAN]), 1, "FLOAT32").is_err());
    }

    #[test]
    fn float64_coord_requires_finite() {
        let v = construct(list(&[1e300]), 1, "FLOAT64").unwrap();
        assert_eq!(
            v,
            Value::vector(
                VectorCoordKind::Float64,
                VectorCoords::from_f64(vec![1e300])
            )
        );
        assert!(construct(list(&[f64::NAN]), 1, "FLOAT64").is_err());
        assert!(construct(list(&[f64::NEG_INFINITY]), 1, "FLOAT64").is_err());
    }

    /// Live Neo4j 2026.10.1 rejects an infinite coordinate as an invalid
    /// vector (22N38, the `ArgumentError` class) exactly like a NaN one.
    #[test]
    fn similarity_rejects_non_finite_coordinates() {
        let finite = list(&[1.0, 2.0]);
        for bad in [f64::INFINITY, f64::NEG_INFINITY] {
            let with_bad = Value::List(vec![Value::Float(bad), Value::Float(2.0)].into());
            for (name, f) in [
                (
                    "euclidean",
                    vector_euclidean as fn(&[Value]) -> Result<Value>,
                ),
                ("cosine", vector_cosine),
            ] {
                let err = f(&[finite.clone(), with_bad.clone()]).unwrap_err();
                assert!(
                    matches!(err, Error::ArgumentValue { .. }),
                    "{name} / {bad}: {err:?}"
                );
            }
        }
    }

    #[test]
    fn narrow_float_coords_round_and_overflow_loudly() {
        // FLOAT16: 10 mantissa bits, range +-65504.
        assert_eq!(
            construct(list(&[1.0, 0.1]), 2, "FLOAT16").unwrap(),
            Value::vector(
                VectorCoordKind::Float16,
                // 1.0 and 0.1 rounded to binary16 (0.0999755859375).
                VectorCoords::from_f16_bits(vec![0x3c00u16, 0x2e66]),
            )
        );
        assert!(construct(list(&[65520.0]), 1, "FLOAT16").is_err());
        // BFLOAT16: the top 16 bits of a binary32.
        assert_eq!(
            construct(list(&[257.0]), 1, "BFLOAT16").unwrap(),
            Value::vector(
                VectorCoordKind::BFloat16,
                VectorCoords::from_bf16_bits(vec![0x4380u16])
            )
        );
        assert!(construct(list(&[1e39]), 1, "BFLOAT16").is_err());
    }
}
