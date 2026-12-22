//! Admission of legacy monolith Parquet shards (ADR-0005, ADR-0086).
//!
//! Monolith shards predate the wide-column layout (ADR-0534) and are not
//! held to [`super::ShardRules`]. An untrusted monolith must still not
//! declare unbounded child allocations in its Arrow schema.

use arrow::datatypes::{DataType, Field, Schema};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::file::reader::ChunkReader;
use relate_core::Result;

use super::envelope::{bound_decoded_batch, bound_decoded_rows};
use super::invalid;
use super::wide;

/// Admit a legacy monolith Parquet shard before any batch reader is built (ADR-0086),
/// returning the scaled decode batch rows.
pub(super) fn admit_batch<T: ChunkReader>(
    builder: &ParquetRecordBatchReaderBuilder<T>,
) -> Result<usize> {
    let vector_row_bytes = declared_vector_row_bytes(builder.schema())?;
    bound_decoded_rows(builder, vector_row_bytes)?;
    bound_decoded_batch(vector_row_bytes)
}

/// Compute total declared vector row bytes in a monolith schema.
fn declared_vector_row_bytes(schema: &Schema) -> Result<u64> {
    match sum_child_vectors(schema.fields().iter().map(|f| f.as_ref()))? {
        ChildKind::Vectors(bytes) => Ok(bytes),
        ChildKind::Leaf | ChildKind::Container => Ok(0),
    }
}

fn sum_child_vectors<'a>(fields: impl Iterator<Item = &'a Field>) -> Result<ChildKind> {
    let mut total: Option<u64> = None;
    for f in fields {
        if let ChildKind::Vectors(bytes) = classify_data_type(f.data_type())? {
            total = Some(total.unwrap_or(0).saturating_add(bytes));
        }
    }
    Ok(match total {
        Some(bytes) => ChildKind::Vectors(bytes),
        None => ChildKind::Container,
    })
}

/// Structural category of a column or child data type in a monolith schema.
enum ChildKind {
    /// A leaf scalar type with no child allocation buffers.
    Leaf,
    /// A vector-bearing column declaring `bytes` per row.
    Vectors(u64),
    /// A container type with child elements that declares no vector allocations.
    Container,
}

/// Closed set of scalar types that declare no child allocation buffers in a monolith schema (ADR-0086).
/// Types with variable child slots (such as `FixedSizeBinary`, view types, and decimals) are deliberately
/// excluded and handled explicitly by the caller to prevent unbounded null-slot padding.
fn declares_no_child_bytes(dt: &DataType) -> bool {
    matches!(
        dt,
        DataType::Null
            | DataType::Boolean
            | DataType::Int8
            | DataType::Int16
            | DataType::Int32
            | DataType::Int64
            | DataType::UInt8
            | DataType::UInt16
            | DataType::UInt32
            | DataType::UInt64
            | DataType::Float16
            | DataType::Float32
            | DataType::Float64
            | DataType::Timestamp(..)
            | DataType::Date32
            | DataType::Date64
            | DataType::Time32(..)
            | DataType::Time64(..)
            | DataType::Duration(..)
            | DataType::Interval(..)
            | DataType::Binary
            | DataType::LargeBinary
            | DataType::Utf8
            | DataType::LargeUtf8
    )
}

fn classify_data_type(dt: &DataType) -> Result<ChildKind> {
    if declares_no_child_bytes(dt) {
        return Ok(ChildKind::Leaf);
    }
    match dt {
        DataType::FixedSizeList(item, len) => {
            let dim = usize::try_from(*len)
                .ok()
                .and_then(wide::valid_dim)
                .ok_or_else(|| invalid("fixed-size list dimension out of range"))?;
            let bytes = wide::declared_vector_bytes(item.data_type(), dim)
                .ok_or_else(|| invalid("fixed-size list item width"))?;
            Ok(ChildKind::Vectors(bytes))
        }
        DataType::Struct(fields) => sum_child_vectors(fields.iter().map(|f| f.as_ref())),
        DataType::List(item) => {
            // A legacy monolith holds `labels: List<Utf8>` (ADR-0005). Any
            // list carrying vector elements or nested containers is rejected.
            match classify_data_type(item.data_type())? {
                ChildKind::Leaf => Ok(ChildKind::Container),
                ChildKind::Vectors(_) => Err(invalid("nested vector in list column")),
                ChildKind::Container => Err(invalid("nested container in list column")),
            }
        }
        DataType::LargeList(_) => Err(invalid("large list column")),
        DataType::Map(_, _) => Err(invalid("map column")),
        DataType::Union(_, _) => Err(invalid("union column")),
        DataType::FixedSizeBinary(_) => Err(invalid("fixed-size binary column")),
        _ => Err(invalid("unsupported column type")),
    }
}
