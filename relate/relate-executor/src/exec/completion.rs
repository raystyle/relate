//! The completion policy: where a walk's predicate pass runs relative to
//! the clause's match ([`Completion`]), and one evaluation's verdict at a
//! binding point ([`Admission`]). Which errors may defer is the error
//! policy's ([`predicate_error_defers`]).

use std::collections::BTreeMap;

use relate_core::{Result, Value};
use relate_ir::Expr;
use relate_names::SmallName;

use crate::eval::predicate_holds;
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::statement_errors::predicate_error_defers;

/// Where a walk's predicate pass runs relative to the path's completion —
/// the one policy for an error raised before the pattern has matched.
/// A `WHERE` filters complete matches only, so a candidate the walk later
/// abandons must never surface an error its predicates raise.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Completion {
    /// Before the path's last element binds: a predicate that is false or
    /// null prunes, one that raises defers — it neither prunes nor raises
    /// here, and the completion pass, which re-evaluates it on the same
    /// inputs, raises it on every row that completes.
    Partial,
    /// The path's last element is bound: every predicate decides, and an
    /// error raises.
    Complete,
}

/// One predicate's verdict at a binding point ([`Completion::admit`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Admission {
    /// True — or, at an inline gate, unready (a name the row does not yet
    /// bind): the candidate continues.
    Holds,
    /// False or null: the candidate is rejected.
    Rejects,
    /// Raising before the path completes: the candidate continues and the
    /// completion pass decides.
    Deferred,
}

impl Admission {
    /// Whether the candidate continues: everything but a rejection.
    pub(crate) fn holds(self) -> bool {
        !matches!(self, Self::Rejects)
    }
}

impl Completion {
    /// A binding point inside a walk that ends at `self`: complete only
    /// when the walk completes and the point is its `last`.
    pub(crate) fn and(self, last: bool) -> Self {
        if last {
            self
        } else {
            Self::Partial
        }
    }

    /// The crate's one decision over a predicate evaluation at this point:
    /// before the path completes, an error a predicate raises over the
    /// candidate's values ([`predicate_error_defers`]) is
    /// [`Admission::Deferred`]; every other error stands — no later pass
    /// judges it differently — and a value decides.
    pub(crate) fn admit(self, holds: Result<bool>) -> Result<Admission> {
        match (self, holds) {
            (_, Ok(true)) => Ok(Admission::Holds),
            (_, Ok(false)) => Ok(Admission::Rejects),
            (Self::Partial, Err(error)) if predicate_error_defers(&error) => {
                Ok(Admission::Deferred)
            }
            (_, Err(error)) => Err(error),
        }
    }

    /// [`Self::admit`] as a pass/prune verdict, for a caller whose
    /// completion pass re-evaluates every predicate anyway: a deferral
    /// continues the candidate.
    pub(crate) fn verdict(self, holds: Result<bool>) -> Result<bool> {
        self.admit(holds).map(Admission::holds)
    }
}

/// The binding's own conjuncts first, each group in clause order — the
/// error-precedence contract of a walk whose earlier level may have
/// deferred a raising conjunct ([`Completion::Partial`]): a conjunct
/// ready before this bind already held at that level or deferred its
/// error there, so its re-run here can only raise that error, and the
/// candidate the binding's own conjuncts reject must prune before it
/// does — exactly as the scan-predicate gate (predicate_spec.rs) prunes
/// ahead of every residual conjunct. Read only through the candidate
/// loops' one derivation, `pushdown::ready_conjuncts_ordered`.
pub(super) fn binding_conjuncts_first(ready: &mut [&Expr], binding: Option<&SmallName>) {
    if let Some(binding) = binding {
        let mentions =
            |c: &Expr| binding.with_str(|name| !relate_ir::all_vars_satisfy(c, |v| v != name));
        ready.sort_by_key(|c| !mentions(c));
    }
}

/// `conjuncts_hold` at a walk's binding point: before the path completes
/// ([`Completion::Partial`]) a raising conjunct defers instead of raising,
/// so a candidate that never completes the pattern never surfaces it.
pub(crate) fn conjuncts_hold_at<E: std::borrow::Borrow<Expr>>(
    graph: &ExecGraph<'_>,
    row: &Row,
    ready: &[E],
    params: &BTreeMap<String, Value>,
    completion: Completion,
) -> Result<bool> {
    for c in ready {
        if !completion.verdict(predicate_holds(graph, row, c.borrow(), params))? {
            return Ok(false);
        }
    }
    Ok(true)
}
