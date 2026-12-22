//! Write-side wide RecordBatch construction (ADR-0534).

use std::sync::Arc;

use arrow::array::{
    ArrayRef, BooleanBuilder, Float64Builder, Int64Array, Int64Builder, ListBuilder, StringArray,
    StringBuilder,
};
use arrow::datatypes::Schema;
use arrow::record_batch::RecordBatch;
use relate_core::{Error, Node, PropertyMap, Relationship, Result, Value};

use super::vector::VectorBuilder;
use super::{missing_promoted_vector_row_bytes, promoted_field, wide_schema, ColumnType};
use crate::snapshot::Kind;

/// One promoted column's builder: the append-and-finish half of the
/// `ColumnType` mapping, so the write path never matches on the type twice.
pub(super) enum ColumnBuilder {
    Bool(BooleanBuilder),
    Int(Int64Builder),
    Float(Float64Builder),
    Str(StringBuilder),
    Vector(VectorBuilder),
}

impl ColumnBuilder {
    pub(super) fn new(ty: ColumnType, rows: usize) -> Self {
        match ty {
            ColumnType::Bool => Self::Bool(BooleanBuilder::with_capacity(rows)),
            ColumnType::Int => Self::Int(Int64Builder::with_capacity(rows)),
            ColumnType::Float => Self::Float(Float64Builder::with_capacity(rows)),
            ColumnType::Str => Self::Str(StringBuilder::with_capacity(rows, rows * 16)),
            ColumnType::Vector(v) => Self::Vector(VectorBuilder::new(v, rows)),
        }
    }

    /// A null slot for the row, the one spelling of the null append.
    pub(super) fn append_null(&mut self) {
        match self {
            Self::Bool(b) => b.append_null(),
            Self::Int(b) => b.append_null(),
            Self::Float(b) => b.append_null(),
            Self::Str(b) => b.append_null(),
            Self::Vector(b) => b.append_null(),
        }
    }

    /// Append `value`'s slot for a row and report whether the column
    /// carries the key: a null for an absent (or null) property, the
    /// value itself when it matches the column's type, and — a value of
    /// another shape — a null slot with the value left for the residual
    /// column. A carried column can meet new data of another type
    /// (ADR-0534); the residual column is where such a value belongs,
    /// never a coercion.
    fn append(&mut self, value: Option<&Value>) -> bool {
        let Some(value) = value.filter(|value| !value.is_null()) else {
            self.append_null();
            return true;
        };
        match (&mut *self, value) {
            (Self::Bool(b), Value::Bool(v)) => b.append_value(*v),
            (Self::Int(b), Value::Int(v)) => b.append_value(*v),
            (Self::Float(b), Value::Float(v)) => b.append_value(*v),
            (Self::Str(b), Value::String(v)) => b.append_value(v.as_ref()),
            (Self::Vector(b), Value::Vector { coord, coords }) => {
                return b.append_vector(*coord, coords);
            }
            // Not the column's type: the value takes the residual column.
            _ => {
                self.append_null();
                return false;
            }
        }
        true
    }

    pub(super) fn nulls(ty: ColumnType, rows: usize) -> Result<ArrayRef> {
        let mut builder = Self::new(ty, rows);
        for _ in 0..rows {
            builder.append_null();
        }
        builder.finish()
    }

    pub(super) fn finish(self) -> Result<ArrayRef> {
        Ok(match self {
            Self::Bool(mut b) => Arc::new(b.finish()),
            Self::Int(mut b) => Arc::new(b.finish()),
            Self::Float(mut b) => Arc::new(b.finish()),
            Self::Str(mut b) => Arc::new(b.finish()),
            Self::Vector(b) => b.finish()?,
        })
    }
}

/// The residual tagged-JSON text of one row: the row's properties minus
/// the keys its columns speak for — `placed` holds a column's key when the
/// column took the value, held it null, or the row does not hold the key
/// at all — in the same representation the legacy column holds
/// (ADR-0534). `None` when nothing is left, which is the common case: no
/// per-row map, no per-row serialization.
fn residual_json(props: &PropertyMap, placed: &[&str]) -> Result<Option<String>> {
    // Serialized straight from the row through a borrowed view: no per-row
    // map. `None` when nothing is left.
    if !props.keys().any(|key| !placed.contains(&key.as_str())) {
        return Ok(None);
    }
    serde_json::to_string(&Residual { props, placed })
        .map(Some)
        .map_err(|e| Error::storage(e.to_string()))
}

/// A row's properties minus the keys its columns took, serialized as the
/// map the legacy column holds: the same entries in the same (key) order.
struct Residual<'a> {
    props: &'a PropertyMap,
    placed: &'a [&'a str],
}

impl serde::Serialize for Residual<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        for (key, value) in self.props.iter() {
            if !self.placed.contains(&key.as_str()) {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

/// The label-list builder both kinds share: one row per node, its labels
/// in stored order.
fn labels_column(nodes: &[Node]) -> ArrayRef {
    let mut list = ListBuilder::new(StringBuilder::new());
    for node in nodes {
        for label in node.labels().iter() {
            list.values().append_value(label);
        }
        list.append(true);
    }
    Arc::new(list.finish())
}

/// The shared row loop of the wide batch builders (ADR-0534): one
/// builder per column, each row's value into its column or — a value of
/// another shape — the residual text, and the residual column itself.
fn place_columns<'p>(
    columns: &[(String, ColumnType)],
    rows: impl ExactSizeIterator<Item = &'p PropertyMap>,
) -> Result<(Vec<ColumnBuilder>, Vec<Option<String>>)> {
    let mut builders: Vec<ColumnBuilder> = columns
        .iter()
        .map(|(_, ty)| ColumnBuilder::new(*ty, rows.len()))
        .collect();
    let mut residual = Vec::with_capacity(rows.len());
    // One reusable buffer for every row's placed keys — at most the column
    // cap of them, where a linear scan beats building a set per row.
    let mut placed = Vec::with_capacity(columns.len());
    for props in rows {
        // A value the row's column cannot carry — a carried column meeting
        // new data of another type — stays in the residual text, its slot
        // null; the key is `placed` only when the column took the value.
        placed.clear();
        for ((key, _), builder) in columns.iter().zip(builders.iter_mut()) {
            if builder.append(props.get(key)) {
                placed.push(key.as_str());
            }
        }
        residual.push(residual_json(props, &placed)?);
    }
    Ok((builders, residual))
}

/// One node row group's batch under `columns` (ADR-0534): the reserved
/// head, the placed columns, the residual tail.
pub(crate) fn node_wide_batch(
    columns: &[(String, ColumnType)],
    nodes: &[Node],
) -> Result<RecordBatch> {
    wide_batch(
        Kind::Node,
        columns,
        vec![
            Arc::new(Int64Array::from(
                nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
            )),
            labels_column(nodes),
        ],
        nodes.iter().map(|node| node.properties()),
    )
}

/// One relationship row group's batch under `columns` (ADR-0534).
pub(crate) fn rel_wide_batch(
    columns: &[(String, ColumnType)],
    rels: &[Relationship],
) -> Result<RecordBatch> {
    wide_batch(
        Kind::Rel,
        columns,
        vec![
            Arc::new(Int64Array::from(
                rels.iter().map(|r| r.id).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rels.iter().map(|r| r.start).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rels.iter().map(|r| r.end).collect::<Vec<_>>(),
            )),
            Arc::new(StringArray::from(
                rels.iter().map(|r| r.rel_type()).collect::<Vec<_>>(),
            )),
        ],
        rels.iter().map(|rel| rel.properties()),
    )
}

/// The shared tail of the wide batch builders (ADR-0534): each row's
/// values placed under `columns` beside the kind's reserved `head`
/// arrays, the residual text column last, one batch under the kind's
/// wide schema.
fn wide_batch<'p>(
    kind: Kind,
    columns: &[(String, ColumnType)],
    head: Vec<ArrayRef>,
    rows: impl ExactSizeIterator<Item = &'p PropertyMap>,
) -> Result<RecordBatch> {
    let (builders, residual) = if columns.is_empty() {
        let residual = rows
            .map(|props| {
                serde_json::to_string(props)
                    .map(Some)
                    .map_err(|e| Error::storage(e.to_string()))
            })
            .collect::<Result<Vec<_>>>()?;
        (Vec::new(), residual)
    } else {
        place_columns(columns, rows)?
    };
    let mut arrays = head;
    for builder in builders {
        arrays.push(builder.finish()?);
    }
    arrays.push(Arc::new(StringArray::from(residual)));
    RecordBatch::try_new(wide_schema(kind, columns), arrays)
        .map_err(|e| Error::storage(e.to_string()))
}

/// How many rows of `source` can be copied into `target` in one batch (ADR-0086).
pub(crate) fn max_copied_batch_rows(source: &Schema, target: &Schema) -> usize {
    let missing = missing_promoted_vector_row_bytes(source, target);
    crate::codec::parquet::decode_batch_rows(missing)
}

/// Adapt a copied batch into the target part's schema (ADR-0534): a
/// column the source holds by name carries its rows over — a copied row
/// keeps its values, its promoted columns and its residual text alike —
/// and a target column the source lacks arrives null, the
/// carried-forward slots of rows the source part never held. A same-named
/// column of another type, or a source column the target lacks, is a
/// typed refusal: the copy path re-reads a value, never re-derives it.
///
/// Missing promoted vector columns are allocated as null lists within the
/// batch allocation budget (ADR-0086), capped by [`max_copied_batch_rows`]
/// before reaching this function.
pub(crate) fn adapt_copied_batch(batch: &RecordBatch, schema: &Schema) -> Result<RecordBatch> {
    let source_schema = batch.schema();
    let mismatch = |name: &str| {
        Error::storage(format!(
            "copied column {name} does not match the part's column"
        ))
    };
    let mut columns: Vec<Option<ArrayRef>> = vec![None; schema.fields().len()];
    for (src_idx, src_field) in source_schema.fields().iter().enumerate() {
        let target_idx = schema
            .index_of(src_field.name())
            .map_err(|_| mismatch(src_field.name()))?;
        if schema.field(target_idx) != src_field.as_ref() {
            return Err(mismatch(src_field.name()));
        }
        columns[target_idx] = Some(Arc::clone(batch.column(src_idx)));
    }
    let mut finished = Vec::with_capacity(columns.len());
    for (target_idx, target_field) in schema.fields().iter().enumerate() {
        let column = match columns[target_idx].take() {
            Some(col) => col,
            None => {
                let (_, ty) =
                    promoted_field(target_field).ok_or_else(|| mismatch(target_field.name()))?;
                ColumnBuilder::nulls(ty, batch.num_rows())?
            }
        };
        finished.push(column);
    }
    RecordBatch::try_new(Arc::new(schema.clone()), finished)
        .map_err(|e| Error::storage(e.to_string()))
}
