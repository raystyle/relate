//! `MATCH`-clause shortest paths on breadth-first search (ADR-0186).
//!
//! A routed selector (`shortestPath`, `allShortestPaths`, `ANY SHORTEST`,
//! `SHORTEST 1`, `SHORTEST 1 GROUP`, `ALL SHORTEST`) over two node patterns
//! and one variable-length relationship is answered per (start, end)
//! partition by BFS instead of enumerate-then-select. `match_gpm_path`
//! tries the route first; [`route_shape`] is the single guard, and every
//! pattern it rejects falls through to enumeration unchanged. The searches
//! come from [`crate::shortest`] (ADR-0189); a decidable relationship
//! predicate rides them as a per-relationship admission (ADR-0776). Rows
//! are bound the way the GPM walker binds them; `MATCH ... WHERE` still
//! filters them afterwards.

use crate::UsedSet;
use std::cell::Cell;
use std::cell::RefCell;
use std::rc::Rc;

use relate_core::tokens::WorkspaceCharge;
use relate_core::Result;
use relate_ir::{MatchMode, PathPattern};

use crate::ctx::ExecCtx;
use crate::exec::pushdown::Residual;
use crate::row::Row;
use crate::workspace::map_entries_bytes;

mod anchor;
mod counted;
mod cross_clause_fan;
mod end_filter;
mod fan_drivers;
mod far_set;
mod filters;
mod fold;
mod fold_acc;
mod guard;
mod k_select;
mod ladder;
mod predicate_scope;
mod qpp_filter;
mod reach_cache;
mod rel_admission;
mod route;
mod trail_walk;

pub(crate) use fold::try_fold_shortest_return;

use reach_cache::ReachCache;
use route::Route;

use super::sink::MatchedSink;
use super::GpmFilters;
use guard::{route_shape, Spelling};

/// The pattern-tier state of the shortest-path route, shared by one
/// clause's input rows (so it never spans a write): the last start's reach
/// set, the filtered endpoint sides, and the serial ids that name this
/// clause's routes' admissions, each keeping its own meaning.
#[derive(Default)]
pub(crate) struct RouteCaches {
    /// The last start's reach set (see [`ReachCache`]).
    pub(super) reach: ReachCache,
    /// The pattern's filtered endpoint sides (see [`end_filter`]).
    pub(super) ends: end_filter::EndFilterCache,
    /// Reusable bidirectional BFS scratchpad hoisted across this clause's
    /// input rows.
    pub(super) bfs: RefCell<crate::shortest::BfsScratch>,
    /// Clause-hoisted PROFILE read tallies filled by `shortest` and flushed
    /// once per route run on drop.
    pub(super) tallies: crate::shortest::SearchTallies,
    /// The serial ids of this clause's routes' per-relationship
    /// admissions (ADR-0776): the reach cache names one route's
    /// admission by the id it was minted, so the identity is
    /// clause-scoped like the cache that compares it — never a process
    /// global, never an allocation address a later route could reuse.
    admissions: Cell<u64>,
    /// Whether the route took at least one (pattern, input row) of this
    /// clause: the fact the clause's PROFILE record reports as its rung. It
    /// lives with the clause's caches, so a nested evaluation's own routes
    /// can never mark the enclosing clause.
    served: Cell<bool>,
}

impl RouteCaches {
    /// Whether the route took any evaluation of this clause.
    pub(crate) fn served(&self) -> bool {
        self.served.get()
    }

    /// The next admission's serial id: one per route, unique within this
    /// clause — the one scope the reach cache compares keys in.
    pub(super) fn next_admission_id(&self) -> u64 {
        self.admissions.set(self.admissions.get() + 1);
        self.admissions.get()
    }
}

/// One memoised verdict per key — the admission-closure scaffolding the
/// route's interior-node check and its relationship check share
/// (ADR-0776): a verdict is computed once per key whatever the searches
/// scan, an error every time it arises. Lives here, the two consumers'
/// one shared module, so neither admission site hosts the other's
/// helper.
///
/// The retained verdicts are charged to the workspace ledger per entry
/// (ADR-0463): the memo holds one verdict per key the searches scan, so
/// its peak follows the graph the way any retained structure does, and
/// a cap refusal propagates as the search's own error. The charge
/// releases when the route drops the admission.
pub(super) fn memoised_verdicts<'a, K: Copy + Eq + std::hash::Hash + 'a>(
    compute: impl Fn(K) -> Result<bool> + 'a,
) -> Rc<dyn Fn(K) -> Result<bool> + 'a> {
    let memo: RefCell<crate::hash_seed::IdMap<K, bool>> = RefCell::default();
    let charge: RefCell<WorkspaceCharge> = RefCell::new(WorkspaceCharge::empty());
    Rc::new(move |key: K| {
        if let Some(&ok) = memo.borrow().get(&key) {
            return Ok(ok);
        }
        let ok = compute(key)?;
        let mut memo = memo.borrow_mut();
        memo.insert(key, ok);
        charge
            .borrow_mut()
            .resize_with(|| map_entries_bytes(memo.len()))?;
        Ok(ok)
    })
}

#[cfg(test)]
mod anchor_tests;
#[cfg(test)]
mod bounded_tests;
#[cfg(test)]
mod counted_tests;
#[cfg(test)]
mod end_filter_tests;
#[cfg(test)]
mod expr_parity_tests;
#[cfg(test)]
mod filters_tests;
#[cfg(test)]
mod fixtures;
#[cfg(test)]
mod k_tests;
#[cfg(test)]
mod parity_tests;
#[cfg(test)]
mod postfilter_tests;
#[cfg(test)]
mod qpp_growth_tests;
#[cfg(test)]
mod qpp_tests;
#[cfg(test)]
mod reach_tests;
#[cfg(test)]
mod reject_tests;
#[cfg(test)]
mod rel_admission_tests;
#[cfg(test)]
mod route_tests;
#[cfg(test)]
mod where_seek_tests;

#[cfg(test)]
thread_local! {
    static FORCE_GPM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ROUTE_RUNS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static QPP_PLANS: std::cell::RefCell<Vec<guard::InnerPlanKind>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
#[inline(always)]
pub(crate) fn note_qpp_plan(kind: guard::InnerPlanKind) {
    QPP_PLANS.with(|c| c.borrow_mut().push(kind));
}

#[cfg(test)]
pub(crate) fn take_qpp_plans() -> Vec<guard::InnerPlanKind> {
    QPP_PLANS.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

/// Count one (pattern, input row) evaluation the route accepted. The
/// counter exists only in tests. Unlike the expansion counter it also moves
/// when a search needs no expansion (the zero-length path of
/// `(a)-[*0..n]-(a)`).
#[inline(always)]
fn note_route_run() {
    #[cfg(test)]
    ROUTE_RUNS.with(|c| c.set(c.get() + 1));
}

/// Take and reset this thread's count of route runs.
#[cfg(test)]
pub(crate) fn take_route_runs() -> u64 {
    ROUTE_RUNS.with(|c| c.replace(0))
}

/// Run `f` with every pattern the route would take sent to `match_gpm_path`
/// instead, for route-versus-GPM parity tests. Restores the previous
/// setting on return or unwind.
#[cfg(test)]
fn with_forced_gpm<T>(f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            FORCE_GPM.with(|c| c.set(self.0));
        }
    }
    let _restore = Restore(FORCE_GPM.with(|c| c.replace(true)));
    f()
}

/// Match `path` on the BFS route, or decline (`Ok(false)`) when [`route_shape`] rejects
/// it or the route declines it: a predicate the search cannot decide against
/// the rows it binds falls back to enumeration, which applies it to the
/// complete row (`Route::predicates_decidable`). Each row's used set is its
/// trail's relationships, as GPM's would be: the guard admits only an empty
/// incoming set.
///
/// Rows are pushed into the consumer as the route binds them
/// ([`MatchedSink`], ADR-0555): an EXISTS probe riding the match answers
/// from each row and halts the search at its first accept (the verdict is
/// the probe's halt cell, no row is kept); anything else reduces each row
/// through the tail into the caller's vector. Returns whether the route
/// took the pattern (`false`: it declined before any row was pushed).
#[allow(clippy::too_many_arguments)]
pub(super) fn match_shortest_route<'a>(
    sink: MatchedSink<'a, '_>,
    ctx: ExecCtx<'a>,
    path: &'a PathPattern,
    filters: &'a GpmFilters,
    caches: &'a RouteCaches,
    row: &'a Row,
    used: &UsedSet,
    match_mode: MatchMode,
) -> Result<bool> {
    run_route(
        sink,
        ctx,
        path,
        filters,
        caches,
        row,
        used,
        match_mode,
        Spelling::of(path),
    )
}

/// The expression form's entry (ADR-0568): run `path` (named, carrying the
/// `ANY SHORTEST` / `ALL SHORTEST` selector the front end lowered) on the
/// route for one input row, folding each bound row into `fold` as the
/// search finds it (ADR-0555) — the caller keeps what it needs, never the
/// rows. Returns whether the route took the pattern (`false`: it declined
/// before any row was folded, and the caller falls back to enumeration).
///
/// The route answers per (start, end) partition, exactly as the `MATCH`
/// clause does; collapsing the partitions to the expression's one value is
/// the fold's job. An unbounded relationship takes the expression form's
/// [`DEFAULT_MAX_HOPS`](crate::pattern_walk::DEFAULT_MAX_HOPS) ceiling.
pub(crate) fn fold_shortest_route(
    ctx: ExecCtx<'_>,
    path: &PathPattern,
    row: &Row,
    fold: &mut dyn FnMut(Row) -> Result<()>,
) -> Result<bool> {
    let filters = GpmFilters::resolve(ctx.graph, path);
    let caches = RouteCaches::default();
    let residual = Residual::empty();
    let halt = Cell::new(false);
    // The expression form is the function spelling: its lowered pattern
    // carries no function flag, so the caller stamps it here.
    run_route(
        MatchedSink::fold(&residual, &halt, fold),
        ctx,
        path,
        &filters,
        &caches,
        row,
        &UsedSet::default(),
        MatchMode::DifferentRelationships,
        Spelling::Expression,
    )
}

/// The one driver both entries share: the guard decodes the shape and
/// carries its resolved filter from the pattern-level table (LABS-801) —
/// one pass, no second shape sniffing — then the route takes the pattern or
/// declines it before the sink is touched.
#[allow(clippy::too_many_arguments)]
fn run_route<'a>(
    mut sink: MatchedSink<'a, '_>,
    ctx: ExecCtx<'a>,
    path: &'a PathPattern,
    filters: &'a GpmFilters,
    caches: &'a RouteCaches,
    row: &'a Row,
    used: &UsedSet,
    match_mode: MatchMode,
    spelling: Spelling,
) -> Result<bool> {
    #[cfg(test)]
    if FORCE_GPM.with(|c| c.get()) {
        return Ok(false);
    }
    let Some(shape) = route_shape(path, filters, match_mode, used, row, ctx, spelling) else {
        return Ok(false);
    };
    // The constructor declines (`None`) before the sink is touched, and
    // takes the sink itself — its halt cell and residual are the route's
    // by construction, not two arguments that must agree.
    let Some(route) = Route::try_new(ctx, path, row, shape, &sink, caches) else {
        return Ok(false);
    };
    note_route_run();
    caches.served.set(true);
    route.run(&mut sink)?;
    Ok(true)
}
