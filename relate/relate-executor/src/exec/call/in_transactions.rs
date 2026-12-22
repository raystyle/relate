//! `CALL { … } IN TRANSACTIONS`: batch boundaries, per-batch commit and
//! rollback, and the `ON ERROR` / `REPORT STATUS` rows.
//!
//! The arm's disposition is `retain` (ADR-0660): its declared state is one
//! batch's output, and it answers as the arm's [`RowStream`] — one batch
//! runs, commits and is handed to the consumer before the next starts, so
//! the statement's output is never accumulated (see [`InTransactionsRows`]
//! and [`land_batch`]).
//!
//! The file also owns the arm's PROFILE batch facts (ADR-0681): the
//! counters and per-batch maxima the loop notes into the shared cell the
//! clause's record reads, and the per-batch byte accounting over the
//! opening marks. Both live in their own module beside this one
//! (`in_tx_profile.rs`), as does the body's **row-production strategy**
//! (ADR-0669, `in_tx_strategy.rs`) — the admission and the two producers
//! each batch dispatches to — and the `ON ERROR BREAK` residual drain
//! (REL8-2706, `in_tx_drain.rs`): the never-started rows' batched emission
//! and its per-statement shape cache.

use std::collections::BTreeMap;

use relate_core::integer_args::{range_text, TX_BATCH_SIZE, TX_CONCURRENCY};
use relate_core::tokens::WorkspaceCharge;
use relate_core::{Error, ErrorKind, Result, Value};

use super::in_tx_batch::{land_batch, BatchOutcome, ChargedRows};
use super::in_tx_drain::ResidualDrain;
use super::in_tx_profile::BatchProfile;
use super::in_tx_strategy::{batch_pass_admission, pass_batch_rows, per_row_batch_rows};
use super::{null_pad_call_row, scope_seed, SubquerySpec};
use crate::ctx::QueryCtx;
use crate::eval::eval;
use crate::exec::statement_errors::is_statement_fatal;
use crate::exec::stream::RowStream;
use crate::metrics::{InTxStats, ParkedRecord};
use crate::overlay::ExecGraph;
use crate::row::Row;

pub(crate) fn exec_call_in_transactions<'a>(
    graph: &'a ExecGraph<'a>,
    rows: RowStream<'a>,
    spec: SubquerySpec<'a>,
    tx: &'a relate_ir::InTransactions,
    params: &'a BTreeMap<String, Value>,
    qctx: QueryCtx<'a>,
    record: Option<ParkedRecord<'a>>,
) -> Result<RowStream<'a>> {
    // The `REPORT STATUS AS <name>` column, resolved once: every status
    // value below is written through `BatchOutcome::stamp`, so "the call
    // reports a status" has a single spelling.
    // Text render: the status column feeds the String-keyed stamp.
    let status_name = tx.report_status.as_ref().map(|name| name.to_string());
    let batch_pass = batch_pass_admission(spec.query);
    // The arm's PROFILE batch facts (REL8-2047): one cell shared between
    // the batch loop below (the writer) and the parked record (the
    // reader) — the pair derived together from the record's presence, the
    // one "this arm is profiled" decision, at the one attaching site —
    // and built only when a PROFILE record is attached, so an unprofiled
    // arm never notes a batch.
    let (record, profile) = match record {
        Some(record) => {
            let cell = std::rc::Rc::new(InTxStats::new());
            (
                Some(record.with_intx(std::rc::Rc::clone(&cell))),
                Some(cell),
            )
        }
        None => (None, None),
    };
    Ok(rows.wrap_completing(
        |input| InTransactionsRows {
            graph,
            params,
            qctx,
            spec,
            tx,
            batch_pass,
            input,
            status_name,
            profile,
            phase: TxPhase::Unstarted,
        },
        record,
    ))
}

enum HandledFailure {
    Continue,
    Break,
}

enum BatchTransition<P, D> {
    Continue(Option<P>),
    Break { pending: Option<P>, drain: D },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum TxPhase<P = InstalledBatch, D = ResidualDrain> {
    Unstarted,
    Running {
        batch_size: usize,
        budget_floor: u64,
        batch_index: usize,
        pending: Option<P>,
    },
    Breaking {
        pending: Option<P>,
        drain: D,
    },
    Done,
}

impl<P, D> TxPhase<P, D> {
    fn next_pending_row<R>(&mut self, pull: impl FnOnce(&mut P) -> Option<R>) -> Option<R> {
        let pending = match self {
            Self::Running { pending, .. } | Self::Breaking { pending, .. } => pending,
            Self::Unstarted | Self::Done => return None,
        };
        if let Some(installed) = pending.as_mut() {
            if let Some(row) = pull(installed) {
                return Some(row);
            }
            *pending = None;
        }
        None
    }

    fn after_batch(
        batch_size: usize,
        budget_floor: u64,
        next_batch_index: usize,
        step: BatchTransition<P, D>,
    ) -> Self {
        match step {
            BatchTransition::Continue(pending) => Self::Running {
                batch_size,
                budget_floor,
                batch_index: next_batch_index,
                pending,
            },
            BatchTransition::Break { pending, drain } => Self::Breaking { pending, drain },
        }
    }
}

struct InTransactionsRows<'a> {
    graph: &'a ExecGraph<'a>,
    params: &'a BTreeMap<String, Value>,
    qctx: QueryCtx<'a>,
    spec: SubquerySpec<'a>,
    batch_pass: bool,
    tx: &'a relate_ir::InTransactions,
    input: RowStream<'a>,
    status_name: Option<String>,
    profile: Option<std::rc::Rc<InTxStats>>,
    phase: TxPhase,
}

struct InstalledBatch {
    rows: std::vec::IntoIter<Row>,
    _charge: WorkspaceCharge,
}

impl InstalledBatch {
    fn from_charged(batch: ChargedRows) -> Option<Self> {
        let (rows, charge) = batch.into_parts();
        if rows.is_empty() {
            return None;
        }
        Some(Self {
            rows: rows.into_iter(),
            _charge: charge,
        })
    }
}

impl Iterator for InTransactionsRows<'_> {
    type Item = Result<Row>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(row) = self.phase.next_pending_row(|b| b.rows.next()) {
                return Some(Ok(row));
            }
            match self.advance() {
                Ok(true) => {}
                Ok(false) => return None,
                Err(error) => return Some(Err(error)),
            }
        }
    }
}

impl InTransactionsRows<'_> {
    fn advance(&mut self) -> Result<bool> {
        // Take the phase leaving `Done` behind so any early `?` error or
        // exhaustion (`Ok(false)`) leaves the iterator in `TxPhase::Done`.
        match std::mem::replace(&mut self.phase, TxPhase::Done) {
            TxPhase::Done => Ok(false),
            TxPhase::Unstarted => {
                let Some(first) = self.input.next_row()? else {
                    return Ok(false);
                };
                let batch_size = resolve_batch_options(self.graph, &first, self.tx, self.params)?;
                let budget_floor = self.graph.nested_evals().count();
                self.phase = self.pull_and_run_batch(first, batch_size, budget_floor, 0)?;
                Ok(true)
            }
            TxPhase::Running {
                batch_size,
                budget_floor,
                batch_index,
                ..
            } => {
                let Some(first) = self.input.next_row()? else {
                    return Ok(false);
                };
                self.phase =
                    self.pull_and_run_batch(first, batch_size, budget_floor, batch_index)?;
                Ok(true)
            }
            TxPhase::Breaking { mut drain, .. } => {
                let Some(batch) = drain.next_batch(
                    self.graph,
                    &self.spec,
                    &mut self.input,
                    self.status_name.as_deref(),
                )?
                else {
                    return Ok(false);
                };
                self.phase = TxPhase::Breaking {
                    pending: InstalledBatch::from_charged(batch),
                    drain,
                };
                Ok(true)
            }
        }
    }

    fn pull_and_run_batch(
        &mut self,
        first: Row,
        batch_size: usize,
        budget_floor: u64,
        batch_index: usize,
    ) -> Result<TxPhase> {
        let batch = ChargedRows::fill(&mut self.input, Some(first), batch_size, Ok)?;
        let step = self.run_batch(batch, budget_floor, batch_index)?;
        Ok(TxPhase::after_batch(
            batch_size,
            budget_floor,
            batch_index + 1,
            step,
        ))
    }

    fn run_batch(
        &self,
        batch: ChargedRows,
        budget_floor: u64,
        batch_index: usize,
    ) -> Result<BatchTransition<InstalledBatch, ResidualDrain>> {
        self.graph.open_budget_window(budget_floor);
        let snapshot = self.graph.scratch_snapshot();
        let tx_id = format!("relate-inner-{}", batch_index + 1);
        let profile = BatchProfile::open(self.profile.as_ref(), self.graph);
        self.qctx.progress().add_transactions_started(1);
        match self.attempt_batch(&batch, &tx_id, &profile) {
            Ok(batch_out) => {
                self.qctx.progress().add_transactions_committed(1);
                Ok(BatchTransition::Continue(InstalledBatch::from_charged(
                    batch_out,
                )))
            }
            Err(error) => {
                self.qctx.progress().add_transactions_rolled_back(1);
                profile.rolled_back(batch.rows());
                self.graph.restore_scratch(snapshot);
                self.report_failed_batch(&batch, &tx_id, error)
            }
        }
    }

    /// The success path of one batch, every stage that can fail folded
    /// into one `Result` so a body, boundary, capacity or commit error
    /// takes the same per-batch failure path: the body's rows, their
    /// status stamp, the write-boundary close, the output-size check, the
    /// commit, and the batch's PROFILE note once it succeeded. The output
    /// is the attempt's own — built here and answered only on success, so
    /// a failed attempt's partial rows are dropped with it.
    fn attempt_batch(
        &self,
        batch: &ChargedRows,
        tx_id: &str,
        profile: &BatchProfile<'_>,
    ) -> Result<ChargedRows> {
        let mut batch_out = ChargedRows::new();
        // The strategy is chosen once (ADR-0669's admission, classified per
        // statement): the two producers share one signature, so the choice
        // is the only thing that differs.
        let produce = if self.batch_pass {
            pass_batch_rows
        } else {
            per_row_batch_rows
        };
        produce(
            self.graph,
            batch.rows(),
            &self.spec,
            self.params,
            self.qctx,
            &mut batch_out,
        )?;
        // The success status is batch-invariant, so one stamping pass
        // after the row production covers every produced row.
        batch_out.stamp(
            &BatchOutcome::Committed {
                id: tx_id.to_string(),
            },
            self.status_name.as_deref(),
        )?;
        // Each `CALL { ... } IN TRANSACTIONS` batch is its own
        // transaction boundary; the stage order lives in
        // `exec/write_boundary.rs`, named once there.
        crate::exec::write_boundary::close_boundary(
            self.graph,
            crate::exec::write_boundary::Boundary::Statement,
        )?;
        // The output-size check runs inside the attempt, before the
        // commit: a capacity refusal must take the same per-batch
        // failure path as a body or constraint error — the batch is
        // rolled back and reported — never fire on a batch already
        // durably committed.
        land_batch(self.graph, batch_out.rows())?;
        // The commit peaks read here, before the commit: its rebase
        // drains the redo log the WAL figure reads (REL8-2047).
        let peaks = profile.read_peaks();
        // ADR-0210: with a facade-injected sink (auto-commit write
        // path), each batch commits durably before the next starts
        // and the scratch rebase keeps live state bounded by one
        // batch. The commit is folded into the attempt so a failed
        // batch commit (a conflict race, a capacity rejection, a WAL
        // error) takes the same per-batch failure path as body and
        // constraint errors: `ON ERROR CONTINUE`/`BREAK`/`RETRY` apply
        // and `REPORT STATUS` rows are produced. The redo is drained
        // only on commit success, so the failure path's
        // `restore_scratch` rolls a failed batch back cleanly.
        // Without a sink (explicit transactions, nested execution)
        // the scratch accumulates to statement end, as before.
        if let Some(sink) = self.qctx.batch_commit {
            self.graph.commit_batch(sink)?;
        }
        // The batch's PROFILE facts (REL8-2047) note only once the
        // commit succeeded — a failed commit takes the rolled-back
        // arm of `run_batch`.
        profile.committed(peaks, batch.rows(), batch_out.rows());
        Ok(batch_out)
    }

    fn report_failed_batch(
        &self,
        batch: &ChargedRows,
        tx_id: &str,
        error: Error,
    ) -> Result<BatchTransition<InstalledBatch, ResidualDrain>> {
        if is_statement_fatal(&error) {
            return Err(error);
        }
        let handled = match self.tx.on_error.outcome() {
            relate_ir::RetryFallback::Fail => return Err(error),
            relate_ir::RetryFallback::Break => HandledFailure::Break,
            relate_ir::RetryFallback::Continue => HandledFailure::Continue,
        };
        let mut failed = ChargedRows::new();
        for row in batch.rows() {
            failed.push(failed_batch_row(self.graph, row, &self.spec, self.params)?)?;
        }
        failed.stamp(
            &BatchOutcome::Failed {
                id: tx_id.to_string(),
                error: transaction_error_message(&error),
            },
            self.status_name.as_deref(),
        )?;
        land_batch(self.graph, failed.rows())?;
        let pending = InstalledBatch::from_charged(failed);
        Ok(match handled {
            HandledFailure::Break => BatchTransition::Break {
                pending,
                drain: ResidualDrain::default(),
            },
            HandledFailure::Continue => BatchTransition::Continue(pending),
        })
    }
}

/// Resolve the call's batch size (rows per transaction) and validate the
/// concurrency hint. The argument-class rules live in this one unit: a
/// wrong-typed value (a String, null) is the `TypeError` class, while a
/// FLOAT — whole or not — joins the integers outside the positive range
/// in the `ArgumentError` class: live's 22N03 for the batch size reads
/// "Expected 'value' to be of type INTEGER and in the range 1 to
/// 9223372036854775807 but found 1.0", the same rejection as -1 (ADR-0565
/// probes 0 under 22003). Unlike the ADR-0175 function sites
/// (`substring()` & co truncate a float), a float batch size never
/// converts. The concurrency hint is validated, never applied —
/// execution stays sequential — and its runtime check is type-only with
/// the same no-coercion rule: any FLOAT is the `TypeError` (live
/// matches), an integer of any value passes.
fn resolve_batch_options(
    graph: &ExecGraph<'_>,
    first: &Row,
    tx: &relate_ir::InTransactions,
    params: &BTreeMap<String, Value>,
) -> Result<usize> {
    let batch_size = match tx.batch_size.as_ref() {
        None => 1000,
        Some(expr) => {
            // A FLOAT maps to the one range rejection below (joined with
            // the integers outside the positive range), everything else
            // non-INTEGER is the wrong-typed rejection — both read the
            // site's row (integer_args, the single text home).
            let size = match eval(graph, first, expr, params)? {
                // `try_from` refuses an integer that does not fit
                // `usize` rather than truncating it, and zero is
                // refused because the site is positive-only — the
                // conversion bound and the positive range are one
                // rejection.
                Value::Int(size) => usize::try_from(size).ok().filter(|n| *n > 0),
                Value::Float(_) => None,
                _ => return Err(Error::ty(TX_BATCH_SIZE.type_error)),
            };
            size.ok_or_else(|| {
                Error::argument_value_kind(ErrorKind::NumberOutOfRange, range_text(&TX_BATCH_SIZE))
            })?
        }
    };
    // The concurrency hint is validated, not applied. Unlike the
    // batch size, a non-positive value is deliberately NOT rejected here:
    // live gives a parameter `0` the default concurrency and a negative
    // value a default-derived one, while only the *literal* forms are
    // rejected — at plan time, by `check_modifier_literal`. The runtime
    // contract is type-only, and type-only means no float coercion: a
    // FLOAT parameter — whole or not — is the TypeError.
    if let relate_ir::Concurrency::Value(expr) = &tx.concurrency {
        if !matches!(eval(graph, first, expr, params)?, Value::Int(_)) {
            return Err(Error::ty(TX_CONCURRENCY.type_error));
        }
    }
    Ok(batch_size)
}

/// The row a failed batch reports under `ON ERROR CONTINUE`.
///
/// Cypher keeps the **imported** bindings on the failed row — a body
/// `RETURN i AS k` still answers `k = i` — while a value bound by the
/// iteration that failed reads null, because the batch's own rows are
/// dropped with the rollback. So the exported columns are evaluated over
/// the import seed with every other body-bound name read as null, rather
/// than all-nulled (which lost the imported values) or taken from the
/// half-finished batch (which reported rows the rollback removed).
///
/// A body that does not end in a row projection, or whose projection
/// aggregates or expands `*`, keeps the plain null-pad policy: there is no
/// per-row export to evaluate.
fn failed_batch_row(
    graph: &ExecGraph<'_>,
    outer: &Row,
    spec: &SubquerySpec<'_>,
    params: &BTreeMap<String, Value>,
) -> Result<Row> {
    // The body's export shape through the one derivation every
    // export-shape consumer reads (`super::final_export_items`), gated to
    // the plain per-row projections a seed row can evaluate.
    let projected = super::final_export_items(spec.query.final_stage())
        .filter(|(_, items)| super::plain_per_row_projection(items));
    let Some((clauses, items)) = projected else {
        return null_pad_call_row(graph, outer.clone(), spec);
    };
    // The imports plus, for every other name the body declares before its
    // RETURN, an explicit null: a row miss is an undefined variable, and
    // the failing iteration's bindings are gone with its rolled-back row.
    let mut seed = scope_seed(graph, spec, outer)?.into_row();
    for name in relate_planner::scope_names_before_return(clauses, Vec::new())? {
        seed.entry(name).or_insert(Value::Null);
    }
    let mut row = outer.clone();
    for (index, item) in items.iter().enumerate() {
        let name = item.output_name(index);
        // A failed or unresolvable projection reads null (stellar round
        // 2, F-2-51) — the one policy, stated once: the projection can
        // fail for the same reason the batch did (the failing clause may
        // be this very expression), and a name the import seed does not
        // carry is the failing iteration's binding, gone with the
        // rollback — either way `ON ERROR CONTINUE` must not turn a
        // handled batch failure into a statement failure, so the column
        // reports null.
        let value = eval(graph, &seed, &item.expr, params).unwrap_or(Value::Null);
        row.insert(name, value);
    }
    Ok(row)
}

/// Render a failed inner-transaction batch's error for the `REPORT STATUS`
/// row. The typed `Error` classifies it: the uniqueness violation is its
/// own variant (matched first, never sniffed from rendered text) and keeps
/// the ADR-0172-pinned `A value already exists …` wrapper; the other typed
/// detail variants hand over the legacy bare inner text — token included,
/// single-sourced in relate-core — exactly as the stringly
/// `Type`/`Semantic` arms hand over their payload directly instead of
/// stripping a Display prefix.
pub(crate) fn transaction_error_message(error: &Error) -> String {
    match error {
        // First: the typed-detail hand-over below must not intercept this
        // variant — the wrapper is pinned byte-identical (ADR-0172).
        Error::UniquenessViolation { .. } => {
            format!("A value already exists and violates a uniqueness constraint: {error}")
        }
        Error::Type(message) | Error::Semantic(message) => message.clone(),
        // ADR-0307: division/modulo by zero hand over the payload their
        // legacy `Type` arm did (`/ by zero`); rounding keeps the bare
        // `ArithmeticError: …` text its legacy `Execution` Display had.
        Error::Arithmetic(failure) => failure.detail().to_string(),
        other => other
            .typed_detail_text()
            .unwrap_or_else(|| other.to_string()),
    }
}

#[cfg(test)]
#[path = "in_transactions_tests.rs"]
mod tests;
