//! Prepared node filter checking static labels, optional `NodeMemo`, and
//! compiled [`PreparedBytecode`] (ADR-0720).

use relate_core::{NodeId, Result};

use crate::ctx::ExecCtx;
use crate::eval::bytecode::{PreparedBytecode, SelectionMask};
use crate::exec::kernels::memo::MemoState;
use crate::exec::kernels::program::{InternedLabels, NodeTarget};

/// Mutually exclusive per-batch admission strategy paired with static labels.
enum NodeCheck<'a> {
    /// Target admitted every live node (`NodeTarget::unfiltered()`).
    Pass,
    LabelsOnly,
    Memo(MemoState<()>),
    Bytecode(PreparedBytecode<'a>),
}

/// Prepared node filter checking static labels and compiled [`PreparedBytecode`].
pub(crate) struct PreparedNodeFilter<'a> {
    labels: InternedLabels<'a>,
    check: NodeCheck<'a>,
}

impl<'a> PreparedNodeFilter<'a> {
    /// Prepare a filter for unique start/hub streams (no memoization: each
    /// candidate id is visited once, so batched `nodes.read_guard()` filtering
    /// avoids `MemoLive` atomic contention).
    pub(crate) fn prepare(ctx: ExecCtx<'_>, target: &'a NodeTarget<'a>) -> Result<Self> {
        Self::prepare_inner(ctx, target, false)
    }

    /// Prepare a filter for converging hop targets, enabling `NodeMemo` when
    /// `target` has no compiled bytecode so repeated arrivals hit the local
    /// memo and report PROFILE memo counters.
    pub(super) fn prepare_hop(ctx: ExecCtx<'_>, target: &'a NodeTarget<'a>) -> Result<Self> {
        Self::prepare_inner(ctx, target, true)
    }

    fn prepare_inner(
        ctx: ExecCtx<'_>,
        target: &'a NodeTarget<'a>,
        allow_memo: bool,
    ) -> Result<Self> {
        let labels = InternedLabels::resolve_servable(ctx, target.pattern)?;
        let check = if target.unfiltered() {
            NodeCheck::Pass
        } else if let Some(code) = target.bytecode.as_ref() {
            NodeCheck::Bytecode(code.prepare(ctx)?)
        } else if allow_memo {
            NodeCheck::Memo(MemoState::new((), ctx.graph))
        } else {
            NodeCheck::LabelsOnly
        };
        Ok(Self { labels, check })
    }

    /// Whether this filter admits every live node (captured from
    /// [`NodeTarget::unfiltered`] at preparation time).
    #[inline]
    pub(crate) fn is_unfiltered(&self) -> bool {
        matches!(self.check, NodeCheck::Pass)
    }

    /// Evaluate admission for a single `node`.
    #[inline]
    pub(crate) fn admits(&mut self, ctx: ExecCtx<'_>, node: NodeId) -> Result<bool> {
        match &mut self.check {
            NodeCheck::Pass => Ok(true),
            NodeCheck::LabelsOnly => Ok(self.labels.admits(ctx.graph, node)),
            NodeCheck::Memo(memo) => {
                memo.answer(ctx.graph, node, || Ok(self.labels.admits(ctx.graph, node)))
            }
            NodeCheck::Bytecode(bc) => {
                Ok(self.labels.admits(ctx.graph, node) && bc.admits(ctx, node)?)
            }
        }
    }

    /// Filter a candidate batch and invoke `on_survive` for each surviving node.
    #[inline]
    pub(crate) fn for_each_survivor(
        &mut self,
        ctx: ExecCtx<'_>,
        batch: &[NodeId],
        mut on_survive: impl FnMut(NodeId),
    ) -> Result<()> {
        ctx.graph.cancel_tick()?;
        let mut mask = SelectionMask::all_set(batch.len());
        self.filter_batch(ctx, batch, &mut mask)?;
        for idx in mask.iter_set(batch.len()) {
            on_survive(batch[idx]);
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn filter_batch(
        &mut self,
        ctx: ExecCtx<'_>,
        nodes: &[NodeId],
        mask: &mut SelectionMask,
    ) -> Result<()> {
        match &mut self.check {
            NodeCheck::Pass => {}
            NodeCheck::LabelsOnly => {
                self.labels.filter_batch(ctx.graph, nodes, mask);
            }
            NodeCheck::Memo(memo) => {
                let graph = ctx.graph;
                for (i, &node) in nodes.iter().enumerate() {
                    if mask.is_set(i) {
                        let admits =
                            memo.answer(graph, node, || Ok(self.labels.admits(graph, node)))?;
                        if !admits {
                            mask.clear(i);
                        }
                    }
                }
            }
            NodeCheck::Bytecode(bc) => {
                self.labels.filter_batch(ctx.graph, nodes, mask);
                if mask.count_ones(nodes.len()) > 0 {
                    bc.eval_batch(ctx, nodes, mask)?;
                }
            }
        }
        Ok(())
    }
}
