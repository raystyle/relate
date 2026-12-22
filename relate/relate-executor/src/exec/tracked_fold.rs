//! The per-driving-row emission tracker a streaming `OPTIONAL MATCH` wraps
//! its consumer in, beside the clause driver that reads it.

use std::cell::Cell;

use relate_core::Result;

use super::order_basis::OrderBasis;
use super::pattern_policies::RowFold;
use crate::overlay::ExecGraph;
use crate::row::Row;

/// Per-driving-row emission tracker for streaming `OPTIONAL MATCH`: wraps
/// `fold` so the walker knows whether the current driving row emitted at
/// least one matched row into the consumer, and pads with pattern nulls
/// when `optional && !emitted`.
pub(super) struct TrackedFold<'a> {
    pub(super) inner: &'a dyn RowFold,
    pub(super) emitted: Cell<bool>,
}

impl RowFold for TrackedFold<'_> {
    fn offer(&self, graph: &ExecGraph<'_>, row: Row) -> Result<()> {
        self.emitted.set(true);
        self.inner.offer(graph, row)
    }

    fn window_basis(&self) -> Option<OrderBasis> {
        self.inner.window_basis()
    }

    fn order_saturated(&self) -> bool {
        self.inner.order_saturated()
    }

    fn page_bound(&self) -> Option<usize> {
        self.inner.page_bound()
    }

    fn offer_container(&self, graph: &ExecGraph<'_>, rows: Vec<Row>) -> Result<()> {
        if !rows.is_empty() {
            self.emitted.set(true);
        }
        self.inner.offer_container(graph, rows)
    }

    fn dense_skip_budget(&self) -> usize {
        self.inner.dense_skip_budget()
    }

    fn claim_dense_skip(&self, available: usize) -> usize {
        self.inner.claim_dense_skip(available)
    }
}
