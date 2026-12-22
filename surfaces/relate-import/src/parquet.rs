//! The Parquet row reader: a file's record batches presented as rows of
//! typed [`Cell`]s, under the file's own column names or a mapping's header
//! cells (ADR-0724). Column types are the file's; the cell conversion is
//! here, beside the reader.

use std::fs::File;

use arrow_array::cast::AsArray;
use arrow_array::temporal_conversions::{as_date, as_datetime};
use arrow_array::types::{
    ArrowTimestampType, Date32Type, Date64Type, Float32Type, Float64Type, Int16Type, Int32Type,
    Int64Type, Int8Type, TimestampMicrosecondType, TimestampMillisecondType,
    TimestampNanosecondType, TimestampSecondType, UInt16Type, UInt32Type, UInt64Type, UInt8Type,
};
use arrow_array::{Array, ArrayRef, RecordBatch};
use arrow_schema::{DataType, TimeUnit};
use parquet::arrow::arrow_reader::{ParquetRecordBatchReader, ParquetRecordBatchReaderBuilder};
use relate_core::temporal::Temporal;

use crate::error::{ImportError, Location, Result};
use crate::header::Cell;
use crate::mapping::Mapping;
use crate::row::{locate, Row};

/// One presented column: the name rows carry it under and the file column
/// that feeds it. One value, so a mapping replaces both at once.
struct Presented {
    name: String,
    pick: usize,
}

struct ActiveBatch {
    batch: RecordBatch,
    next: usize,
}

impl ActiveBatch {
    fn new(batch: RecordBatch) -> Option<Self> {
        (batch.num_rows() > 0).then_some(Self { batch, next: 0 })
    }
}

enum BatchCursor {
    NeedBatch,
    Active(ActiveBatch),
    Exhausted,
    Failed(String),
}

pub struct ParquetRows {
    /// The file's own column names.
    columns: Vec<String>,
    /// The columns rows are made of, in order: every file column, or a
    /// mapping's entries.
    presented: Vec<Presented>,
    reader: ParquetRecordBatchReader,
    cursor: BatchCursor,
    row_number: u64,
    /// Keeps a spooled remote file alive while it is read.
    _spool: Option<tempfile::NamedTempFile>,
}

impl ParquetRows {
    pub fn open(spec: &str, file: File, spool: Option<tempfile::NamedTempFile>) -> Result<Self> {
        Self::open_with_batch_size(spec, file, spool, 8192)
    }

    fn open_with_batch_size(
        spec: &str,
        file: File,
        spool: Option<tempfile::NamedTempFile>,
        batch_size: usize,
    ) -> Result<Self> {
        let bad = |e: parquet::errors::ParquetError| ImportError::Validation {
            location: locate(spec),
            message: format!("not a readable Parquet file: {e}"),
        };
        let builder = ParquetRecordBatchReaderBuilder::try_new(file).map_err(bad)?;
        let columns: Vec<String> = builder
            .schema()
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect();
        let reader = builder.with_batch_size(batch_size).build().map_err(bad)?;
        Ok(Self {
            presented: columns
                .iter()
                .enumerate()
                .map(|(pick, name)| Presented {
                    name: name.clone(),
                    pick,
                })
                .collect(),
            columns,
            reader,
            cursor: BatchCursor::NeedBatch,
            row_number: 0,
            _spool: spool,
        })
    }

    /// The names rows are presented under.
    pub fn names(&self) -> Vec<String> {
        self.presented.iter().map(|p| p.name.clone()).collect()
    }

    /// Present the file under a mapping: only the named source columns are
    /// read (in mapping order), the rest are ignored.
    pub fn apply_mapping(&mut self, mapping: &Mapping) -> std::result::Result<(), String> {
        let presented = mapping
            .entries()
            .iter()
            .map(|entry| {
                self.columns
                    .iter()
                    .position(|c| *c == entry.source)
                    .map(|pick| Presented {
                        name: entry.header.clone(),
                        pick,
                    })
                    .ok_or_else(|| {
                        format!(
                            "the mapping names column '{}', which the file lacks (columns: {})",
                            entry.source,
                            self.columns.join(", ")
                        )
                    })
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        self.presented = presented;
        Ok(())
    }

    pub fn next_row(&mut self, name: &str) -> Result<Option<Row>> {
        loop {
            match &mut self.cursor {
                BatchCursor::Active(active) => {
                    let row = active.next;
                    active.next += 1;
                    let exhausted = active.next >= active.batch.num_rows();
                    self.row_number += 1;
                    let cells = self
                        .presented
                        .iter()
                        .map(|p| {
                            cell_at(
                                active.batch.column(p.pick).as_ref(),
                                row,
                                &self.columns[p.pick],
                                name,
                            )
                        })
                        .collect::<Result<Vec<_>>>();
                    if exhausted {
                        self.cursor = BatchCursor::NeedBatch;
                    }
                    return Ok(Some(Row {
                        line: self.row_number,
                        cells: cells?,
                    }));
                }
                BatchCursor::NeedBatch => match self.reader.next() {
                    None => {
                        self.cursor = BatchCursor::Exhausted;
                        return Ok(None);
                    }
                    Some(Err(e)) => {
                        let msg = format!("{name}: Parquet read failed: {e}");
                        self.cursor = BatchCursor::Failed(msg.clone());
                        return Err(ImportError::Fatal(msg));
                    }
                    Some(Ok(batch)) => {
                        if let Some(active) = ActiveBatch::new(batch) {
                            self.cursor = BatchCursor::Active(active);
                        }
                    }
                },
                BatchCursor::Exhausted => return Ok(None),
                BatchCursor::Failed(msg) => return Err(ImportError::Fatal(msg.clone())),
            }
        }
    }
}

/// A validation error naming the file and the column.
fn invalid(file: &str, column: &str, message: String) -> ImportError {
    ImportError::Validation {
        location: Location {
            file: file.into(),
            line: None,
            column: Some(column.into()),
        },
        message,
    }
}

fn out_of_range(file: &str, column: &str, what: &str) -> ImportError {
    invalid(
        file,
        column,
        format!("the {what} is outside the supported calendar range"),
    )
}

/// A timestamp as a temporal cell: a zoned column is an instant (UTC), a
/// zone-less one a wall clock. `None`: outside the calendar range.
fn timestamp_cell(array: &dyn Array, row: usize, unit: &TimeUnit, zoned: bool) -> Option<Cell> {
    fn at<T: ArrowTimestampType>(array: &dyn Array, row: usize, zoned: bool) -> Option<Temporal> {
        let naive = as_datetime::<T>(array.as_primitive::<T>().value(row))?;
        Some(if zoned {
            Temporal::DateTime {
                utc: naive,
                offset: 0,
                zone: None,
            }
        } else {
            Temporal::LocalDateTime(naive)
        })
    }
    let temporal = match unit {
        TimeUnit::Second => at::<TimestampSecondType>(array, row, zoned),
        TimeUnit::Millisecond => at::<TimestampMillisecondType>(array, row, zoned),
        TimeUnit::Microsecond => at::<TimestampMicrosecondType>(array, row, zoned),
        TimeUnit::Nanosecond => at::<TimestampNanosecondType>(array, row, zoned),
    }?;
    Some(Cell::Temporal(temporal))
}

/// A list cell: its elements as cells. A null element stays `Null`, and the
/// vector coercion names it.
fn list_cell(inner: ArrayRef, column: &str, file: &str) -> Result<Cell> {
    let mut items = Vec::with_capacity(inner.len());
    for i in 0..inner.len() {
        items.push(cell_at(&*inner, i, column, file)?);
    }
    Ok(Cell::List(items))
}

fn cell_at(array: &dyn Array, row: usize, column: &str, file: &str) -> Result<Cell> {
    use DataType::*;
    if array.is_null(row) {
        return Ok(Cell::Null);
    }
    Ok(match array.data_type() {
        Int8 => Cell::Int(array.as_primitive::<Int8Type>().value(row).into()),
        Int16 => Cell::Int(array.as_primitive::<Int16Type>().value(row).into()),
        Int32 => Cell::Int(array.as_primitive::<Int32Type>().value(row).into()),
        Int64 => Cell::Int(array.as_primitive::<Int64Type>().value(row)),
        UInt8 => Cell::Int(array.as_primitive::<UInt8Type>().value(row).into()),
        UInt16 => Cell::Int(array.as_primitive::<UInt16Type>().value(row).into()),
        UInt32 => Cell::Int(array.as_primitive::<UInt32Type>().value(row).into()),
        UInt64 => {
            let v = array.as_primitive::<UInt64Type>().value(row);
            Cell::Int(i64::try_from(v).map_err(|_| {
                invalid(
                    file,
                    column,
                    format!("{v} does not fit a 64-bit signed integer"),
                )
            })?)
        }
        Float32 => Cell::Float(array.as_primitive::<Float32Type>().value(row).into()),
        Float64 => Cell::Float(array.as_primitive::<Float64Type>().value(row)),
        Boolean => Cell::Bool(array.as_boolean().value(row)),
        Utf8 => Cell::Str(array.as_string::<i32>().value(row).to_string()),
        LargeUtf8 => Cell::Str(array.as_string::<i64>().value(row).to_string()),
        List(_) => list_cell(array.as_list::<i32>().value(row), column, file)?,
        LargeList(_) => list_cell(array.as_list::<i64>().value(row), column, file)?,
        FixedSizeList(..) => list_cell(array.as_fixed_size_list().value(row), column, file)?,
        Timestamp(unit, zone) => timestamp_cell(array, row, unit, zone.is_some())
            .ok_or_else(|| out_of_range(file, column, "timestamp"))?,
        Date32 => Cell::Temporal(Temporal::Date(
            as_date::<Date32Type>(array.as_primitive::<Date32Type>().value(row).into())
                .ok_or_else(|| out_of_range(file, column, "date"))?,
        )),
        Date64 => Cell::Temporal(Temporal::Date(
            as_date::<Date64Type>(array.as_primitive::<Date64Type>().value(row))
                .ok_or_else(|| out_of_range(file, column, "date"))?,
        )),
        other => {
            return Err(invalid(
                file,
                column,
                format!(
                    "column type {other} is not importable; cast it to int, float, boolean, string, date or timestamp"
                ),
            ))
        }
    })
}

#[cfg(test)]
pub(crate) fn write_test_parquet(path: &std::path::Path, batch: &RecordBatch) {
    let file = File::create(path).unwrap();
    let mut writer = parquet::arrow::ArrowWriter::try_new(file, batch.schema(), None).unwrap();
    writer.write(batch).unwrap();
    writer.close().unwrap();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use arrow_array::{Int64Array, UInt64Array};
    use arrow_schema::{Field, Schema};

    use super::*;

    fn write_temp_parquet(batch: &RecordBatch) -> tempfile::NamedTempFile {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        write_test_parquet(tmp.path(), batch);
        tmp
    }

    #[test]
    fn batch_cursor_steps_across_batches_and_stays_exhausted() {
        let schema = Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, false)]));
        let batch =
            RecordBatch::try_new(schema, vec![Arc::new(Int64Array::from(vec![10, 20, 30]))])
                .unwrap();
        let tmp = write_temp_parquet(&batch);
        let mut rows =
            ParquetRows::open_with_batch_size("t.parquet", tmp.reopen().unwrap(), None, 2).unwrap();
        assert!(matches!(rows.cursor, BatchCursor::NeedBatch));

        let r1 = rows.next_row("t.parquet").unwrap().unwrap();
        assert_eq!((r1.line, r1.cells), (1, vec![Cell::Int(10)]));
        assert!(matches!(
            rows.cursor,
            BatchCursor::Active(ActiveBatch { next: 1, .. })
        ));

        let r2 = rows.next_row("t.parquet").unwrap().unwrap();
        assert_eq!((r2.line, r2.cells), (2, vec![Cell::Int(20)]));
        assert!(matches!(rows.cursor, BatchCursor::NeedBatch));

        let r3 = rows.next_row("t.parquet").unwrap().unwrap();
        assert_eq!((r3.line, r3.cells), (3, vec![Cell::Int(30)]));
        assert!(matches!(rows.cursor, BatchCursor::NeedBatch));

        assert!(rows.next_row("t.parquet").unwrap().is_none());
        assert!(matches!(rows.cursor, BatchCursor::Exhausted));
        assert!(rows.next_row("t.parquet").unwrap().is_none());
        assert!(matches!(rows.cursor, BatchCursor::Exhausted));
    }

    #[test]
    fn empty_parquet_and_row_error_keep_cursor_valid() {
        let empty_schema = Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, false)]));
        let empty = RecordBatch::new_empty(empty_schema);
        assert!(ActiveBatch::new(empty.clone()).is_none());
        let tmp = write_temp_parquet(&empty);
        let mut rows =
            ParquetRows::open_with_batch_size("empty.parquet", tmp.reopen().unwrap(), None, 2)
                .unwrap();
        assert!(rows.next_row("empty.parquet").unwrap().is_none());
        assert!(matches!(rows.cursor, BatchCursor::Exhausted));

        let schema = Arc::new(Schema::new(vec![Field::new("u", DataType::UInt64, false)]));
        let batch =
            RecordBatch::try_new(schema, vec![Arc::new(UInt64Array::from(vec![u64::MAX, 5]))])
                .unwrap();
        let tmp = write_temp_parquet(&batch);
        let mut rows =
            ParquetRows::open_with_batch_size("bad.parquet", tmp.reopen().unwrap(), None, 1)
                .unwrap();
        assert!(rows.next_row("bad.parquet").is_err());
        assert!(matches!(rows.cursor, BatchCursor::NeedBatch));
        let ok = rows.next_row("bad.parquet").unwrap().unwrap();
        assert_eq!((ok.line, ok.cells), (2, vec![Cell::Int(5)]));

        rows.cursor = BatchCursor::Failed("disk failed".into());
        assert!(matches!(
            rows.next_row("bad.parquet"),
            Err(ImportError::Fatal(m)) if m == "disk failed"
        ));
    }
}
