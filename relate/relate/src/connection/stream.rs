//! The batch-consumer seam (ADR-0682): [`Connection::query_streaming`]'s
//! public event vocabulary, the adapter that serves a caller's closure as
//! the engine's [`RowConsumer`], and the replay that feeds a materialized
//! result (writes, `EXPLAIN`, catalog commands, `UNION` folds, breakers,
//! explicit-transaction statements) through the same consumer after the
//! run.
//!
//! [`Connection::query_streaming`]: crate::Connection::query_streaming

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use relate_core::tokens::{workspace_accounting, WorkspaceCharge};
use relate_executor::{BatchFlow, RowConsumer, StreamSink};

use super::{Connection, Executed};
use crate::{CancelToken, QueryResult, Result, Value};

/// One delivery to a streaming consumer (ADR-0682): the result columns,
/// announced exactly once before the first batch, then one
/// [`StreamEvent::Batch`] per bounded batch of result rows, in row order.
#[derive(Debug)]
pub enum StreamEvent {
    /// The statement's result columns. A `RETURN *` learns its columns
    /// only at its first batch, so the announcement may arrive together
    /// with it — never later, never twice. The answer to this event is
    /// ignored: only a batch's [`BatchFlow::Stop`] ends the statement.
    Columns(Vec<String>),
    /// One bounded batch of result rows (at most
    /// [`relate_executor::BATCH_ROWS`]), each row one value per announced
    /// column, in order.
    Batch(Vec<Vec<Value>>),
}

/// Whether [`query_streaming_impl`](Connection::query_streaming_impl) collects
/// rows for `query` (charging retained batches, skipping `Columns` delivery) or
/// streams them to an external consumer (emitting `Columns` with authored
/// renames, capturing the first row for type stamping, uncharged).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ConsumerMode {
    Collect,
    Stream,
}

/// A streamed statement's authored column spellings (ADR-0663, ADR-0682),
/// by planned-column position: `None` when no column is renamed, else one
/// entry per announced column (`Some` where the spelling changed). The
/// admission that knows the plan writes it; the [`EventSink`] that owns
/// the consumer reads it at the columns announcement — a slot both share
/// because the engine holds the sink exclusively for the run.
struct ColumnRenames {
    has_renames: AtomicBool,
    slot: Mutex<Option<Vec<Option<String>>>>,
}

impl ColumnRenames {
    fn new() -> Self {
        Self {
            has_renames: AtomicBool::new(false),
            slot: Mutex::new(None),
        }
    }

    fn set(&self, renames: Option<Vec<Option<String>>>) {
        if renames.is_none() && !self.has_renames.load(Ordering::Acquire) {
            return;
        }
        let has = renames.is_some();
        *self
            .slot
            .lock()
            .expect("the column renames slot is never poisoned: no holder panics") = renames;
        self.has_renames.store(has, Ordering::Release);
    }

    fn has_renames(&self) -> bool {
        self.has_renames.load(Ordering::Acquire)
    }
}

/// The connection's handle on a streamed statement (ADR-0682): the
/// engine's [`StreamSink`] plus the renames slot its consumer reads, so
/// the authored-column policy stays in the connection — the executor
/// announces the plan's names and never re-spells them.
pub(crate) struct ConsumerStream<'a> {
    sink: StreamSink<'a>,
    renames: &'a ColumnRenames,
}

impl<'a> ConsumerStream<'a> {
    /// The engine-side sink the dispatch hands the executor.
    pub(super) fn sink(&mut self) -> &mut StreamSink<'a> {
        &mut self.sink
    }

    /// Whether the columns announcement went out ([`StreamSink::engaged`]).
    pub(super) fn engaged(&self) -> bool {
        self.sink.engaged()
    }

    /// Set this attempt's renames — a retried attempt re-admits, so each
    /// attempt overwrites the slot with its own plan's spellings.
    pub(super) fn rename_columns(&self, renames: Option<Vec<Option<String>>>) {
        self.renames.set(renames);
    }
}

/// Mode-specific state of [`EventSink`]: collecting mode owns the workspace
/// charge and row meter; streaming mode owns the first-row type-stamp capture
/// and column-rename slot.
enum SinkMode<'a> {
    Collecting {
        charge: WorkspaceCharge,
        charged_bytes: u64,
        /// Identity set across batches: a payload shared by rows of different
        /// batches is charged once, as the materialized walk charges it. The
        /// collecting consumer keeps every row, so the counted allocations
        /// outlive the meter.
        meter: relate_executor::ResultRowsMeter,
    },
    Streaming {
        first_row: Option<Vec<Value>>,
        renames: &'a ColumnRenames,
    },
}

/// The engine-facing half of a streaming call: serves the caller's closure
/// as the engine's [`RowConsumer`], keeping collecting-only accounting and
/// streaming-only header/rename state strictly separated in [`SinkMode`].
struct EventSink<'a> {
    on_event: &'a mut (dyn FnMut(StreamEvent) -> Result<BatchFlow> + Send),
    mode: SinkMode<'a>,
}

impl<'a> EventSink<'a> {
    fn new(
        on_event: &'a mut (dyn FnMut(StreamEvent) -> Result<BatchFlow> + Send),
        mode: SinkMode<'a>,
    ) -> Self {
        Self { on_event, mode }
    }

    /// Close the streamed call over its finished result: a result the
    /// engine engaged restamps its header's per-column types from the
    /// first streamed row (ADR-0224 — the streamed result carries no rows
    /// for the construction-time stamp to read); one it never engaged
    /// replays through the consumer. The retained-row charge then moves to
    /// the statement's ledger — the materialized path's
    /// `transfer_to_ledger` epilogue.
    fn finish(mut self, result: &mut QueryResult, engaged: bool) -> Result<()> {
        if engaged {
            if let SinkMode::Streaming {
                first_row: Some(first),
                ..
            } = &self.mode
            {
                result.header.column_types =
                    crate::result::stamp_column_types(result.header.columns.len(), Some(first));
            }
        } else {
            replay_result(&mut self, result)?;
        }
        if let SinkMode::Collecting { charge, .. } = self.mode {
            charge.transfer_to_ledger();
        }
        Ok(())
    }

    /// The replay half: feed a materialized result's rows without
    /// charging — they were already charged where the materialized path
    /// charges them (`retain_result_rows`, or the write's pre-commit
    /// reservation).
    fn replay_batch(&mut self, rows: Vec<Vec<Value>>) -> Result<BatchFlow> {
        (self.on_event)(StreamEvent::Batch(rows))
    }

    /// Hand the caller the columns announcement as given — the replay's
    /// header already carries the authored spellings. The announcement
    /// carries no flow answer: a consumer that wants out answers `Stop` at
    /// the first batch.
    fn announce(&mut self, columns: Vec<String>) -> Result<()> {
        (self.on_event)(StreamEvent::Columns(columns))?;
        Ok(())
    }
}

impl RowConsumer for EventSink<'_> {
    fn columns(&mut self, columns: &[String]) -> Result<()> {
        let SinkMode::Streaming { renames, .. } = &self.mode else {
            return Ok(());
        };
        if !renames.has_renames() {
            return self.announce(columns.to_vec());
        }
        // The authored spellings (ADR-0663) replace the plan's names here,
        // before the caller sees the announcement.
        let guard = renames
            .slot
            .lock()
            .expect("the column renames slot is never poisoned: no holder panics");
        let announced = match &*guard {
            None => columns.to_vec(),
            Some(renames) => {
                if renames.len() != columns.len() {
                    return Err(crate::Error::internal(format!(
                        "the column renames cover {} columns, the announcement {}",
                        renames.len(),
                        columns.len()
                    )));
                }
                columns
                    .iter()
                    .zip(renames)
                    .map(|(column, authored)| authored.as_ref().unwrap_or(column).clone())
                    .collect()
            }
        };
        drop(guard);
        self.announce(announced)
    }

    fn batch(&mut self, rows: Vec<Vec<Value>>) -> Result<BatchFlow> {
        match &mut self.mode {
            SinkMode::Streaming { first_row, .. } => {
                if first_row.is_none() {
                    *first_row = rows.first().cloned();
                }
            }
            SinkMode::Collecting {
                charge,
                charged_bytes,
                meter,
            } => {
                if workspace_accounting() {
                    // The cumulative measure of what the collector holds: each
                    // batch's bytes as it lands, the same per-batch rule the
                    // inter-clause drain follows.
                    *charged_bytes += meter.add(&rows);
                    charge.resize(*charged_bytes)?;
                }
            }
        }
        (self.on_event)(StreamEvent::Batch(rows))
    }
}

/// Feed a materialized result through the consumer the engine never
/// engaged (ADR-0682): the columns once, then the rows in bounded batches
/// ([`relate_executor::replay_rows`], the one replay loop), and the result
/// keeps no second copy. A consumer answering [`BatchFlow::Stop`] cancels
/// the statement, the same answer the streaming terminal gives — except
/// after an auto-commit write, which has already committed (its
/// [`QueryResult::bookmark`] is set): there `Stop` discards the rows not
/// yet sent and the statement answers `Ok` with its summary, as Neo4j
/// answers a `DISCARD` after the commit. A cancel token firing after the
/// commit point is ignored: the replay never consults it (ADR-0923).
fn replay_result(sink: &mut EventSink<'_>, result: &mut QueryResult) -> Result<()> {
    if matches!(sink.mode, SinkMode::Streaming { .. }) {
        sink.announce(result.header.columns.clone())?;
    }
    let rows = std::mem::take(&mut result.rows);
    match relate_executor::replay_rows(rows, |batch| sink.replay_batch(batch))? {
        BatchFlow::Continue => Ok(()),
        BatchFlow::Stop if result.bookmark.is_some() => Ok(()),
        BatchFlow::Stop => Err(crate::Error::cancelled()),
    }
}

impl Connection {
    /// The collecting consumer behind [`Self::query_with_params`] and
    /// [`Self::query_with_params_cancellable`] (ADR-0682): `query` is the
    /// streaming call with a consumer that keeps every row, landing them
    /// exactly as the materialized path landed them, charged to the
    /// statement's workspace reservation as they arrive.
    pub(super) fn query_collecting(
        &mut self,
        cypher: &str,
        params: BTreeMap<String, Value>,
        token: &CancelToken,
    ) -> Result<QueryResult> {
        let mut rows = Vec::new();
        let mut result = self.query_streaming_impl(
            cypher,
            params,
            token,
            &mut |event| {
                if let StreamEvent::Batch(batch) = event {
                    if rows.is_empty() {
                        rows = batch;
                    } else {
                        rows.extend(batch);
                    }
                }
                Ok(BatchFlow::Continue)
            },
            ConsumerMode::Collect,
        )?;
        if let Some(first) = rows.first() {
            result.header.column_types =
                crate::result::stamp_column_types(result.header.columns.len(), Some(first));
        }
        result.rows = rows;
        Ok(result)
    }

    /// Run a statement, handing its result to `on_batch` as it is produced
    /// instead of buffering it (ADR-0682): the consumer sees the result
    /// columns once ([`StreamEvent::Columns`]), then each bounded batch of
    /// rows ([`StreamEvent::Batch`]), and the call returns the statement's
    /// summary — stats, plan, notifications, timings, effect, bookmark —
    /// as a [`QueryResult`] whose `rows` are empty (the consumer has
    /// them).
    ///
    /// A statement whose terminal `RETURN` maps each row (no aggregation,
    /// `DISTINCT`, `ORDER BY`, `SKIP` or `LIMIT`; no `UNION` or `NEXT`)
    /// streams: the terminal pulls the next batch only after the consumer
    /// returns from the previous one, so peak memory stays independent of
    /// the row count. Every other statement — a `UNION`, a breaker, a
    /// write, `EXPLAIN`, a catalog command, a statement in an explicit
    /// transaction — runs materialized as ever and its result replays
    /// through the same consumer after the run.
    ///
    /// The consumer runs on the statement's own thread (the connection's
    /// query worker, or the caller's thread where the statement runs
    /// inline, ADR-0504/ADR-0663). A consumer answering
    /// [`BatchFlow::Stop`] ends the walk and cancels the statement: the
    /// call fails with `Error::Cancelled` (`"query cancelled"`) and the
    /// connection remains usable. The one exception is an auto-commit
    /// write that already committed (its summary's `bookmark` is set):
    /// there `Stop` discards the rows not yet sent and the call returns
    /// `Ok` with the summary, the write durable (ADR-0923). `token` cancels the statement from
    /// another thread exactly as in
    /// [`Self::query_with_params_cancellable`].
    ///
    /// ```
    /// use relate::{BatchFlow, Database, StreamEvent, Value};
    ///
    /// let db = Database::open(":memory:").unwrap();
    /// let mut conn = db.connect().unwrap();
    /// conn.query("UNWIND range(1, 5) AS i CREATE (:N {i: i})").unwrap();
    ///
    /// let mut columns = Vec::new();
    /// let mut seen = 0;
    /// let summary = conn
    ///     .query_streaming(
    ///         "MATCH (n:N) RETURN n.i AS i",
    ///         Default::default(),
    ///         relate::CancelToken::new(),
    ///         |event| {
    ///             match event {
    ///                 StreamEvent::Columns(c) => columns = c,
    ///                 StreamEvent::Batch(rows) => seen += rows.len(),
    ///             }
    ///             Ok(BatchFlow::Continue)
    ///         },
    ///     )
    ///     .unwrap();
    /// assert_eq!(columns, ["i"]);
    /// assert_eq!(seen, 5);
    /// // The summary carries the statement's metadata; the rows went to
    /// // the consumer.
    /// assert!(summary.rows.is_empty());
    /// assert_eq!(summary.header.columns, ["i"]);
    /// ```
    pub fn query_streaming(
        &mut self,
        cypher: &str,
        params: BTreeMap<String, Value>,
        token: CancelToken,
        mut on_batch: impl FnMut(StreamEvent) -> Result<BatchFlow> + Send,
    ) -> Result<QueryResult> {
        self.query_streaming_impl(cypher, params, &token, &mut on_batch, ConsumerMode::Stream)
    }

    /// The unstaged form of [`Self::query_streaming_staged_impl`]: the
    /// body behind [`Self::query_streaming`] and the collecting
    /// [`Self::query_with_params`], where any failure is the `Err`.
    fn query_streaming_impl(
        &mut self,
        cypher: &str,
        params: BTreeMap<String, Value>,
        token: &CancelToken,
        on_event: &mut (dyn FnMut(StreamEvent) -> Result<BatchFlow> + Send),
        mode: ConsumerMode,
    ) -> Result<QueryResult> {
        self.query_streaming_staged_impl(cypher, params, token, on_event, mode)?
            .into_result()
    }

    /// [`Self::query_streaming`] that tells the two failure phases apart
    /// like [`Self::query_staged`] (ADR-0319, ADR-0682): `Err` is a
    /// failure before execution; `Ok(Executed::Failed(..))` a failure
    /// while executing, with the planned result header — the output
    /// columns a surface announces before it reports the error — however
    /// many batches the consumer had already received; `Ok(Executed::Rows)`
    /// the statement summary, its `rows` empty.
    ///
    /// ```
    /// use relate::{BatchFlow, CancelToken, Database, Executed};
    ///
    /// let db = Database::open(":memory:").unwrap();
    /// let mut conn = db.connect().unwrap();
    /// let staged = conn
    ///     .query_streaming_staged(
    ///         "UNWIND [1, 0] AS x RETURN 10 / x AS v",
    ///         Default::default(),
    ///         CancelToken::new(),
    ///         |_| Ok(BatchFlow::Continue),
    ///     )
    ///     .unwrap();
    /// let Executed::Failed(failure) = staged else {
    ///     panic!("the division fails while executing");
    /// };
    /// assert_eq!(failure.header.columns, ["v"]);
    /// ```
    pub fn query_streaming_staged(
        &mut self,
        cypher: &str,
        params: BTreeMap<String, Value>,
        token: CancelToken,
        mut on_batch: impl FnMut(StreamEvent) -> Result<BatchFlow> + Send,
    ) -> Result<Executed> {
        self.query_streaming_staged_impl(
            cypher,
            params,
            &token,
            &mut on_batch,
            ConsumerMode::Stream,
        )
    }

    /// The one streaming body behind [`Self::query_streaming`],
    /// [`Self::query_streaming_staged`] and the collecting
    /// [`Self::query_with_params`]: run the statement with the consumer
    /// attached, replay a result the engine never engaged (writes,
    /// `EXPLAIN`, catalog commands, explicit-transaction statements,
    /// `PROFILE`), and restamp the header's per-column types from the first
    /// streamed row — the streamed result carries no rows for the
    /// construction-time stamp to read (ADR-0224).
    fn query_streaming_staged_impl(
        &mut self,
        cypher: &str,
        params: BTreeMap<String, Value>,
        token: &CancelToken,
        on_event: &mut (dyn FnMut(StreamEvent) -> Result<BatchFlow> + Send),
        mode: ConsumerMode,
    ) -> Result<Executed> {
        let renames = ColumnRenames::new();
        let sink_mode = match mode {
            ConsumerMode::Collect => SinkMode::Collecting {
                charge: WorkspaceCharge::empty(),
                charged_bytes: 0,
                meter: relate_executor::ResultRowsMeter::default(),
            },
            ConsumerMode::Stream => SinkMode::Streaming {
                first_row: None,
                renames: &renames,
            },
        };
        let mut sink = EventSink::new(on_event, sink_mode);
        // The block ends the stream's borrow of the sink once the run's
        // outcome and the engagement fact are out.
        let (outcome, engaged) = {
            let mut stream = ConsumerStream {
                sink: StreamSink::new(&mut sink),
                renames: &renames,
            };
            let outcome = self.run_cancellable(cypher, params, token, None, Some(&mut stream));
            (outcome, stream.engaged())
        };
        let mut result = match outcome? {
            Executed::Rows(result) => result,
            failed @ Executed::Failed(_) => return Ok(failed),
        };
        sink.finish(&mut result, engaged)?;
        Ok(Executed::Rows(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_sink_separates_collecting_and_streaming_modes() {
        let mut seen = Vec::new();
        let mut on_event = |event: StreamEvent| {
            seen.push(event);
            Ok(BatchFlow::Continue)
        };
        let mut collecting = EventSink::new(
            &mut on_event,
            SinkMode::Collecting {
                charge: WorkspaceCharge::empty(),
                charged_bytes: 0,
                meter: relate_executor::ResultRowsMeter::default(),
            },
        );
        collecting.columns(&["x".into()]).unwrap();
        collecting.batch(vec![vec![Value::Int(1)]]).unwrap();
        assert_eq!(seen.len(), 1);
        assert!(matches!(seen[0], StreamEvent::Batch(_)));

        let renames = ColumnRenames::new();
        renames.set(Some(vec![Some("authored".into())]));
        let mut streamed = Vec::new();
        let mut on_stream = |event: StreamEvent| {
            streamed.push(event);
            Ok(BatchFlow::Continue)
        };
        let mut streaming = EventSink::new(
            &mut on_stream,
            SinkMode::Streaming {
                first_row: None,
                renames: &renames,
            },
        );
        streaming.columns(&["planned".into()]).unwrap();
        streaming.batch(vec![vec![Value::Int(7)]]).unwrap();
        streaming.batch(vec![vec![Value::Int(8)]]).unwrap();
        match &streaming.mode {
            SinkMode::Streaming { first_row, .. } => {
                assert_eq!(first_row.as_deref(), Some(&[Value::Int(7)][..]));
            }
            SinkMode::Collecting { .. } => panic!("expected streaming mode"),
        }
        assert_eq!(streamed.len(), 3);
        assert!(matches!(&streamed[0], StreamEvent::Columns(cols) if cols == &["authored"]));
    }
}
