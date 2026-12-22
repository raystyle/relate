//! The `LOAD CSV` clause: read the source named by each row's URL and bind
//! one row per CSV record.
//!
//! The generator form (ADR-0555, the shared feed spine in `feed.rs`): the
//! source's records are walked one at a time through the record cursor and
//! the rows are handed to the consumer as they are built — never
//! collected — so a consumer that folds rows as they arrive (an
//! aggregation) holds constant state however long the file is, and a
//! consumer that stops early never reads the rest of it. The source's
//! *text* is the reader's memoized `Arc<str>` (one physical read per
//! canonical source, ADR-0081): the clause streams records and rows, not
//! the file read.
//!
//! [`exec_load_csv`] is the materializing form for a consumer that cannot
//! fold as rows arrive, charging each source's output to the running total
//! before its first row is built (ADR-0463).

use std::sync::Arc;

use relate_core::{Error, Result, Value};
use relate_ir::Expr;
use relate_names::SmallName;

use crate::csv::{
    field_terminator_char, record_value, reported_source, split_csv_header, split_csv_line,
    RecordCursor, FILE_KEY, LINE_KEY, POSITION_KEYS,
};
use crate::ctx::ExecCtx;
use crate::eval::eval;
use crate::metrics::ParkedRecord;
use crate::row::Row;

use super::feed::{FeedSource, StreamedFeed};
use super::stream::RowStream;

/// The read opened on one input row: the row being read for (the template
/// the bound record column joins), its source's remaining records, and —
/// under `WITH HEADERS`, one fact, not the flag re-encoded — the header
/// names.
struct OpenRead {
    template: Row,
    cursor: RecordCursor<Arc<str>>,
    headers: Option<Vec<String>>,
    /// The source as `file()` reports it: the query's spelling without a
    /// local `file:` scheme (ADR-0861).
    source: Arc<str>,
    /// Records consumed so far, the header record included: the next
    /// record's `linenumber()` is this plus one.
    line: i64,
}

/// How many hidden position columns a built row carries: the one count the
/// charge width reads, and the length [`PositionCells`] is declared with, so
/// `position_cells` cannot stamp more or fewer than the width prices.
const POSITION_WIDTH: usize = POSITION_KEYS.len();

/// The hidden position columns of one row, each key beside its value.
type PositionCells = [(&'static str, Value); POSITION_WIDTH];

impl OpenRead {
    /// The hidden position columns the next row built from this read
    /// carries, each key beside its value — the one place the stamped set
    /// is spelled, so the row and its charge width (the array's length)
    /// cannot disagree ([`POSITION_WIDTH`] is the array's declared length).
    fn position_cells(&self) -> PositionCells {
        [
            (LINE_KEY, Value::Int(self.line)),
            (FILE_KEY, Value::String(Arc::clone(&self.source))),
        ]
    }
}

/// The blank-record policy, spelled once: a blank physical record yields
/// no row, so the walk skips it and the charge does not bill it.
fn yields_row(record: &str) -> bool {
    !record.is_empty()
}

/// One `LOAD CSV` clause's fields, bundled once (the way `SubquerySpec`
/// bundles `CALL { … }`): the dispatcher's arm, the batch-major driver's
/// head and every entry below take the clause by this one value, so a new
/// clause field widens one struct, not three signatures.
#[derive(Clone, Copy)]
pub(super) struct LoadCsvSpec<'a> {
    pub(super) with_headers: bool,
    pub(super) url: &'a Expr,
    pub(super) variable: &'a SmallName,
    pub(super) field_terminator: Option<&'a str>,
}

/// The `LOAD CSV` producer: the [`FeedSource`] the shared spine drives.
/// Owns the field terminator (resolved once at construction — an invalid
/// one refuses the clause before any file is read), the URL expression,
/// the bound variable, and the read opened on the current input row.
pub(super) struct LoadCsvSource<'a> {
    delim: char,
    with_headers: bool,
    url: &'a Expr,
    variable: &'a SmallName,
    current: Option<OpenRead>,
}

impl<'a> LoadCsvSource<'a> {
    /// A bad terminator is a clause-level refusal: it fails here, before
    /// the first source is opened.
    pub(super) fn new(spec: LoadCsvSpec<'a>) -> Result<Self> {
        let LoadCsvSpec {
            with_headers,
            url,
            variable,
            field_terminator,
        } = spec;
        Ok(Self {
            delim: field_terminator_char(field_terminator)?,
            with_headers,
            url,
            variable,
            current: None,
        })
    }
}

impl FeedSource for LoadCsvSource<'_> {
    fn open(&mut self, ctx: ExecCtx<'_>, row: Row) -> Result<bool> {
        self.abandon();
        let src = eval(ctx.graph, &row, self.url, ctx.params)?;
        let path = match src {
            Value::String(s) => s,
            // A null URL contributes no rows at all: the input row is
            // skipped, not padded (the spine samples `cancel_tick` on skips).
            Value::Null => return Ok(false),
            _ => return Err(Error::ty("LOAD CSV FROM requires a string URL")),
        };
        // The source boundary (`CsvReader::load`) resolves the CIP-202
        // canned fixture URL; everything else goes through the
        // local-file policy (ADR-0081).
        let text: Arc<str> = ctx.graph.csv.load(&path)?;
        let mut cursor = RecordCursor::new(text);
        // The header record is extracted first, so a leading blank line
        // under WITH HEADERS cannot strip the header and flip map rows
        // to list rows.
        let headers: Option<Vec<String>> = if self.with_headers {
            cursor
                .next_record(self.delim)?
                .map(|h| split_csv_header(h, self.delim))
        } else {
            None
        };
        // The header record is line 1: a headed read has consumed one
        // record before its first data row.
        let line = i64::from(headers.is_some());
        self.current = Some(OpenRead {
            template: row,
            cursor,
            headers,
            source: Arc::from(reported_source(&path)),
            line,
        });
        Ok(true)
    }

    fn charge_facts(&self) -> Result<(usize, usize)> {
        // Read off the open read alone — the materializing form's own
        // fact: the streamed path never counts the records it will not
        // bill (the count re-walks the remaining text). The count is the
        // rows `pull` will build, so a blank record the walk skips is
        // never billed either.
        let current = self
            .current
            .as_ref()
            .expect("charge_facts is read on an open source");
        Ok((
            current.cursor.remaining_records(self.delim, yields_row)?,
            // The record column plus the hidden position columns.
            current.template.len().saturating_add(1 + POSITION_WIDTH),
        ))
    }

    fn pull(&mut self, ctx: ExecCtx<'_>) -> Result<Option<Row>> {
        let Some(current) = self.current.as_mut() else {
            return Ok(None);
        };
        loop {
            let Some(record) = current.cursor.next_record(self.delim)? else {
                return Ok(None);
            };
            // Every record is a line, a blank one included, so the count
            // advances before the blank skip.
            current.line += 1;
            // The cancel sample sits at the loop head — before the skip —
            // so a run of blank physical lines stays cancellable.
            ctx.graph.cancel_tick()?;
            // Blank-line policy for the data records: a blank record (an
            // empty physical line between record breaks) yields no row.
            if !yields_row(record) {
                continue;
            }
            // Ragged-row policy (docs/api/cli/spec.md): under WITH HEADERS a
            // record narrower than the header maps its missing names to
            // null — Neo4j's `LOAD CSV WITH HEADERS` semantics, applied at
            // the parse boundary by `record_value`'s named rule
            // (`zip_with_header_nulls`); extra cells are dropped. List rows
            // keep their natural width.
            let val = record_value(
                current.headers.as_deref(),
                split_csv_line(record, self.delim),
            );
            ctx.progress().add_file_lines_read(1);
            let mut row = current.template.clone();
            row.insert(self.variable.to_string(), val);
            for (key, cell) in current.position_cells() {
                row.insert(key.to_string(), cell);
            }
            return Ok(Some(row));
        }
    }

    /// Release the open read so a null URL, error or early stop leaves no
    /// prior CSV cursor retained.
    fn abandon(&mut self) {
        self.current = None;
    }
}

/// The clause's materializing form: the feed spine's `materialize` for a
/// consumer that cannot fold rows as they arrive (the dispatcher's
/// non-streaming clause path).
pub(super) fn exec_load_csv(
    ctx: ExecCtx<'_>,
    rows: Vec<Row>,
    spec: LoadCsvSpec<'_>,
) -> Result<Vec<Row>> {
    load_csv_feed(ctx, RowStream::held(rows), spec, None)?.materialize()
}

/// The clause's feed over its source: the constructor both the parked
/// (fused) and the materializing form build, so the two share the source
/// construction and its terminator refusal.
pub(super) fn load_csv_feed<'a>(
    ctx: ExecCtx<'a>,
    inputs: RowStream<'a>,
    spec: LoadCsvSpec<'a>,
    record: Option<ParkedRecord<'a>>,
) -> Result<StreamedFeed<'a>> {
    Ok(StreamedFeed::over_stream(
        ctx,
        inputs,
        Box::new(LoadCsvSource::new(spec)?),
        record,
    ))
}

#[cfg(test)]
#[path = "load_csv_tests.rs"]
mod tests;
