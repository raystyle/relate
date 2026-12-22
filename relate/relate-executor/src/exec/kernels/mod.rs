//! The contracted-operator layer (ADR-0473): plan-time structural
//! matching over a small family table ([`matcher`]), cost-gated
//! engagement over the planner's own estimate machinery (ADR-0218), and
//! the two traversal kernels — the unrolled fixed-k chain ([`chain`]) and
//! the hub-star candidate intersection ([`hub_star`]) — over the batch
//! substrate's typed column buffers, per-hop predicate programs
//! monomorphized ([`program`]).
//!
//! Engagement is fail-through, never fail-silent: every condition is a
//! proof (the matcher's structural and predicate proofs, the cost gate's
//! estimate), and an unproved clause runs today's per-row walker
//! unchanged — same rows, same errors, so the openCypher TCK is the net
//! either way. The kernels complement the proven machinery, they do not
//! replace it: the aggregate folds (`agg_fold`), the exists probe's
//! depth-first seek, and the scan-filter chain (`exec/batch.rs`) keep
//! every shape the kernels decline; the LABS-348 hub join keeps the
//! multi-row driving tables and the predicate shapes outside the kernels'
//! closed vocabulary (its measured 128-row floor is its own join's
//! grouping cost, which the flat per-hub combination does not pay).
//!
//! The two entry points: [`try_match_kernel`] (the row-returning `MATCH`
//! path, engaged ahead of the per-row walker) and [`try_exists_kernel`]
//! (the existence path, engaged ahead of the exists probe's seek).

pub(crate) mod matcher;
#[cfg(test)]
mod matcher_tests;
pub(crate) mod program;

// The sparse node-keyed map under the frontier family's tables and the
// re-arrival rule's buffers: open-addressed, generation-stamped (O(1)
// reset), sized by the keys inserted — never by the store's span.
pub(crate) mod node_map;

// Input-keyed memoisation of pure per-node checks (LABS-1478): the
// stage-local table and the `Memoized` predicate wrapper the chain kernel
// puts in front of its admission.
pub(crate) mod construct_memo;
pub(crate) mod memo;
#[cfg(test)]
mod memo_kla_tests;
pub(crate) mod value_hash;

// The diagnostic engine switch's routing pins (ADR-0519): the forced
// rung, the stood-down kernels, and the auto twin — the switch's own
// suite, beside the rider wiring's.
#[cfg(test)]
mod engine_switch_tests;

// The PROFILE rung record's own pins (LABS-1117): two distinct shapes
// (a fixed chain and a var-length pattern) so a constant rung fails, plus
// the walker's positive record.
#[cfg(test)]
mod rung_tests;

// The kernel ratio guard (REL8-1969): every traversal kernel must beat
// the stood-down walker by 1.5x or more on its own engaging shape — the
// A/B timing lane whose failure retires or widens a kernel.
#[cfg(test)]
mod ratio_guard_tests;

#[cfg(test)]
mod cancel_tests;
pub(crate) mod count_entry;
#[cfg(test)]
mod memo_differential_tests;
#[cfg(test)]
mod memo_profile_tests;
#[cfg(test)]
mod memo_wiring_tests;

use relate_core::{NodeId, Result, Value};
use relate_ir::{Clause, Expr, MatchMode, PathPattern, Projection};
use relate_planner::{endpoint_estimate, seed_rows};

use crate::ctx::ExecCtx;
use crate::graph::Graph;
use crate::metrics::WalkStart;
use crate::overlay::ExecGraph;
use crate::pattern_engine::PatternEngine;
use crate::pattern_walk::{node_candidate_stream, node_candidates, CandidateStream};
use crate::row::Row;

use super::agg_fold::{FoldedResult, FoldedReturn};
use super::graph_stats::GraphStats;
use super::pushdown::{flatten_and_owned, match_scope, Residual};
use super::record_walk_start;
use super::shortcut_common::{count_of, Count};

use crate::exec::frontier::frontier_names::boundary_vars;
use matcher::Contract;
use program::{NodePred, NodeTarget};

/// The one projection item and its count shape when `clause` is an ungrouped,
/// unordered, unpaged `RETURN count(*)` or `RETURN count(var)`.
pub(crate) fn count_return<'c>(clause: &'c Clause) -> Option<(&'c Projection, Count<'c>)> {
    let Clause::Return {
        distinct: false,
        group_by: None,
        items,
        order,
        skip: None,
        limit: None,
    } = clause
    else {
        return None;
    };
    let ([item], true) = (items.as_slice(), order.is_empty()) else {
        return None;
    };
    Some((item, count_of(&item.expr)?))
}

/// The one projection item when the suffix is exactly `RETURN count(*)`
/// / `RETURN count(<boundary var>)` — non-DISTINCT, one item, no
/// grouping, ordering, or paging: the answer is the walk count. The
/// RETURN-shape gate both count folds consult (the frontier walk count
/// and the chain count), so it lives beside them in the shared parent.
pub(crate) fn counted_return<'c>(
    clause: Option<&'c Clause>,
    pattern: &PathPattern,
) -> Option<&'c Projection> {
    let (item, count) = count_return(clause?)?;
    match count {
        Count::Star => Some(item),
        Count::Of(var) => {
            let (start, target) = pattern.boundary_nodes()?;
            boundary_vars(start, target)
                .into_iter()
                .flatten()
                .any(|name| name == var)
                .then_some(item)
        }
    }
}

/// The count folds' one-row answer tail: the `i64` conversion decline,
/// the item's output name, and the single `(name → count)` cell spelled
/// once for both the row and the result's data, so the two cannot drift.
pub(crate) fn count_fold_tail(
    graph: &ExecGraph<'_>,
    count: u128,
    item: &Projection,
) -> Option<FoldedReturn> {
    count_fold_tail_consuming(graph, count, item, 1)
}

/// [`count_fold_tail`] with an explicit count of trailing clauses consumed
/// after the head `MATCH` (e.g. `opt_clauses.len() + 1` when optional star
/// clauses are folded together with the terminal `RETURN`).
pub(crate) fn count_fold_tail_consuming(
    graph: &ExecGraph<'_>,
    count: u128,
    item: &Projection,
    consumed_after: usize,
) -> Option<FoldedReturn> {
    // The counted walks are the rows the head `MATCH` matched, which PROFILE
    // reports (#1580). A count past `u64` is past `i64` too, which the tail
    // declines.
    let matched = u64::try_from(count).ok()?;
    let Ok(count) = i64::try_from(count) else {
        return None;
    };
    let name = item.output_name(0);
    let cell = Value::Int(count);
    let mut out = Row::new();
    out.insert(name.clone(), cell.clone());
    Some(FoldedReturn {
        result: FoldedResult::Returned(super::QueryResult::intermediate(
            vec![name],
            vec![vec![cell]],
            graph.stats(),
        )),
        rows: vec![out],
        consumed_after,
        matched_rows: Some(matched),
        operator: None,
    })
}

/// The row-returning entry: one `MATCH` clause's patterns as the batch
/// chain's traversal twin. `Ok(None)` is the decline — the caller runs
/// its per-row path unchanged; `Ok(Some((rows, rung)))` is the clause's
/// output together with the rung that served it (LABS-1117), so the
/// ladder's return value names the kernel without a second lookup.
///
/// The engagement proofs beyond the matcher's: the clause is the
/// statement's first (a single unbound seed row — bindings carried into a
/// mid-statement clause keep the walker's per-row semantics), not
/// `OPTIONAL` (the null-binding arm is the walker's), and either no sink
/// projection rides it or an unordered direct-variable `WITH` projection
/// rides it (resolved once into [`RowOutput::Projected`] so `WITH p, i` /
/// `WITH p, s` join build sides compile into `NodeBytecode`). A **plain**
/// limit cap rides as the rows mode's `want` — it halts the kernel's final
/// collection (LABS-990; ADR-0524), replacing the earlier policy of dropping
/// the cap and letting the trailing projection truncate a fully enumerated
/// space; the ordered and distinct caps still decline (their semantics are the
/// walker's own, the ladder's gate keeps them there).
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_match_kernel(
    ctx: ExecCtx<'_>,
    rows: &[Row],
    optional: bool,
    match_mode: MatchMode,
    patterns: &[PathPattern],
    where_clause: Option<&Expr>,
    cap_want: Option<usize>,
    projection: Option<&super::sink::SinkProjection<'_>>,
) -> Result<Option<(Vec<Row>, KernelRung)>> {
    if kernels_stood_down(ctx.graph.base()) {
        return Ok(None);
    }
    if optional || rows.len() != 1 {
        return Ok(None);
    }
    let conjuncts = where_clause.map(flatten_and_owned).unwrap_or_default();
    let Some(contract) = matcher::compile_in_scope(
        patterns,
        match_mode,
        &rows[0],
        &conjuncts,
        ctx.value_scope(),
    ) else {
        return Ok(None);
    };
    let Contract::Chain(chain) = &contract;
    // One decision, both halves: a projected run materializes only its
    // projected columns and carries no scope bindings; a plain run
    // binds every chain variable and re-attaches the scope constants.
    let (columns, carry_scope) = match projection {
        Some(proj) => {
            let Some(cols) = super::morsel_pipeline_sink::direct_projection_bindings(chain, proj)
            else {
                return Ok(None);
            };
            (cols, false)
        }
        None => (super::morsel_pipeline_sink::named_bindings(chain), true),
    };
    let stats = GraphStats::new(ctx.graph.base(), ctx.params);
    if !capped_fits_chain(&contract, cap_want) && !engages(&stats, &conjuncts, &contract, false) {
        return Ok(None);
    }
    let rung = contract.rung();
    #[cfg(test)]
    kernel_engaged();
    // The clause's VALUE constants reach this entry through ONE carrier:
    // the context's scope-constant row — the residual's name scope is
    // built from it (not from the driving row, a second copy of the same
    // constants) and the emitted rows are re-attached from it below.
    let scope = match_scope(ctx.graph, ctx.scope_consts, patterns);
    let residual = Residual::complete(&conjuncts, &scope);
    let mut out = run_rows(ctx, chain, &residual, cap_want, columns)?;
    if carry_scope {
        super::scope::carry_scope_bindings(&mut out, ctx.scope_consts);
    }
    Ok(Some((out, rung)))
}

/// The existence entry: the patterns of a plain `MATCH` span (the
/// boolean-count fold's, or an `EXISTS { MATCH … }` subquery's) with the
/// counted expression of the fold, over the one unbound seed row.
/// `Ok(None)` is the decline — the caller keeps the exists probe.
pub(crate) fn try_exists_kernel(
    ctx: ExecCtx<'_>,
    patterns: &[PathPattern],
    wheres: &[Expr],
    row: &Row,
    match_mode: MatchMode,
    counted: Option<&Expr>,
) -> Result<Option<bool>> {
    if kernels_stood_down(ctx.graph.base()) {
        return Ok(None);
    }
    // The frontier family's arm (ADR-0478 Decision 2's first shape): gate on
    // the O(pattern len) `single_quantified` check before allocating
    // `conjuncts` / `GraphStats` so non-quantified `EXISTS` pays zero overhead.
    // The one spelling of the derivation, lazy: the frontier arm builds
    // it when it runs, and its decline hands the pair to the chain path
    // below (`frontier_derived` caches it), never a second flatten.
    let derive = || -> (Vec<Expr>, GraphStats<'_>) {
        (
            wheres.iter().flat_map(flatten_and_owned).collect(),
            GraphStats::new(ctx.graph.base(), ctx.params),
        )
    };
    let mut frontier_derived: Option<(Vec<Expr>, GraphStats)> = None;
    if crate::exec::frontier::frontier_run::single_quantified(ctx.graph.base(), patterns).is_some()
    {
        let pair = derive();
        let (conjuncts, stats) = &pair;
        if let Some(hit) = crate::exec::frontier::frontier_run::try_frontier_exists(
            ctx, patterns, row, match_mode, conjuncts, counted, stats,
        )? {
            #[cfg(test)]
            kernel_engaged();
            return Ok(Some(hit));
        }
        frontier_derived = Some(pair);
    }
    if match_mode != MatchMode::DifferentRelationships || !row.is_empty() {
        return Ok(None);
    }
    // The counted expression must be a single property read of a node
    // variable (the fold's `count(DISTINCT var.key)` family) — anything
    // richer, or a rel variable's property (the probe's row-shaped eval
    // serves it), keeps the probe.
    if let Some(counted) = counted {
        let Some((var, _)) = relate_ir::var_prop(counted) else {
            return Ok(None);
        };
        let is_node_var = patterns
            .iter()
            .flat_map(|path| path.nodes.iter())
            .any(|node| node.variable.as_ref() == Some(var));
        if !is_node_var {
            return Ok(None);
        }
    }
    // The frontier arm's pair when it ran and declined, a fresh one
    // from the same closure otherwise.
    let (conjuncts, stats) = frontier_derived.unwrap_or_else(derive);
    if let Some(contract) =
        matcher::compile_in_scope(patterns, match_mode, row, &conjuncts, ctx.value_scope())
    {
        if engages(&stats, &conjuncts, &contract, true) {
            #[cfg(test)]
            kernel_engaged();
            let scope = match_scope(ctx.graph, row, patterns);
            let residual = Residual::complete(&conjuncts, &scope);
            let Contract::Chain(chain) = &contract;
            let hit = run_exists(ctx, chain, &residual, counted)?;
            return Ok(Some(hit));
        }
    }
    Ok(None)
}

/// Run an engaged chain's stream: the scan segment(s) and the
/// walk-start fact — the shared preamble both typed entries read.
/// Takes the `Chain` itself: `Contract` has the one variant, so a
/// `&Contract` parameter would be an identity wrapper every caller
/// destructures straight back out of.
fn chain_stream<'a>(
    ctx: ExecCtx<'_>,
    chain: &'a matcher::Chain<'a>,
    residual: &Residual<'_>,
) -> Result<CandidateStream> {
    // The walk starts at the pattern's first element, forward —
    // the recorded default (the kernel ignores the start ladder;
    // the cost gate is what decided the plan).
    record_walk_start(WalkStart::seed_side_forward());
    scan_stream(ctx, &chain.start, residual)
}

/// Run an engaged contract for its rows — the clause's output through
/// the projected columns, `want` the plain cap's `SKIP+LIMIT` count
/// riding the kernel (LABS-990, ADR-0524): the kernel's **final
/// collection** — the chain's last hop, the hub-star's pairing loop —
/// halts after `want` complete bindings; `None` collects every
/// binding. Only complete bindings are counted, so the answer is
/// exactly `min(want, total)` — count-exact by construction, never
/// starved: no intermediate stage is capped, because the first `want`
/// partials can all die downstream. Which `want` rows arrive is the
/// kernel's enumeration order, a contract-free prefix the way
/// ADR-0478 §4 states it for the frontier's capped emission: LIMIT
/// without ORDER BY promises a count, not a selection.
fn run_rows(
    ctx: ExecCtx<'_>,
    chain: &matcher::Chain<'_>,
    residual: &Residual<'_>,
    want: Option<usize>,
    columns: Vec<(String, super::morsel_agg_types::VarSlot)>,
) -> Result<Vec<Row>> {
    let starts = chain_stream(ctx, chain, residual)?;
    super::morsel_pipeline_sink::try_morsel_match_rows(ctx, chain, starts, want, columns)
}

/// Run an engaged contract for its existence answer — the typed
/// boolean the boolean-count fold and the `EXISTS { MATCH … }`
/// subquery read, never an answer kind re-derived (and panicked on)
/// at the call site.
fn run_exists(
    ctx: ExecCtx<'_>,
    chain: &matcher::Chain<'_>,
    residual: &Residual<'_>,
    counted: Option<&Expr>,
) -> Result<bool> {
    let starts = chain_stream(ctx, chain, residual)?;
    super::morsel_pipeline_sink::try_morsel_match_exists(ctx, chain, starts, counted)
}

/// Streaming candidate source from the funnel without materializing an
/// `O(|V|)` all-nodes vector or pre-filtering `target` twice (the morsel
/// pipeline runs `start_filter.filter_batch` per chunk).
pub(crate) fn scan_stream(
    ctx: ExecCtx<'_>,
    target: &NodeTarget<'_>,
    residual: &Residual<'_>,
) -> Result<CandidateStream> {
    let seed = ctx.scope_seed();
    node_candidate_stream(
        ctx.graph,
        target.pattern,
        seed,
        ctx.params,
        residual.conjuncts,
    )
}

/// The scan segment: candidates from the one funnel — index seeks, the
/// PROFILE node-read counter, and the seek-phase stamp all keep working —
/// admitted by the target's monomorphic program.
pub(crate) fn scan_segment(
    ctx: ExecCtx<'_>,
    target: &NodeTarget<'_>,
    residual: &Residual<'_>,
) -> Result<Vec<NodeId>> {
    let seed = ctx.scope_seed();
    let candidates = node_candidates(
        ctx.graph,
        target.pattern,
        seed,
        ctx.params,
        residual.conjuncts,
    )?;
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    scan_admit(ctx, target, candidates)
}

/// Admit a non-empty candidate list through one target's program.
pub(crate) fn scan_admit(
    ctx: ExecCtx<'_>,
    target: &NodeTarget<'_>,
    candidates: Vec<NodeId>,
) -> Result<Vec<NodeId>> {
    admit_each(ctx, target, candidates)
}

/// The monomorphic admission loop over a candidate list — the scan
/// segment's filter half.
fn admit_each<P: NodePred>(
    ctx: ExecCtx<'_>,
    pred: P,
    candidates: Vec<NodeId>,
) -> Result<Vec<NodeId>> {
    let mut prepared: Option<P::Prepared> = None;
    let mut out = Vec::with_capacity(candidates.len());
    for id in candidates {
        ctx.graph.cancel_tick()?;
        if pred.admits(&mut prepared, ctx, id)? {
            out.push(id);
        }
    }
    Ok(out)
}

/// The chain kernel's stage ceiling: the frontier a stage may be
/// estimated to reach before the clause keeps the streaming walker (the
/// walker materializes full rows per pattern, so the ceiling guards the
/// kernel's buffers, not a behavior the walker lacks).
const MAX_ESTIMATED_STAGE_ROWS: u128 = 1 << 20;

/// The existence-mode early-exit allowance: hub-driven existence stops at
pub(crate) fn chain_stages_fit(
    stats: &GraphStats<'_>,
    conjuncts: &[Expr],
    chain: &matcher::Chain<'_>,
    priced: &[matcher::Hop<'_>],
) -> bool {
    let unbound = |_: &str| false;
    let mut rows = seed_rows(endpoint_estimate(
        chain.start.pattern,
        &unbound,
        conjuncts.iter(),
        stats,
    ));
    for hop in priced {
        rows = hop.scaled_from_seed(rows, stats);
        if rows > MAX_ESTIMATED_STAGE_ROWS {
            return false;
        }
    }
    true
}

/// The cost gate (ADR-0473): engage only when the kernel's plan is
/// estimated to pay. All estimates come from the planner's own machinery
/// (ADR-0218's endpoint ladder and degree tails over the live
/// [`GraphStats`]) — the same numbers the compound start selector reads,
/// never a second statistics implementation.
///
/// - The **chain** engages when every stage's estimated width stays under
///   the ceiling — the affordability guard; below it the kernel is the
///   same walk as the planner-oriented one with strictly less per-row
///   machinery, so there is no crossover to gate (the walker's cost is
///   the kernel's plus the row overhead).
/// - The **hub-star** engages when the hub-driven plan's estimated work
///   is no worse than the terminal-driven alternative's — the plan the
///   per-row walker runs (its cheapest-start ladder starts at whichever
///   end estimates cheaper, so a shape whose terminals are the cheaper
///   plan keeps the walker). Existence mode gets the early-exit slop.
/// - The **frontier family** (the quantified-path shapes, ADR-0478) is
///   cost-gated by its own arm — `frontier_cost::frontier_engages`
///   inside `frontier_match::compile_frontier`, over the planner's
///   degree statistics —
///   because its contract is not run by the chain/hub-star kernels: it
///   engages on an unbounded quantifier or when the DFS's estimated
///   trails cost more than the frontier's pairs and probes, and declines
///   keep the GPM DFS.
fn engages(
    stats: &GraphStats<'_>,
    conjuncts: &[Expr],
    contract: &Contract<'_>,
    _exists: bool,
) -> bool {
    let Contract::Chain(chain) = contract;
    chain_stages_fit(stats, conjuncts, chain, &chain.hops)
}

/// A bounded-LIMIT chain can stream through the morsel pipeline without
/// materializing intermediate stages, except when an unfiltered start precedes
/// a selective interior/end hop (in which case the cost gate stays
/// authoritative so the walker can start from the selective node).
fn capped_fits_chain(contract: &Contract<'_>, cap_want: Option<usize>) -> bool {
    let Some(want) = cap_want else {
        return false;
    };
    if (want as u128) > MAX_ESTIMATED_STAGE_ROWS {
        return false;
    }
    let Contract::Chain(chain) = contract;
    !(chain.start.unfiltered() && chain.hops.iter().any(|h| !h.target.unfiltered()))
}

#[cfg(test)]
use std::cell::Cell;

use crate::metrics::KernelRung;

#[cfg(test)]
thread_local! {
    /// Test hook: force the decline, so a differential test can pin the
    /// per-row path's answer on a shape the kernel would take.
    static KERNELS_DISABLED: Cell<bool> = const { Cell::new(false) };
    /// Test counter: how many clauses the kernels took since the last take.
    static KERNEL_ENGAGED: Cell<u32> = const { Cell::new(0) };
}

/// Whether the test hook forced the per-row path.
#[cfg(test)]
fn kernels_disabled() -> bool {
    KERNELS_DISABLED.with(Cell::get)
}

/// Whether the chain/hub-star kernels stand down for clauses of this
/// store: the diagnostic switch's `walk` value (ADR-0519 — the
/// env-reachable form of the `KERNELS_DISABLED` differential hook, read
/// from the store's service bundle) or, in test builds, the hook itself.
pub(crate) fn kernels_stood_down(graph: &Graph) -> bool {
    #[cfg(test)]
    let hooked = kernels_disabled();
    #[cfg(not(test))]
    let hooked = false;
    graph.pattern_engine() == PatternEngine::Walk || hooked
}

/// Count one engaged kernel — the differential suites' test-only counter.
/// The production rung is the ladder's own return value (LABS-1117), so
/// this counter never feeds PROFILE: a nested evaluation's engagement
/// cannot be attributed to the enclosing clause.
#[cfg(test)]
pub(crate) fn kernel_engaged() {
    KERNEL_ENGAGED.with(|c| c.set(c.get() + 1));
}

/// Test helper: run `f` with the kernels forced off (the per-row path),
/// restoring the flag afterwards — including on unwind, so a panicking
/// assertion inside the closure cannot leave the kernels disabled for
/// every later test on the thread (the shared guard).
#[cfg(test)]
pub(crate) fn with_kernels_disabled<R>(f: impl FnOnce() -> R) -> R {
    super::test_support::with_flag_disabled(&KERNELS_DISABLED, f)
}

/// Test helper: drain the engagement counter (0 = the per-row path took
/// every clause since the last take).
#[cfg(test)]
pub(crate) fn take_kernel_engagements() -> u32 {
    KERNEL_ENGAGED.with(|c| c.replace(0))
}
