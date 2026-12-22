//! Bounded var-length / 1-hop quantified unrolling into fixed-length
//! `morsel_agg` arms (REL8-3275).
//!
//! Unrolls a single anonymous bounded var-length relationship (`*min..max`,
//! `->{min,max}`, or `(()-[:T]->()){min,max}` with `1 <= min <= max <= 4` and
//! total max hops `<= MAX_UNROLL_HOPS`) into `min..=max` fixed-length
//! `PathPattern` arms. Each arm runs through the existing parallel
//! `MorselPipeline` + `NodeBytecode` + `AggregateSink` ladder, and partial
//! sinks are merged sequentially via [`super::morsel_agg_parallel::merge_partial_sink`]
//! (releasing each arm's `WorkspaceCharge` before the next arm starts).

use relate_core::Result;
use relate_ir::{Expr, MatchMode, PathPattern};

use crate::ctx::ExecCtx;

use super::agg_fold::{FoldOutput, FoldedReturn, Rank};
use super::kernels::matcher::{self, Chain, HopBound, MAX_UNROLL_HOPS};
use super::match_folds::FoldCtx;
use super::morsel_agg::{classify_output_specs, finish_aggregate_sink, AggregateSink};
use super::morsel_agg_driving::{
    compile_chain_or_split, has_bound_hop_exists, run_driving_rows, split_driving_start_eqs,
    DrivingStartSplit,
};
use super::morsel_agg_parallel::{into_partial, try_merge_partial_sink, MergeOutcome};
use super::morsel_agg_types::{AggSpec, KeySpec};
use super::pushdown::flatten_and_owned;

/// Maximum upper bound `max` admitted for bounded var-length unrolling into
/// fixed-length `morsel_agg` arms (REL8-3275).
const MAX_VARLEN_UNROLL_MAX: u32 = 4;

/// Unroll a single anonymous bounded var-length / 1-hop quantified step
/// (`*min..max`, `->{min,max}`, or `(()-[:T]->()){min,max}` with
/// `1 <= min <= max <= 4` and total max hops `<= MAX_UNROLL_HOPS`) into
/// `min..=max` fixed-length [`PathPattern`] arms plus any hoisted named-node
/// inline `WHERE` conjuncts.
///
/// Operates directly over `path.elements` (the canonical representation
/// produced by `relate-front::quantify_var_length`), so legacy `*min..max`,
/// postfix `->{min,max}`, and equivalent 1-hop QPP spellings share one path.
fn unroll_bounded_varlen(path: &PathPattern) -> Option<(Vec<PathPattern>, Vec<Expr>)> {
    let chain = matcher::walk_element_chain(path, true)?;
    let mut bounded: Option<(usize, u32, u32)> = None;
    let mut copies = Vec::with_capacity(chain.bounds.len());
    for (idx, bound) in chain.bounds.iter().copied().enumerate() {
        match bound {
            HopBound::Exact(1) => copies.push(1),
            HopBound::Exact(_) => return None,
            HopBound::Ranged { min, max } => {
                if bounded.is_some() || max > MAX_VARLEN_UNROLL_MAX {
                    return None;
                }
                bounded = Some((idx, min, max));
                copies.push(min);
            }
        }
    }

    let (bounded_idx, min, max) = bounded?;
    let fixed_hops = chain.rels.len() - 1;
    if fixed_hops.saturating_add(max as usize) > MAX_UNROLL_HOPS {
        return None;
    }

    let mut arms = Vec::with_capacity((max - min + 1) as usize);
    for k in min..=max {
        copies[bounded_idx] = k;
        arms.push(matcher::build_unrolled_path(
            path,
            &chain.nodes,
            &chain.rels,
            &copies,
        )?);
    }
    Some((arms, chain.hoisted_where))
}

/// Metadata-only selectivity estimate for an outer endpoint: minimum label
/// cardinality (or total node count when unlabelled), discounted when the
/// endpoint carries a selective filter. Performs zero store reads and stamps
/// no PROFILE counters.
fn endpoint_selectivity(
    graph: &crate::overlay::ExecGraph<'_>,
    target: &super::kernels::program::NodeTarget<'_>,
) -> u64 {
    let base = target
        .pattern
        .labels
        .iter()
        .map(|(label, _)| label.with_str(|s| graph.label_count(s)))
        .min()
        .unwrap_or_else(|| graph.base().live_node_count() as u64);
    let has_filter = target.pattern.properties.is_some()
        || !matches!(target.prog, super::kernels::program::Prog::Bare)
        || target.bytecode.is_some();
    if has_filter {
        (base / 10).max(1)
    } else {
        base
    }
}

/// If `ctx` is a standalone `MATCH` (no bound entering variables) and the tail
/// endpoint has a strictly smaller metadata selectivity estimate than the head
/// endpoint, reverse every unrolled arm in place via `relate_planner::reverse_path`
/// so traversal drives from the selective end.
fn orient_arms_by_selectivity(arms: &mut [PathPattern], conjuncts: &[Expr], ctx: &FoldCtx<'_>) {
    let [entering] = ctx.rows else {
        return;
    };
    if !entering.is_empty() {
        return;
    }
    let Some(sample) = arms.first() else {
        return;
    };
    let Some(fwd) = matcher::compile_chain_in_scope(sample, conjuncts, ctx.value_scope) else {
        return;
    };
    let Some(last_hop) = fwd.hops.last() else {
        return;
    };
    if last_hop.expand_into.is_some() {
        return;
    }
    let est_start = endpoint_selectivity(ctx.graph, &fwd.start);
    let est_end = endpoint_selectivity(ctx.graph, &last_hop.target);
    if est_end < est_start {
        for arm in arms.iter_mut() {
            relate_planner::reverse_path(arm);
        }
    }
}

/// Compiled per-length arm ready to execute into an [`AggregateSink`].
struct CompiledArm<'a> {
    path: &'a PathPattern,
    driving_split: Option<DrivingStartSplit>,
    key_specs: Vec<KeySpec>,
    agg_specs: Vec<AggSpec>,
    ranks: Vec<Rank>,
    nslots: usize,
}

fn compile_arm<'a>(
    path: &'a PathPattern,
    conjuncts: &[Expr],
    ctx: &FoldCtx<'_>,
    output: &FoldOutput<'_>,
) -> Option<CompiledArm<'a>> {
    let direct_chain = matcher::compile_chain_in_scope(path, conjuncts, ctx.value_scope);
    let driving_split = if direct_chain.is_some() {
        None
    } else {
        split_driving_start_eqs(path, conjuncts, ctx.value_scope, ctx.rows)
    };
    let chain = match direct_chain {
        Some(chain) => chain,
        None => compile_chain_or_split(path, conjuncts, driving_split.as_ref(), ctx.value_scope)?,
    };
    if chain.hops.len() >= 3 && chain.hops.iter().any(|h| h.expand_into.is_some()) {
        return None;
    }
    if has_bound_hop_exists(&chain, ctx.rows) {
        return None;
    }
    let (key_specs, agg_specs, ranks) = classify_output_specs(&chain, output.items)?;
    let nslots = chain.hops.len() + 1;
    Some(CompiledArm {
        path,
        driving_split,
        key_specs,
        agg_specs,
        ranks,
        nslots,
    })
}

fn run_arm<'a>(
    exec_ctx: ExecCtx<'a>,
    arm: &'a CompiledArm<'a>,
    chain: &'a Chain<'a>,
    conjuncts: &[Expr],
    ctx: &'a FoldCtx<'a>,
) -> Result<Option<AggregateSink<'a>>> {
    let sink = AggregateSink::new(
        ctx.graph,
        chain,
        ctx.params,
        arm.key_specs.clone(),
        arm.agg_specs.clone(),
        arm.nslots,
    )?;
    run_driving_rows(
        exec_ctx,
        chain,
        arm.path,
        conjuncts,
        arm.driving_split.as_ref(),
        ctx.rows,
        sink,
    )
}

/// Fold a single-pattern bounded var-length / 1-hop QPP `MATCH` + aggregate
/// under `DifferentRelationships` by unrolling it into fixed-length
/// `morsel_agg` arms and merging their partial sinks.
pub(super) fn try_fold_bounded_varlen(
    ctx: &FoldCtx<'_>,
    output: &FoldOutput<'_>,
) -> Result<Option<FoldedReturn>> {
    if ctx.match_mode != MatchMode::DifferentRelationships {
        return Ok(None);
    }
    // Standalone MATCH only: declining empty entering rows keeps
    // `match_folds::fold_would_take` from breaking multi-MATCH streaming, and
    // declining non-empty entering rows keeps correlated multi-clause MATCHes
    // on the streaming/join ladder.
    let [entering] = ctx.rows else {
        return Ok(None);
    };
    if !entering.is_empty() {
        return Ok(None);
    }
    #[cfg(test)]
    if super::join::HASH_JOIN_FORCED.with(std::cell::Cell::get) {
        return Ok(None);
    }
    let [pattern] = ctx.patterns else {
        return Ok(None);
    };
    let Some((mut arms, hoisted_where)) = unroll_bounded_varlen(pattern) else {
        return Ok(None);
    };
    let mut conjuncts = ctx.where_clause.map(flatten_and_owned).unwrap_or_default();
    conjuncts.extend(hoisted_where);
    orient_arms_by_selectivity(&mut arms, &conjuncts, ctx);

    // Validate and classify every arm up front before running any work.
    let mut compiled = Vec::with_capacity(arms.len());
    for arm_path in &arms {
        let Some(arm) = compile_arm(arm_path, &conjuncts, ctx, output) else {
            return Ok(None);
        };
        compiled.push(arm);
    }

    // Multi-arm merging uses `AggAccum::merge_from`, which supports only
    // parallel-mergeable accumulators (non-DISTINCT count/sum/avg/min/max).
    // When every aggregate is multiplicity-insensitive (`min`/`max`), defer to
    // `FrontierNfa` reachability (O(V + E)) rather than unrolling paths.
    if !compiled[0]
        .agg_specs
        .iter()
        .all(AggSpec::is_parallel_mergeable)
        || compiled[0]
            .agg_specs
            .iter()
            .all(|a| matches!(a, AggSpec::MinNodeProp { .. } | AggSpec::MaxNodeProp { .. }))
    {
        return Ok(None);
    }

    // Ungrouped single pure-count chains stay on the GPM / walker count path
    // (avoiding redundant prefix-edge walks on tiny graphs and preserving
    // `FrontierDecline::PathCount` and recursive-walk tally contracts).
    if compiled[0].key_specs.is_empty()
        && compiled[0].agg_specs.len() == 1
        && compiled[0].agg_specs[0].is_pure_count()
    {
        return Ok(None);
    }

    let first_arm = &compiled[0];
    let Some(first_chain) = compile_chain_or_split(
        first_arm.path,
        &conjuncts,
        first_arm.driving_split.as_ref(),
        ctx.value_scope,
    ) else {
        return Ok(None);
    };

    let exec_ctx = ExecCtx::new(ctx.graph, ctx.params).with_value_scope(ctx.value_scope);
    let Some(mut acc_sink) = run_arm(exec_ctx, first_arm, &first_chain, &conjuncts, ctx)? else {
        return Ok(None);
    };

    for arm in &compiled[1..] {
        let Some(chain) = compile_chain_or_split(
            arm.path,
            &conjuncts,
            arm.driving_split.as_ref(),
            ctx.value_scope,
        ) else {
            return Ok(None);
        };
        let Some(arm_sink) = run_arm(exec_ctx, arm, &chain, &conjuncts, ctx)? else {
            return Ok(None);
        };
        if matches!(
            try_merge_partial_sink(&mut acc_sink, into_partial(arm_sink))?,
            MergeOutcome::VariantsDiffer
        ) {
            return Ok(None);
        }
    }

    Ok(Some(finish_aggregate_sink(
        ctx.graph,
        output,
        &first_arm.ranks,
        acc_sink,
    )?))
}
