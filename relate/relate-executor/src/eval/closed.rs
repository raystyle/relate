//! Closed expressions: evaluated once per run, shared across rows (ADR-0768).
//!
//! A projection item that reads no row variable, calls nothing
//! nondeterministic and contains no scope-bearing form answers the same
//! value for every row. [`ClosedSlot`] holds that value for one run of one
//! operator: the first row that reaches the item evaluates it, every later
//! row clones the answer — a list or map clone is an `Arc` clone, so the
//! rows share one allocation. The retaining containers charge an allocation
//! only when every hold of it is the row's own, so a shared one is charged
//! to none of them: the slot charges the value once itself, held for as
//! long as the slot lives (the run).
//!
//! The gate is [`bound_is_row_invariant`], the one stability fact the
//! evaluate-early policies already read (identifiers a comprehension,
//! quantifier or `reduce` binds are local, not row reads). A row-independent
//! leaf — [`row_independent_leaf`], the one mapping of literals, parameters
//! and folded values — is already answered without work, so a slot over one
//! never caches.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use relate_core::tokens::WorkspaceCharge;
use relate_core::{Result, Value};
use relate_ir::Expr;

use super::{bound_is_row_invariant, eval, row_independent_leaf};
use crate::overlay::ExecGraph;
use crate::row::Row;

/// Whether `expr` is closed in ADR-0768's sense: row-invariant and not a
/// leaf the evaluator already answers without work.
pub(crate) fn is_closed(expr: &Expr) -> bool {
    if matches!(expr, Expr::Variable(_)) {
        return false;
    }
    row_independent_leaf(expr, &BTreeMap::new()).is_none() && bound_is_row_invariant(expr)
}

/// One expression's run-owned cache. Classified once at construction;
/// evaluated lazily, at the point the row evaluator would have reached the
/// expression, so an unreached expression never evaluates and never errors.
/// An error is never cached: it propagates from the evaluation that raised
/// it, exactly as an uncached evaluation does. The slot carries the
/// expression it was classified from, so a container of slots needs no
/// second sequence of items kept aligned beside it.
pub(crate) enum ClosedSlot<'a> {
    /// Not closed: every row evaluates the expression.
    Open(&'a Expr),
    /// Closed: the first evaluation fills the cell, every later one clones.
    Closed(&'a Expr, OnceLock<Cached>),
}

/// The cached answer and its workspace reservation, released with the slot.
pub(crate) struct Cached {
    value: Value,
    _charge: WorkspaceCharge,
}

impl<'a> ClosedSlot<'a> {
    pub(crate) fn new(expr: &'a Expr) -> Self {
        if is_closed(expr) {
            Self::Closed(expr, OnceLock::new())
        } else {
            Self::Open(expr)
        }
    }

    /// `eval(graph, row, expr, params)` for the slot's expression, answered
    /// from the slot once the expression is closed and has evaluated.
    pub(crate) fn eval(
        &self,
        graph: &ExecGraph<'_>,
        row: &Row,
        params: &BTreeMap<String, Value>,
    ) -> Result<Value> {
        let (expr, cell) = match self {
            Self::Open(expr) => return eval(graph, row, expr, params),
            Self::Closed(expr, cell) => (expr, cell),
        };
        if let Some(cached) = cell.get() {
            return Ok(cached.value.clone());
        }
        let value = eval(graph, row, expr, params)?;
        // The value is still unshared here, so its owned heap is the whole
        // allocation: reserved once, where every row's later clone is
        // borrowed and charges nothing.
        let charge = WorkspaceCharge::retain_with(|| crate::workspace::owned_heap(&value))?;
        let cached = cell.get_or_init(|| Cached {
            value,
            _charge: charge,
        });
        Ok(cached.value.clone())
    }

    #[cfg(test)]
    pub(crate) fn is_closed(&self) -> bool {
        matches!(self, Self::Closed(..))
    }
}
