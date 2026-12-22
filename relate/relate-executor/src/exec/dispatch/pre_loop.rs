//! The clause loop's pre-loop ADR-0641 batch-major generator tail, asked once
//! before the first clause runs.

use relate_core::{Error, Result};

use crate::ctx::{ExecCtx, QueryCtx};
use crate::row::Row;

use super::super::batch_tail::BatchTail;
use super::super::load_csv::load_csv_feed;
use super::super::scope::Scope;
use super::super::stream::RowStream;
use super::super::QueryResult;
use super::{run_clause_loop, ClauseMode, Terminal};

/// The ADR-0641 batch-major driver: pull the generator's records in bounded
/// batches and run the tail once per batch over that batch's rows, all on
/// this statement's one scratch — no implicit per-batch commit, the redo is
/// the transaction's own state. Each batch's rows are dropped once the tail
/// consumed them, so the inter-clause container never exceeds one batch.
///
/// The tail runs on the dispatcher's already-built `ctx` (it is `Copy`) —
/// the statement's one context, its strategy view rebased past the
/// consumed `LOAD CSV` head (`at_clause_offset(1)`), so the tail's `MATCH`
/// clauses run with the planner's `MatchStrategy` (ADR-0737), never `None`
/// — and through `run_clause_loop` directly, so the once-per-statement
/// admissions are not re-asked per batch: the loop and its shared
/// clause-exit tail run once per batch on that one ctx.
///
/// The admitted tail's terminal clause is a `CREATE`, which projects
/// nothing, so the statement carries no result and the returned rows are
/// empty: a write statement's answer is its statistics, never its rows.
pub(super) fn run_generator_batches(
    mode: ClauseMode,
    ctx: ExecCtx<'_>,
    head: BatchTail<'_>,
    rows: Vec<Row>,
    qctx: QueryCtx<'_>,
    scope: Scope<'_>,
) -> Result<(Vec<Row>, Option<QueryResult>)> {
    let mut stream = RowStream::profiled(load_csv_feed(
        ctx,
        RowStream::held(rows),
        head.generator,
        None,
    )?);
    loop {
        ctx.graph.check_cancelled()?;
        let Some(batch) = stream.next_batch()? else {
            break;
        };
        let batch = batch.into_vec();
        // The tail's terminal rows are the batch's own working set (a
        // `MATCH* CREATE` passes through 1:1); the statement has no
        // projection, so they are dropped with the batch, never held. The
        // admitted tail projects nothing, so its result is always `None` —
        // refused loudly where the empty return relies on it.
        let (_, result) = run_clause_loop(
            ctx,
            mode,
            head.tail,
            batch,
            qctx,
            None,
            scope,
            super::super::aggregate::EmptyKeylessAgg::Identity,
            Terminal::Land,
        )?;
        if result.is_some() {
            return Err(Error::internal("the admitted tail projected a result"));
        }
    }
    Ok((Vec::new(), None))
}
