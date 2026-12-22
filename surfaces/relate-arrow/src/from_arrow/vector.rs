//! The Arrow vector decode: the legacy and kinded markers, the child-dtype
//! preflight, the packed coordinate collect, and the declared/undeclared kind
//! reconciliation (ADR-0706, ADR-0736, ADR-0772). Split out of `from_arrow`
//! so the parent stays an Arrow-family dispatch.

use arrow::array::Array;
use arrow_schema::{ArrowError, DataType};
use relate_model::{
    CoordError, CypherValue, VectorCoordKind, VectorCoords, DEFAULT_STORED_VECTOR_KIND,
};

use super::downcast_array;
use crate::record_batch::{VALUE_TYPE_VECTOR_V1, VALUE_TYPE_VECTOR_V1_KIND_PREFIX};

/// Whether `value_type` is a vector marker (legacy or kinded).
pub(super) fn is_vector_marker(value_type: &str) -> bool {
    value_type == VALUE_TYPE_VECTOR_V1 || value_type.starts_with(VALUE_TYPE_VECTOR_V1_KIND_PREFIX)
}

/// The coordinate kind a vector marker declares: `None` for the legacy
/// unkinded `vector-v1`, an error for an unknown kind name.
pub(super) fn vector_marker_kind(value_type: &str) -> Result<Option<VectorCoordKind>, ArrowError> {
    let Some(name) = value_type.strip_prefix(VALUE_TYPE_VECTOR_V1_KIND_PREFIX) else {
        return Ok(None);
    };
    VectorCoordKind::from_canonical_name(name)
        .map(Some)
        .ok_or_else(|| {
            ArrowError::ParseError(format!("unknown vector coordinate kind '{name}' in marker"))
        })
}

/// Preflight of a vector child dtype: it must be a supported coordinate
/// primitive, and when the marker declares a kind it must be that kind's
/// physical dtype (FLOAT16/BFLOAT16/FLOAT32 -> `Float32`).
pub(super) fn check_vector_child(
    declared: Option<VectorCoordKind>,
    child: &DataType,
) -> Result<(), ArrowError> {
    if !matches!(
        child,
        DataType::Int8
            | DataType::Int16
            | DataType::Int32
            | DataType::Int64
            | DataType::Float32
            | DataType::Float64
    ) {
        return Err(ArrowError::CastError(
            "unsupported vector coordinate type".into(),
        ));
    }
    if let Some(kind) = declared {
        let expected = match kind {
            VectorCoordKind::Int8 => DataType::Int8,
            VectorCoordKind::Int16 => DataType::Int16,
            VectorCoordKind::Int32 => DataType::Int32,
            VectorCoordKind::Int64 => DataType::Int64,
            VectorCoordKind::Float16 | VectorCoordKind::BFloat16 | VectorCoordKind::Float32 => {
                DataType::Float32
            }
            VectorCoordKind::Float64 => DataType::Float64,
        };
        if *child != expected {
            return Err(ArrowError::CastError(format!(
                "vector marker declares {} but the child dtype is {child:?}",
                kind.canonical_name()
            )));
        }
    }
    Ok(())
}

pub(super) fn fixed_size_list_to_vector(
    declared: Option<VectorCoordKind>,
    child_dt: &DataType,
    child: &dyn Array,
) -> Result<CypherValue, ArrowError> {
    if (0..child.len()).any(|i| child.is_null(i)) {
        return Err(ArrowError::ParseError("null vector coordinate".into()));
    }
    let dim = child.len();
    // The arrow child array is already the packed per-family form
    // (ADR-0706): one helper per Arrow primitive carries the collect, so
    // each dispatch arm is a line naming its kind.
    let (coord, coords) = match child_dt {
        DataType::Int8 => (
            VectorCoordKind::Int8,
            int_coords::<arrow_array::types::Int8Type>(child, dim)?,
        ),
        DataType::Int16 => (
            VectorCoordKind::Int16,
            int_coords::<arrow_array::types::Int16Type>(child, dim)?,
        ),
        DataType::Int32 => (
            VectorCoordKind::Int32,
            int_coords::<arrow_array::types::Int32Type>(child, dim)?,
        ),
        DataType::Int64 => (
            VectorCoordKind::Int64,
            int_coords::<arrow_array::types::Int64Type>(child, dim)?,
        ),
        DataType::Float32 => (
            VectorCoordKind::Float32,
            VectorCoords::from_f32(
                float_coords::<arrow_array::types::Float32Type>(child, dim)?
                    .into_iter()
                    .map(|v| v as f32)
                    .collect::<Vec<_>>(),
            ),
        ),
        DataType::Float64 => (
            VectorCoordKind::Float64,
            VectorCoords::from_f64(float_coords::<arrow_array::types::Float64Type>(child, dim)?),
        ),
        _ => {
            return Err(ArrowError::CastError(format!(
                "unsupported vector child type {child_dt:?}"
            )))
        }
    };
    let (coord, coords) = reconcile_declared_kind(declared, coord, coords)?;
    Ok(CypherValue::vector(coord, coords))
}

/// What reconcile does with the buffer the child dtype built — the one
/// stored-kind decision's answer, a behaviour rather than a provenance
/// (ADR-0736, ADR-0772).
enum Reconcile {
    /// Keep the child-built coordinates under this kind.
    Keep(VectorCoordKind),
    /// Pack exactly under this kind; a coordinate the kind cannot hold is
    /// refused.
    Strict(VectorCoordKind),
    /// Round each coordinate into this kind (the undeclared default).
    Round(VectorCoordKind),
}

/// The one stored-kind decision: a declared kind wins (exactly — the
/// half-width refinement is its only family change), an unkinded integer child
/// keeps its inferred kind, an unkinded float child takes
/// `DEFAULT_STORED_VECTOR_KIND` with its coordinates rounded.
fn stored_kind(declared: Option<VectorCoordKind>, inferred: VectorCoordKind) -> Reconcile {
    match declared {
        // `check_vector_child` proved the declared kind's physical dtype, so
        // equality is the keep case and any other declared pair is the
        // half-width refinement over a FLOAT32 child.
        Some(kind) if kind == inferred => Reconcile::Keep(kind),
        Some(kind) => Reconcile::Strict(kind),
        None if inferred.is_integer() => Reconcile::Keep(inferred),
        None => Reconcile::Round(DEFAULT_STORED_VECTOR_KIND),
    }
}

/// The one refusal for a coordinate the kind cannot hold, shared by the strict
/// and default-rounding arms: `failure` names the coordinate, the kind is
/// rendered once.
fn coordinate_refusal(kind: VectorCoordKind, failure: impl std::fmt::Display) -> ArrowError {
    ArrowError::ParseError(format!(
        "vector coordinate cannot be stored as {}: {failure}",
        kind.canonical_name()
    ))
}

/// The default-rounding arm's failure detail, in the same shape the strict
/// packer's own reasons use.
fn default_failure(at: usize, why: CoordError) -> String {
    let reason = match why {
        CoordError::NonFinite => "is not finite",
        CoordError::Overflow | CoordError::Inexact => "is outside the kind's range",
    };
    format!("coordinate {at} {reason}")
}

/// Execute the stored-kind decision on the coordinates the child dtype built.
fn reconcile_declared_kind(
    declared: Option<VectorCoordKind>,
    inferred: VectorCoordKind,
    coords: VectorCoords,
) -> Result<(VectorCoordKind, VectorCoords), ArrowError> {
    match stored_kind(declared, inferred) {
        Reconcile::Keep(kind) => Ok((kind, coords)),
        Reconcile::Strict(kind) => VectorCoords::try_from_coords(kind, coords.iter())
            .map(|packed| (kind, packed))
            .map_err(|why| coordinate_refusal(kind, why)),
        // Only a float child reaches the round arm, so the buffer widens
        // losslessly (FLOAT32/FLOAT64 -> f64).
        Reconcile::Round(kind) => {
            let packed = VectorCoords::coerce_f64s(kind, coords.to_f64_vec())
                .map_err(|(at, why)| coordinate_refusal(kind, default_failure(at, why)))?;
            Ok((kind, packed))
        }
    }
}

/// The integer families' one collect: downcast to the column's Arrow
/// primitive, widen each value to `i64` (the packed `Int` family), and
/// pair it with its `VectorCoordKind`. `T::Native: Into<i64>` holds for
/// every Arrow integer type, so one body serves all four.
fn int_coords<T>(child: &dyn Array, dim: usize) -> Result<VectorCoords, ArrowError>
where
    T: arrow_array::types::ArrowPrimitiveType,
    T::Native: Into<i64>,
{
    let a = downcast_array::<arrow_array::PrimitiveArray<T>>(child)?;
    let xs = (0..dim).map(|i| a.value(i).into()).collect::<Vec<_>>();
    Ok(VectorCoords::from_int(xs))
}

/// The float families' one collect: downcast, widen each value to `f64`,
/// reject a non-finite coordinate with the one typed message, and return
/// the widened vector — each dispatch arm builds its own family from it
/// (one buffer, never two).
fn float_coords<T>(child: &dyn Array, dim: usize) -> Result<Vec<f64>, ArrowError>
where
    T: arrow_array::types::ArrowPrimitiveType,
    T::Native: Into<f64>,
{
    let a = downcast_array::<arrow_array::PrimitiveArray<T>>(child)?;
    let mut xs = Vec::with_capacity(dim);
    for i in 0..dim {
        let v = a.value(i).into();
        if !v.is_finite() {
            return Err(ArrowError::ParseError(format!(
                "non-finite vector coordinate {v} at {i}"
            )));
        }
        xs.push(v);
    }
    Ok(xs)
}
