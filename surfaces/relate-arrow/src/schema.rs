//! Infer an Arrow schema from CypherValue columns.
//!
//! There are two layers here:
//!
//! * [`infer_type`] / [`infer_schema`] are the legacy **single-value / single
//!   sample-row** helpers (kept for API stability). They cannot see a whole
//!   column, so they can neither promote `Int`+`Float` to `Float64` nor pick a
//!   real Arrow type for a temporal/spatial/vector value that only appears
//!   below row 0.
//!
//! * [`ColType`] + [`infer_column_type`] are the **full-column** inference used
//!   by [`crate::record_batch::result_to_record_batch`]. Every present value in
//!   a column is classified and the classifications are merged, so:
//!     - a column whose first value is `Null` is still typed by later values,
//!     - a column mixing `Int` and `Float` is promoted to `Float64` only when
//!       all integers are exactly representable (no present value is dropped), and
//!     - temporal / spatial / vector / node / relationship columns map to real
//!       Arrow types instead of `Utf8` JSON text.
//!
//!   Genuinely incompatible mixes, homogeneous composites, and out-of-range
//!   temporal values use one absorbing [`ColType::TypedJson`] fallback with a
//!   **self-describing** Utf8 encoding (see [`crate::record_batch`]).

use arrow_schema::{DataType, Field, Schema};
use chrono::FixedOffset;
use indexmap::IndexMap;
use relate_model::canonical_key::eq_i64_f64;
use relate_model::{CypherValue, VectorCoordKind};
use std::sync::Arc;

/// Infer an Arrow DataType from a single CypherValue (legacy, per-value).
///
/// Complex/temporal/spatial values collapse to `Utf8` here because a single
/// value carries no column context; the full-column inference in
/// [`infer_column_type`] is what actually drives
/// [`crate::record_batch::result_to_record_batch`].
pub fn infer_type(value: &CypherValue) -> DataType {
    match value {
        CypherValue::Bool(_) => DataType::Boolean,
        CypherValue::Int(_) => DataType::Int64,
        CypherValue::Float(_) => DataType::Float64,
        CypherValue::Str(_) => DataType::Utf8,
        CypherValue::Null => DataType::Utf8, // default null columns to string
        _ => DataType::Utf8,                 // complex types serialized as JSON strings
    }
}

/// Infer an Arrow schema from column names and a single sample row (legacy).
///
/// Prefer routing whole result sets through
/// [`crate::record_batch::result_to_record_batch`], which does full-column
/// inference via [`infer_column_type`].
pub fn infer_schema(columns: &[String], sample_row: &[CypherValue]) -> Arc<Schema> {
    let fields: Vec<Field> = columns
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let dt = if i < sample_row.len() {
                infer_type(&sample_row[i])
            } else {
                DataType::Utf8
            };
            Field::new(name, dt, true)
        })
        .collect();
    Arc::new(Schema::new(fields))
}

/// Create a schema with all Utf8 columns (fallback when no sample data available).
pub fn string_schema(columns: &[String]) -> Arc<Schema> {
    let fields: Vec<Field> = columns
        .iter()
        .map(|name| Field::new(name, DataType::Utf8, true))
        .collect();
    Arc::new(Schema::new(fields))
}

/// The logical type inferred for a whole column, one step above an Arrow
/// `DataType`. It carries just enough structure to (a) drive array building and
/// (b) be merged across rows. Two spatial subtypes (`Point` / `Geometry`) both
/// map to [`ColType::Spatial`] because both encode to WKB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColType {
    /// Every value in the column is `Null` (or the column is absent). Rendered
    /// as an all-null `Utf8` column.
    Null,
    Bool,
    Int,
    /// `Float`, or an exact `Int`+`Float` mix. Ints are widened to `f64`.
    Float,
    Str,
    /// `Date` -> Arrow `Date32` (days since the Unix epoch).
    Date,
    /// Unzoned `Time` -> Arrow `Time64(Nanosecond)` (nanoseconds since midnight).
    /// An offset-bearing Time instead uses [`ColType::TypedJson`].
    Time,
    /// DateTimes with one shared fixed offset and no zone names -> Arrow
    /// `Timestamp(Nanosecond, <tz>)` (UTC instant).
    DateTime,
    /// `LocalDateTime` -> Arrow `Timestamp(Nanosecond, None)`.
    LocalDateTime,
    /// `Duration` -> Arrow `Interval(MonthDayNano)`.
    Duration,
    /// `Point` or `Geometry` -> Arrow `Binary` (WKB) with GeoArrow field
    /// metadata.
    Spatial,
    /// `Vector` -> Arrow `FixedSizeList<primitive>` of a fixed coordinate kind
    /// and dimension.
    Vector {
        coord: VectorCoordKind,
        dim: usize,
    },
    /// `Node` -> Arrow `Struct { id, labels, properties }`.
    Node,
    /// `Relationship` -> Arrow `Struct { id, type, start_node, end_node,
    /// properties }`.
    Relationship,
    /// Absorbing typed-json-v1 Utf8 fallback for composites (`List` / `Map` /
    /// `Path`), incompatible kinds (including differently shaped vectors),
    /// offset-bearing Times, 3D Points, inexact Int+Float mixes,
    /// heterogeneous/named-zone DateTimes, and
    /// temporal/duration values outside native Arrow ranges. Preserves graph
    /// identity even when nested inside user maps and lists.
    TypedJson,
}

/// Classify a single present value into its column kind. `Null` classifies as
/// [`ColType::Null`] (the merge identity).
///
/// Temporal/duration values that cannot be represented in the target Arrow
/// type (a `DateTime`/`LocalDateTime` outside the `Timestamp(Nanosecond)`
/// range of ~1677..2262, or a `Duration` whose month/day count overflows `i32`
/// or whose seconds overflow when converted to nanoseconds) classify as
/// [`ColType::TypedJson`] instead, so they land in the self-describing fallback
/// with their complete typed payload preserved rather than being silently
/// truncated. DateTimes with a zone name or a non-minute offset also fall back;
/// [`infer_column_type`] checks for differing fixed offsets across the column.
pub fn value_kind(v: &CypherValue) -> ColType {
    InferredColumn::from_value(v).col_type()
}

/// Merge two column kinds into the narrowest kind that can hold both, without
/// ever losing a present value:
/// * `Null` is the identity element.
/// * `Int` + `Float` -> `Float` (the full-column inference checks exactness).
/// * two `Vector`s merge only if their coordinate kind **and** dimension match.
/// * `TypedJson` absorbs every kind, including `Null`.
/// * anything else that differs -> `TypedJson` (self-describing tagged fallback).
pub fn merge(a: ColType, b: ColType) -> ColType {
    use ColType::*;
    match (a, b) {
        (TypedJson, _) | (_, TypedJson) => TypedJson,
        (Null, x) | (x, Null) => x,
        (Int, Int) => Int,
        (Int, Float) | (Float, Int) | (Float, Float) => Float,
        (Vector { coord: c1, dim: d1 }, Vector { coord: c2, dim: d2 }) => {
            if c1 == c2 && d1 == d2 {
                Vector { coord: c1, dim: d1 }
            } else {
                TypedJson
            }
        }
        (x, y) if x == y => x,
        _ => TypedJson,
    }
}

/// Full-column inference: classify and merge **every** present value in the
/// column named `col_name`. A column that is entirely `Null`/absent yields
/// [`ColType::Null`]. A homogeneous `Map` or an incompatible `Int`/`Str`
/// mix yields the same absorbing [`ColType::TypedJson`] fallback. Native
/// DateTimes must also have the same minute-aligned fixed offset on every
/// non-null row and no named-zone hint; otherwise each row needs typed JSON to
/// retain its own offset and display name. An `Int`+`Float` column uses native
/// `Float64` only if all its integers survive conversion to `f64` exactly.
///
/// ```
/// use relate_arrow::schema::{infer_column_type, ColType};
/// use relate_model::CypherValue;
/// use indexmap::IndexMap;
///
/// let map = CypherValue::Map(IndexMap::from([
///     ("name".into(), CypherValue::Str("Ada".into())),
/// ]));
/// let map_rows = vec![IndexMap::from([("value".into(), map)])];
/// assert_eq!(infer_column_type("value", &map_rows), ColType::TypedJson);
///
/// let mixed_rows = vec![
///     IndexMap::from([("value".into(), CypherValue::Int(1))]),
///     IndexMap::from([("value".into(), CypherValue::Str("two".into()))]),
/// ];
/// assert_eq!(infer_column_type("value", &mixed_rows), ColType::TypedJson);
/// ```
pub fn infer_column_type(col_name: &str, rows: &[IndexMap<String, CypherValue>]) -> ColType {
    infer_column(col_name, rows).col_type()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpatialSrid {
    Uniform(i32),
    Conflicting { first: i32, seen: i32 },
}

impl SpatialSrid {
    fn observe(self, srid: i32) -> Self {
        match self {
            Self::Uniform(first) if first == srid => self,
            Self::Uniform(first) => Self::Conflicting { first, seen: srid },
            conflict @ Self::Conflicting { .. } => conflict,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColumnKind<S> {
    Null,
    Bool,
    ExactInt,
    InexactInt,
    Float,
    Str,
    Date,
    Time,
    DateTime(FixedOffset),
    LocalDateTime,
    Duration,
    Spatial(S),
    Vector { coord: VectorCoordKind, dim: usize },
    Node,
    Relationship,
    TypedJson,
}

pub(crate) type InferredColumn = ColumnKind<SpatialSrid>;
pub(crate) type PlannedColumn = ColumnKind<i32>;

impl<S> ColumnKind<S> {
    pub(crate) fn col_type(&self) -> ColType {
        match self {
            Self::Null => ColType::Null,
            Self::Bool => ColType::Bool,
            Self::ExactInt | Self::InexactInt => ColType::Int,
            Self::Float => ColType::Float,
            Self::Str => ColType::Str,
            Self::Date => ColType::Date,
            Self::Time => ColType::Time,
            Self::DateTime(_) => ColType::DateTime,
            Self::LocalDateTime => ColType::LocalDateTime,
            Self::Duration => ColType::Duration,
            Self::Spatial(_) => ColType::Spatial,
            Self::Vector { coord, dim } => ColType::Vector {
                coord: *coord,
                dim: *dim,
            },
            Self::Node => ColType::Node,
            Self::Relationship => ColType::Relationship,
            Self::TypedJson => ColType::TypedJson,
        }
    }

    #[cfg(test)]
    pub(crate) fn map_spatial<T>(self, f: impl FnOnce(S) -> T) -> ColumnKind<T> {
        match self.try_map_spatial(|s| Ok::<_, std::convert::Infallible>(f(s))) {
            Ok(mapped) => mapped,
            Err(never) => match never {},
        }
    }

    pub(crate) fn try_map_spatial<T, E>(
        self,
        f: impl FnOnce(S) -> Result<T, E>,
    ) -> Result<ColumnKind<T>, E> {
        Ok(match self {
            Self::Null => ColumnKind::Null,
            Self::Bool => ColumnKind::Bool,
            Self::ExactInt => ColumnKind::ExactInt,
            Self::InexactInt => ColumnKind::InexactInt,
            Self::Float => ColumnKind::Float,
            Self::Str => ColumnKind::Str,
            Self::Date => ColumnKind::Date,
            Self::Time => ColumnKind::Time,
            Self::DateTime(offset) => ColumnKind::DateTime(offset),
            Self::LocalDateTime => ColumnKind::LocalDateTime,
            Self::Duration => ColumnKind::Duration,
            Self::Spatial(s) => ColumnKind::Spatial(f(s)?),
            Self::Vector { coord, dim } => ColumnKind::Vector { coord, dim },
            Self::Node => ColumnKind::Node,
            Self::Relationship => ColumnKind::Relationship,
            Self::TypedJson => ColumnKind::TypedJson,
        })
    }
}

impl InferredColumn {
    pub(crate) fn from_value(v: &CypherValue) -> Self {
        match v {
            CypherValue::Null => Self::Null,
            CypherValue::Bool(_) => Self::Bool,
            CypherValue::Int(i) => {
                if eq_i64_f64(*i, *i as f64) {
                    Self::ExactInt
                } else {
                    Self::InexactInt
                }
            }
            CypherValue::Float(_) => Self::Float,
            CypherValue::Str(_) => Self::Str,
            CypherValue::Uuid(_) => Self::TypedJson,
            // A byte array rides the self-describing fallback (`BINARY` tag); a native
            // Arrow `LargeBinary` column is a later optimization (ADR-0915).
            CypherValue::Bytes(_) => Self::TypedJson,
            CypherValue::Date(_) => Self::Date,
            CypherValue::Time(_, Some(_)) => Self::TypedJson,
            CypherValue::Time(_, None) => Self::Time,
            CypherValue::DateTime(dt, name) => {
                if dt.timestamp_nanos_opt().is_some()
                    && dt.offset().local_minus_utc() % 60 == 0
                    && name.is_none()
                {
                    Self::DateTime(*dt.offset())
                } else {
                    Self::TypedJson
                }
            }
            CypherValue::LocalDateTime(ndt) => {
                if ndt.and_utc().timestamp_nanos_opt().is_some() {
                    Self::LocalDateTime
                } else {
                    Self::TypedJson
                }
            }
            CypherValue::Duration(d) => {
                let months_ok = i32::try_from(d.months).is_ok();
                let days_ok = i32::try_from(d.days).is_ok();
                let nanos_ok = d
                    .seconds
                    .checked_mul(1_000_000_000)
                    .and_then(|s| s.checked_add(d.nanoseconds))
                    .is_some();
                if months_ok && days_ok && nanos_ok {
                    Self::Duration
                } else {
                    Self::TypedJson
                }
            }
            CypherValue::Point(p) if p.z.is_some() => Self::TypedJson,
            CypherValue::Point(p) => Self::Spatial(SpatialSrid::Uniform(p.srid)),
            CypherValue::Geometry(g) => Self::Spatial(SpatialSrid::Uniform(g.srid())),
            CypherValue::Vector { coord, coords } => Self::Vector {
                coord: *coord,
                dim: coords.len(),
            },
            CypherValue::Node { .. } => Self::Node,
            CypherValue::Relationship { .. } => Self::Relationship,
            CypherValue::List(_) | CypherValue::Map(_) | CypherValue::Path { .. } => {
                Self::TypedJson
            }
        }
    }

    pub(crate) fn merge(self, next: Self) -> Self {
        match (self, next) {
            (Self::Null, x) | (x, Self::Null) => x,
            (Self::ExactInt, Self::ExactInt) => Self::ExactInt,
            (Self::ExactInt | Self::InexactInt, Self::ExactInt | Self::InexactInt) => {
                Self::InexactInt
            }
            (Self::InexactInt, Self::Float) | (Self::Float, Self::InexactInt) => Self::TypedJson,
            (Self::DateTime(a), Self::DateTime(b)) => {
                if a == b {
                    Self::DateTime(a)
                } else {
                    Self::TypedJson
                }
            }
            (Self::Spatial(a), Self::Spatial(SpatialSrid::Uniform(srid))) => {
                Self::Spatial(a.observe(srid))
            }
            (Self::Spatial(a), Self::Spatial(SpatialSrid::Conflicting { first, seen })) => {
                Self::Spatial(a.observe(first).observe(seen))
            }
            (a, b) => match merge(a.col_type(), b.col_type()) {
                ColType::Float => Self::Float,
                ColType::TypedJson => Self::TypedJson,
                same if same == a.col_type() => a,
                _ => Self::TypedJson,
            },
        }
    }
}

pub(crate) fn infer_column(
    col_name: &str,
    rows: &[IndexMap<String, CypherValue>],
) -> InferredColumn {
    let mut state = InferredColumn::Null;
    for row in rows {
        let next = match row.get(col_name) {
            Some(v) => InferredColumn::from_value(v),
            None => InferredColumn::Null,
        };
        state = state.merge(next);
        if state == InferredColumn::TypedJson {
            break;
        }
    }
    state
}

#[cfg(test)]
#[path = "schema/tests.rs"]
mod tests;
