//! Bounded top-k degree-scan shortcuts for `OneHop` `SingleNode` pure-count
//! queries (`ORDER BY count(*) ASC|DESC [SKIP s] LIMIT l`).

use std::ops::ControlFlow;

use relate_core::tokens::{WorkspaceCharge, CHARGE_QUANTUM_BYTES};
use relate_core::{NodeId, Result};

use crate::ctx::ExecCtx;
use crate::eval::bytecode::BATCH_ROWS;

use super::agg_fold::SingleOrderTopK;
use super::degree_count::ProvenHop;
use super::kernels::program::NodeTarget;
use super::kernels::scan_stream;
use super::morsel_agg::AggregateSink;
use super::morsel_agg_parallel::{for_each_admitted_anchor_degree, AnchorBatchOutcome};
use super::morsel_agg_single_node::{for_each_grouped_node_degree, KeyUniqueness};
use super::morsel_node_filter::PreparedNodeFilter;
use super::parallel;
use super::parallel_budget;
use super::pushdown::Residual;
use super::top_k::ScoredTopK;
use super::WalkTallies;

enum DegreeTopKState {
    Active {
        top: ScoredTopK<NodeId>,
        bindings: u64,
    },
    Declined,
}

impl DegreeTopKState {
    fn new(top_k: SingleOrderTopK) -> Self {
        Self::Active {
            top: ScoredTopK::new(top_k.window, top_k.order),
            bindings: 0,
        }
    }

    fn merge_from(&mut self, other: Self) {
        match (self, other) {
            (
                Self::Active { top, bindings },
                Self::Active {
                    top: other_top,
                    bindings: other_bindings,
                },
            ) => {
                *bindings = bindings.saturating_add(other_bindings);
                top.merge_from(other_top);
            }
            (this, _) => *this = Self::Declined,
        }
    }
}

fn finish_top_k_into_sink(
    sink: &mut AggregateSink<'_>,
    top: ScoredTopK<NodeId>,
    bindings: u64,
) -> Result<()> {
    sink.finish_precounted_single_node(
        top.into_sorted_entries()
            .into_iter()
            .map(|(deg, node)| (node, deg)),
        bindings,
    )
}

/// Unconstrained `OneHop` top-k shortcut: collects `(NodeId, deg)` in parallel
/// without allocating per-node `Vec<AggAccum>` hash buckets, merges by property
/// keys via [`for_each_grouped_node_degree`], and keeps only the top-`window`
/// winners.
fn try_run_one_hop_degree_top_k_unconstrained(
    ctx: ExecCtx<'_>,
    anchor_target: &NodeTarget<'_>,
    proven: &ProvenHop,
    residual: &Residual<'_>,
    top_k: SingleOrderTopK,
    sink: &mut AggregateSink<'_>,
) -> Result<bool> {
    let Some(props) = sink.node_prop_keys() else {
        return Ok(false);
    };
    let stream = scan_stream(ctx, anchor_target, residual)?;
    if stream.is_empty() {
        return Ok(proven.is_still_valid(ctx.graph));
    }
    let n_anchors = parallel_budget::stream_estimated_len(&stream, ctx.graph);
    let pairs_bytes = crate::workspace::buffer_bytes_saturating(
        n_anchors,
        std::mem::size_of::<(NodeId, u64)>() as u64,
    );
    let prop_buf_bytes =
        crate::workspace::value_buffer_bytes(BATCH_ROWS).saturating_mul(props.len() as u64);
    let Some(_buf_charge) =
        WorkspaceCharge::try_retain_with(|| pairs_bytes.saturating_add(prop_buf_bytes))
    else {
        return Ok(false);
    };

    let budget = parallel_budget::star_budget(n_anchors, 1);
    let (all_pairs, total_bindings) = if let Some(merged) = parallel::run_stream_parallel(
        ctx,
        &stream,
        budget,
        CHARGE_QUANTUM_BYTES,
        (Vec::<(NodeId, u64)>::new(), 0u64),
        |worker_ctx, source| {
            let mut filter = PreparedNodeFilter::prepare(worker_ctx, anchor_target)?;
            let tallies = WalkTallies::default();
            let mut out = Vec::new();
            let mut bindings = 0u64;
            source.for_each_batch(worker_ctx.graph, |batch| {
                let outcome = for_each_admitted_anchor_degree(
                    worker_ctx,
                    batch,
                    &mut filter,
                    proven,
                    &tallies,
                    None,
                    |anchor, deg| {
                        bindings = bindings.saturating_add(deg);
                        out.push((anchor, deg));
                    },
                )?;
                debug_assert!(matches!(outcome, AnchorBatchOutcome::Admitted));
                Ok(ControlFlow::Continue(()))
            })?;
            Ok((out, bindings))
        },
        |(dst, dst_b), (mut src, src_b)| {
            *dst_b = dst_b.saturating_add(src_b);
            if dst.is_empty() {
                *dst = src;
            } else {
                dst.append(&mut src);
            }
            Ok(())
        },
    )? {
        merged
    } else {
        let mut filter = PreparedNodeFilter::prepare(ctx, anchor_target)?;
        let tallies = WalkTallies::default();
        let mut out = Vec::with_capacity(n_anchors.min(131_072));
        let mut bindings = 0u64;
        stream.for_each_batch(ctx.graph, BATCH_ROWS, |batch| {
            let outcome = for_each_admitted_anchor_degree(
                ctx,
                batch,
                &mut filter,
                proven,
                &tallies,
                None,
                |anchor, deg| {
                    bindings = bindings.saturating_add(deg);
                    out.push((anchor, deg));
                },
            )?;
            debug_assert!(matches!(outcome, AnchorBatchOutcome::Admitted));
            Ok(ControlFlow::Continue(()))
        })?;
        (out, bindings)
    };

    if !proven.is_still_valid(ctx.graph) {
        return Ok(false);
    }

    let mut top = ScoredTopK::new(top_k.window, top_k.order);
    for_each_grouped_node_degree(ctx.graph, &props, &all_pairs, |rep_node, total_deg| {
        top.offer(total_deg, rep_node);
    })?;
    finish_top_k_into_sink(sink, top, total_bindings)?;
    Ok(true)
}

/// Bounded top-k shortcut for `MorselAggDegreePlan::OneHop` on a `SingleNode`
/// grouped sink with `ORDER BY count(*) ASC|DESC [SKIP s] LIMIT l`.
/// Returns `Ok(true)` when answered directly into `sink` (with at most
/// `top_k.window` surviving nodes), or `Ok(false)` to fall back to the full
/// `MorselAggDegreePlan::OneHop` path.
pub(super) fn try_run_one_hop_degree_top_k(
    ctx: ExecCtx<'_>,
    anchor_target: &NodeTarget<'_>,
    proven: &ProvenHop,
    residual: &Residual<'_>,
    uniqueness: &KeyUniqueness,
    top_k: SingleOrderTopK,
    sink: &mut AggregateSink<'_>,
) -> Result<bool> {
    let require_non_null = match uniqueness {
        KeyUniqueness::None => {
            return try_run_one_hop_degree_top_k_unconstrained(
                ctx,
                anchor_target,
                proven,
                residual,
                top_k,
                sink,
            );
        }
        KeyUniqueness::IfNonNull(prop) => Some(prop),
        KeyUniqueness::Always => None,
    };
    let stream = scan_stream(ctx, anchor_target, residual)?;
    if stream.is_empty() {
        return Ok(proven.is_still_valid(ctx.graph));
    }
    let n_anchors = parallel_budget::stream_estimated_len(&stream, ctx.graph);
    let budget = parallel_budget::star_budget(n_anchors, 1);
    let per_worker = ScoredTopK::<NodeId>::window_bytes(top_k.window).max(CHARGE_QUANTUM_BYTES);
    let run_batch = |worker_ctx: ExecCtx<'_>,
                     batch: &[NodeId],
                     filter: &mut PreparedNodeFilter<'_>,
                     tallies: &WalkTallies,
                     acc: &mut DegreeTopKState|
     -> Result<ControlFlow<()>> {
        let DegreeTopKState::Active { top, bindings } = acc else {
            return Ok(ControlFlow::Break(()));
        };
        match for_each_admitted_anchor_degree(
            worker_ctx,
            batch,
            filter,
            proven,
            tallies,
            require_non_null,
            |anchor, deg| {
                *bindings = bindings.saturating_add(deg);
                top.offer(deg, anchor);
            },
        )? {
            AnchorBatchOutcome::Admitted => Ok(ControlFlow::Continue(())),
            AnchorBatchOutcome::Vetoed => {
                *acc = DegreeTopKState::Declined;
                Ok(ControlFlow::Break(()))
            }
        }
    };

    let combined = if let Some(merged) = parallel::run_stream_parallel(
        ctx,
        &stream,
        budget,
        per_worker,
        DegreeTopKState::new(top_k),
        |worker_ctx, source| {
            let mut filter = PreparedNodeFilter::prepare(worker_ctx, anchor_target)?;
            let tallies = WalkTallies::default();
            let mut acc = DegreeTopKState::new(top_k);
            source.for_each_batch(worker_ctx.graph, |batch| {
                run_batch(worker_ctx, batch, &mut filter, &tallies, &mut acc)
            })?;
            Ok(acc)
        },
        |dst, src| {
            dst.merge_from(src);
            Ok(())
        },
    )? {
        merged
    } else {
        let mut filter = PreparedNodeFilter::prepare(ctx, anchor_target)?;
        let tallies = WalkTallies::default();
        let mut acc = DegreeTopKState::new(top_k);
        stream.for_each_batch(ctx.graph, BATCH_ROWS, |batch| {
            run_batch(ctx, batch, &mut filter, &tallies, &mut acc)
        })?;
        acc
    };

    let DegreeTopKState::Active { top, bindings } = combined else {
        return Ok(false);
    };
    if !proven.is_still_valid(ctx.graph) {
        return Ok(false);
    }
    finish_top_k_into_sink(sink, top, bindings)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::top_k::TopKOrder;
    use std::num::NonZeroUsize;

    fn sample_top_k() -> SingleOrderTopK {
        SingleOrderTopK {
            item: 0,
            window: NonZeroUsize::new(2).unwrap(),
            order: TopKOrder::Desc,
        }
    }

    #[test]
    fn degree_top_k_state_merges_active_and_propagates_declined() {
        let mut a = DegreeTopKState::new(sample_top_k());
        if let DegreeTopKState::Active { top, bindings } = &mut a {
            top.offer(5, 1);
            *bindings += 5;
        }
        let mut b = DegreeTopKState::new(sample_top_k());
        if let DegreeTopKState::Active { top, bindings } = &mut b {
            top.offer(9, 2);
            *bindings += 9;
        }
        a.merge_from(b);
        match &a {
            DegreeTopKState::Active { bindings, .. } => assert_eq!(*bindings, 14),
            DegreeTopKState::Declined => panic!("expected Active"),
        }

        a.merge_from(DegreeTopKState::Declined);
        assert!(matches!(a, DegreeTopKState::Declined));

        let mut d = DegreeTopKState::Declined;
        d.merge_from(DegreeTopKState::new(sample_top_k()));
        assert!(matches!(d, DegreeTopKState::Declined));
    }
}
