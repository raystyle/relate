//! Prepared inner-node, edge-admission, and group-variable helpers for 1-hop
//! QPP units executed on the shortest route.

use std::cell::RefCell;
use std::rc::Rc;

use relate_core::{NodeId, RelId, Result, Value};
use relate_ir::{Expr, NodePattern, RelPattern};

use crate::ctx::ExecCtx;
use crate::eval::bytecode::{NodeBytecode, PreparedBytecode};
use crate::eval::predicate_holds;
use crate::exec::candidates::node_ok;
use crate::exec::gpm::gpm_bind_node;
use crate::exec::kernels::program::InternedLabels;
use crate::exec::pushdown::conjuncts_hold;
use crate::pattern_walk::{bind_node_stub, rel_predicate_row};
use crate::row::Row;
use crate::shortest::{path_from_trail, EdgeAdmission};
use crate::ExecGraph;

use super::guard::{InnerNode, InnerPlan, QppInner};
use super::memoised_verdicts;
#[cfg(test)]
use super::note_qpp_plan;
use super::predicate_scope::predicates_row_invariant;

enum LazyBytecode {
    Unprepared(NodeBytecode),
    Prepared(PreparedBytecode<'static>),
}

impl LazyBytecode {
    fn new(code: NodeBytecode) -> Self {
        Self::Unprepared(code)
    }

    fn admits(&mut self, ctx: ExecCtx<'_>, id: NodeId) -> Result<bool> {
        if let Self::Unprepared(code) = self {
            let prepared = code.clone().prepare_owned(ctx)?;
            *self = Self::Prepared(prepared);
        }
        let Self::Prepared(prep) = self else {
            unreachable!("prepared above");
        };
        prep.admits(ctx, id)
    }
}

enum InnerNodeFilter<'a> {
    Fast {
        labels: InternedLabels<'a>,
        bytecode: Option<Box<RefCell<LazyBytecode>>>,
    },
    Fallback(&'a NodePattern, Vec<&'a Expr>),
}

impl<'a> InnerNodeFilter<'a> {
    fn prepare(ctx: ExecCtx<'a>, node: &InnerNode<'a>) -> Self {
        #[cfg(test)]
        note_qpp_plan(node.plan.kind());
        // One match over both facts. The fallback plan wins regardless
        // of label resolvability: it is produced for uncompilable
        // property maps and inline WHERE (an outer-row reference)
        // exactly as for a refused label resolve, and its predicates
        // must reach the per-row evaluation — a resolvable static
        // label never licenses the labels-only fast path. The fallback
        // is constructed once; every other arm's value is used.
        match (&node.plan, InternedLabels::resolve(ctx, node.pattern)) {
            (InnerPlan::Fallback, _) | (_, None) => {
                Self::Fallback(node.pattern, node.extra_where.clone())
            }
            (InnerPlan::LabelsOnly, Some(labels)) => Self::Fast {
                labels,
                bytecode: None,
            },
            (InnerPlan::Bytecode(code), Some(labels)) => Self::Fast {
                labels,
                bytecode: Some(Box::new(RefCell::new(LazyBytecode::new(code.clone())))),
            },
        }
    }

    /// Whether this inner node filter imposes neither labels nor predicates,
    /// so every visible graph node traversed by the search is trivially admitted.
    fn is_unconstrained(&self) -> bool {
        matches!(
            self,
            Self::Fast {
                labels,
                bytecode: None,
            } if labels.is_empty()
        )
    }

    fn admits(&self, ctx: ExecCtx<'_>, id: NodeId, row: &Row) -> Result<bool> {
        match self {
            Self::Fast { labels, bytecode } => {
                if !labels.admits(ctx.graph, id) {
                    return Ok(false);
                }
                match bytecode {
                    Some(cell) => cell.borrow_mut().admits(ctx, id),
                    None => Ok(true),
                }
            }
            Self::Fallback(np, extra) => qpp_node_ok(ctx, id, np, extra, row),
        }
    }
}

/// Prepared 1-hop QPP filter bundle alongside the memoized interior-node and
/// per-hop edge admissions constructed once per [`Route`](super::route::Route).
pub(super) struct QppSearch<'a> {
    pub(super) filters: Rc<QppFilters<'a>>,
    pub(super) interior: Option<Rc<dyn Fn(NodeId) -> Result<bool> + 'a>>,
    pub(super) edges: Option<EdgeAdmission<'a>>,
}

impl<'a> QppSearch<'a> {
    pub(super) fn prepare(
        ctx: ExecCtx<'a>,
        inner: &QppInner<'a>,
        rel: &'a RelPattern,
        row: &'a Row,
        caches: &'a super::RouteCaches,
    ) -> Self {
        let filters = Rc::new(QppFilters::prepare(ctx, inner, rel));
        let interior = (!filters.is_unconstrained()).then(|| {
            let f = Rc::clone(&filters);
            super::memoised_verdicts(move |id: NodeId| f.admits_node(ctx, id, row))
        });
        let edges = filters.edge_admission(ctx, row, caches.next_admission_id());
        Self {
            filters,
            interior,
            edges,
        }
    }
}

/// Prepared boundary node filters and edge-predicate metadata for a 1-hop QPP unit.
pub(super) struct QppFilters<'a> {
    head: InnerNodeFilter<'a>,
    tail: InnerNodeFilter<'a>,
    head_var: Option<&'a relate_names::SmallName>,
    rel_var: Option<&'a relate_names::SmallName>,
    tail_var: Option<&'a relate_names::SmallName>,
    edge_where: Vec<&'a Expr>,
}

impl<'a> QppFilters<'a> {
    pub(super) fn prepare(ctx: ExecCtx<'a>, inner: &QppInner<'a>, rel: &'a RelPattern) -> Self {
        let head = InnerNodeFilter::prepare(ctx, &inner.head);
        let tail = InnerNodeFilter::prepare(ctx, &inner.tail);
        Self {
            head,
            tail,
            head_var: inner.head.pattern.variable.as_ref(),
            rel_var: rel.variable.as_ref(),
            tail_var: inner.tail.pattern.variable.as_ref(),
            edge_where: inner.edge_where.clone(),
        }
    }

    /// Whether neither boundary node imposes any label or predicate filter.
    pub(super) fn is_unconstrained(&self) -> bool {
        self.head.is_unconstrained() && self.tail.is_unconstrained()
    }

    /// Whether both boundary node filters are independent of the outer input
    /// row (static labels and/or parameter-only bytecode, never `Fallback`).
    fn is_row_invariant(&self) -> bool {
        matches!(self.head, InnerNodeFilter::Fast { .. })
            && matches!(self.tail, InnerNodeFilter::Fast { .. })
    }

    /// Compile this QPP's per-hop `WHERE` conjuncts into an [`EdgeAdmission`]
    /// memoised by `(head_id, rid, tail_id)`, or `None` when there are none.
    /// Checks `admits_pair` before evaluating `edge_where` so hops dropped by
    /// inner head/tail labels or predicates never evaluate a can-raise
    /// QPP-level `WHERE` (matching GPM).
    pub(super) fn edge_admission(
        self: &Rc<Self>,
        ctx: ExecCtx<'a>,
        row: &Row,
        id: u64,
    ) -> Option<EdgeAdmission<'a>> {
        if self.edge_where.is_empty() {
            return None;
        }
        let own_binders: Vec<_> = [self.head_var, self.rel_var, self.tail_var]
            .into_iter()
            .flatten()
            .collect();
        let row_invariant = self.is_row_invariant()
            && predicates_row_invariant(self.edge_where.iter().copied(), &own_binders);
        let head_name = self.head_var.map(|v| v.to_string());
        let tail_name = self.tail_var.map(|v| v.to_string());
        let filters = Rc::clone(self);
        let base_row = row.clone();
        let memo = memoised_verdicts(move |(head_id, rid, tail_id): (NodeId, RelId, NodeId)| {
            if !filters.admits_pair(ctx, head_id, tail_id, &base_row)? {
                return Ok(false);
            }
            let mut probe = rel_predicate_row(ctx.graph, &base_row, filters.rel_var, rid);
            if let Some(ref name) = head_name {
                probe.insert(name.clone(), bind_node_stub(ctx.graph, head_id));
            }
            if let Some(ref name) = tail_name {
                probe.insert(name.clone(), bind_node_stub(ctx.graph, tail_id));
            }
            conjuncts_hold(ctx.graph, &probe, &filters.edge_where, ctx.params)
        });
        Some(EdgeAdmission::new(
            Rc::new(move |head_id, rid, tail_id| memo((head_id, rid, tail_id))),
            row_invariant,
            id,
        ))
    }

    /// Whether a single interior node satisfies both the inner head and inner
    /// tail filters (an interior node serves as the tail of the incoming hop
    /// and the head of the outgoing hop).
    pub(super) fn admits_node(&self, ctx: ExecCtx<'_>, id: NodeId, row: &Row) -> Result<bool> {
        self.admits_pair(ctx, id, id, row)
    }

    /// Whether `head_at` satisfies the inner head filter and `tail_at`
    /// satisfies the inner tail filter.
    pub(super) fn admits_pair(
        &self,
        ctx: ExecCtx<'_>,
        head_at: NodeId,
        tail_at: NodeId,
        row: &Row,
    ) -> Result<bool> {
        Ok(self.head.admits(ctx, head_at, row)? && self.tail.admits(ctx, tail_at, row)?)
    }
}

/// Bind group-variable lists for a 1-hop QPP's inner head and tail nodes along
/// `trail`.
pub(super) fn bind_qpp_inner(
    row: &mut Row,
    graph: &ExecGraph<'_>,
    inner: &QppInner<'_>,
    s: NodeId,
    trail: &[RelId],
) {
    if inner.head.pattern.variable.is_none() && inner.tail.pattern.variable.is_none() {
        return;
    }
    let path = path_from_trail(graph, s, trail);
    let node_vals: Vec<Value> = path
        .nodes
        .into_iter()
        .map(|n| Value::Node(n.into()))
        .collect();
    let k = trail.len();
    let heads = &node_vals[..k];
    let tails = &node_vals[1..];
    for (var, slice) in [
        (inner.head.pattern.variable.as_ref(), heads),
        (inner.tail.pattern.variable.as_ref(), tails),
    ] {
        if let Some(var) = var {
            row.insert(var.to_string(), Value::List(slice.to_vec().into()));
        }
    }
}

/// Evaluate a 1-hop QPP inner node pattern (labels, property map, optional
/// inline `WHERE`, and any promoted QPP-level `WHERE` conjuncts) against `id`
/// using general tree evaluation.
fn qpp_node_ok(
    ctx: ExecCtx<'_>,
    id: NodeId,
    np: &NodePattern,
    extra: &[&Expr],
    row: &Row,
) -> Result<bool> {
    if !node_ok(ctx.graph, id, np, row, ctx.params)? {
        return Ok(false);
    }
    if np.where_clause.is_none() && extra.is_empty() {
        return Ok(true);
    }
    let mut probe = row.clone();
    if !gpm_bind_node(ctx.graph, np, id, &mut probe) {
        return Ok(false);
    }
    if let Some(where_expr) = &np.where_clause {
        if !predicate_holds(ctx.graph, &probe, where_expr, ctx.params)? {
            return Ok(false);
        }
    }
    conjuncts_hold(ctx.graph, &probe, extra, ctx.params)
}
