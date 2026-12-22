//! The inline element predicates under the path's completion
//! ([`Completion`]): a node or single-hop relationship `WHERE` read
//! before the path completes defers a raising error
//! (`Admission::Deferred`) and the state marks its
//! [`DeferredPredicates`], so the finished row re-reads the element
//! predicates ([`deferred_predicates_hold`]) where the error raises — on
//! a row that completes the match. A quantified group's deferred claims
//! ([`DeferredQpp`]) ride the same carrier.

use std::collections::BTreeMap;

use relate_core::{Result, Value};
use relate_ir::{Expr, PathPattern, PatternElement, RelPattern};

use crate::eval::predicate_holds;
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::group_predicates::{group_claims_hold, DeferredQpp};
use super::Completion;
use crate::exec::completion::Admission;

/// The predicates a state carries to its completion.
#[derive(Clone, Default)]
pub(crate) struct DeferredPredicates {
    /// An element's inline `WHERE` raised before the path completed.
    inline: bool,
    /// Quantified groups' predicates reading a later-declared name.
    qpp: Vec<DeferredQpp>,
}

impl DeferredPredicates {
    /// Queue a quantified group's deferred claim.
    pub(super) fn push_qpp(&mut self, claim: DeferredQpp) {
        self.qpp.push(claim);
    }

    /// Whether a bind passes the element's optional inline `WHERE` on
    /// `row` ([`inline_predicate_holds`] at `completion`), marking the
    /// finished row's re-check of every element predicate when it
    /// deferred. Every recording bind site reads this one method.
    pub(super) fn admit_inline_where(
        &mut self,
        graph: &ExecGraph<'_>,
        row: &Row,
        where_clause: Option<&Expr>,
        params: &BTreeMap<String, Value>,
        completion: Completion,
    ) -> Result<bool> {
        let admission = inline_predicate_holds(graph, row, where_clause, params, completion)?;
        if admission == Admission::Deferred {
            self.inline = true;
        }
        Ok(admission.holds())
    }

    /// Whether nothing waits for completion.
    pub(super) fn is_empty(&self) -> bool {
        !self.inline && self.qpp.is_empty()
    }
}

/// The completion pass over a finished state's carrier: the quantified
/// claims first, then — when an inline predicate deferred — the element
/// predicates, decided at `completion`; last the path's own inline
/// `WHERE`, which reads the whole path.
pub(super) fn deferred_predicates_hold(
    graph: &ExecGraph<'_>,
    path: &PathPattern,
    row: &mut Row,
    deferred: &DeferredPredicates,
    params: &BTreeMap<String, Value>,
    completion: Completion,
) -> Result<bool> {
    if !group_claims_hold(graph, row, &deferred.qpp, params)? {
        return Ok(false);
    }
    if deferred.inline && !element_predicates_hold(graph, path, row, params, completion)? {
        return Ok(false);
    }
    let path_where = path.where_clause.as_deref();
    Ok(inline_predicate_holds(graph, row, path_where, params, completion)?.holds())
}

/// The finished row's re-check of the top-level element inline `WHERE`s
/// a partial bind deferred: every node and single-hop relationship
/// predicate, decided at `completion` — complete when the path completes
/// the clause, so an error raises here, on a row that completes the
/// match. The walk defers only these elements (a quantified body or
/// var-length relationship decides at its own bind), so these are the
/// predicates a deferral can name.
fn element_predicates_hold(
    graph: &ExecGraph<'_>,
    path: &PathPattern,
    row: &Row,
    params: &BTreeMap<String, Value>,
    completion: Completion,
) -> Result<bool> {
    for element in &path.elements {
        let predicate = match element {
            PatternElement::Node(node) => node.where_clause.as_ref(),
            PatternElement::Relationship(rel) if defers_inline(rel) => rel.where_clause.as_ref(),
            PatternElement::Relationship(_) | PatternElement::Quantified(_) => None,
        };
        if !inline_predicate_holds(graph, row, predicate, params, completion)?.holds() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether a relationship element's inline `WHERE` may defer at its
/// per-hop admission: a single-hop relationship, whose predicate the
/// finished row re-reads over the one bound relationship
/// ([`element_predicates_hold`]). A var-length or quantified one decides
/// at each hop.
pub(super) fn defers_inline(rel: &RelPattern) -> bool {
    rel.quantification.is_plain_single()
}

/// The readiness fold over one predicate: an unready one (a name the
/// row does not yet bind) defers to the completion check — holds here,
/// the row is not rejected — a ready one is decided now, under
/// `completion`: before the path completes, a raising predicate is
/// [`Admission::Deferred`].
fn unready_or_holds(
    graph: &ExecGraph<'_>,
    row: &Row,
    predicate: &Expr,
    params: &BTreeMap<String, Value>,
    completion: Completion,
) -> Result<Admission> {
    if !crate::exec::pushdown::expr_ready(predicate, row) {
        return Ok(Admission::Holds);
    }
    completion.admit(predicate_holds(graph, row, predicate, params))
}

/// The optional inline `WHERE` clause's verdict on `row` — the crate's
/// optional-gate policy (`crate::eval::optional_gate`: a clause that is
/// absent imposes no constraint) carrying this engine's readiness fold
/// ([`unready_or_holds`]): a row that does not yet bind every variable
/// the predicate names leaves the predicate to the post-filter (through
/// `crate::eval::candidate_passes`) instead of rejecting the row. A bind
/// records a deferral on its state's carrier
/// ([`DeferredPredicates::admit_inline_where`]); the completion pass reads
/// [`Admission::holds`]. Every GPM optional-WHERE site reads this, never
/// a hand-spelled `if let Some(...)`.
fn inline_predicate_holds(
    graph: &ExecGraph<'_>,
    row: &Row,
    where_clause: Option<&Expr>,
    params: &BTreeMap<String, Value>,
    completion: Completion,
) -> Result<Admission> {
    match where_clause {
        Some(predicate) => unready_or_holds(graph, row, predicate, params, completion),
        None => Ok(Admission::Holds),
    }
}
