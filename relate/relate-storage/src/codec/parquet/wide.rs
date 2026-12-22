//! Wide-column shard schema decision (ADR-0534, ADR-0864). A kind's promoted
//! columns come from its global property counts: a key present on at least
//! [`PROMOTE_UP`] of the kind's rows (or, when the store's previous parts
//! already promoted it, [`PROMOTE_DOWN`] of them), with one consistent flat
//! type, becomes a column; every other key stays in the residual tagged-JSON
//! column. Columns carried by a previous part the unit copies rows from are
//! added by the copy path, not here — copied rows are re-read, never
//! re-derived.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use arrow::array::{Array, BooleanArray, Float64Array, Int64Array, StringArray};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::RecordBatch;
use relate_core::{Error, PropertyMap, Result, Value};
use relate_engine_api::{GlobalCounts, KeyShape, ValueShape};

use crate::snapshot::Kind;

mod batch;
mod vector;
pub(crate) use batch::{
    adapt_copied_batch, max_copied_batch_rows, node_wide_batch, rel_wide_batch,
};
pub(in crate::codec::parquet) use vector::tune_vector_writer_properties;
pub(super) use vector::{declared_vector_bytes, valid_dim};
pub(crate) use vector::{VectorColumn, MAX_PROMOTED_VECTOR_ROW_BYTES};

pub(crate) const MAX_VECTOR_DECODE_BATCH_BYTES: u64 =
    (super::DECODE_BATCH_ROWS as u64) * MAX_PROMOTED_VECTOR_ROW_BYTES;

use vector::VectorValues;

/// The value shapes a promoted column can carry (ADR-0534, extended with
/// fixed-size vector columns). Every other `Value` variant stays in the
/// residual column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ColumnType {
    Bool,
    Int,
    Float,
    Str,
    Vector(VectorColumn),
}

impl ColumnType {
    /// The column a counted value shape names (ADR-0864): the scalar shapes
    /// directly, a vector shape when its kind, family and dimension make a
    /// column; `None` for the residual shape.
    pub(crate) fn of_shape(shape: ValueShape) -> Option<Self> {
        match shape {
            ValueShape::Bool => Some(Self::Bool),
            ValueShape::Int => Some(Self::Int),
            ValueShape::Float => Some(Self::Float),
            ValueShape::Str => Some(Self::Str),
            ValueShape::Vector { coord, family, dim } => {
                VectorColumn::new(coord, family, dim).map(Self::Vector)
            }
            ValueShape::Other => None,
        }
    }
}

/// The share of a kind's rows a key must be present on to be promoted
/// (ADR-0534, ADR-0864): at least one half.
const PROMOTE_UP: (u64, u64) = (1, 2);

/// The share a key the store's previous parts already promoted must stay
/// above to keep its column (ADR-0864): at least one quarter. Below
/// [`PROMOTE_UP`], so a key near the boundary does not flip with each
/// checkpoint.
const PROMOTE_DOWN: (u64, u64) = (1, 4);

/// Whether `present` out of `rows` meets `share` — the one spelling of the
/// threshold test.
fn meets(present: u64, rows: u64, (num, den): (u64, u64)) -> bool {
    rows > 0 && u128::from(present) * u128::from(den) >= u128::from(rows) * u128::from(num)
}

/// The promoted `(key, type)` columns a kind's `counts` choose, most
/// deserving first (ADR-0864): a key `previous` parts already promoted with
/// the same type stays while it meets [`PROMOTE_DOWN`], any other key needs
/// [`PROMOTE_UP`]; previously promoted keys come first, then the highest
/// presence, ties by key — so the writer's column cap and vector budget cut
/// the tail, never a stable column. A key over [`MAX_PROMOTED_KEY_BYTES`], a
/// mixed key and a key with a residual value stay out.
pub(crate) fn decide_columns(
    counts: &GlobalCounts,
    previous: &[(String, ColumnType)],
) -> Vec<(String, ColumnType)> {
    let mut chosen: Vec<Chosen<'_>> = Vec::new();
    for (key, key_counts) in &counts.keys {
        if !promotable_key(key) {
            continue;
        }
        let KeyShape::Flat(shape) = key_counts.shape() else {
            continue;
        };
        let Some(ty) = ColumnType::of_shape(shape) else {
            continue;
        };
        let present = key_counts.non_null();
        let kept = previous
            .iter()
            .any(|(held, held_ty)| held == key && *held_ty == ty);
        let share = if kept { PROMOTE_DOWN } else { PROMOTE_UP };
        if meets(present, counts.rows, share) {
            chosen.push(Chosen {
                kept,
                present,
                key,
                ty,
            });
        }
    }
    // Kept first, then most present, then key order (`keys` is sorted and
    // the sort is stable).
    chosen.sort_by(|a, b| b.kept.cmp(&a.kept).then(b.present.cmp(&a.present)));
    chosen
        .into_iter()
        .map(|chosen| (chosen.key.clone(), chosen.ty))
        .collect()
}

/// One key [`decide_columns`] promotes, with what its order reads.
struct Chosen<'k> {
    /// The store's previous parts already promote it with this type.
    kept: bool,
    /// The rows holding a value of it.
    present: u64,
    key: &'k String,
    ty: ColumnType,
}

/// The counts of the rows `props_of` yields by one fold over them — the
/// walk route (ADR-0864) for a graph that keeps no counters. `props_of`
/// returns each visible row's properties by id; an id with no visible row is
/// skipped and does not count toward the denominator.
pub(crate) fn count_rows(
    ids: &[i64],
    mut props_of: impl FnMut(i64) -> Option<Arc<PropertyMap>>,
) -> GlobalCounts {
    let mut counts = GlobalCounts::default();
    for &id in ids {
        if let Some(props) = props_of(id) {
            counts.observe_row(props.iter());
        }
    }
    counts
}

/// The promoted columns of the rows `props_of` yields, in key order, as a
/// fresh store (no previous parts, no carried columns) writes them: the walk
/// route end to end, through the column cap and vector budget.
#[cfg(test)]
pub(super) fn derive_columns(
    ids: &[i64],
    props_of: impl FnMut(i64) -> Option<Arc<PropertyMap>>,
) -> Vec<(String, ColumnType)> {
    merge_columns(
        &[],
        decide_columns(&count_rows(ids, props_of), &[]),
        MIN_COLUMN_CAP,
    )
}

/// Prefix every promoted column name carries, so a property key can never
/// collide with a reserved column (`id`, `labels`, `type`, `start_id`,
/// `end_id`, `properties`) — a key named `id` or `properties` is
/// representable (ADR-0534).
pub(super) const COLUMN_PREFIX: &str = "p_";

/// The fewest new promoted columns a part may take (ADR-0534): the cap the
/// writer always had, now the floor of the derived cap
/// ([`Kind::column_cap`](crate::snapshot::Kind)).
pub(crate) const MIN_COLUMN_CAP: usize = 32;

/// The most promoted columns any part carries (ADR-0864): the derived cap's
/// ceiling and the reader's bound. A part's leaf columns are its kind's
/// reserved leaves plus its promoted columns plus the residual, which keeps
/// the ADR-0086 page envelope a bounded, plannable row count; keys beyond
/// the cap stay residual. A part written under the old fixed cap of 32 is
/// within it, and a part over 32 columns is refused by a reader that still
/// holds the old bound.
pub(crate) const COLUMN_CEILING: usize = 512;

/// The most bytes a promoted column's key carries (ADR-0534). A key's
/// bytes become the column's name and repeat in every row group's
/// metadata, so an unbounded key could push a one-row shard's footer
/// past the cap every candidate is preflighted against — and a one-row
/// file cannot be halved, so its checkpoint would fail forever. Keys
/// over the bound stay in the residual column, and a part claiming one
/// is refused on read.
pub(crate) const MAX_PROMOTED_KEY_BYTES: usize = 64 * 1024;

/// Whether `key` may name a promoted column at all: the one spelling of the
/// [`MAX_PROMOTED_KEY_BYTES`] bound, read by the writer's decision and the
/// reader's field check alike.
fn promotable_key(key: &str) -> bool {
    key.len() <= MAX_PROMOTED_KEY_BYTES
}

/// The most bytes the names of one part's promoted columns carry together
/// (ADR-0864). The names repeat in the schema and in every row group's column
/// metadata, so with the column cap up to 512 the per-key bound alone no
/// longer keeps a one-row file's footer — which cannot be halved — inside the
/// metadata bound. The total is the old worst case, 32 keys of the largest
/// size: new promotions stop at it, carried columns are never dropped for it.
pub(crate) const MAX_PROMOTED_KEY_TOTAL_BYTES: usize = 32 * MAX_PROMOTED_KEY_BYTES;

/// The decoded in-memory bytes of `ty` on each row (0 for non-vector columns).
fn vector_row_bytes(ty: ColumnType) -> u64 {
    match ty {
        ColumnType::Vector(v) => v.decoded_bytes(),
        _ => 0,
    }
}

/// Sum the decoded bytes per row across all promoted vector columns in `columns`.
pub(crate) fn sum_vector_row_bytes(columns: &[(String, ColumnType)]) -> u64 {
    columns
        .iter()
        .map(|(_, ty)| vector_row_bytes(*ty))
        .fold(0u64, |acc, b| acc.saturating_add(b))
}

/// Accumulator bounding newly promoted columns to the part's `cap` and
/// newly promoted vector bytes to [`MAX_PROMOTED_VECTOR_ROW_BYTES`] (ADR-0086,
/// ADR-0534, ADR-0864). Carried columns are mandatory and exempt from the
/// cap, which limits new promotions only: a store that grew past the size a
/// cap was derived for never drops a column.
struct PromotedColumns {
    columns: BTreeMap<String, ColumnType>,
    vector_row_bytes: u64,
    /// The bytes of the column names held so far, against
    /// [`MAX_PROMOTED_KEY_TOTAL_BYTES`].
    key_bytes: usize,
    cap: usize,
}

impl PromotedColumns {
    fn from_carried(carried: &[(String, ColumnType)], cap: usize) -> Self {
        assert!(
            carried.len() <= COLUMN_CEILING,
            "a carried column set over the ceiling breaks the page envelope's row bound"
        );
        Self {
            columns: carried.iter().cloned().collect(),
            vector_row_bytes: sum_vector_row_bytes(carried),
            key_bytes: carried.iter().map(|(key, _)| key.len()).sum(),
            cap,
        }
    }

    fn try_insert(&mut self, key: String, ty: ColumnType) {
        if self.columns.len() >= self.cap || self.columns.contains_key(&key) {
            return;
        }
        if self.key_bytes + key.len() > MAX_PROMOTED_KEY_TOTAL_BYTES {
            return;
        }
        if let ColumnType::Vector(v) = ty {
            let Some(next) = self
                .vector_row_bytes
                .checked_add(v.decoded_bytes())
                .filter(|&n| n <= MAX_PROMOTED_VECTOR_ROW_BYTES)
            else {
                return;
            };
            self.vector_row_bytes = next;
        }
        self.key_bytes += key.len();
        self.columns.insert(key, ty);
    }

    fn into_vec(self) -> Vec<(String, ColumnType)> {
        self.columns.into_iter().collect()
    }
}

/// One part's columns: the previous parts' carried columns — a copied row
/// keeps its values only through them — plus the kind's decided columns
/// ([`decide_columns`], most deserving first) the carried set does not
/// already hold, at most `cap` together (carried columns beyond it stay). A
/// carried key meeting new values of another type keeps its column: those
/// values take the residual column per row, the copied rows keep theirs.
pub(crate) fn merge_columns(
    carried: &[(String, ColumnType)],
    derived: Vec<(String, ColumnType)>,
    cap: usize,
) -> Vec<(String, ColumnType)> {
    // Carried keys are mandatory: a copied row's values live only in
    // their columns. They are all kept — the caller never merges a
    // carried set over the column ceiling, the invariant COLUMN_CEILING
    // exists to keep enforceable (ADR-0086) — and derived keys fill what is
    // left within the column and vector row budget, in the order given.
    let mut promoted = PromotedColumns::from_carried(carried, cap);
    for (key, ty) in derived {
        promoted.try_insert(key, ty);
    }
    promoted.into_vec()
}

impl ColumnType {
    /// The Arrow `Field` this column is written as (nullable, with vector
    /// metadata where `self` is [`Self::Vector`]).
    fn field(self, name: String) -> Field {
        match self {
            Self::Bool => Field::new(name, DataType::Boolean, true),
            Self::Int => Field::new(name, DataType::Int64, true),
            Self::Float => Field::new(name, DataType::Float64, true),
            Self::Str => Field::new(name, DataType::Utf8, true),
            Self::Vector(v) => v.field(name),
        }
    }

    /// The inverse of [`Self::field`]: the promoted column type a `field`
    /// carries, `None` for anything that is not a promoted column shape.
    fn of_field(field: &Field) -> Option<Self> {
        if let Some(vec_col) = VectorColumn::of_field(field) {
            return Some(Self::Vector(vec_col));
        }
        if !field.metadata().is_empty() {
            return None;
        }
        match field.data_type() {
            DataType::Boolean => Some(Self::Bool),
            DataType::Int64 => Some(Self::Int),
            DataType::Float64 => Some(Self::Float),
            DataType::Utf8 => Some(Self::Str),
            _ => None,
        }
    }
}

/// Helper extracting a promoted column's property key and type from an Arrow `Field`.
fn promoted_field(field: &Field) -> Option<(&str, ColumnType)> {
    let key = field.name().strip_prefix(COLUMN_PREFIX)?;
    if !promotable_key(key) {
        return None;
    }
    let ty = ColumnType::of_field(field)?;
    Some((key, ty))
}

/// The wide schema of one part: the kind's fixed columns, the promoted
/// property columns in `columns` order, then the residual tagged-JSON
/// column. Always carries the residual column — near-empty is the common
/// case, and a uniform schema keeps the reader one path (ADR-0534).
pub(super) fn wide_schema(kind: Kind, columns: &[(String, ColumnType)]) -> Arc<Schema> {
    let mut fields = match kind {
        Kind::Node => vec![
            Field::new("id", DataType::Int64, false),
            Field::new(
                "labels",
                DataType::List(Arc::new(Field::new("item", DataType::Utf8, true))),
                true,
            ),
        ],
        Kind::Rel => vec![
            Field::new("id", DataType::Int64, false),
            Field::new("start_id", DataType::Int64, false),
            Field::new("end_id", DataType::Int64, false),
            Field::new("type", DataType::Utf8, true),
        ],
    };
    for (key, ty) in columns {
        fields.push(ty.field(format!("{COLUMN_PREFIX}{key}")));
    }
    fields.push(Field::new("properties", DataType::Utf8, true));
    Arc::new(Schema::new(fields))
}

/// The kind's reserved head width: the fields of [`Kind::schema`] minus
/// its trailing residual — the one derivation every wide-shape reader
/// consults, never restated as a literal.
pub(super) fn reserved_width(kind: Kind) -> usize {
    kind.schema().fields().len() - 1
}

/// Recover the promoted columns from a part's schema — the inverse of
/// [`wide_schema`], and the one place the wide shape is read back. `None`
/// when `schema` is not a valid wide schema for `kind`: the head must be
/// the kind's reserved columns exactly, every middle column must be a
/// prefixed flat column with a unique key, and the last must be the
/// residual column.
pub(super) fn recover_columns(kind: Kind, schema: &Schema) -> Option<Vec<(String, ColumnType)>> {
    let fixed = kind.schema();
    let reserved = reserved_width(kind);
    let fields = schema.fields();
    if fields.len() < reserved + 1 {
        return None;
    }
    let (head, tail) = fields.split_at(reserved);
    // One `Field` equality — the contract the copy path and the shard
    // writer already run — so a part whose reserved columns differ in
    // name, Arrow type or nullability does not pass as the kind's schema.
    if !head
        .iter()
        .zip(fixed.fields())
        .all(|(field, canonical)| field == canonical)
    {
        return None;
    }
    let (middle, residual) = tail.split_at(tail.len() - 1);
    let residual_of = fixed.fields().last()?;
    if residual[0] != *residual_of {
        return None;
    }
    // The writer's bounds, held on read too (ADR-0086): a part declaring
    // columns over COLUMN_CEILING or keys over MAX_PROMOTED_KEY_BYTES
    // is malformed (never a valid shard to admit), bounding decoded child
    // allocations ahead of Arrow's page and batch readers.
    if middle.len() > COLUMN_CEILING {
        return None;
    }
    let mut columns: Vec<(String, ColumnType)> = Vec::with_capacity(middle.len());
    let mut seen = BTreeSet::new();
    for field in middle {
        let (key, ty) = promoted_field(field)?;
        if !seen.insert(key.to_string()) {
            return None;
        }
        columns.push((key.to_string(), ty));
    }
    Some(columns)
}

/// Decoded row bytes across all promoted vector columns in `target` absent from `source`.
pub(crate) fn missing_promoted_vector_row_bytes(source: &Schema, target: &Schema) -> u64 {
    target
        .fields()
        .iter()
        .filter(|field| source.index_of(field.name()).is_err())
        .filter_map(|field| promoted_field(field))
        .map(|(_, ty)| vector_row_bytes(ty))
        .fold(0u64, |acc, b| acc.saturating_add(b))
}

/// One promoted column's decoded values (ADR-0534): the read-side half of
/// the `ColumnType` mapping, downcast once per batch. A null slot is the
/// row's absence of the key — or its rerouted value, which the residual
/// column carries.
pub(super) enum ColumnValues<'a> {
    Bool(&'a BooleanArray),
    Int(&'a Int64Array),
    Float(&'a Float64Array),
    Str(&'a StringArray),
    Vector(VectorValues<'a>),
}

impl<'a> ColumnValues<'a> {
    /// The column at `index` of `batch`, which carries `ty`'s values.
    pub(super) fn column(batch: &'a RecordBatch, index: usize, ty: ColumnType) -> Result<Self> {
        let column: &'a dyn Array = batch.column(index).as_ref();
        let wrong = || Error::storage(format!("wide column {index} does not carry {ty:?} values"));
        Ok(match ty {
            ColumnType::Bool => Self::Bool(column.as_any().downcast_ref().ok_or_else(wrong)?),
            ColumnType::Int => Self::Int(column.as_any().downcast_ref().ok_or_else(wrong)?),
            ColumnType::Float => Self::Float(column.as_any().downcast_ref().ok_or_else(wrong)?),
            ColumnType::Str => Self::Str(column.as_any().downcast_ref().ok_or_else(wrong)?),
            ColumnType::Vector(v) => Self::Vector(VectorValues::column(batch, index, v)?),
        })
    }

    /// Row `i`'s value, or `None` for its null slot. Fallible because a
    /// promoted vector column validates every decoded coordinate against
    /// [`Value::try_vector`] (rejecting crafted non-finite floats).
    pub(super) fn value(&self, i: usize) -> Result<Option<Value>> {
        match self {
            Self::Bool(a) => Ok((!a.is_null(i)).then(|| Value::Bool(a.value(i)))),
            Self::Int(a) => Ok((!a.is_null(i)).then(|| Value::Int(a.value(i)))),
            Self::Float(a) => Ok((!a.is_null(i)).then(|| Value::Float(a.value(i)))),
            Self::Str(a) => Ok((!a.is_null(i)).then(|| Value::String(a.value(i).into()))),
            Self::Vector(v) => v.value(i),
        }
    }

    /// Whether row `i`'s slot carries a value — the key is retained only
    /// then, so only then does the row envelope count the key's bytes.
    pub(super) fn carries(&self, i: usize) -> bool {
        match self {
            Self::Bool(a) => !a.is_null(i),
            Self::Int(a) => !a.is_null(i),
            Self::Float(a) => !a.is_null(i),
            Self::Str(a) => !a.is_null(i),
            Self::Vector(v) => v.carries(i),
        }
    }

    /// Row `i`'s decoded value bytes, for the ADR-0086 row envelope: the
    /// flat shapes are fixed-width beside `Str`, which carries its text,
    /// and `Vector`, which carries its packed coordinate slice.
    pub(super) fn bytes(&self, i: usize) -> u64 {
        match self {
            Self::Str(a) if !a.is_null(i) => a.value(i).len() as u64,
            Self::Vector(v) => v.row_bytes(),
            Self::Str(_) | Self::Bool(_) | Self::Int(_) | Self::Float(_) => 8,
        }
    }
}

/// Overlay row `i`'s column values onto its decoded residual map — the
/// read-side counterpart of [`place_columns`]: a column speaks for its
/// key on the rows it carries, a null slot leaves the residual's entry,
/// which is where a rerouted or unpromoted value lives.
pub(super) fn overlay_values(
    values: &[ColumnValues<'_>],
    properties: &mut BTreeMap<String, Value>,
    columns: &[(String, ColumnType)],
    i: usize,
) -> Result<()> {
    debug_assert_eq!(columns.len(), values.len());
    for ((key, _), val) in columns.iter().zip(values) {
        if let Some(value) = val.value(i)? {
            properties.insert(key.clone(), value);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
