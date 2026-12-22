//! The percentile operand pool: one retained `f64` buffer per (group,
//! operand expression), shared by every plain `percentileCont` call in that
//! group that reads the same operand.
//!
//! A continuous percentile only needs its operands as numbers, and every
//! call over one operand sees the same sample, so k calls keep one
//! 8-byte-per-row buffer instead of k `Value` buffers. (`percentileDisc`
//! answers an operand value, so it declines the pool.) The pool lives in
//! the group's slot of its [`super::columns::AccTable`] column, so it is
//! opened with the group and is never visible to another group key.

use std::collections::BTreeMap;

use relate_core::{Result, Value};
use relate_ir::Expr;

use crate::eval::{eval, PercentileSample};
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::bill::GroupBill;

/// One shared operand: what every group's buffer over it has in common.
pub(super) struct PoolSite<'e> {
    operand: &'e Expr,
    /// The indices of the sites that read this pool, assigned as
    /// [`super::columns::AccTable::new`] routes them — the reverse edge of
    /// the sites' pool reference, so a pool's failure parks its readers
    /// without scanning every site. Whether the pool may park at all is
    /// the readers' own lenience, read from them where it is needed.
    pub(super) readers: Vec<usize>,
}

impl<'e> PoolSite<'e> {
    /// A pool is born with the one site that first routed to it, so the
    /// reverse edge of the sites' pool reference has no reader-less
    /// spelling: a pool with no reader could never answer for its own
    /// lenience.
    pub(super) fn new(operand: &'e Expr, reader: usize) -> Self {
        Self {
            operand,
            readers: vec![reader],
        }
    }

    /// Whether a call over `operand` reads this pool.
    pub(super) fn reads(&self, operand: &Expr) -> bool {
        self.operand == operand
    }
}

pub(super) enum PoolState {
    Open {
        sample: PercentileSample,
        charged: usize,
    },
    NonNumeric,
    Parked,
}

impl Default for PoolState {
    fn default() -> Self {
        Self::Open {
            sample: PercentileSample::default(),
            charged: 0,
        }
    }
}

impl PoolState {
    pub(super) fn park(&mut self) {
        if matches!(self, Self::Open { .. }) {
            *self = Self::Parked;
        }
    }

    #[cfg(test)]
    pub(super) fn held(&self) -> usize {
        match self {
            Self::Open { sample, .. } => sample.len(),
            Self::NonNumeric | Self::Parked => 0,
        }
    }

    pub(super) fn offer_value(&mut self, value: &Value) {
        let Self::Open { sample, .. } = self else {
            return;
        };
        if sample.offer(value).is_err() {
            *self = Self::NonNumeric;
        }
    }

    pub(super) fn offer(
        &mut self,
        site: &PoolSite<'_>,
        graph: &ExecGraph<'_>,
        row: &Row,
        params: &BTreeMap<String, Value>,
    ) -> Result<()> {
        if !matches!(self, Self::Open { .. }) {
            return Ok(());
        }
        graph.cancel_tick()?;
        let value = eval(graph, row, site.operand, params)?;
        self.offer_value(&value);
        Ok(())
    }

    pub(super) fn settle_with(
        &mut self,
        charge: impl FnOnce(usize, usize) -> Result<()>,
    ) -> Result<()> {
        let Self::Open { sample, charged } = self else {
            return Ok(());
        };
        let len = sample.len();
        if len > *charged {
            charge(*charged, len)?;
            *charged = len;
        }
        Ok(())
    }

    pub(super) fn settle(&mut self, graph: &ExecGraph<'_>, bill: &mut GroupBill) -> Result<()> {
        self.settle_with(|charged, len| {
            bill.add(
                graph,
                crate::workspace::buffer_growth(charged, len, size_of::<f64>() as u64),
            )
        })
    }

    pub(super) fn finish(self) -> SortedPool {
        match self {
            Self::Open { sample, .. } => SortedPool::Values(sample.into_sorted()),
            Self::NonNumeric => SortedPool::NonNumeric,
            Self::Parked => SortedPool::Values(Vec::new()),
        }
    }
}

pub(super) enum SortedPool {
    Values(Vec<f64>),
    NonNumeric,
}

/// Whether evaluating `operand` twice in one row gives one answer, so that
/// two calls may read one evaluation. A whitelist of the pure, row-local
/// forms (variables, properties, parameters, literals, operators over
/// them): a clock or random call, a subquery, or an extension function
/// stays one evaluation per call, exactly as before.
pub(super) fn shareable(operand: &Expr) -> bool {
    match operand {
        Expr::Null
        | Expr::Bool(_)
        | Expr::Int(_)
        | Expr::Float(_)
        | Expr::String(_)
        | Expr::Parameter(_)
        | Expr::Variable(_) => true,
        Expr::Property { expr, .. } | Expr::Unary { expr, .. } => shareable(expr),
        Expr::Binary { left, right, .. } => shareable(left) && shareable(right),
        _ => false,
    }
}

#[cfg(test)]
#[path = "pool_tests.rs"]
mod tests;
