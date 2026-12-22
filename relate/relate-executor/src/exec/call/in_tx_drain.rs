//! The `ON ERROR BREAK` residual drain (REL8-2706): after a failed batch
//! breaks the loop, every remaining input row is still emitted as a
//! never-started status row — the statement's contract (Neo4j reports the
//! same rows, `count(*)` sees them all) — so the drain's cost is per-row
//! shape work, not per-row re-derivation: the export columns resolve once
//! per statement and the status map builds once per bounded batch.

use relate_core::Result;

use super::in_tx_batch::{land_batch, BatchOutcome, ChargedRows};
use super::{pad_null_columns, SubquerySpec};
use crate::exec::scope::visible_keys;
use crate::exec::stream::RowStream;
use crate::overlay::ExecGraph;
use crate::row::Row;

/// Residual rows one drain pull emits at most — bounded like every
/// operator handoff (ADR-0555), large enough that the per-batch work
/// (status build, charge measure) amortizes.
const DRAIN_BATCH: usize = 256;

/// The drain's per-statement shape, resolved on the first residual row:
/// the export columns to null-pad, and the visible input keys they were
/// derived from (a differently-shaped input row re-derives).
struct ResidualShape {
    columns: Vec<String>,
    pre_call: Vec<String>,
}

/// The drain's own state — the resolved per-statement shape — driven over
/// the arm's input stream from
/// [`InTransactionsRows`](super::in_transactions::InTransactionsRows); the
/// graph and the body's spec arrive per call (the arm owns both).
#[derive(Default)]
pub(super) struct ResidualDrain {
    shape: Option<ResidualShape>,
}

impl ResidualDrain {
    /// The next drain batch: up to [`DRAIN_BATCH`] input rows, each a row
    /// that never started a transaction, null-padded and stamped `never
    /// started` — `None` once the input is spent.
    pub(super) fn next_batch(
        &mut self,
        graph: &ExecGraph<'_>,
        spec: &SubquerySpec<'_>,
        input: &mut RowStream<'_>,
        status_name: Option<&str>,
    ) -> Result<Option<ChargedRows>> {
        let mut batch = ChargedRows::fill(input, None, DRAIN_BATCH, |row| {
            self.null_pad_residual(graph, spec, row)
        })?;
        if batch.rows().is_empty() {
            return Ok(None);
        }
        batch.stamp(&BatchOutcome::NeverStarted, status_name)?;
        // The one handoff policy every producer's batch crosses.
        land_batch(graph, batch.rows())?;
        Ok(Some(batch))
    }

    /// Null-pad one residual row against the export columns, resolved on
    /// the drain's first row and re-derived only when a residual row's
    /// visible keys differ from the ones the shape was derived from — the
    /// derivation is row-dependent, so the cache keys on its input.
    fn null_pad_residual(
        &mut self,
        graph: &ExecGraph<'_>,
        spec: &SubquerySpec<'_>,
        row: Row,
    ) -> Result<Row> {
        let pre_call = visible_keys(graph, &row);
        let stale = match &self.shape {
            Some(shape) => shape.pre_call != pre_call,
            None => true,
        };
        if stale {
            let columns = relate_planner::call_subquery_export_columns(
                spec.query,
                spec.scope,
                spec.origin,
                &pre_call,
            )?;
            self.shape = Some(ResidualShape { columns, pre_call });
        }
        let shape = self
            .shape
            .as_ref()
            .expect("resolved above on the stale arm");
        let mut row = row;
        pad_null_columns(&mut row, &shape.columns);
        Ok(row)
    }
}
