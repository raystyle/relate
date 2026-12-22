//! Convert CypherValue result sets to Arrow `RecordBatch` with real Arrow types.
//!
//! # Schema mapping
//!
//! Schema inference is **full-column** (see [`crate::schema::infer_column_type`]):
//! every present value in a column is classified and merged, so a column whose
//! first value is `Null` is still typed by later rows, and no present value is
//! ever dropped to `None`.
//!
//! | [`CypherValue`] | [`crate::schema::ColType`] | Arrow type |
//! |---|---|---|
//! | `Null` (whole column) | `Null` | `Utf8` (all null) |
//! | `Bool` | `Bool` | `Boolean` |
//! | `Int` | `Int` | `Int64` |
//! | `Float`, or exactly representable `Int`+`Float` | `Float` | `Float64` (ints widened) |
//! | `Str` | `Str` | `Utf8` (verbatim) |
//! | `Date` | `Date` | `Date32` (days since epoch) |
//! | Unzoned `Time` | `Time` | `Time64(Nanosecond)` (ns since midnight) |
//! | Offset-bearing `Time` | `TypedJson` | `Utf8` recursive typed JSON (offset retained) |
//! | `DateTime` with one shared fixed offset and no zone name | `DateTime` | `Timestamp(Nanosecond, tz)` (UTC instant) |
//! | `DateTime` with heterogeneous offsets or a zone name | `TypedJson` | `Utf8` recursive typed JSON (per-row offset/name retained) |
//! | `LocalDateTime` | `LocalDateTime` | `Timestamp(Nanosecond, None)` |
//! | `Duration` | `Duration` | `Interval(MonthDayNano)` |
//! | 2D `Point` / `Geometry` | `Spatial` | `Binary` (WKB) + GeoArrow field metadata |
//! | `Vector` | `Vector{coord,dim}` | `FixedSizeList<primitive>` (Int8/16/32/64, Float32/64; FLOAT16/BFLOAT16 widen to Float32; the field marker `vector-v1:<KIND>` records the kind) |
//! | `Node` | `Node` | `Struct{id:Int64, labels:List<Utf8>, properties:Utf8(json)}` |
//! | `Relationship` | `Relationship` | `Struct{id, type, start_node, end_node, properties}` |
//! | 3D `Point`, inexact `Int`+`Float`, `List`/`Map`/`Path`, incompatible mix, or out-of-range temporal/duration | `TypedJson` | `Utf8` recursive typed JSON (`relate.encoding=typed-json-v1`) |
//!
//! This Utf8 fallback recursively tags every value, preserving graph identity
//! without promoting lookalike ordinary maps. See ADR-0088.
//! Timestamps and durations outside the native Arrow ranges use this lossless
//! typed-JSON encoding instead of being truncated or replaced with defaults.

#[cfg(test)]
use std::collections::HashMap;
use std::sync::Arc;

use arrow::array::ArrayRef;
use arrow::error::ArrowError;
#[cfg(test)]
use arrow_array::types::IntervalMonthDayNano;
#[cfg(test)]
use arrow_array::{
    Array, BooleanArray, Date32Array, Float64Array, Int64Array, IntervalMonthDayNanoArray,
    StructArray,
};
use arrow_array::{RecordBatch, StringArray};
#[cfg(test)]
use arrow_schema::DataType;
use arrow_schema::{Field, Schema};
#[cfg(test)]
use chrono::{FixedOffset, NaiveDate};
use indexmap::IndexMap;
#[cfg(test)]
use relate_model::VectorCoordKind;
use relate_model::{wire, CypherValue};

use crate::geo_encoding::{conflicting_srid_err, validate_spatial_value};
#[cfg(test)]
use crate::schema::ColType;
use crate::schema::{self, PlannedColumn, SpatialSrid};
#[cfg(test)]
use crate::typed_json;

mod column;
mod vector;

use column::build_column;

/// GeoArrow WKB extension name, set on the field of a spatial (`Binary`) column.
pub const GEOARROW_EXTENSION_NAME: &str = "geoarrow.wkb";
/// Field-metadata key recording the SRID of a spatial column (for decode).
pub const RELATE_SRID_KEY: &str = "relate.srid";
/// Field-metadata key for typed composite Utf8 columns.
pub const RELATE_ENCODING_KEY: &str = "relate.encoding";
/// Exact version of the recursive typed composite encoding.
pub const ENCODING_TYPED_JSON_V1: &str = "typed-json-v1";
/// Field-metadata key identifying graph and vector values, and the kinded
/// vector marker prefix, defined canonically in `relate_model`.
pub use relate_model::{
    arrow_vector_value_type as vector_value_type, ARROW_VALUE_TYPE_KEY as RELATE_VALUE_TYPE_KEY,
    ARROW_VECTOR_VALUE_TYPE_PREFIX as VALUE_TYPE_VECTOR_V1_KIND_PREFIX,
};
pub const VALUE_TYPE_NODE_V1: &str = "node-v1";
pub const VALUE_TYPE_RELATIONSHIP_V1: &str = "relationship-v1";
/// Legacy unkinded vector marker: decodes with the coordinate kind inferred
/// from the child dtype (so FLOAT16/BFLOAT16 read back as FLOAT32). Never
/// emitted; new batches carry [`vector_value_type`].
pub const VALUE_TYPE_VECTOR_V1: &str = "vector-v1";
/// Legacy metadata values retained for decoder migration; never emitted.
pub const ENCODING_JSON: &str = "json";
pub const ENCODING_TAGGED: &str = "tagged";

const NANOS_PER_SEC: i64 = 1_000_000_000;
const MAX_VECTOR_CHILD_ELEMENTS: usize = 16_777_216;

#[derive(Debug, Clone, PartialEq, Eq)]
struct ColPlan {
    name: String,
    kind: PlannedColumn,
}

impl ColPlan {
    fn new(name: &str, rows: &[IndexMap<String, CypherValue>]) -> Result<Self, ArrowError> {
        let kind = schema::infer_column(name, rows).try_map_spatial(|srid| match srid {
            SpatialSrid::Uniform(srid) => Ok(srid),
            SpatialSrid::Conflicting { first, seen } => {
                Err(conflicting_srid_err(name, first, seen))
            }
        })?;
        preflight_plan(name, kind, rows)?;
        Ok(Self {
            name: name.to_owned(),
            kind,
        })
    }
}

fn preflight_plan(
    name: &str,
    kind: PlannedColumn,
    rows: &[IndexMap<String, CypherValue>],
) -> Result<(), ArrowError> {
    match kind {
        PlannedColumn::Spatial(srid) => check_spatial_column(name, rows, srid),
        PlannedColumn::Vector { dim, .. } => check_vector_child_budget(name, dim, rows.len()),
        PlannedColumn::Null
        | PlannedColumn::Bool
        | PlannedColumn::ExactInt
        | PlannedColumn::InexactInt
        | PlannedColumn::Float
        | PlannedColumn::Str
        | PlannedColumn::Date
        | PlannedColumn::Time
        | PlannedColumn::DateTime(_)
        | PlannedColumn::LocalDateTime
        | PlannedColumn::Duration
        | PlannedColumn::Node
        | PlannedColumn::Relationship
        | PlannedColumn::TypedJson => Ok(()),
    }
}

fn check_spatial_column(
    name: &str,
    rows: &[IndexMap<String, CypherValue>],
    srid: i32,
) -> Result<(), ArrowError> {
    for (row_index, row) in rows.iter().enumerate() {
        validate_spatial_value(row.get(name), srid, name, row_index)?;
    }
    Ok(())
}

fn plan_columns(
    columns: &[String],
    rows: &[IndexMap<String, CypherValue>],
) -> Result<Vec<ColPlan>, ArrowError> {
    columns
        .iter()
        .map(|name| ColPlan::new(name, rows))
        .collect()
}

fn check_vector_child_budget(col: &str, dim: usize, rows: usize) -> Result<(), ArrowError> {
    match dim.checked_mul(rows) {
        Some(count) if count <= MAX_VECTOR_CHILD_ELEMENTS => Ok(()),
        _ => Err(ArrowError::InvalidArgumentError(format!(
            "vector column '{col}' dimension {dim} * row count {rows} exceeds child element bound {MAX_VECTOR_CHILD_ELEMENTS} (or overflows)"
        ))),
    }
}

/// Convert query result rows to a single Arrow `RecordBatch` with real,
/// full-column-inferred Arrow types. See the module docs for the schema
/// mapping.
///
/// Returns an `ArrowError` for invalid vector values, conflicting spatial
/// SRIDs, non-minute DateTime offsets (through the typed-JSON model writer),
/// or any native temporal/spatial plan that cannot be encoded without loss.
/// Out-of-range timestamps and durations are normally inferred as lossless
/// typed JSON instead.
///
/// A spatial WKB field stores one SRID; nested collections must share it.
/// Both writers check nested SRIDs, finite x/y coordinates and WKB header depth
/// across all native WKB rows before encoding. Typed-JSON spatial cells retain
/// their own SRID and are checked by the model payload writer, including z.
/// The top-level header is level 1, and nested headers (including
/// Multi* member headers) count toward the maximum of 64.
///
/// ```
/// use relate_arrow::{from_arrow::record_batch_to_rows, record_batch::{
///     result_to_record_batch, result_to_record_batches,
/// }};
/// use relate_model::{CypherValue, GeometryValue};
/// use indexmap::IndexMap;
///
/// let columns = ["location".to_owned()];
/// let row = |geometry| IndexMap::from([("location".to_owned(),
///     CypherValue::Geometry(geometry))]);
/// let line = |srid| GeometryValue::LineString {
///     coordinates: vec![[1.25, -2.5], [3.0, 4.75]], srid,
/// };
/// let nested = |srid| GeometryValue::GeometryCollection {
///     geometries: vec![GeometryValue::GeometryCollection {
///         geometries: vec![line(srid)], srid: 4326,
///     }], srid: 4326,
/// };
/// let valid = row(nested(4326));
/// let batch = result_to_record_batch(&columns, &[valid.clone()])?;
/// assert_eq!(batch.schema().field(0).metadata()["relate.srid"], "4326");
/// assert_eq!(record_batch_to_rows(&batch)?.1, vec![valid.clone()]);
///
/// // The later row would be in a separate chunk, but preflight rejects it
/// // before returning any batches. [0][0] locates the differing grandchild.
/// let rows = [valid, row(nested(7203))];
/// for error in [
///     result_to_record_batch(&columns, &rows).unwrap_err(),
///     result_to_record_batches(&columns, &rows, 1).unwrap_err(),
/// ] {
///     let text = error.to_string();
///     assert!(text.contains("column 'location' row 1"), "{text}");
///     assert!(text.contains("[0][0]"), "{text}");
///     assert!(text.contains("SRID 7203") && text.contains("field SRID 4326"), "{text}");
/// }
///
/// // Count each collection's WKB header, including the empty leaf's.
/// let deep = |depth| {
///     let mut geometry = GeometryValue::GeometryCollection {
///         geometries: vec![], srid: 4326,
///     };
///     for _ in 1..depth {
///         geometry = GeometryValue::GeometryCollection {
///             geometries: vec![geometry], srid: 4326,
///         };
///     }
///     geometry
/// };
/// let level_64 = row(deep(64));
/// assert_eq!(record_batch_to_rows(&result_to_record_batch(
///     &columns, &[level_64.clone()])?)?.1, vec![level_64]);
/// let rows = [row(nested(4326)), row(deep(65))];
/// for error in [
///     result_to_record_batch(&columns, &rows).unwrap_err(),
///     result_to_record_batches(&columns, &rows, 1).unwrap_err(),
/// ] {
///     assert!(error.to_string().contains("column 'location' row 1"));
///     assert!(error.to_string().contains("depth 65"));
///     assert!(error.to_string().contains("[0]"));
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn result_to_record_batch(
    columns: &[String],
    rows: &[IndexMap<String, CypherValue>],
) -> Result<RecordBatch, arrow::error::ArrowError> {
    let plans = plan_columns(columns, rows)?;
    build_batch(&plans, rows, 0)
}

/// Like [`result_to_record_batch`] but splits the result into chunked batches
/// of at most `max_rows_per_batch` rows each, all sharing one schema inferred
/// over the **whole** result (so every chunk is schema-compatible). Returns a
/// single empty batch for an empty result.
/// Full-result native WKB SRID/depth/finite-coordinate, native DateTime offset
/// and vector child-budget checks run before chunking;
/// values are checked as each array is constructed. An error in any chunk
/// returns no batches.
pub fn result_to_record_batches(
    columns: &[String],
    rows: &[IndexMap<String, CypherValue>],
    max_rows_per_batch: usize,
) -> Result<Vec<RecordBatch>, arrow::error::ArrowError> {
    let plans = plan_columns(columns, rows)?;
    if rows.is_empty() {
        return Ok(vec![build_batch(&plans, rows, 0)?]);
    }
    let chunk = max_rows_per_batch.max(1);
    rows.chunks(chunk)
        .enumerate()
        .map(|(index, c)| build_batch(&plans, c, index * chunk))
        .collect::<Result<Vec<RecordBatch>, ArrowError>>()
}

fn build_batch(
    plans: &[ColPlan],
    rows: &[IndexMap<String, CypherValue>],
    row_offset: usize,
) -> Result<RecordBatch, arrow::error::ArrowError> {
    let mut fields: Vec<Field> = Vec::with_capacity(plans.len());
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(plans.len());
    for plan in plans {
        let (array, field) = build_column(plan, rows, row_offset)?;
        fields.push(field);
        arrays.push(array);
    }
    RecordBatch::try_new(Arc::new(Schema::new(fields)), arrays)
}

/// Convert a CypherValue to a JSON string for the all-Utf8
/// [`result_to_string_batch`] path. Strings pass through verbatim; everything
/// else is rendered as canonical wire JSON.
fn cypher_to_json_string(val: &CypherValue) -> String {
    match val {
        CypherValue::Str(s) => s.clone(),
        CypherValue::Null => String::new(),
        other => wire::value_to_wire_json(other).to_string(),
    }
}

/// Convert query result rows to a `RecordBatch` with all columns as Utf8
/// strings. Useful when type inference is not desired.
pub fn result_to_string_batch(
    columns: &[String],
    rows: &[IndexMap<String, CypherValue>],
) -> Result<RecordBatch, arrow::error::ArrowError> {
    let schema = schema::string_schema(columns);

    let arrays: Vec<ArrayRef> = columns
        .iter()
        .map(|col_name| {
            let values: Vec<Option<String>> = rows
                .iter()
                .map(|row| match row.get(col_name) {
                    Some(CypherValue::Null) | None => None,
                    Some(val) => Some(cypher_to_json_string(val)),
                })
                .collect();
            Arc::new(StringArray::from(values)) as ArrayRef
        })
        .collect();

    RecordBatch::try_new(schema, arrays)
}

#[cfg(test)]
#[path = "record_batch/tests.rs"]
mod tests;
