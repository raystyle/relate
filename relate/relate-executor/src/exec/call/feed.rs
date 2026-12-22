//! The streamed `CALL { … }` forms (ADR-0555): the outer-rows × body-rows
//! product as a [`FeedSource`] — the same feed spine `UNWIND`, `LOAD CSV`
//! and the `CALL` composition park by. A projection follower pulls one
//! merged row at a time and the product is never held, so peak memory is
//! bounded by **one** outer row's body result instead of the input-row
//! count times it.
//!
//! Each outer row's body result is itself materialized — the nested clause
//! boundary (`run_clauses: Vec<Row>`) is ADR-0555's recorded residual — but
//! only the open row's is alive at a time: the source stages it at `open`
//! and hands it out at `pull`, and the spine's materializing form charges
//! each staged result to the running total before its first row is built
//! (ADR-0463). The shared-execution fast path (LABS-198) parks the same
//! way: its one body result is held once (bounded by the body, never by
//! the input rows) and each outer row's merged view of it is staged at
//! `open` and handed out row by row — bounded by that one body result,
//! never by the input rows.

use std::collections::HashSet;

use relate_core::Result;

use crate::ctx::{ExecCtx, QueryCtx};
use crate::exec::feed::{FeedSource, StreamedFeed};
use crate::exec::stream::RowStream;
use crate::exec::QueryResult;
use crate::metrics::ParkedRecord;
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::shared::{
    import_invariant_body, needs_homogeneous_input, same_schema, shared_execution_plan,
    SharedExecution,
};
use super::{emit_body_row, empty_body_row, row_product, scope_imports, SubquerySpec};

#[cfg(test)]
thread_local! {
    /// Test seam: how many times a shared-execution body actually ran —
    /// the shared fast path runs the body once for every outer row; the
    /// per-row path never initializes a shared body. Per-thread (the
    /// graph's shared take-and-reset counter shape, LABS-805), so the
    /// parallel test threads each count their own statement.
    static SHARED_BODY_RUNS: crate::graph::BuildCounter = const {
        crate::graph::BuildCounter::new()
    };
}

/// The seam's read-and-reset (test-only, see [`SHARED_BODY_RUNS`]).
#[cfg(test)]
pub(crate) fn take_shared_body_runs() -> u64 {
    SHARED_BODY_RUNS.with(crate::graph::BuildCounter::take)
}

/// Count one shared body execution — test-only (see
/// [`SHARED_BODY_RUNS`]); the production spelling is a no-op.
#[cfg(test)]
fn count_shared_body_run() {
    SHARED_BODY_RUNS.with(crate::graph::BuildCounter::bump);
}

/// The production spelling of [`count_shared_body_run`]: nothing to
/// count, nothing to pay.
#[cfg(not(test))]
fn count_shared_body_run() {}
/// The `CALL { … }` product as a feed source: per outer row, the body's
/// produced rows staged at `open` and handed out one at a time at `pull`.
/// The execution mode is one field — the per-row body run, or the
/// shared-execution fast path whose one body result is computed lazily on
/// the first open and reused for every outer row.
pub(crate) struct SubquerySource<'a> {
    spec: SubquerySpec<'a>,
    qctx: QueryCtx<'a>,
    mode: Mode,
    /// The open outer row's staged product — its body result merged, or
    /// the `OPTIONAL CALL` null pad. Empty when the last open contributed
    /// nothing.
    staged: std::vec::IntoIter<Row>,
}

/// The one execution mode of a `CALL { … }` source: the mode carries its
/// own facts, so a shared result cannot exist beside per-row execution.
enum Mode {
    /// Not yet decided: the first `open` decides from the first outer row,
    /// so the input is never inspected ahead of the rows it opens.
    Undecided,
    /// Run the body per outer row.
    PerRow,
    /// The shared-execution fast path (LABS-198): the plan decided at
    /// construction, the one body result computed on the first open and
    /// reused for every outer row.
    Shared(SharedBody),
}

/// The shared mode's whole payload: the plan, the merge exclusion, and
/// the one lazily computed body result. `rows_for` is the entire
/// protocol — init-once through `Option::insert`, the outer row's merged
/// view — so `open`'s shared arm delegates and owns only the tail it
/// shares with the per-row path.
struct SharedBody {
    plan: SharedExecution,
    /// The body's import set ([`scope_imports`] over the plan's seed),
    /// derived once at construction: the one policy the body run's form
    /// and the merge's exclusion both read, as the per-row path does.
    imports: Option<HashSet<String>>,
    /// The one body result, boxed: it dwarfs the rest. `None` until the
    /// first open computes it.
    body: Option<Box<QueryResult>>,
    /// The first outer row, kept when the form needs homogeneous rows
    /// ([`needs_homogeneous_input`]): the shared result is reused only for
    /// rows of its schema, every other row runs the per-row path.
    schema: Option<Row>,
}

impl SharedBody {
    /// Whether the shared body result is row-equivalent for `row`: always,
    /// when the input's schema was scanned up front; for a streamed naked
    /// input, only a row of the first row's schema (a differing row runs
    /// the per-row path, which is behavior-identical).
    fn admits(&self, row: &Row) -> bool {
        self.schema
            .as_ref()
            .is_none_or(|first| same_schema(first, row))
    }

    /// The outer row's merged rows. The one shared body result is
    /// computed on the first call — `Option::insert` hands back the
    /// placed reference, so init-once is one expression — and every
    /// outer row's merged view of it is built under the import form's
    /// exclusion.
    fn rows_for(
        &mut self,
        ctx: ExecCtx<'_>,
        row: &Row,
        spec: &SubquerySpec<'_>,
        qctx: QueryCtx<'_>,
    ) -> Result<Vec<Row>> {
        let imports = spec.call_imports(self.imports.as_ref());
        let body: &QueryResult = match self.body.as_deref() {
            Some(existing) => existing,
            None => {
                count_shared_body_run();
                let executed = super::execute_query_scoped(
                    ctx.graph,
                    spec.query,
                    ctx.params,
                    &self.plan.seed,
                    imports,
                    qctx,
                )?;
                self.body.insert(Box::new(executed))
            }
        };
        // The map of an empty body result is an empty Vec — the pad tail
        // in `open` is the one empty-case decision.
        Ok(body
            .rows
            .iter()
            .map(|values| emit_body_row(spec, row, &body.columns, values, imports.excluded()))
            .collect())
    }
}

impl<'a> SubquerySource<'a> {
    fn new(spec: SubquerySpec<'a>, qctx: QueryCtx<'a>) -> Self {
        Self {
            spec,
            qctx,
            mode: Mode::Undecided,
            staged: Vec::new().into_iter(),
        }
    }

    /// Decide the execution mode from the first outer row: the shared fast
    /// path when the plan applies and the body is import-invariant, the
    /// per-row path otherwise.
    fn decide(&self, graph: &ExecGraph<'_>, first: &Row) -> Result<Mode> {
        let plan = shared_execution_plan(graph, &self.spec, first)?;
        Ok(match plan {
            Some(plan) if import_invariant_body(self.spec.query, &plan.check()) => {
                Mode::Shared(SharedBody {
                    imports: scope_imports(self.spec.scope, &plan.seed),
                    plan,
                    body: None,
                    schema: needs_homogeneous_input(self.spec.scope).then(|| first.clone()),
                })
            }
            _ => Mode::PerRow,
        })
    }
}

impl FeedSource for SubquerySource<'_> {
    fn open(&mut self, ctx: ExecCtx<'_>, row: Row) -> Result<bool> {
        self.abandon();
        if matches!(self.mode, Mode::Undecided) {
            self.mode = self.decide(ctx.graph, &row)?;
        }
        // Both execution paths agree on the one tail: a body that produced
        // nothing stages the `OPTIONAL CALL` null pad (or nothing, for the
        // plain form); a producing body stages its rows.
        // The per-row path pads inside `row_product` (its doc's one
        // home); the shared path pads here, so each arm pads exactly
        // once and a later change to one pad cannot silently diverge
        // from the other.
        let produced: Vec<Row> = match &mut self.mode {
            Mode::Shared(shared) if shared.admits(&row) => {
                let produced = shared.rows_for(ctx, &row, &self.spec, self.qctx)?;
                if produced.is_empty() {
                    empty_body_row(ctx.graph, row, &self.spec)?
                        .into_iter()
                        .collect()
                } else {
                    produced
                }
            }
            // The per-row mode, and the shared mode's rows whose schema
            // differs from the first row's. (`Undecided` was decided above.)
            Mode::Undecided | Mode::PerRow | Mode::Shared(_) => {
                row_product(ctx.graph, &row, &self.spec, ctx.params, self.qctx)?
            }
        };
        self.staged = produced.into_iter();
        Ok(!self.staged.as_slice().is_empty())
    }

    fn charge_facts(&self) -> Result<(usize, usize)> {
        // An empty staging (the degenerate open) bills nothing — there is
        // no row to width.
        let staged = self.staged.as_slice();
        Ok((staged.len(), staged.first().map_or(0, Row::len)))
    }

    fn pull(&mut self, ctx: ExecCtx<'_>) -> Result<Option<Row>> {
        ctx.graph.cancel_tick()?;
        Ok(self.staged.next())
    }

    /// Release any staged rows: called at the top of `open` (so a body run
    /// that errors returns with nothing staged and an empty staging never
    /// holds the previous row's leftovers) and on early stop.
    fn abandon(&mut self) {
        self.staged = Vec::new().into_iter();
    }
}

/// One `CALL { … }` clause's product as the feed the caller consumes:
/// park it for a folding consumer (the projection pulls one merged row at
/// a time), or hold it charged otherwise (`StreamedFeed::materialize`,
/// ADR-0463). The `IN TRANSACTIONS` form never takes this path — it owns
/// its own batching and commits, and stays materializing.
fn call_subquery_feed<'a>(
    ctx: ExecCtx<'a>,
    qctx: QueryCtx<'a>,
    rows: Vec<Row>,
    spec: SubquerySpec<'a>,
    record: Option<ParkedRecord<'a>>,
) -> StreamedFeed<'a> {
    StreamedFeed::new(ctx, rows, Box::new(SubquerySource::new(spec, qctx)), record)
}

/// The parked form over the upstream stream itself: the outer rows are
/// pulled one at a time as the consumer pulls, never drained first, so
/// peak memory is independent of the outer row count (ADR-0555). Admission
/// is the caller's: the body must not write (the parked product's own
/// rule, `call_product_parks`), so no body run changes what the upstream
/// generator still has to read. The upstream's pending work (ADR-0859) did
/// not conflict with this clause, so it keeps running as the product is
/// pulled; the product's stream inherits it ([`RowStream::profiled`]).
pub(crate) fn call_subquery_feed_over<'a>(
    ctx: ExecCtx<'a>,
    qctx: QueryCtx<'a>,
    upstream: RowStream<'a>,
    spec: SubquerySpec<'a>,
    record: Option<ParkedRecord<'a>>,
) -> StreamedFeed<'a> {
    StreamedFeed::over_stream(
        ctx,
        upstream,
        Box::new(SubquerySource::new(spec, qctx)),
        record,
    )
}

/// The clause's materializing form: the feed spine's `materialize` for a
/// consumer the product cannot be parked for (`exec_load_csv`'s shape) —
/// every follower but a projection, and a writing body whatever follows.
pub(crate) fn exec_call_subquery<'a>(
    ctx: ExecCtx<'a>,
    qctx: QueryCtx<'a>,
    rows: Vec<Row>,
    spec: SubquerySpec<'a>,
) -> Result<Vec<Row>> {
    call_subquery_feed(ctx, qctx, rows, spec, None).materialize()
}
