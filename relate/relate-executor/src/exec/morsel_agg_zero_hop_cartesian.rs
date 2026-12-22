//! 0-hop 2-node Cartesian pure-count fold (ADR-0847).
//!
//! Lives inside `morsel_agg`'s 0-hop aggregate path rather than adding a new
//! `match_folds.rs` rung, and composes the existing `NodeBytecode`
//! (`PreparedNodeFilter`, ADR-0720) batch filter, MVCC-exact `CountProbe`
//! (`count_stats.rs`), and ADR-0463 workspace memory charging primitives.
//!
//! Answers `MATCH (a ...), (b ...) [WHERE <pred_a> AND <pred_b> [AND a <> b | a = b]] RETURN count(*)`
//! (and `count(a)` / `count(b)`) in `O(|A| + |B|)` — or `O(1)` when both sides
//! answer from `CountProbe` — using the set-cardinality identities:
//! - independent: `|A| * |B|`
//! - `a <> b`: `|A| * |B| - |A ∩ B|` (collapsing to `|A| * (|B| - 1)` when one
//!   side is unfiltered all-live-nodes, since `other ⊆ all`)
//! - `a = b`: `|A ∩ B|`
//!
//! Supports arbitrary label expressions (single label, multi-label `:A:B`,
//! disjunction `:A|B`, negation `:!A`, unlabeled `(n)`), inline properties,
//! and `WHERE` predicates.

use std::collections::{BTreeMap, HashSet};

use relate_core::tokens::WorkspaceCharge;
use relate_core::{Error, NodeId, Result, Value};
use relate_ir::{for_each_payload_field, BinaryOp, Expr, NodePattern, PathPattern, PatternPayload};
use relate_names::SmallName;

use crate::ctx::ExecCtx;
use crate::eval::{expr_vars, predicate_holds};
use crate::hash_seed::IdSet;
use crate::overlay::ExecGraph;
use crate::pattern_walk::node_candidate_stream;
use crate::row::Row;

use super::agg_fold::{FoldOutput, FoldedReturn};
use super::count_stats::{exact_stats_count, population_count_probe};
use super::morsel_zero_hop_kit::{finish_zero_hop_count, ZeroHopScan, ZeroHopShape};
use super::parallel::BatchSource;
use super::parallel_budget;
use super::shortcut_common::{is_pattern_count, node_population, Pop};

#[derive(Clone, Copy, PartialEq, Eq)]
enum CrossCmp {
    Eq,
    Neq,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CrossRelation {
    Independent,
    Compare(CrossCmp),
    Contradiction,
}

impl CrossRelation {
    fn combine(self, cmp: CrossCmp) -> Self {
        match (self, cmp) {
            (Self::Independent, c) => Self::Compare(c),
            (Self::Compare(prev), c) if prev == c => Self::Compare(prev),
            _ => Self::Contradiction,
        }
    }
}

struct Side<'a> {
    np: &'a NodePattern,
    var: Option<&'a SmallName>,
    conjs: Vec<Expr>,
}

struct CartesianPlan<'a> {
    side0: Side<'a>,
    side1: Side<'a>,
    cross: CrossRelation,
    outer_only: Vec<&'a Expr>,
}

/// Try to fold a 2-pattern 0-hop Cartesian `MATCH (a ...), (b ...)` feeding
/// an ungrouped pure-count projection (`count(*)`, `count(a)`, `count(b)`).
pub(super) fn try_fold_zero_hop_cartesian_count(
    graph: &ExecGraph<'_>,
    rows: &[Row],
    patterns: (&PathPattern, &PathPattern),
    conjuncts: &[Expr],
    output: &FoldOutput<'_>,
    params: &BTreeMap<String, Value>,
) -> Result<Option<FoldedReturn>> {
    if super::kernels::kernels_stood_down(graph.base()) {
        return Ok(None);
    }
    let [entering] = rows else {
        return Ok(None);
    };
    let Some(plan) = parse_cartesian_plan(patterns, conjuncts, output, entering) else {
        return Ok(None);
    };
    let ctx = ExecCtx::new(graph, params);
    let total = eval_cartesian_count(ctx, &plan, entering)?;
    Ok(Some(finish_zero_hop_count(graph, output, total)?))
}

fn parse_cartesian_plan<'a>(
    patterns: (&'a PathPattern, &'a PathPattern),
    conjuncts: &'a [Expr],
    output: &FoldOutput<'_>,
    entering: &Row,
) -> Option<CartesianPlan<'a>> {
    let (p0, p1) = patterns;
    let m0 = ZeroHopShape::admit(entering, p0)?;
    let m1 = ZeroHopShape::admit(entering, p1)?;
    let (np0, var0) = (m0.np, m0.var_opt);
    let (np1, var1) = (m1.np, m1.var_opt);
    if let (Some(v0), Some(v1)) = (var0, var1) {
        if v0 == v1 {
            return None;
        }
    }

    if !output
        .items
        .iter()
        .all(|item| is_pattern_count(&item.expr, var0) || is_pattern_count(&item.expr, var1))
    {
        return None;
    }
    if !conjuncts.iter().all(crate::eval::row_stable)
        || !inline_exprs_ok(np0, var1)
        || !inline_exprs_ok(np1, var0)
    {
        return None;
    }

    let mut conj0 = Vec::new();
    let mut conj1 = Vec::new();
    let mut outer_only = Vec::new();
    let mut cross = CrossRelation::Independent;
    let mut vars = HashSet::new();

    for conj in conjuncts {
        vars.clear();
        expr_vars(conj, &mut vars);
        let touches0 = var0.is_some_and(|v| v.with_str(|s| vars.contains(s)));
        let touches1 = var1.is_some_and(|v| v.with_str(|s| vars.contains(s)));
        match (touches0, touches1) {
            (false, false) => outer_only.push(conj),
            (true, false) => conj0.push(conj.clone()),
            (false, true) => conj1.push(conj.clone()),
            (true, true) => {
                let cmp = classify_node_identity_cmp(conj, var0, var1)?;
                cross = cross.combine(cmp);
            }
        }
    }

    Some(CartesianPlan {
        side0: Side {
            np: np0,
            var: var0,
            conjs: conj0,
        },
        side1: Side {
            np: np1,
            var: var1,
            conjs: conj1,
        },
        cross,
        outer_only,
    })
}

fn eval_cartesian_count(ctx: ExecCtx<'_>, plan: &CartesianPlan<'_>, entering: &Row) -> Result<u64> {
    for conj in &plan.outer_only {
        if !predicate_holds(ctx.graph, entering, conj, ctx.params)? {
            return Ok(0);
        }
    }
    match plan.cross {
        CrossRelation::Contradiction => Ok(0),
        CrossRelation::Independent => {
            let count0 = count_side(ctx, &plan.side0, entering)?;
            if count0 == 0 {
                return Ok(0);
            }
            let count1 = count_side(ctx, &plan.side1, entering)?;
            checked_mul_sub_u64(count0, count1, 0)
        }
        CrossRelation::Compare(cmp) => {
            // Subset shortcut: when either side is unfiltered all-live-nodes,
            // `other ⊆ all` guarantees `|A ∩ B| == |other|`.
            let subset_pair = if is_all_live_nodes(&plan.side1) {
                Some((&plan.side1, &plan.side0))
            } else if is_all_live_nodes(&plan.side0) {
                Some((&plan.side0, &plan.side1))
            } else {
                None
            };
            if let Some((all_side, other_side)) = subset_pair {
                let other = count_side(ctx, other_side, entering)?;
                if other == 0 {
                    return Ok(0);
                }
                return match cmp {
                    CrossCmp::Eq => Ok(other),
                    CrossCmp::Neq => {
                        let all = count_side(ctx, all_side, entering)?;
                        checked_mul_sub_u64(all, other, other)
                    }
                };
            }
            count_with_intersection(ctx, &plan.side0, &plan.side1, entering, cmp)
        }
    }
}

/// Every inline expression on `np` (canonical payload fields via
/// [`for_each_payload_field`]) must be `row_stable` and must not reference the
/// peer pattern's variable.
fn inline_exprs_ok(np: &NodePattern, peer: Option<&SmallName>) -> bool {
    let mut ok = true;
    for_each_payload_field(PatternPayload::Node(np), &mut |expr| {
        ok &= crate::eval::row_stable(expr)
            && peer.is_none_or(|p| {
                crate::eval::all_vars_satisfy(expr, |name| p.with_str(|s| name != s))
            });
    });
    ok
}

fn classify_node_identity_cmp(
    expr: &Expr,
    var0: Option<&SmallName>,
    var1: Option<&SmallName>,
) -> Option<CrossCmp> {
    let (Some(v0), Some(v1)) = (var0, var1) else {
        return None;
    };
    let Expr::Binary { left, op, right } = expr else {
        return None;
    };
    let cmp = match op {
        BinaryOp::Eq => CrossCmp::Eq,
        BinaryOp::Neq => CrossCmp::Neq,
        _ => return None,
    };
    let (Expr::Variable(l), Expr::Variable(r)) = (left.as_ref(), right.as_ref()) else {
        return None;
    };
    ((l == v0 && r == v1) || (l == v1 && r == v0)).then_some(cmp)
}

fn unfiltered_population<'a>(side: &Side<'a>) -> Option<Pop<'a>> {
    if !side.conjs.is_empty() || side.np.force_scan {
        return None;
    }
    match node_population(side.np) {
        Pop::No => None,
        pop => Some(pop),
    }
}

fn is_all_live_nodes(side: &Side<'_>) -> bool {
    matches!(unfiltered_population(side), Some(Pop::Any))
}

fn exact_unfiltered_count(graph: &ExecGraph<'_>, side: &Side<'_>) -> Option<u64> {
    let probe = population_count_probe(unfiltered_population(side)?)?;
    exact_stats_count(graph, probe)
}

fn for_each_side_batch(
    ctx: ExecCtx<'_>,
    side: &Side<'_>,
    entering: &Row,
    on_batch: impl FnMut(&[NodeId]) -> Result<()>,
) -> Result<()> {
    let stream = node_candidate_stream(ctx.graph, side.np, entering, ctx.params, &side.conjs)?;
    if stream.is_empty() {
        return Ok(());
    }
    let scan = ZeroHopScan::compile(side.np, side.var, entering, &side.conjs);
    scan.for_each_surviving_batch(ctx, BatchSource::Serial(&stream), on_batch)
}

fn count_side(ctx: ExecCtx<'_>, side: &Side<'_>, entering: &Row) -> Result<u64> {
    if let Some(exact) = exact_unfiltered_count(ctx.graph, side) {
        return Ok(exact);
    }
    let mut total = 0u64;
    for_each_side_batch(ctx, side, entering, |surviving| {
        total = total
            .checked_add(surviving.len() as u64)
            .ok_or_else(|| Error::execution("count overflow"))?;
        Ok(())
    })?;
    Ok(total)
}

fn count_with_intersection(
    ctx: ExecCtx<'_>,
    side0: &Side<'_>,
    side1: &Side<'_>,
    entering: &Row,
    cmp: CrossCmp,
) -> Result<u64> {
    let est0 = parallel_budget::seed_node_count(ctx.graph.base(), side0.np);
    let est1 = parallel_budget::seed_node_count(ctx.graph.base(), side1.np);
    let (build, probe) = if est0 <= est1 {
        (side0, side1)
    } else {
        (side1, side0)
    };

    let mut build_set: IdSet<NodeId> = IdSet::default();
    let mut retained = ctx.graph.retain_bytes(0)?;
    let mut charge = WorkspaceCharge::retain_with(|| retained.total())?;

    for_each_side_batch(ctx, build, entering, |surviving| {
        let mut added = 0usize;
        for &id in surviving {
            if build_set.insert(id) {
                added += 1;
            }
        }
        if added > 0 {
            retained.add_bytes(ctx.graph, crate::workspace::map_entries_bytes(added))?;
            super::morsel_agg::sync_group_charge(&retained, &mut charge)?;
        }
        Ok(())
    })?;

    let build_count = build_set.len() as u64;
    if build_count == 0 {
        return Ok(0);
    }

    let mut probe_count = 0u64;
    let mut overlap = 0u64;
    for_each_side_batch(ctx, probe, entering, |surviving| {
        probe_count = probe_count
            .checked_add(surviving.len() as u64)
            .ok_or_else(|| Error::execution("count overflow"))?;
        for &id in surviving {
            if build_set.contains(&id) {
                overlap += 1;
            }
        }
        Ok(())
    })?;

    match cmp {
        CrossCmp::Eq => Ok(overlap),
        CrossCmp::Neq => checked_mul_sub_u64(build_count, probe_count, overlap),
    }
}

fn checked_mul_sub_u64(a: u64, b: u64, sub: u64) -> Result<u64> {
    let prod = (a as u128) * (b as u128);
    let diff = prod
        .checked_sub(sub as u128)
        .ok_or_else(|| Error::execution("count overflow"))?;
    if diff > i64::MAX as u128 {
        return Err(Error::execution("count overflow"));
    }
    Ok(diff as u64)
}
