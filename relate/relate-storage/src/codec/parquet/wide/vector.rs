//! Promoted vector columns in wide-column Parquet shards (ADR-0534 extension):
//! one Arrow `FixedSizeList` column per promoted vector property key, carrying
//! the declared coordinate kind in Arrow field metadata (`relate.value_type`)
//! and the stored family's packed element width on disk — zero JSON and zero
//! base64 on both write and open.

use std::collections::HashMap;
use std::num::NonZeroU16;
use std::sync::Arc;

use arrow::array::{
    Array, ArrayRef, FixedSizeBinaryArray, FixedSizeListArray, Float16Array, Float32Array,
    Float64Array, Int16Array, Int32Array, Int64Array, Int8Array, NullBufferBuilder,
};
use arrow::datatypes::{ArrowPrimitiveType, DataType, Field, Float16Type};
use arrow::record_batch::RecordBatch;
use relate_core::{Error, Result, Value, VectorCoordKind};
use relate_model::{
    arrow_vector_value_type, VectorCoords, VectorFamily, ARROW_VALUE_TYPE_KEY,
    ARROW_VECTOR_VALUE_TYPE_PREFIX, VECTOR_DIMENSION_RANGE,
};

type HalfF16 = <Float16Type as ArrowPrimitiveType>::Native;

/// The most coordinates a promoted vector column carries. Matches the
/// vector dimension domain (`1..=4096`, [`VECTOR_DIMENSION_RANGE`]).
/// Empty vectors (`dim == 0`) and wider vectors stay in the residual column.
#[cfg(test)]
pub(crate) const MAX_PROMOTED_VECTOR_DIM: usize = *VECTOR_DIMENSION_RANGE.end() as usize;

const _: () = assert!(*VECTOR_DIMENSION_RANGE.end() <= u16::MAX as i64);

/// The most decoded vector bytes across all promoted vector columns in one row
/// (64 KiB/row). With `DECODE_BATCH_ROWS` = 1024, a batch allocates at most
/// 64 MiB of Arrow vector child slots even when all outer rows are null (ADR-0086).
pub(crate) const MAX_PROMOTED_VECTOR_ROW_BYTES: u64 = 64 * 1024;

pub(in crate::codec::parquet) fn valid_dim(len: usize) -> Option<NonZeroU16> {
    NonZeroU16::new(u16::try_from(len).ok()?)
        .filter(|d| VECTOR_DIMENSION_RANGE.contains(&i64::from(d.get())))
}

/// The Arrow physical element type stored in a promoted vector column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ElementKind {
    F32,
    F64,
    F16,
    Bf16,
    I8,
    I16,
    I32,
    I64,
}

impl ElementKind {
    pub(super) fn from_shape(coord: VectorCoordKind, family: VectorFamily) -> Option<Self> {
        if !family.pairs_with(coord) {
            return None;
        }
        match (family, coord) {
            (VectorFamily::F32, VectorCoordKind::Float32) => Some(Self::F32),
            (VectorFamily::F64, VectorCoordKind::Float64) => Some(Self::F64),
            (VectorFamily::F16, VectorCoordKind::Float16) => Some(Self::F16),
            (VectorFamily::Bf16, VectorCoordKind::BFloat16) => Some(Self::Bf16),
            (VectorFamily::I64, VectorCoordKind::Int8) => Some(Self::I8),
            (VectorFamily::I64, VectorCoordKind::Int16) => Some(Self::I16),
            (VectorFamily::I64, VectorCoordKind::Int32) => Some(Self::I32),
            (
                VectorFamily::I64,
                VectorCoordKind::Int64
                | VectorCoordKind::Float16
                | VectorCoordKind::BFloat16
                | VectorCoordKind::Float32
                | VectorCoordKind::Float64,
            ) => Some(Self::I64),
            _ => None,
        }
    }

    pub(super) const fn data_type(self) -> DataType {
        match self {
            Self::F32 => DataType::Float32,
            Self::F64 => DataType::Float64,
            Self::F16 => DataType::Float16,
            Self::Bf16 => DataType::FixedSizeBinary(2),
            Self::I8 => DataType::Int8,
            Self::I16 => DataType::Int16,
            Self::I32 => DataType::Int32,
            Self::I64 => DataType::Int64,
        }
    }

    pub(super) fn from_data_type(dt: &DataType) -> Option<Self> {
        match dt {
            DataType::Float32 => Some(Self::F32),
            DataType::Float64 => Some(Self::F64),
            DataType::Float16 => Some(Self::F16),
            DataType::FixedSizeBinary(2) => Some(Self::Bf16),
            DataType::Int8 => Some(Self::I8),
            DataType::Int16 => Some(Self::I16),
            DataType::Int32 => Some(Self::I32),
            DataType::Int64 => Some(Self::I64),
            _ => None,
        }
    }

    pub(super) const fn family(self) -> VectorFamily {
        match self {
            Self::F32 => VectorFamily::F32,
            Self::F64 => VectorFamily::F64,
            Self::F16 => VectorFamily::F16,
            Self::Bf16 => VectorFamily::Bf16,
            Self::I8 | Self::I16 | Self::I32 | Self::I64 => VectorFamily::I64,
        }
    }

    /// Decoded coordinate bytes of one vector value at `dim` (ADR-0086, ADR-0818).
    pub(super) const fn row_bytes(self, dim: NonZeroU16) -> u64 {
        (dim.get() as u64) * (self.family().width() as u64)
    }
}

/// The fixed shape of one promoted vector column: declared coordinate kind,
/// stored buffer family (ADR-0706, ADR-0735, ADR-0736), and fixed dimension.
///
/// Keying promotion on all three keeps the `Int` family legal under float kinds
/// at full `i64` range (ADR-0735) without coercing a value or widening a
/// half-width column: `(coord, family)` maps bijectively to `(metadata,
/// child DataType)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VectorColumn {
    coord: VectorCoordKind,
    element: ElementKind,
    dim: NonZeroU16,
}

impl VectorColumn {
    fn from_parts(coord: VectorCoordKind, element: ElementKind, dim: usize) -> Option<Self> {
        let dim = valid_dim(dim)?;
        if ElementKind::from_shape(coord, element.family()) != Some(element) {
            return None;
        }
        Some(Self {
            coord,
            element,
            dim,
        })
    }

    pub(crate) fn dim_i32(self) -> i32 {
        i32::from(self.dim.get())
    }

    pub(crate) fn dim_usize(self) -> usize {
        usize::from(self.dim.get())
    }

    /// The promoted column for vectors of `coord`, `family` and `dim`
    /// coordinates: `None` for an empty or over-wide dimension, which stays
    /// in the residual column.
    pub(crate) fn new(coord: VectorCoordKind, family: VectorFamily, dim: usize) -> Option<Self> {
        let element = ElementKind::from_shape(coord, family)?;
        Self::from_parts(coord, element, dim)
    }

    /// Arrow child element type for this promoted vector column.
    pub(super) fn item_data_type(self) -> DataType {
        self.element.data_type()
    }

    fn item_field(self) -> Arc<Field> {
        Arc::new(Field::new("item", self.item_data_type(), false))
    }

    /// The Arrow schema `Field` for this promoted vector column.
    pub(super) fn field(self, name: String) -> Field {
        let mut metadata = HashMap::with_capacity(1);
        metadata.insert(
            ARROW_VALUE_TYPE_KEY.to_owned(),
            arrow_vector_value_type(self.coord),
        );
        Field::new(
            name,
            DataType::FixedSizeList(self.item_field(), self.dim_i32()),
            true,
        )
        .with_metadata(metadata)
    }

    /// Recover a [`VectorColumn`] from an Arrow `Field` — the exact inverse of
    /// [`Self::field`]. Refuses missing/extra metadata, nullable items, out-of-
    /// range dimensions, or mismatched `(coord, child DataType)` pairs.
    pub(super) fn of_field(field: &Field) -> Option<Self> {
        if !field.is_nullable() {
            return None;
        }
        let DataType::FixedSizeList(item, size) = field.data_type() else {
            return None;
        };
        let dim = usize::try_from(*size).ok()?;
        if item.name() != "item" || item.is_nullable() || !item.metadata().is_empty() {
            return None;
        }
        if field.metadata().len() != 1 {
            return None;
        }
        let marker = field.metadata().get(ARROW_VALUE_TYPE_KEY)?;
        let coord_name = marker.strip_prefix(ARROW_VECTOR_VALUE_TYPE_PREFIX)?;
        let coord = VectorCoordKind::from_canonical_name(coord_name)?;
        let element = ElementKind::from_data_type(item.data_type())?;
        Self::from_parts(coord, element, dim)
    }

    /// Decoded in-memory bytes of one non-null vector value, for the ADR-0086
    /// row envelope and promotion budget. Coordinates in the integer families
    /// are retained as `i64` in memory (8 bytes each) even when packed in
    /// Arrow as narrow integers (Int8/Int16/Int32).
    pub(super) fn decoded_bytes(self) -> u64 {
        self.element.row_bytes(self.dim)
    }
}

/// Flat contiguous builder for one promoted vector column across a row group.
pub(super) struct VectorBuilder {
    spec: VectorColumn,
    nulls: NullBufferBuilder,
    values: VectorValueBuf,
}

enum VectorValueBuf {
    F32(Vec<f32>),
    F64(Vec<f64>),
    F16(Vec<HalfF16>),
    Bf16(Vec<u8>),
    I8(Vec<i8>),
    I16(Vec<i16>),
    I32(Vec<i32>),
    I64(Vec<i64>),
}

fn append_narrow_ints<T: TryFrom<i64>>(buf: &mut Vec<T>, xs: &[i64]) -> bool {
    let start = buf.len();
    for &x in xs {
        let Ok(v) = T::try_from(x) else {
            buf.truncate(start);
            return false;
        };
        buf.push(v);
    }
    true
}

impl VectorBuilder {
    pub(super) fn new(spec: VectorColumn, rows: usize) -> Self {
        let values = match spec.element {
            ElementKind::F32 => VectorValueBuf::F32(Vec::new()),
            ElementKind::F64 => VectorValueBuf::F64(Vec::new()),
            ElementKind::F16 => VectorValueBuf::F16(Vec::new()),
            ElementKind::Bf16 => VectorValueBuf::Bf16(Vec::new()),
            ElementKind::I8 => VectorValueBuf::I8(Vec::new()),
            ElementKind::I16 => VectorValueBuf::I16(Vec::new()),
            ElementKind::I32 => VectorValueBuf::I32(Vec::new()),
            ElementKind::I64 => VectorValueBuf::I64(Vec::new()),
        };
        Self {
            spec,
            nulls: NullBufferBuilder::new(rows),
            values,
        }
    }

    pub(super) fn append_null(&mut self) {
        let dim = self.spec.dim_usize();
        match &mut self.values {
            VectorValueBuf::F32(v) => v.resize(v.len() + dim, 0.0),
            VectorValueBuf::F64(v) => v.resize(v.len() + dim, 0.0),
            VectorValueBuf::F16(v) => v.resize(v.len() + dim, HalfF16::from_bits(0)),
            VectorValueBuf::Bf16(v) => v.resize(v.len() + dim * 2, 0),
            VectorValueBuf::I8(v) => v.resize(v.len() + dim, 0),
            VectorValueBuf::I16(v) => v.resize(v.len() + dim, 0),
            VectorValueBuf::I32(v) => v.resize(v.len() + dim, 0),
            VectorValueBuf::I64(v) => v.resize(v.len() + dim, 0),
        }
        self.nulls.append_null();
    }

    /// Append a vector if it matches this column's exact `(coord, family, dim)`
    /// shape; otherwise append a null slot and return `false` so the caller
    /// routes the value into the residual column without coercion.
    pub(super) fn append_vector(&mut self, coord: VectorCoordKind, coords: &VectorCoords) -> bool {
        if coord != self.spec.coord || coords.len() != self.spec.dim_usize() {
            self.append_null();
            return false;
        }
        let appended = match (&mut self.values, coords) {
            (VectorValueBuf::F32(buf), VectorCoords::F32(xs)) => {
                buf.extend_from_slice(xs);
                true
            }
            (VectorValueBuf::F64(buf), VectorCoords::F64(xs)) => {
                buf.extend_from_slice(xs);
                true
            }
            (VectorValueBuf::F16(buf), VectorCoords::F16(xs)) => {
                buf.extend(xs.iter().map(|&b| HalfF16::from_bits(b)));
                true
            }
            (VectorValueBuf::Bf16(buf), VectorCoords::Bf16(xs)) => {
                for &b in xs.iter() {
                    buf.extend_from_slice(&b.to_le_bytes());
                }
                true
            }
            (VectorValueBuf::I8(buf), VectorCoords::Int(xs)) => append_narrow_ints(buf, xs),
            (VectorValueBuf::I16(buf), VectorCoords::Int(xs)) => append_narrow_ints(buf, xs),
            (VectorValueBuf::I32(buf), VectorCoords::Int(xs)) => append_narrow_ints(buf, xs),
            (VectorValueBuf::I64(buf), VectorCoords::Int(xs)) => {
                buf.extend_from_slice(xs);
                true
            }
            _ => false,
        };
        if appended {
            self.nulls.append_non_null();
        } else {
            self.append_null();
        }
        appended
    }

    pub(super) fn finish(mut self) -> Result<ArrayRef> {
        let child: ArrayRef = match self.values {
            VectorValueBuf::F32(v) => Arc::new(Float32Array::from(v)),
            VectorValueBuf::F64(v) => Arc::new(Float64Array::from(v)),
            VectorValueBuf::F16(v) => Arc::new(Float16Array::from(v)),
            VectorValueBuf::Bf16(v) => Arc::new(
                FixedSizeBinaryArray::try_new(2, arrow::buffer::Buffer::from_vec(v), None)
                    .map_err(|e| Error::storage(e.to_string()))?,
            ),
            VectorValueBuf::I8(v) => Arc::new(Int8Array::from(v)),
            VectorValueBuf::I16(v) => Arc::new(Int16Array::from(v)),
            VectorValueBuf::I32(v) => Arc::new(Int32Array::from(v)),
            VectorValueBuf::I64(v) => Arc::new(Int64Array::from(v)),
        };
        Ok(Arc::new(FixedSizeListArray::new(
            self.spec.item_field(),
            self.spec.dim_i32(),
            child,
            self.nulls.finish(),
        )))
    }
}

fn widen_ints<T: Copy + Into<i64>>(xs: &[T]) -> VectorCoords {
    let ints: Arc<[i64]> = xs.iter().map(|&x| x.into()).collect();
    VectorCoords::from_int(ints)
}

/// Decoded batch reader for one promoted vector column: downcasts the
/// `FixedSizeListArray` and its primitive child once per batch.
pub(in crate::codec::parquet) struct VectorValues<'a> {
    spec: VectorColumn,
    list: &'a FixedSizeListArray,
    child: VectorChild<'a>,
}

enum VectorChild<'a> {
    F32(&'a Float32Array),
    F64(&'a Float64Array),
    F16(&'a Float16Array),
    Bf16(&'a FixedSizeBinaryArray),
    I8(&'a Int8Array),
    I16(&'a Int16Array),
    I32(&'a Int32Array),
    I64(&'a Int64Array),
}

impl<'a> VectorValues<'a> {
    pub(super) fn column(batch: &'a RecordBatch, index: usize, spec: VectorColumn) -> Result<Self> {
        let wrong = || {
            Error::storage(format!(
                "wide column {index} does not carry {spec:?} values"
            ))
        };
        let list = batch
            .column(index)
            .as_any()
            .downcast_ref::<FixedSizeListArray>()
            .ok_or_else(wrong)?;
        if list.value_length() != spec.dim_i32() {
            return Err(wrong());
        }
        let values = list.values();
        let child = match spec.element {
            ElementKind::F32 => VectorChild::F32(values.as_any().downcast_ref().ok_or_else(wrong)?),
            ElementKind::F64 => VectorChild::F64(values.as_any().downcast_ref().ok_or_else(wrong)?),
            ElementKind::F16 => VectorChild::F16(values.as_any().downcast_ref().ok_or_else(wrong)?),
            ElementKind::Bf16 => {
                let arr: &'a FixedSizeBinaryArray =
                    values.as_any().downcast_ref().ok_or_else(wrong)?;
                if arr.value_length() != 2 {
                    return Err(wrong());
                }
                VectorChild::Bf16(arr)
            }
            ElementKind::I8 => VectorChild::I8(values.as_any().downcast_ref().ok_or_else(wrong)?),
            ElementKind::I16 => VectorChild::I16(values.as_any().downcast_ref().ok_or_else(wrong)?),
            ElementKind::I32 => VectorChild::I32(values.as_any().downcast_ref().ok_or_else(wrong)?),
            ElementKind::I64 => VectorChild::I64(values.as_any().downcast_ref().ok_or_else(wrong)?),
        };
        Ok(Self { spec, list, child })
    }

    pub(super) fn carries(&self, i: usize) -> bool {
        !self.list.is_null(i)
    }

    pub(super) fn row_bytes(&self) -> u64 {
        // Arrow `FixedSizeList` allocates its child elements contiguously for
        // every row in the batch, null or carried, so the row envelope charges
        // the packed column width unconditionally to bound decoded allocations.
        self.spec.decoded_bytes()
    }

    /// Decode row `i`'s vector directly into its packed `VectorCoords` buffer
    /// and validate through [`Value::try_vector`] (rejecting crafted non-finite
    /// floats or out-of-range values without panicking).
    pub(super) fn value(&self, i: usize) -> Result<Option<Value>> {
        if self.list.is_null(i) {
            return Ok(None);
        }
        let dim = self.spec.dim_usize();
        let offset = self.list.value_offset_at(i);
        let end = offset + dim;
        // Arrow/Parquet may mark child placeholder slots under *null* outer
        // list rows as null even when `item` is non-nullable; refuse any null
        // coordinate inside a non-null vector row instead.
        if let Some(child_nulls) = self.list.values().nulls() {
            if child_nulls.slice(offset, dim).null_count() > 0 {
                return Err(Error::storage(
                    "wide vector column contains null coordinates",
                ));
            }
        }
        let coords = match self.child {
            VectorChild::F32(a) => {
                let slice: Arc<[f32]> = Arc::from(&a.values()[offset..end]);
                VectorCoords::from_f32(slice)
            }
            VectorChild::F64(a) => {
                let slice: Arc<[f64]> = Arc::from(&a.values()[offset..end]);
                VectorCoords::from_f64(slice)
            }
            VectorChild::F16(a) => {
                let bits: Arc<[u16]> = a.values()[offset..end]
                    .iter()
                    .map(|h| h.to_bits())
                    .collect();
                VectorCoords::from_f16_bits(bits)
            }
            VectorChild::Bf16(a) => {
                let byte_start = (a.offset() + offset) * 2;
                let raw = &a.value_data()[byte_start..byte_start + dim * 2];
                let (chunks, rest) = raw.as_chunks::<2>();
                debug_assert!(rest.is_empty());
                let bits: Arc<[u16]> = chunks.iter().map(|c| u16::from_le_bytes(*c)).collect();
                VectorCoords::from_bf16_bits(bits)
            }
            VectorChild::I8(a) => widen_ints(&a.values()[offset..end]),
            VectorChild::I16(a) => widen_ints(&a.values()[offset..end]),
            VectorChild::I32(a) => widen_ints(&a.values()[offset..end]),
            VectorChild::I64(a) => {
                let slice: Arc<[i64]> = Arc::from(&a.values()[offset..end]);
                VectorCoords::from_int(slice)
            }
        };
        Value::try_vector(self.spec.coord, coords)
            .map(Some)
            .map_err(|msg| Error::storage(format!("wide vector column: {msg}")))
    }
}

/// Tune writer properties for promoted vector columns: disable dictionary encoding
/// and increase batch write size (ADR-0818).
pub(in crate::codec::parquet) fn tune_vector_writer_properties(
    mut builder: parquet::file::properties::WriterPropertiesBuilder,
    schema: &arrow::datatypes::Schema,
) -> Result<parquet::file::properties::WriterProperties> {
    use parquet::arrow::ArrowSchemaConverter;
    let vector_roots: std::collections::BTreeSet<&str> = schema
        .fields()
        .iter()
        .filter(|field| {
            matches!(
                super::ColumnType::of_field(field),
                Some(super::ColumnType::Vector(_))
            )
        })
        .map(|field| field.name().as_str())
        .collect();
    if !vector_roots.is_empty() {
        // Batch leaf writes at 65,536 elements (128 KiB for f16, 256 KiB for
        // f32 — well inside the 1 MiB page size limit) instead of parquet-rs's
        // 1024-element default, which otherwise invokes the column writer once
        // per vector and costs ~5x extra CPU on 16-bit FLBA columns.
        builder = builder.set_write_batch_size(65_536);
        let parquet_schema = ArrowSchemaConverter::new()
            .convert(schema)
            .map_err(|e| Error::storage(e.to_string()))?;
        for col in parquet_schema.columns() {
            if col
                .path()
                .parts()
                .first()
                .is_some_and(|root| vector_roots.contains(root.as_str()))
            {
                builder = builder.set_column_dictionary_enabled(col.path().clone(), false);
            }
        }
    }
    Ok(builder.build())
}

/// The declared vector row bytes for an Arrow child data type and valid dimension (ADR-0086).
pub(in crate::codec::parquet) fn declared_vector_bytes(
    dt: &DataType,
    dim: NonZeroU16,
) -> Option<u64> {
    ElementKind::from_data_type(dt).map(|elem| elem.row_bytes(dim))
}

#[cfg(test)]
#[path = "vector_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "vector_budget_tests.rs"]
mod budget_tests;
