//! The vector column writer: one `CypherValue::Vector` column as an Arrow
//! `FixedSizeList` over the coordinate kind's primitive child (ADR-0706,
//! ADR-0736).

use std::sync::Arc;

use arrow::array::ArrayRef;
use arrow::buffer::NullBuffer;
use arrow::error::ArrowError;
use arrow_array::builder::PrimitiveBuilder;
use arrow_array::types::{
    ArrowPrimitiveType, Float32Type, Float64Type, Int16Type, Int32Type, Int64Type, Int8Type,
};
use arrow_array::{FixedSizeListArray, PrimitiveArray};
use arrow_schema::Field;
use indexmap::IndexMap;
use relate_model::canonical_key::eq_i64_f64;
use relate_model::{Coord, CypherValue, VectorCoordKind};

/// Build a `FixedSizeList<primitive>` array for a vector column. Every row is
/// either a `Vector` of the plan's `coord`/`dim`, or `Null` (padded with `dim`
/// placeholder zeros in the child and masked at the parent level).
pub(super) fn build_vector_array(
    name: &str,
    coord: VectorCoordKind,
    dim: usize,
    rows: &[IndexMap<String, CypherValue>],
    row_offset: usize,
) -> Result<ArrayRef, ArrowError> {
    let size = i32::try_from(dim).map_err(|_| {
        ArrowError::InvalidArgumentError(format!(
            "vector column '{name}' dimension {dim} exceeds i32"
        ))
    })?;

    // Each row names one concrete primitive; the child dtype is read back from
    // the built array, so a builder can never be paired with a different
    // `DataType`, and `build_child` owns the row loop and the validity mask.
    let (child, valid): (ArrayRef, Vec<bool>) = match coord {
        VectorCoordKind::Int8 => boxed(build_child::<Int8Type>(
            name,
            coord,
            dim,
            rows,
            row_offset,
            narrow::<i8>,
        )?),
        VectorCoordKind::Int16 => boxed(build_child::<Int16Type>(
            name,
            coord,
            dim,
            rows,
            row_offset,
            narrow::<i16>,
        )?),
        VectorCoordKind::Int32 => boxed(build_child::<Int32Type>(
            name,
            coord,
            dim,
            rows,
            row_offset,
            narrow::<i32>,
        )?),
        VectorCoordKind::Int64 => boxed(build_child::<Int64Type>(
            name,
            coord,
            dim,
            rows,
            row_offset,
            narrow::<i64>,
        )?),
        // The three f32-family kinds share Arrow's binary32 child because no
        // narrower float exists; the arms are spelled separately only for the
        // match's exhaustiveness, and the membership predicate lives on the kind.
        VectorCoordKind::Float16 | VectorCoordKind::BFloat16 | VectorCoordKind::Float32 => boxed(
            build_child::<Float32Type>(name, coord, dim, rows, row_offset, |c| {
                as_float_exact(coord, c).map(|f| f as f32)
            })?,
        ),
        VectorCoordKind::Float64 => boxed(build_child::<Float64Type>(
            name,
            coord,
            dim,
            rows,
            row_offset,
            |c| as_float_exact(coord, c),
        )?),
    };

    let field = Arc::new(Field::new("item", child.data_type().clone(), false));
    let nulls = NullBuffer::from(valid);
    Ok(Arc::new(FixedSizeListArray::try_new(
        field,
        size,
        child,
        Some(nulls),
    )?))
}

/// The one row loop over a vector child: append `convert`'s value for every
/// coordinate of a matching `Vector` row, a placeholder zero for a `Null` row,
/// and reject any other row. Returns the built primitive and its validity mask.
fn build_child<T>(
    name: &str,
    coord: VectorCoordKind,
    dim: usize,
    rows: &[IndexMap<String, CypherValue>],
    row_offset: usize,
    convert: impl Fn(Coord) -> Option<T::Native>,
) -> Result<(PrimitiveArray<T>, Vec<bool>), ArrowError>
where
    T: ArrowPrimitiveType,
    T::Native: Default,
{
    let mut b = PrimitiveBuilder::<T>::new();
    let mut valid = Vec::with_capacity(rows.len());
    for (row, r) in rows.iter().enumerate() {
        match r.get(name) {
            Some(CypherValue::Vector { coord: c, coords }) => {
                if *c != coord {
                    return Err(crate::row_err(
                        name,
                        row_offset,
                        row,
                        format!("vector coordinate kind {c:?} does not match {coord:?}"),
                    ));
                }
                if coords.len() != dim {
                    return Err(crate::row_err(
                        name,
                        row_offset,
                        row,
                        format!("vector dimension {} does not match {dim}", coords.len()),
                    ));
                }
                valid.push(true);
                for (idx, e) in coords.iter().enumerate() {
                    let converted = convert(e).ok_or_else(|| {
                        crate::row_err(
                            name,
                            row_offset,
                            row,
                            format!("vector coordinate {idx} has wrong type, is out of range for, or loses precision in {coord:?}"),
                        )
                    })?;
                    b.append_value(converted);
                }
            }
            None | Some(CypherValue::Null) => {
                valid.push(false);
                for _ in 0..dim {
                    b.append_value(T::Native::default());
                }
            }
            _ => {
                return Err(crate::row_err(
                    name,
                    row_offset,
                    row,
                    format!("expected Vector cell of {coord:?} dimension {dim}"),
                ))
            }
        }
    }
    Ok((b.finish(), valid))
}

/// Box one built child so the six dispatch arms share the `ArrayRef` result.
fn boxed<T: ArrowPrimitiveType>(built: (PrimitiveArray<T>, Vec<bool>)) -> (ArrayRef, Vec<bool>) {
    (Arc::new(built.0) as ArrayRef, built.1)
}

/// The integer families' one conversion (ADR-0706): the coordinate must fit the
/// child's width, so the four integer rows name one rule.
fn narrow<T: TryFrom<i64>>(coord: Coord) -> Option<T> {
    match coord {
        Coord::I(i) => T::try_from(i).ok(),
        Coord::F(_) => None,
    }
}

/// The float families' write: the coordinate must be exactly the value `kind`
/// holds (the one `is_exact` rule), so an Int-family number a float kind may
/// carry but its precision cannot (100000 under FLOAT16, or an `i64` past 2^53
/// under any float kind) is refused here instead of being written and then
/// refused by the decoder. Both float rows share this body; the f32 row
/// narrows the result.
fn as_float_exact(kind: VectorCoordKind, coord: Coord) -> Option<f64> {
    let f = match coord {
        Coord::F(f) => f,
        Coord::I(n) => {
            let wide = n as f64;
            // The model's canonical Int/Float exactness rule (the engine's `=`
            // and index keys use it): the widened f64 must denote exactly `n`,
            // which an i64 past 2^53 does not survive.
            eq_i64_f64(n, wide).then_some(wide)?
        }
    };
    kind.is_exact(f).then_some(f)
}
