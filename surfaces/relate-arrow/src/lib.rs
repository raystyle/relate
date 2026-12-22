//! Relate Arrow conversion utilities.
//!
//! Provides bidirectional conversion between CypherValue result sets and
//! Apache Arrow RecordBatch format, enabling zero-copy interop with
//! Arrow-native tools (Pandas, Polars, DuckDB, etc.).

#![forbid(unsafe_code)]
// ADR-0963: every waiver is a reasoned `#[expect]`; the workspace table
// adopts this once every crate is converted.
#![deny(clippy::allow_attributes, clippy::allow_attributes_without_reason)]

pub mod aggregate;
pub mod from_arrow;
pub mod geo_encoding;
pub mod record_batch;
pub mod schema;
mod typed_json;

pub(crate) fn row_err_at(
    name: &str,
    row: usize,
    detail: impl std::fmt::Display,
) -> arrow::error::ArrowError {
    arrow::error::ArrowError::InvalidArgumentError(format!("column '{name}' row {row}: {detail}"))
}

pub(crate) fn row_err(
    name: &str,
    row_offset: usize,
    row: usize,
    detail: impl std::fmt::Display,
) -> arrow::error::ArrowError {
    row_err_at(name, row_offset + row, detail)
}

#[cfg(test)]
pub(crate) mod test_support {
    use chrono::FixedOffset;
    use indexmap::IndexMap;
    use relate_model::{CypherValue, GeometryValue, VectorCoordKind};

    use crate::schema::{ColumnKind, PlannedColumn};

    pub(crate) fn single_col_rows(
        col: &str,
        vals: Vec<CypherValue>,
    ) -> Vec<IndexMap<String, CypherValue>> {
        vals.into_iter()
            .map(|v| IndexMap::from([(col.to_string(), v)]))
            .collect()
    }

    pub(crate) fn collection(geometries: Vec<GeometryValue>, srid: i32) -> GeometryValue {
        GeometryValue::GeometryCollection { geometries, srid }
    }

    pub(crate) fn wrap_in_collections(mut geometry: GeometryValue, count: usize) -> GeometryValue {
        let srid = geometry.srid();
        for _ in 0..count {
            geometry = collection(vec![geometry], srid);
        }
        geometry
    }

    pub(crate) fn all_planned_variants(offset: FixedOffset) -> [PlannedColumn; 16] {
        [
            ColumnKind::Null,
            ColumnKind::Bool,
            ColumnKind::ExactInt,
            ColumnKind::InexactInt,
            ColumnKind::Float,
            ColumnKind::Str,
            ColumnKind::Date,
            ColumnKind::Time,
            ColumnKind::DateTime(offset),
            ColumnKind::LocalDateTime,
            ColumnKind::Duration,
            ColumnKind::Spatial(7203),
            ColumnKind::Vector {
                coord: VectorCoordKind::Float32,
                dim: 2,
            },
            ColumnKind::Node,
            ColumnKind::Relationship,
            ColumnKind::TypedJson,
        ]
    }
}
