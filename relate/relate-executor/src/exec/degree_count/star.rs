//! General N-arm star and optional-star `O(V)` degree-product folding
//! (ADR-0769: `LSQB Q4` & `Q7`).
//!
//! Invoked directly from [`crate::exec::morsel_pipeline::try_fold_morsel_count`]
//! — zero new top-level rungs in `match_folds.rs`.

use std::collections::{BTreeMap, HashSet};
use std::ops::ControlFlow;

use relate_core::{NodeId, Result};
use relate_ir::{
    single_var_of, Clause, Direction, Expr, LabelScanShape, MatchMode, NodePattern, PathPattern,
    RelPattern,
};
use relate_names::{RelTypeId, SmallName};

use crate::ctx::ExecCtx;
use crate::eval::bytecode::{SelectionMask, BATCH_ROWS};
use crate::exec::agg_fold::FoldedReturn;
use crate::exec::kernels::program::{compile_node_in_scope, NodeTarget};
use crate::exec::kernels::{
    count_fold_tail_consuming, count_return, kernels_stood_down, scan_stream,
};
use crate::exec::match_folds::FoldCtx;
use crate::exec::morsel_node_filter::PreparedNodeFilter;
use crate::exec::pushdown::{flatten_and_owned, match_scope, Residual};
use crate::exec::shortcut_common::Count;
use crate::exec::{parallel, parallel_budget};
use crate::exec::{record_walk_start, WalkTallies};
use crate::graph::AdjReadGuards;
use crate::metrics::WalkStart;
use crate::overlay::ExecGraph;
use crate::pattern_walk::CandidateStream;

use super::{bare_target, ProvenHop};

/// One raw 1-hop star arm radiating outward from the hub node.
struct RawArm<'a> {
    rel: &'a RelPattern,
    dir_from_hub: Direction,
    leaf: &'a NodePattern,
}

/// The shared hub identity across a star query's patterns.
#[derive(Clone, Copy)]
enum HubVar<'a> {
    /// A single 2-hop pattern whose middle node carries no variable name.
    AnonymousMiddle,
    /// A named hub variable shared by all patterns.
    Named(&'a SmallName),
}

impl<'a> HubVar<'a> {
    fn name(self) -> Option<&'a SmallName> {
        match self {
            Self::AnonymousMiddle => None,
            Self::Named(v) => Some(v),
        }
    }
}

/// Multiply the exact degrees of `arms` on `hub` under a caller-held per-morsel
/// [`AdjReadGuards`], returning `Some(0)` on any zero-degree arm and `None` on
/// `u128` overflow.
fn checked_product_with_guards(
    guards: &AdjReadGuards<'_>,
    hub: NodeId,
    arms: &[ProvenHop],
    tallies: &WalkTallies,
) -> Option<u128> {
    let mut prod: u128 = 1;
    for arm in arms {
        let deg = arm.degree_with_guards(guards, hub, tallies);
        if deg == 0 {
            return Some(0);
        }
        prod = prod.checked_mul(u128::from(deg))?;
    }
    Some(prod)
}

/// Proven N-arm star + optional-star degree-product plan.
pub(crate) struct StarDegreePlan {
    req_arms: Vec<ProvenHop>,
    opt_groups: Vec<Vec<ProvenHop>>,
    write_epoch: u64,
}

impl StarDegreePlan {
    /// Build a plan after verifying that all required and optional arms share
    /// a single consistency `write_epoch`.
    fn new(req_arms: Vec<ProvenHop>, opt_groups: Vec<Vec<ProvenHop>>) -> Option<Self> {
        let write_epoch = req_arms.first()?.write_epoch;
        if req_arms.iter().any(|arm| arm.write_epoch != write_epoch)
            || opt_groups
                .iter()
                .flatten()
                .any(|arm| arm.write_epoch != write_epoch)
        {
            return None;
        }
        Some(Self {
            req_arms,
            opt_groups,
            write_epoch,
        })
    }

    /// Exact number of paths for one admitted hub `h` under a caller-held
    /// per-morsel [`AdjReadGuards`], or `None` on `u128` overflow.
    fn hub_path_count_with_guards(
        &self,
        guards: &AdjReadGuards<'_>,
        h: NodeId,
        tallies: &WalkTallies,
    ) -> Option<u128> {
        let mut count = checked_product_with_guards(guards, h, &self.req_arms, tallies)?;
        if count == 0 {
            return Some(0);
        }
        for group in &self.opt_groups {
            let group_prod = checked_product_with_guards(guards, h, group, tallies)?;
            count = count.checked_mul(group_prod.max(1))?;
        }
        Some(count)
    }

    /// Drive `hub_target` filtering and per-morsel `AdjReadGuards` degree
    /// folding over batches produced by `drive`, shared by the parallel worker
    /// closure and the serial fallback.
    fn fold_hub_batches(
        &self,
        ctx: ExecCtx<'_>,
        hub_target: &NodeTarget<'_>,
        drive: impl FnOnce(&mut dyn FnMut(&[NodeId]) -> Result<ControlFlow<()>>) -> Result<()>,
    ) -> Result<(u128, bool)> {
        let mut filter = PreparedNodeFilter::prepare(ctx, hub_target)?;
        let tallies = WalkTallies::default();
        let mut total: u128 = 0;
        let mut overflowed = false;
        let mut on_batch = |batch: &[NodeId]| -> Result<ControlFlow<()>> {
            ctx.graph.cancel_tick()?;
            let mut mask = SelectionMask::all_set(batch.len());
            filter.filter_batch(ctx, batch, &mut mask)?;
            if mask.count_ones(batch.len()) == 0 {
                return Ok(ControlFlow::Continue(()));
            }
            let guards = ctx.graph.base().adj_read_guards();
            for idx in mask.iter_set(batch.len()) {
                match self
                    .hub_path_count_with_guards(&guards, batch[idx], &tallies)
                    .and_then(|c| total.checked_add(c))
                {
                    Some(t) => total = t,
                    None => {
                        overflowed = true;
                        return Ok(ControlFlow::Break(()));
                    }
                }
            }
            Ok(ControlFlow::Continue(()))
        };
        drive(&mut on_batch)?;
        Ok((total, overflowed))
    }

    /// Evaluate the `O(V)` degree-product fold over streaming `hub_candidates`,
    /// returning `Ok(Some(total))` when the consistency proof stayed valid
    /// and arithmetic did not overflow `u128`, or `Ok(None)` to fall back.
    pub(crate) fn run(
        &self,
        ctx: ExecCtx<'_>,
        hub_target: &NodeTarget<'_>,
        hub_candidates: &CandidateStream,
    ) -> Result<Option<u128>> {
        let graph = ctx.graph;
        let _retained = match hub_candidates {
            CandidateStream::Ids(ids) => Some(
                graph.retain_bytes(
                    u64::try_from(std::mem::size_of_val(ids.as_slice()))
                        .expect("candidate slice bytes fit in u64"),
                )?,
            ),
            _ => None,
        };
        const STAR_WORKER_BYTES: u64 = 4096;
        let num_arms = self.req_arms.len() + self.opt_groups.iter().map(Vec::len).sum::<usize>();
        let n_hubs = parallel_budget::stream_estimated_len(hub_candidates, graph);
        let budget = parallel_budget::star_budget(n_hubs, num_arms);
        if let Some((total, overflowed)) = parallel::run_stream_parallel(
            ctx,
            hub_candidates,
            budget,
            STAR_WORKER_BYTES,
            (0u128, false),
            |worker_ctx, source| {
                let _worker_charge =
                    relate_core::tokens::WorkspaceCharge::retain(STAR_WORKER_BYTES)?;
                self.fold_hub_batches(worker_ctx, hub_target, |on_batch| {
                    source.for_each_batch(worker_ctx.graph, on_batch)
                })
            },
            |acc, (part, ovf)| {
                if acc.1 || ovf {
                    acc.1 = true;
                } else if let Some(t) = acc.0.checked_add(part) {
                    acc.0 = t;
                } else {
                    acc.1 = true;
                }
                Ok(())
            },
        )? {
            if overflowed || !self.is_still_valid(graph) {
                return Ok(None);
            }
            return Ok(Some(total));
        }

        let (total, overflowed) = self.fold_hub_batches(ctx, hub_target, |on_batch| {
            hub_candidates.for_each_batch(graph, BATCH_ROWS, on_batch)
        })?;

        if overflowed || !self.is_still_valid(graph) {
            return Ok(None);
        }
        Ok(Some(total))
    }

    #[inline]
    fn is_still_valid(&self, graph: &ExecGraph<'_>) -> bool {
        graph.exact_degree_still_valid(self.write_epoch)
    }
}

/// Whether `p` is a plain 1-hop or 2-hop pattern eligible for star decomposition.
fn is_plain_star_pattern(p: &PathPattern) -> bool {
    !p.needs_gpm()
        && !p.is_shortest_path_function
        && !p.has_path_name()
        && ((p.rels.len() == 1 && p.nodes.len() == 2) || (p.rels.len() == 2 && p.nodes.len() == 3))
}

/// Identify the single hub shared by all patterns across the required `MATCH`
/// and every `OPTIONAL MATCH`, or `None` if no unique shared hub exists.
fn resolve_hub_var<'a>(
    req_patterns: &'a [PathPattern],
    opt_clauses: &[&'a [PathPattern]],
) -> Option<HubVar<'a>> {
    let total_patterns = req_patterns.len() + opt_clauses.iter().map(|c| c.len()).sum::<usize>();
    if total_patterns == 0 {
        return None;
    }
    let all_patterns = req_patterns
        .iter()
        .chain(opt_clauses.iter().flat_map(|c| c.iter()));
    for p in all_patterns.clone() {
        if !is_plain_star_pattern(p) {
            return None;
        }
    }
    if total_patterns == 1 {
        let p = &req_patterns[0];
        if p.rels.len() != 2 {
            return None;
        }
        return Some(match p.nodes[1].variable.as_ref() {
            Some(v) => HubVar::Named(v),
            None => HubVar::AnonymousMiddle,
        });
    }

    let mut candidates: Option<Vec<&'a SmallName>> = None;
    for p in all_patterns {
        let mut pat_vars: Vec<&'a SmallName> = Vec::with_capacity(2);
        if p.rels.len() == 2 {
            let mid = p.nodes[1].variable.as_ref()?;
            pat_vars.push(mid);
        } else {
            if let Some(v) = p.nodes[0].variable.as_ref() {
                pat_vars.push(v);
            }
            if let Some(v) = p.nodes[1].variable.as_ref() {
                if !pat_vars.contains(&v) {
                    pat_vars.push(v);
                }
            }
        }
        if pat_vars.is_empty() {
            return None;
        }
        match &mut candidates {
            None => candidates = Some(pat_vars),
            Some(acc) => {
                acc.retain(|v| pat_vars.contains(v));
                if acc.is_empty() {
                    return None;
                }
            }
        }
    }
    let acc = candidates?;
    if acc.len() != 1 {
        return None;
    }
    Some(HubVar::Named(acc[0]))
}

/// Decompose one clause's patterns into `(hub_occurrences, arms)` radiating
/// from `hub_var`.
fn decompose_clause<'a>(
    patterns: &'a [PathPattern],
    hub_var: HubVar<'a>,
) -> Option<(Vec<&'a NodePattern>, Vec<RawArm<'a>>)> {
    let hub_name = hub_var.name();
    let mut hubs = Vec::with_capacity(patterns.len());
    let mut arms = Vec::with_capacity(patterns.len() * 2);
    for p in patterns {
        if p.rels.len() == 2 {
            if p.nodes[1].variable.as_ref() != hub_name {
                return None;
            }
            if hub_name.is_some()
                && (p.nodes[0].variable.as_ref() == hub_name
                    || p.nodes[2].variable.as_ref() == hub_name)
            {
                return None;
            }
            hubs.push(&p.nodes[1]);
            arms.push(RawArm {
                rel: &p.rels[0],
                dir_from_hub: p.rels[0].direction.flip(),
                leaf: &p.nodes[0],
            });
            arms.push(RawArm {
                rel: &p.rels[1],
                dir_from_hub: p.rels[1].direction,
                leaf: &p.nodes[2],
            });
        } else {
            let hv = hub_name?;
            let at_0 = p.nodes[0].variable.as_ref() == Some(hv);
            let at_1 = p.nodes[1].variable.as_ref() == Some(hv);
            if !(at_0 ^ at_1) {
                return None;
            }
            if at_0 {
                hubs.push(&p.nodes[0]);
                arms.push(RawArm {
                    rel: &p.rels[0],
                    dir_from_hub: p.rels[0].direction,
                    leaf: &p.nodes[1],
                });
            } else {
                hubs.push(&p.nodes[1]);
                arms.push(RawArm {
                    rel: &p.rels[0],
                    dir_from_hub: p.rels[0].direction.flip(),
                    leaf: &p.nodes[0],
                });
            }
        }
    }
    Some((hubs, arms))
}

/// Validate a clause's raw arms: plain fixed-hop rels with complete type
/// filters, distinct unfiltered leaves, and non-repeating rel variables.
/// Returns the validated leaf and relationship variable names bound by `arms`.
fn validate_arms<'a>(
    arms: &[RawArm<'a>],
    seen_node_vars: &mut HashSet<&'a SmallName>,
    all_rel_vars: &mut HashSet<&'a SmallName>,
) -> Option<Vec<&'a SmallName>> {
    let mut bound = Vec::with_capacity(arms.len() * 2);
    for arm in arms {
        if !arm.rel.is_plain_one_hop() {
            return None;
        }
        if arm.leaf.properties.is_some()
            || arm.leaf.where_clause.is_some()
            || !arm.leaf.scan_answers_exactly()
        {
            return None;
        }
        if let Some(v) = arm.leaf.variable.as_ref() {
            if !seen_node_vars.insert(v) {
                return None;
            }
            bound.push(v);
        }
        if let Some(rv) = arm.rel.variable.as_ref() {
            if !all_rel_vars.insert(rv) {
                return None;
            }
            bound.push(rv);
        }
    }
    Some(bound)
}

/// Whether every arm in `arms` has pairwise disjoint `type_ids`.
fn arms_have_disjoint_types(arms: &[ProvenHop]) -> bool {
    let mut seen: HashSet<RelTypeId> = HashSet::new();
    for arm in arms {
        for &tid in &arm.type_ids {
            if !seen.insert(tid) {
                return false;
            }
        }
    }
    true
}

/// Prove all arms in one clause and sort them by ascending total rel-type
/// count so 0-degree short-circuiting hits the sparsest arm first.
fn prove_clause_arms(exec: ExecCtx<'_>, arms: &[RawArm<'_>]) -> Option<Vec<ProvenHop>> {
    let mut proven = Vec::with_capacity(arms.len());
    for arm in arms {
        let bare_leaf = bare_target(arm.leaf);
        proven.push(ProvenHop::prove(
            exec,
            arm.rel,
            arm.dir_from_hub,
            &bare_leaf,
        )?);
    }
    if !arms_have_disjoint_types(&proven) {
        return None;
    }
    proven.sort_by_key(|arm| {
        arm.type_ids
            .iter()
            .map(|&tid| exec.graph.base().pattern_rel_type_rows_by_id(tid))
            .sum::<u64>()
    });
    Some(proven)
}

/// Whether an optional-`MATCH` hub is admissible for the star fold — the
/// one home of that question: no property map, no inline `WHERE`, an
/// exactly-answering label requirement (`Exact` or a disjunction fold —
/// proven here, never lent by statement order from the required hub's
/// compile), and the label implication from the required hub.
fn optional_hub_admits(req_hub: &NodePattern, opt_hub: &NodePattern) -> bool {
    opt_hub.properties.is_none()
        && opt_hub.where_clause.is_none()
        && opt_hub.scan_answers_exactly()
        && hub_implies_opt_labels(req_hub, opt_hub)
}

/// Whether every node satisfying `req_hub`'s static label requirement is
/// guaranteed to satisfy `opt_hub`'s static label requirement. A label
/// implication only: exactness is the caller's precondition
/// ([`optional_hub_admits`] proves it for the optional hub), so the two
/// early `true` arms (no requirement, the identical requirement) never
/// stand in for it.
fn hub_implies_opt_labels(req_hub: &NodePattern, opt_hub: &NodePattern) -> bool {
    if !opt_hub.has_label_requirement() {
        return true;
    }
    if opt_hub.label_expr == req_hub.label_expr && opt_hub.labels == req_hub.labels {
        return true;
    }
    let split = |np: &NodePattern| -> Option<(Vec<SmallName>, Vec<SmallName>)> {
        match np.label_scan() {
            // The keyed exact arm: the retained list is the whole
            // requirement. A mixed `Superset` base declines in the arm
            // below — no implication is answered over a requirement
            // the retained list cannot state.
            LabelScanShape::Exact => Some((np.conjunction_names()?, Vec::new())),
            LabelScanShape::Disjunction(arms) => Some((
                arms.base().iter().map(|&l| l.clone()).collect(),
                arms.disjuncts().iter().map(|&l| l.clone()).collect(),
            )),
            LabelScanShape::Superset | LabelScanShape::All => None,
        }
    };
    let (Some((req_req, req_any)), Some((opt_req, opt_any))) = (split(req_hub), split(opt_hub))
    else {
        return false;
    };
    if !opt_req.iter().all(|l| req_req.contains(l)) {
        return false;
    }
    if opt_any.is_empty() {
        return true;
    }
    opt_any.iter().any(|l| req_req.contains(l))
        || (!req_any.is_empty() && req_any.iter().all(|l| opt_any.contains(l)))
}

/// Attempt to answer a star or optional-star `MATCH ... [OPTIONAL MATCH ...]
/// RETURN count(*|req_var)` query in `O(V)` via degree-product folding.
pub(crate) fn try_fold_star_degree_count(ctx: &FoldCtx<'_>) -> Result<Option<FoldedReturn>> {
    let Some(Clause::Match {
        optional: false,
        match_mode: MatchMode::DifferentRelationships,
        patterns: req_patterns,
        where_clause,
        search: None,
        ..
    }) = ctx.clauses.first()
    else {
        return Ok(None);
    };
    let [entering] = ctx.rows else {
        return Ok(None);
    };
    if !entering.is_empty() || kernels_stood_down(ctx.graph.base()) {
        return Ok(None);
    }

    let mut opt_clauses: Vec<&[PathPattern]> = Vec::new();
    for clause in &ctx.clauses[1..] {
        match clause {
            Clause::Match {
                optional: true,
                match_mode: MatchMode::DifferentRelationships,
                patterns,
                where_clause: None,
                search: None,
                ..
            } if !patterns.is_empty() => opt_clauses.push(patterns.as_slice()),
            _ => break,
        }
    }
    let ret_idx = 1 + opt_clauses.len();
    if ret_idx + 1 != ctx.clauses.len() {
        return Ok(None);
    }
    let Some((item, count_shape)) = ctx.clauses.get(ret_idx).and_then(count_return) else {
        return Ok(None);
    };

    let Some(hub_var) = resolve_hub_var(req_patterns, &opt_clauses) else {
        return Ok(None);
    };

    let Some((req_hubs, req_raw_arms)) = decompose_clause(req_patterns, hub_var) else {
        return Ok(None);
    };
    if req_raw_arms.is_empty() {
        return Ok(None);
    }

    let mut opt_hubs: Vec<&NodePattern> = Vec::new();
    let mut opt_raw_groups: Vec<Vec<RawArm<'_>>> = Vec::with_capacity(opt_clauses.len());
    let mut total_opt_arms: usize = 0;
    for opt_pats in &opt_clauses {
        let Some((hubs, arms)) = decompose_clause(opt_pats, hub_var) else {
            return Ok(None);
        };
        if arms.is_empty() {
            return Ok(None);
        }
        total_opt_arms += arms.len();
        opt_hubs.extend(hubs);
        opt_raw_groups.push(arms);
    }
    if req_raw_arms.len() + total_opt_arms < 2 {
        return Ok(None);
    }

    let mut seen_node_vars: HashSet<&SmallName> = HashSet::new();
    let mut req_bound_vars: HashSet<&SmallName> = HashSet::new();
    let mut all_rel_vars: HashSet<&SmallName> = HashSet::new();
    if let Some(hv) = hub_var.name() {
        seen_node_vars.insert(hv);
        req_bound_vars.insert(hv);
    }
    let Some(req_vars) = validate_arms(&req_raw_arms, &mut seen_node_vars, &mut all_rel_vars)
    else {
        return Ok(None);
    };
    req_bound_vars.extend(req_vars);
    for group in &opt_raw_groups {
        if validate_arms(group, &mut seen_node_vars, &mut all_rel_vars).is_none() {
            return Ok(None);
        }
    }
    if all_rel_vars.iter().any(|rv| seen_node_vars.contains(rv)) {
        return Ok(None);
    }
    match count_shape {
        Count::Star => {}
        Count::Of(var) if req_bound_vars.contains(var) => {}
        Count::Of(_) => return Ok(None),
    }

    let mut merged_hub = req_hubs[0].clone();
    for occ in &req_hubs[1..] {
        let Some(next) = merged_hub.merged_with(occ) else {
            return Ok(None);
        };
        merged_hub = next;
    }
    let conjuncts = where_clause
        .as_ref()
        .map(flatten_and_owned)
        .unwrap_or_default();
    let mut grouped: BTreeMap<SmallName, Vec<&Expr>> = BTreeMap::new();
    if !conjuncts.is_empty() {
        let Some(hv) = hub_var.name() else {
            return Ok(None);
        };
        for c in &conjuncts {
            if single_var_of(c).as_ref() != Some(hv) {
                return Ok(None);
            }
        }
        grouped.insert(hv.clone(), conjuncts.iter().collect());
    }
    let Some(hub_target) = compile_node_in_scope(&merged_hub, &grouped, ctx.value_scope) else {
        return Ok(None);
    };
    if !opt_hubs
        .iter()
        .all(|opt_hub| optional_hub_admits(&merged_hub, opt_hub))
    {
        return Ok(None);
    }

    let exec = ExecCtx::new(ctx.graph, ctx.params).with_value_scope(ctx.value_scope);
    let Some(req_arms) = prove_clause_arms(exec, &req_raw_arms) else {
        return Ok(None);
    };
    let mut opt_groups = Vec::with_capacity(opt_raw_groups.len());
    for raw_group in &opt_raw_groups {
        let Some(proven_group) = prove_clause_arms(exec, raw_group) else {
            return Ok(None);
        };
        opt_groups.push(proven_group);
    }
    let Some(plan) = StarDegreePlan::new(req_arms, opt_groups) else {
        return Ok(None);
    };

    let scope = match_scope(exec.graph, entering, req_patterns);
    let residual = Residual::complete(&conjuncts, &scope);
    let hub_candidates = scan_stream(exec, &hub_target, &residual)?;
    let Some(total) = plan.run(exec, &hub_target, &hub_candidates)? else {
        return Ok(None);
    };

    #[cfg(test)]
    crate::exec::kernels::kernel_engaged();
    record_walk_start(WalkStart::seed_side_forward());
    Ok(count_fold_tail_consuming(
        exec.graph,
        total,
        item,
        opt_clauses.len() + 1,
    ))
}
