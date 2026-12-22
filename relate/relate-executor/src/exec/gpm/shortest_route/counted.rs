//! Trail-free, consumer-aware execution of a routed shortest-path pattern.
//!
//! When the downstream consumer only observes path counts (`count(*)`) and/or
//! path lengths (`length(p)`, `min/max/sum/avg(length(p))`, `length(p)`
//! grouping or projection) and no unlowered predicate inspects the path or
//! relationship variable, this driver emits `(bound_row, depth, count)`
//! partitions directly from the BFS/DAG engine without reconstructing a
//! single `Vec<RelId>` trail or materializing a `Value::Path`.
//!
//! - `allShortestPaths` / `ALL SHORTEST` / `SHORTEST 1 GROUP`: counts exact
//!   shortest-path multiplicity over the predecessor DAG in
//!   `O(|V_dag| + |E_dag|)` (`Search::all_shortest_count`, `Layer::count_and_depth`,
//!   `Search::closed_count`).
//! - `shortestPath` / `SHORTEST 1` / `ANY SHORTEST`: computes shortest
//!   distance only (`count = 1`), reading depth directly from the multi-source
//!   sweep on batched fans without any per-pair search.
//! - `SHORTEST k` / `SHORTEST k GROUPS`: counts trails per length class via
//!   `ClassWalk` without tie-break heap retention or `Path` construction,
//!   stopping early once `k` trails are counted.

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};

use relate_core::tokens::WorkspaceCharge;
use relate_core::{Error, NodeId, Result, Value};
use relate_ir::{Expr, MatchMode, PathPattern};
use relate_names::SmallName;

use crate::ctx::ExecCtx;
use crate::eval::bytecode::{PreparedBytecode, SelectionMask};
use crate::eval::expr_vars;
use crate::exec::gpm::{gpm_bind_node, GpmFilters};
use crate::exec::kernels::program::compile_node_in_scope;
use crate::exec::pushdown::{conjuncts_hold, residual_ok, Residual};
use crate::hash_seed::IdMap;
use crate::row::Row;
use crate::shortest::dag::{CountOutcome, Layer, ShortestCount};
use crate::shortest::Search;
use crate::UsedSet;

use super::anchor::Anchor;
use super::cross_clause_fan::is_var_neq;
use super::fan_drivers::{FanConsumer, FanSource};
use super::fold::{rewrite_length_expr, SYNTH_LEN_VAR};
use super::guard::{route_shape, Keep, Spelling};
use super::route::{PartitionArm, Route};
use super::RouteCaches;

#[cfg(test)]
thread_local! {
    static COUNTED_OFF: Cell<bool> = const { Cell::new(false) };
    static COUNTED_RUNS: Cell<u64> = const { Cell::new(0) };
}

/// Run `f` with the trail-free shortest-path fold disabled on this thread
/// (for differential parity tests against the trail-constructing path).
#[cfg(test)]
pub(crate) fn without_shortest_count<T>(f: impl FnOnce() -> T) -> T {
    crate::exec::test_support::with_flag_disabled(&COUNTED_OFF, f)
}

/// Take and reset this thread's count of trail-free counted route runs.
#[cfg(test)]
pub(crate) fn take_counted_runs() -> u64 {
    COUNTED_RUNS.with(|c| c.replace(0))
}

#[inline(always)]
fn note_counted_run() {
    #[cfg(test)]
    COUNTED_RUNS.with(|c| c.set(c.get() + 1));
}

pub(super) fn counted_enabled() -> bool {
    #[cfg(test)]
    if COUNTED_OFF.with(Cell::get) || super::FORCE_GPM.with(Cell::get) {
        return false;
    }
    true
}

/// Whether the trail-free driver answered the pattern or declined to the
/// trail-constructing path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CountedOutcome {
    Taken,
    Declined,
}

/// Callback invoked once per surviving `(start, end)` partition with the
/// bound endpoint row, shortest path length (`depth`), and exact path
/// multiplicity (`count >= 1`). Returning `Ok(true)` halts the route early.
pub(super) type PartitionCallback<'a> = &'a mut dyn FnMut(&Row, u32, u128) -> Result<bool>;

/// Run `path` on the trail-free shortest-path driver for one entering `row`.
/// Returns `Ok(CountedOutcome::Declined)` before touching `on_partition` if
/// the shape or predicates require trail construction, or if any partition's
/// exact path count overflows `u128`.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_counted_route<'a>(
    ctx: ExecCtx<'a>,
    path: &'a PathPattern,
    filters: &'a GpmFilters,
    caches: &'a RouteCaches,
    row: &'a Row,
    used: &UsedSet,
    match_mode: MatchMode,
    residual: &'a Residual<'a>,
    needs_row: bool,
    on_partition: PartitionCallback<'_>,
) -> Result<CountedOutcome> {
    if !counted_enabled() {
        return Ok(CountedOutcome::Declined);
    }
    let spelling = Spelling::of(path);
    let Some(shape) = route_shape(path, filters, match_mode, used, row, ctx, spelling) else {
        return Ok(CountedOutcome::Declined);
    };
    let halt = Cell::new(false);
    let Some(route) = Route::try_new_with(
        ctx,
        path,
        row,
        shape,
        residual,
        &halt,
        caches,
        super::route::TrailFeed::TrailFree,
    ) else {
        return Ok(CountedOutcome::Declined);
    };
    let Some(length_residual) = route.admits_counted(path) else {
        return Ok(CountedOutcome::Declined);
    };
    super::note_route_run();
    note_counted_run();
    route.run_counted(needs_row, length_residual, on_partition)
}

/// Precompiled per-partition filter for the trail-free counted driver:
/// - `pure_length_preds`: length-only keyword-selector residuals (`length(p) >= 2`),
///   cached per depth so `eval()` runs at most once per distinct BFS depth.
/// - `neq_start_end`: `a <> b` / `b <> a` checked as `s != e` in one instruction.
/// - `end_bc`: single-node endpoint predicates (`b.age = 25`) compiled to
///   `NodeBytecode` (ADR-0720), avoiding per-node `Row` clones and tree `eval()`.
/// - `fallback_endpoint` / `row_length_preds`: any remaining conjuncts that
///   require a materialized endpoint row.
struct CountedFilter<'a> {
    needs_row: bool,
    synth: SmallName,
    pure_length_preds: Vec<Expr>,
    pure_length_cache: Vec<Option<bool>>,
    row_length_preds: Vec<Expr>,
    neq_start_end: bool,
    end_bc: Option<PreparedBytecode<'a>>,
    fallback_endpoint: Vec<Expr>,
}

impl CountedFilter<'_> {
    fn pure_length_ok(&mut self, ctx: ExecCtx<'_>, depth: u32) -> Result<bool> {
        if self.pure_length_preds.is_empty() {
            return Ok(true);
        }
        let d = depth as usize;
        if d < 64 {
            if self.pure_length_cache.len() <= d {
                self.pure_length_cache.resize(d + 1, None);
            }
            if let Some(cached) = self.pure_length_cache[d] {
                return Ok(cached);
            }
        }
        let mut r = Row::new();
        r.insert(self.synth.to_string(), Value::Int(i64::from(depth)));
        let refs: Vec<&Expr> = self.pure_length_preds.iter().collect();
        let ok = conjuncts_hold(ctx.graph, &r, &refs, ctx.params)?;
        if d < 64 {
            self.pure_length_cache[d] = Some(ok);
        }
        Ok(ok)
    }
}

/// How a non-self partition obtains its `(depth, count)` summary.
enum CountSource<'a> {
    /// Pair search (with reach-cache check).
    Pair,
    /// Single-source fan layer with shared per-origin DAG memo.
    Layer {
        layer: &'a Layer<'a>,
        far: NodeId,
        memo: &'a mut IdMap<NodeId, u128>,
        charge: &'a mut WorkspaceCharge,
    },
    /// Multi-source sweep already proved the exact shortest `depth`.
    Swept { depth: u32 },
    /// Self-pair (`s == e`): no external pair source.
    SelfPair,
}

/// Trail-free [`FanConsumer`] riding the shared fan driver in `fan_drivers.rs`.
struct CountedFan<'a, 'b, 'c> {
    overflowed: &'a Cell<bool>,
    filter: &'c mut CountedFilter<'c>,
    on_partition: PartitionCallback<'b>,
    memo: IdMap<NodeId, u128>,
    charge: WorkspaceCharge,
}

impl FanConsumer for CountedFan<'_, '_, '_> {
    fn allow_batched(&self, route: &Route<'_>) -> bool {
        // Multi-source sweep does not apply per-interior-node QPP filters, so
        // keep interior-filtered fans on the per-origin path.
        !route.search.filters_interior()
    }

    fn begin_origin(&mut self) {
        self.memo.clear();
    }

    fn partition(
        &mut self,
        route: &Route<'_>,
        s: NodeId,
        e: NodeId,
        srow: &Row,
        source: FanSource<'_>,
    ) -> Result<()> {
        let count_source = match source {
            FanSource::SelfPair => CountSource::SelfPair,
            FanSource::Layered { .. } if route.search.filters_interior() => CountSource::Pair,
            FanSource::Layered { layer, far, .. } => CountSource::Layer {
                layer,
                far,
                memo: &mut self.memo,
                charge: &mut self.charge,
            },
            FanSource::Swept { depth } => CountSource::Swept { depth },
        };
        route.partition_counted(
            s,
            e,
            srow,
            count_source,
            self.overflowed,
            self.filter,
            self.on_partition,
        )
    }
}

impl Route<'_> {
    /// Whether this route can execute without building any trails: no
    /// per-trail filter, any keyword-selector path residual depends only on
    /// `length(p)` (rewritten to `SYNTH_LEN_VAR`), and no endpoint residual
    /// references a QPP inner variable.
    pub(super) fn admits_counted(&self, path: &PathPattern) -> Option<Vec<Expr>> {
        if self.filters.path.is_some() {
            return None;
        }
        let synth = SmallName::from_name(SYNTH_LEN_VAR);
        let mut rewritten_length = Vec::with_capacity(self.filters.keyword_path_residual.len());
        if !self.filters.keyword_path_residual.is_empty() {
            let path_names: HashSet<String> = path.path_names().map(|n| n.to_string()).collect();
            let mut forbidden: HashSet<String> = path_names.clone();
            for rel_var in path.relationship_variables() {
                forbidden.insert(rel_var.to_string());
            }
            for expr in &self.filters.keyword_path_residual {
                rewritten_length.push(rewrite_length_expr(expr, &path_names, &forbidden, &synth)?);
            }
        }
        if let Some(inner) = &self.shape.qpp_inner {
            let mut vars = HashSet::new();
            for expr in self.filters.endpoint.iter().chain(&rewritten_length) {
                expr_vars(expr, &mut vars);
            }
            for np in [inner.head.pattern, inner.tail.pattern] {
                if np
                    .variable
                    .as_ref()
                    .is_some_and(|v| v.with_str(|s| vars.contains(s)))
                {
                    return None;
                }
            }
        }
        Some(rewritten_length)
    }

    fn run_counted(
        &self,
        needs_row: bool,
        length_residual: Vec<Expr>,
        on_partition: PartitionCallback<'_>,
    ) -> Result<CountedOutcome> {
        if self.search.min > self.search.max {
            return Ok(CountedOutcome::Taken);
        }
        let synth = SmallName::from_name(SYNTH_LEN_VAR);
        let mut pure_length_preds = Vec::new();
        let mut row_length_preds = Vec::new();
        for expr in length_residual {
            let mut vars = HashSet::new();
            expr_vars(&expr, &mut vars);
            if vars.iter().all(|v| v == SYNTH_LEN_VAR) {
                pure_length_preds.push(expr);
            } else {
                row_length_preds.push(expr);
            }
        }

        // Compile endpoint-only conjuncts into `s != e` + `NodeBytecode` on
        // `shape.end` (ADR-0720) so hot fans skip per-node `Row` cloning and
        // tree `eval()`.
        let start_name = self.shape.start.variable.as_ref().map(|v| v.to_string());
        let end_name = self.shape.end.variable.as_ref().map(|v| v.to_string());
        let end_var = self.shape.end.variable.as_ref();
        let can_compile_end = end_var.is_some()
            && self.shape.end.properties.is_none()
            && self.shape.end.where_clause.is_none();
        let mut neq_start_end = false;
        let mut end_bc_exprs: Vec<&Expr> = Vec::new();
        let mut fallback_endpoint: Vec<Expr> = Vec::new();

        for expr in &self.filters.endpoint {
            if let (Some(sn), Some(en)) = (start_name.as_deref(), end_name.as_deref()) {
                if sn != en && is_var_neq(expr, sn, en) {
                    neq_start_end = true;
                    continue;
                }
            }
            if can_compile_end {
                if let Some(ev) = end_var {
                    if self.ctx.value_scope().sole_pattern_var(expr).as_ref() == Some(ev) {
                        end_bc_exprs.push(expr);
                        continue;
                    }
                }
            }
            fallback_endpoint.push(expr.clone());
        }

        let end_bc_owner = if !end_bc_exprs.is_empty() {
            if let Some(ev) = end_var {
                let mut grouped: BTreeMap<SmallName, Vec<&Expr>> = BTreeMap::new();
                grouped.insert(ev.clone(), end_bc_exprs.clone());
                match compile_node_in_scope(self.shape.end, &grouped, self.ctx.value_scope())
                    .and_then(|t| t.bytecode)
                {
                    Some(bc) => Some(bc),
                    None => {
                        fallback_endpoint.extend(end_bc_exprs.into_iter().cloned());
                        None
                    }
                }
            } else {
                None
            }
        } else {
            None
        };
        let end_bc = end_bc_owner
            .as_ref()
            .map(|code| code.prepare(self.ctx))
            .transpose()?;

        let mut filter = CountedFilter {
            needs_row,
            synth,
            pure_length_preds,
            pure_length_cache: Vec::new(),
            row_length_preds,
            neq_start_end,
            end_bc,
            fallback_endpoint,
        };

        let anchor = self.anchor()?;
        #[cfg(test)]
        super::anchor::note_anchor(anchor.arm());
        let overflowed = Cell::new(false);
        match anchor {
            Anchor::Pair { starts, ends } => {
                self.each_of(starts.ids(), |s| {
                    self.each_of(ends.ids(), |e| {
                        self.pair_partition_counted(s, e, &overflowed, &mut filter, on_partition)
                    })
                })?;
            }
            Anchor::Fan { origins, way, far } => {
                let mut fan = CountedFan {
                    overflowed: &overflowed,
                    filter: &mut filter,
                    on_partition,
                    memo: IdMap::default(),
                    charge: WorkspaceCharge::empty(),
                };
                self.fan_origins_with(&origins, way, far.as_ref(), &mut fan)?;
            }
            Anchor::Loop { starts } => {
                self.each_of(&starts, |s| {
                    self.self_partition_counted(s, &overflowed, &mut filter, on_partition)
                })?;
            }
        }
        if overflowed.get() {
            Ok(CountedOutcome::Declined)
        } else {
            Ok(CountedOutcome::Taken)
        }
    }

    fn pair_partition_counted(
        &self,
        s: NodeId,
        e: NodeId,
        overflowed: &Cell<bool>,
        filter: &mut CountedFilter<'_>,
        on_partition: PartitionCallback<'_>,
    ) -> Result<()> {
        let Some(srow) = self.bind_start(s)? else {
            return Ok(());
        };
        let source = if s == e {
            CountSource::SelfPair
        } else {
            CountSource::Pair
        };
        self.partition_counted(s, e, &srow, source, overflowed, filter, on_partition)
    }

    fn self_partition_counted(
        &self,
        s: NodeId,
        overflowed: &Cell<bool>,
        filter: &mut CountedFilter<'_>,
        on_partition: PartitionCallback<'_>,
    ) -> Result<()> {
        let Some(srow) = self.bind_start(s)? else {
            return Ok(());
        };
        self.partition_counted(
            s,
            s,
            &srow,
            CountSource::SelfPair,
            overflowed,
            filter,
            on_partition,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn partition_counted(
        &self,
        s: NodeId,
        e: NodeId,
        srow: &Row,
        source: CountSource<'_>,
        overflowed: &Cell<bool>,
        filter: &mut CountedFilter<'_>,
        on_partition: PartitionCallback<'_>,
    ) -> Result<()> {
        if filter.neq_start_end && s == e {
            return Ok(());
        }
        if !self.node_ok(e, self.shape.end, srow)? {
            return Ok(());
        }
        if self.common_end_dropped(s, e, srow)? {
            return Ok(());
        }
        match self.arm {
            PartitionArm::Filtered => Err(Error::internal(
                "filtered shortest-path route reached trail-free counted partition",
            )),
            PartitionArm::Plain | PartitionArm::Counted(Keep::Paths(1)) => {
                self.plain_partition_counted(s, e, srow, source, overflowed, filter, on_partition)
            }
            PartitionArm::Counted(keep) => {
                self.select_k_counted(s, e, srow, keep, overflowed, filter, on_partition)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn plain_partition_counted(
        &self,
        s: NodeId,
        e: NodeId,
        srow: &Row,
        source: CountSource<'_>,
        overflowed: &Cell<bool>,
        filter: &mut CountedFilter<'_>,
        on_partition: PartitionCallback<'_>,
    ) -> Result<()> {
        if s == e && self.search.min == 0 {
            return self.emit_counted(s, e, srow, 0, 1, filter, on_partition);
        }
        if !self.qpp_endpoints_admitted(s, e)? {
            return Ok(());
        }
        let outcome = if s == e {
            self.search.closed_count(s)?
        } else {
            match source {
                CountSource::Pair => {
                    if self.caches.reach.unreachable(&self.search, s, e)? {
                        CountOutcome::None
                    } else {
                        self.search.pair_count(s, e)?
                    }
                }
                CountSource::Layer {
                    layer,
                    far,
                    memo,
                    charge,
                } => layer.count_and_depth(self.ctx.graph, far, memo, charge)?,
                CountSource::Swept { depth } => {
                    if !self.search.all {
                        CountOutcome::Some(ShortestCount { depth, count: 1 })
                    } else {
                        Search {
                            max: depth,
                            ..self.search.clone()
                        }
                        .all_shortest_count(s, e)?
                    }
                }
                CountSource::SelfPair => {
                    return Err(Error::internal(
                        "a non-self counted partition has no count source",
                    ));
                }
            }
        };
        match outcome {
            CountOutcome::None => Ok(()),
            CountOutcome::Some(ShortestCount { depth, count }) => {
                self.emit_counted(s, e, srow, depth, count, filter, on_partition)
            }
            CountOutcome::Overflow => {
                overflowed.set(true);
                self.halt.set(true);
                Ok(())
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn select_k_counted(
        &self,
        s: NodeId,
        e: NodeId,
        srow: &Row,
        keep: Keep,
        overflowed: &Cell<bool>,
        filter: &mut CountedFilter<'_>,
        on_partition: PartitionCallback<'_>,
    ) -> Result<()> {
        super::ladder::sweep_classes(self, (s, e), keep, |length, budget, walk| {
            let Some(class_count) = count_class(walk, length, budget)? else {
                overflowed.set(true);
                self.halt.set(true);
                return Ok(super::ladder::ClassStep::Stop);
            };
            self.emit_counted(s, e, srow, length, class_count, filter, on_partition)?;
            Ok(super::ladder::ClassStep::Tally(class_count))
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_counted(
        &self,
        s: NodeId,
        e: NodeId,
        srow: &Row,
        depth: u32,
        count: u128,
        filter: &mut CountedFilter<'_>,
        on_partition: PartitionCallback<'_>,
    ) -> Result<()> {
        if count == 0 || self.halted() {
            return Ok(());
        }
        self.ctx.graph.cancel_tick()?;
        if !filter.pure_length_ok(self.ctx, depth)? {
            return Ok(());
        }
        if filter.neq_start_end && s == e {
            return Ok(());
        }
        if let Some(bc) = filter.end_bc.as_mut() {
            let mut mask = SelectionMask::all_set(1);
            bc.eval_batch(self.ctx, &[e], &mut mask)?;
            if !mask.is_set(0) {
                return Ok(());
            }
        }
        if !filter.needs_row
            && filter.fallback_endpoint.is_empty()
            && filter.row_length_preds.is_empty()
        {
            let stop = on_partition(srow, depth, count)?;
            self.note_emitted();
            if stop {
                self.halt.set(true);
            }
            return Ok(());
        }
        let mut row = srow.clone();
        if !gpm_bind_node(self.ctx.graph, self.shape.end, e, &mut row) {
            return Ok(());
        }
        if !filter.fallback_endpoint.is_empty() {
            let residual = Residual::complete(&filter.fallback_endpoint, self.filters.scope);
            if !residual_ok(self.ctx.graph, &row, self.ctx.params, &residual)? {
                return Ok(());
            }
        }
        if !filter.row_length_preds.is_empty() {
            row.insert(filter.synth.to_string(), Value::Int(i64::from(depth)));
            let refs: Vec<&Expr> = filter.row_length_preds.iter().collect();
            if !conjuncts_hold(self.ctx.graph, &row, &refs, self.ctx.params)? {
                return Ok(());
            }
        }
        let stop = on_partition(&row, depth, count)?;
        self.note_emitted();
        if stop {
            self.halt.set(true);
        }
        Ok(())
    }
}

/// Count trails in one length class under `budget` (`None` = count all trails
/// in the class, returning `Ok(None)` on `u128` overflow; `Some(remaining)` =
/// stop once `remaining` trails are counted).
fn count_class(
    walk: &mut crate::shortest::class_walk::ClassWalk<'_, '_>,
    length: u32,
    budget: Option<usize>,
) -> Result<Option<u128>> {
    match budget {
        None => {
            let mut count: Option<u128> = Some(0);
            walk.each_trail(length, |_, _| {
                count = count.and_then(|c| c.checked_add(1));
                Ok(count.is_none())
            })?;
            Ok(count)
        }
        Some(remaining) => {
            let mut count = 0usize;
            walk.each_trail(length, |_, _| {
                count += 1;
                Ok(count >= remaining)
            })?;
            Ok(Some(count as u128))
        }
    }
}
