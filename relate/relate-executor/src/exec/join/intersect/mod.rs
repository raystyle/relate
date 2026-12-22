//! Composable Worst-Case Optimal Join (WCOJ) multi-way sorted CSR `Intersect`
//! operator for cyclic fixed-length patterns (ADR-0749).
//!
//! When closing a vertex with `k >= 2` already-bound neighbors, lazily loads
//! and caches `(peer, rid)` sorted adjacency slices via [`CsrCache`], orders
//! the `k` lists by degree ascending, and streams galloping intersection from
//! the smallest list at every level. Handles parallel edges, self-loops,
//! `DifferentRelationships` vs `RepeatableElements`, `NodeBytecode` filters,
//! write overlays, counting mode (`count(*)` / `count(v)` without row
//! allocation), and push-streaming row emission (`MatchTail`, `MatchCap`,
//! `RowFold`).

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;

use relate_core::{NodeId, RelId, Result};
use relate_ir::{Direction, PathPattern};

use crate::ctx::ExecCtx;
use crate::eval::bytecode::PreparedBytecode;
use crate::exec::pattern_policies::MatchTail;
use crate::exec::pushdown::{residual_ok, MatchCap, Residual};
use crate::graph::{AdjReadGuards, MorselReadGuards, PeerHop, RelReadGuard};
use crate::pattern_walk::{bind_node_stub, bind_rel_stub, node_candidates};
use crate::row::Row;
use crate::UsedSet;

use super::csr_intersect::{
    count_valid_rel_tuples, intersect_k_slices, peer_run, CsrCache, LoadedSlice,
};

#[cfg(test)]
thread_local! {
    pub(crate) static WCOJ_DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(crate) static WCOJ_ENGAGED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Test helper: run `f` with WCOJ intersect disabled, restoring the flag afterwards.
#[cfg(test)]
pub(crate) fn with_wcoj_disabled<R>(f: impl FnOnce() -> R) -> R {
    crate::exec::test_support::with_flag_disabled(&WCOJ_DISABLED, f)
}

/// Test helper: drain the WCOJ engagement counter.
#[cfg(test)]
pub(crate) fn take_wcoj_engagements() -> u32 {
    WCOJ_ENGAGED.with(|c| c.replace(0))
}

pub(crate) fn wcoj_disabled() -> bool {
    #[cfg(test)]
    {
        WCOJ_DISABLED.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        false
    }
}

pub(super) fn note_wcoj_engaged() {
    #[cfg(test)]
    WCOJ_ENGAGED.with(|c| c.set(c.get() + 1));
}

mod compile;

pub(super) use compile::CompiledWcoj;

pub(super) enum WcojSink<'a, 'c, 'cap> {
    Count {
        total: &'c mut u128,
    },
    /// Zero-hash-table per-root counting when the grouping key belongs to
    /// level 0: each root candidate accumulates into `current`, then emits
    /// `(cand, current)` once after its subtree finishes.
    PerRootCount {
        counts: &'c mut Vec<(NodeId, u128)>,
        current: u128,
    },
    /// Zero-`Row` per-node counting when the grouping key belongs to a deeper
    /// WCOJ level (`group_level > 0`).
    GroupedByLevel {
        group_level: usize,
        counts: &'c mut HashMap<NodeId, u128>,
    },
    Rows {
        entering: &'a Row,
        tail: MatchTail<'a>,
        cap: Option<&'c mut MatchCap<'cap>>,
        on_row: &'c mut dyn FnMut(Row) -> Result<ControlFlow<()>>,
    },
}

impl WcojSink<'_, '_, '_> {
    #[inline]
    fn is_counting(&self) -> bool {
        matches!(
            self,
            Self::Count { .. } | Self::PerRootCount { .. } | Self::GroupedByLevel { .. }
        )
    }
}

pub(super) struct WcojState<'a, 'p, 'c, 'cap> {
    pub(super) ctx: ExecCtx<'a>,
    pub(super) program: &'p CompiledWcoj<'a>,
    pub(super) prepared_bytecodes: Vec<Option<PreparedBytecode<'p>>>,
    pub(super) cache: CsrCache,
    pub(super) seen_scratch: UsedSet,
    pub(super) bound_nodes: Vec<NodeId>,
    pub(super) bound_rels: Vec<RelId>,
    pub(super) used_rels: Vec<(u16, RelId)>,
    pub(super) residual_scope: HashSet<String>,
    pub(super) sink: WcojSink<'a, 'c, 'cap>,
}

/// Read-access mode for one WCOJ chunk traversal.
///
/// `Guarded` is only constructible via [`WcojReadAccess::for_chunk`], which
/// checks both `program.is_label_only()` (no bytecode or residual store locks)
/// and `graph.has_no_pending_writes()` once at chunk entry.
pub(super) enum WcojReadAccess<'g> {
    Guarded(MorselReadGuards<'g>),
    Owned,
}

impl<'g> WcojReadAccess<'g> {
    pub(super) fn for_chunk(
        graph: &'g crate::overlay::ExecGraph<'_>,
        program: &CompiledWcoj<'_>,
    ) -> Self {
        if program.can_use_morsel_guards()
            && graph.has_no_pending_writes()
            && (!program.has_cross_prop_preds()
                || graph.base().serving_store(graph.snapshot_ts()).is_none())
        {
            Self::Guarded(graph.base().morsel_read_guards())
        } else {
            Self::Owned
        }
    }
}

impl WcojState<'_, '_, '_, '_> {
    pub(super) fn run(&mut self, patterns: &[&PathPattern]) -> Result<()> {
        let (pi, ni) = self.program.start_occ;
        let seed = self.ctx.scope_seed();
        let candidates = node_candidates(
            self.ctx.graph,
            &patterns[pi].nodes[ni],
            seed,
            self.ctx.params,
            &self.program.all_conjuncts,
        )?;
        self.run_chunk(&candidates, WcojReadAccess::Owned)
    }

    pub(super) fn run_chunk(
        &mut self,
        candidates: &[NodeId],
        access: WcojReadAccess<'_>,
    ) -> Result<()> {
        let mut walk = WcojWalk {
            state: self,
            access,
        };
        walk.run_candidates(candidates)
    }
}

struct WcojWalk<'s, 'a, 'p, 'c, 'cap, 'g> {
    state: &'s mut WcojState<'a, 'p, 'c, 'cap>,
    access: WcojReadAccess<'g>,
}

impl WcojWalk<'_, '_, '_, '_, '_, '_> {
    #[inline]
    fn admit(&mut self, level: usize, cand: NodeId, ts: u64) -> Result<bool> {
        match &self.access {
            WcojReadAccess::Guarded(g) => {
                let spec = &self.state.program.levels[level];
                if !spec.filter.admits_labels_with_guard(&g.nodes, ts, cand) {
                    return Ok(false);
                }
                if !spec.cross_preds.is_empty() {
                    let cancel = self.state.ctx.graph.cancel_token();
                    for pred in &spec.cross_preds {
                        let outer_id = self.state.bound_nodes[pred.slot_a];
                        if !pred.admits_guarded(cancel, &g.nodes, ts, outer_id, cand)? {
                            return Ok(false);
                        }
                    }
                }
                Ok(true)
            }
            WcojReadAccess::Owned => {
                let prepared = self
                    .state
                    .prepared_bytecodes
                    .get_mut(level)
                    .and_then(Option::as_mut);
                if !self.state.program.levels[level].filter.admits(
                    self.state.ctx,
                    prepared,
                    cand,
                )? {
                    return Ok(false);
                }
                let n_preds = self.state.program.levels[level].cross_preds.len();
                for pi in 0..n_preds {
                    let pred = &self.state.program.levels[level].cross_preds[pi];
                    let outer_id = self.state.bound_nodes[pred.slot_a];
                    if !pred.admits_owned(self.state.ctx.graph, outer_id, cand)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
        }
    }

    /// Resolve `(AdjReadGuards, RelReadGuard)` for CSR slice loading: reuse
    /// held chunk guards when in `Guarded` mode, else acquire short-lived base
    /// guards on clean read snapshots, else fall back to overlay reads (`None`).
    fn with_adj_rel_guards<R>(
        &mut self,
        f: impl FnOnce(
            &mut WcojState<'_, '_, '_, '_>,
            Option<(&AdjReadGuards<'_>, &RelReadGuard<'_>)>,
        ) -> R,
    ) -> R {
        match &self.access {
            WcojReadAccess::Guarded(g) => f(self.state, Some((&g.adj, &g.rels))),
            WcojReadAccess::Owned => {
                if self.state.ctx.graph.has_no_pending_writes() {
                    let base = self.state.ctx.graph.base();
                    let adj = base.adj_read_guards();
                    let rels = base.rels_read_guard();
                    f(self.state, Some((&adj, &rels)))
                } else {
                    f(self.state, None)
                }
            }
        }
    }

    fn run_candidates(&mut self, candidates: &[NodeId]) -> Result<()> {
        let ts = self.state.ctx.graph.snapshot_ts();
        for &cand in candidates {
            self.state.ctx.graph.cancel_tick()?;
            if !self.admit(0, cand, ts)? {
                continue;
            }
            self.state.bound_nodes[0] = cand;
            if let WcojSink::PerRootCount { current, .. } = &mut self.state.sink {
                *current = 0;
            }
            let flow = self.enter_with_self_loops(0, cand, &[])?;
            if let WcojSink::PerRootCount { counts, current } = &mut self.state.sink {
                if *current > 0 {
                    counts.push((cand, *current));
                }
            }
            if flow.is_break() {
                break;
            }
        }
        Ok(())
    }

    fn load_single_slice(
        &mut self,
        from_node: NodeId,
        dir: Direction,
        type_slot: u16,
    ) -> Result<LoadedSlice> {
        if let Some(hit) = self.state.cache.get_cached(from_node, dir, type_slot) {
            return Ok(hit);
        }
        self.with_adj_rel_guards(|state, guards| {
            let types = state.program.types.resolved(type_slot);
            match guards {
                Some((adj, rels)) => state.cache.load_with_guards(
                    state.ctx.graph,
                    adj,
                    rels,
                    from_node,
                    dir,
                    type_slot,
                    types,
                    &mut state.seen_scratch,
                ),
                None => state
                    .cache
                    .load(state.ctx.graph, from_node, dir, type_slot, types),
            }
        })
    }

    fn load_multi_slices(&mut self, level: usize) -> Result<Option<Vec<LoadedSlice>>> {
        self.with_adj_rel_guards(|state, guards| {
            let k = state.program.levels[level].back_edges.len();
            let mut load_order: Vec<(usize, usize)> = (0..k)
                .map(|bi| {
                    let be = &state.program.levels[level].back_edges[bi];
                    let from_node = state.bound_nodes[be.from_level];
                    let types = state.program.types.resolved(be.type_slot);
                    let approx = match guards {
                        Some((adj, _)) => adj.typed_adj_len(from_node, be.dir, types),
                        None => state
                            .ctx
                            .graph
                            .typed_adj_len_resolved(from_node, be.dir, types),
                    };
                    (approx, bi)
                })
                .collect();
            load_order.sort_unstable_by_key(|&(deg, _)| deg);

            let mut loaded: Vec<Option<LoadedSlice>> = (0..k).map(|_| None).collect();
            for &(_, bi) in &load_order {
                let be = &state.program.levels[level].back_edges[bi];
                let from_node = state.bound_nodes[be.from_level];
                let types = state.program.types.resolved(be.type_slot);
                let slice = match guards {
                    Some((adj, rels)) => state.cache.load_with_guards(
                        state.ctx.graph,
                        adj,
                        rels,
                        from_node,
                        be.dir,
                        be.type_slot,
                        types,
                        &mut state.seen_scratch,
                    )?,
                    None => {
                        state
                            .cache
                            .load(state.ctx.graph, from_node, be.dir, be.type_slot, types)?
                    }
                };
                if slice.is_empty() {
                    return Ok(None);
                }
                loaded[bi] = Some(slice);
            }
            Ok(Some(
                loaded.into_iter().map(|s| s.expect("loaded")).collect(),
            ))
        })
    }

    fn enter_with_self_loops(
        &mut self,
        level: usize,
        cand: NodeId,
        back_runs: &[&[PeerHop]],
    ) -> Result<ControlFlow<()>> {
        let n_self = self.state.program.levels[level].self_loops.len();
        if n_self == 0 {
            return self.assign_edges_and_descend(level, back_runs, &[]);
        }

        let mut loaded: Vec<LoadedSlice> = Vec::with_capacity(n_self);
        for si in 0..n_self {
            let sl = &self.state.program.levels[level].self_loops[si];
            let (dir, type_slot) = (sl.dir, sl.type_slot);
            let slice = self.load_single_slice(cand, dir, type_slot)?;
            if peer_run(slice.as_slice(), cand).is_empty() {
                return Ok(ControlFlow::Continue(()));
            }
            loaded.push(slice);
        }

        let sl_slices: Vec<&[PeerHop]> = loaded
            .iter()
            .map(|s| peer_run(s.as_slice(), cand))
            .collect();
        self.assign_edges_and_descend(level, back_runs, &sl_slices)
    }

    fn assign_edges_and_descend(
        &mut self,
        level: usize,
        back_runs: &[&[PeerHop]],
        self_runs: &[&[PeerHop]],
    ) -> Result<ControlFlow<()>> {
        let last_level = self.state.program.levels.len() - 1;
        if level == last_level
            && self.state.program.residual_conjuncts.is_empty()
            && self.state.sink.is_counting()
        {
            let mult = if self_runs.is_empty() {
                count_valid_rel_tuples(
                    back_runs,
                    &self.state.program.levels[level].run_groups,
                    &self.state.used_rels,
                )
            } else {
                let mut all_runs: Vec<&[PeerHop]> =
                    Vec::with_capacity(back_runs.len() + self_runs.len());
                all_runs.extend_from_slice(back_runs);
                all_runs.extend_from_slice(self_runs);
                count_valid_rel_tuples(
                    &all_runs,
                    &self.state.program.levels[level].run_groups,
                    &self.state.used_rels,
                )
            };
            if mult > 0 {
                match &mut self.state.sink {
                    WcojSink::Count { total } => {
                        **total = total.saturating_add(mult);
                    }
                    WcojSink::PerRootCount { current, .. } => {
                        *current = current.saturating_add(mult);
                    }
                    WcojSink::GroupedByLevel {
                        group_level,
                        counts,
                    } => {
                        let key_node = self.state.bound_nodes[*group_level];
                        let entry = counts.entry(key_node).or_insert(0);
                        *entry = entry.saturating_add(mult);
                    }
                    WcojSink::Rows { .. } => unreachable!("guarded by is_counting"),
                }
            }
            return Ok(ControlFlow::Continue(()));
        }

        if self_runs.is_empty() {
            return self.assign_edge_rec(level, 0, back_runs);
        }
        let mut all_runs: Vec<&[PeerHop]> = Vec::with_capacity(back_runs.len() + self_runs.len());
        all_runs.extend_from_slice(back_runs);
        all_runs.extend_from_slice(self_runs);

        self.assign_edge_rec(level, 0, &all_runs)
    }

    fn assign_edge_rec(
        &mut self,
        level: usize,
        idx: usize,
        all_runs: &[&[PeerHop]],
    ) -> Result<ControlFlow<()>> {
        if idx == all_runs.len() {
            let last_level = self.state.program.levels.len() - 1;
            return if level == last_level {
                debug_assert!(
                    matches!(self.access, WcojReadAccess::Owned),
                    "emit_leaf acquires store locks and must not run while holding MorselReadGuards"
                );
                self.state.emit_leaf()
            } else {
                self.descend_level(level + 1)
            };
        }

        let slot = self.state.program.levels[level].edge_slots[idx];
        let group = self.state.program.edge_groups[slot];
        for hop in all_runs[idx] {
            if let Some(g) = group {
                if self.state.used_rels.contains(&(g, hop.rid)) {
                    continue;
                }
                self.state.bound_rels[slot] = hop.rid;
                self.state.used_rels.push((g, hop.rid));
                let flow = self.assign_edge_rec(level, idx + 1, all_runs)?;
                self.state.used_rels.pop();
                if flow.is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            } else {
                self.state.bound_rels[slot] = hop.rid;
                let flow = self.assign_edge_rec(level, idx + 1, all_runs)?;
                if flow.is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    fn descend_level(&mut self, level: usize) -> Result<ControlFlow<()>> {
        let k = self.state.program.levels[level].back_edges.len();
        debug_assert!(k >= 1);
        let ts = self.state.ctx.graph.snapshot_ts();

        if k == 1 {
            let be = &self.state.program.levels[level].back_edges[0];
            let (from_node, dir, type_slot) =
                (self.state.bound_nodes[be.from_level], be.dir, be.type_slot);
            let loaded = self.load_single_slice(from_node, dir, type_slot)?;
            if loaded.is_empty() {
                return Ok(ControlFlow::Continue(()));
            }
            let slice = loaded.as_slice();
            let mut i = 0usize;
            while i < slice.len() {
                self.state.ctx.graph.cancel_tick()?;
                let cand = slice[i].peer;
                let mut end = i + 1;
                while end < slice.len() && slice[end].peer == cand {
                    end += 1;
                }
                let run = &slice[i..end];
                i = end;

                if !self.admit(level, cand, ts)? {
                    continue;
                }
                self.state.bound_nodes[level] = cand;
                if self.enter_with_self_loops(level, cand, &[run])?.is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
            return Ok(ControlFlow::Continue(()));
        }

        // k >= 2: order backward edges by approximate degree ascending before
        // loading so an empty neighbor short-circuits without loading hubs, then
        // stream multi-way sorted CSR galloping intersection directly.
        let Some(loaded) = self.load_multi_slices(level)? else {
            return Ok(ControlFlow::Continue(()));
        };
        let slices: Vec<&[PeerHop]> = loaded.iter().map(LoadedSlice::as_slice).collect();

        intersect_k_slices(&slices, |cand, runs| {
            self.state.ctx.graph.cancel_tick()?;
            if !self.admit(level, cand, ts)? {
                return Ok(ControlFlow::Continue(()));
            }
            self.state.bound_nodes[level] = cand;
            self.enter_with_self_loops(level, cand, runs)
        })
    }
}

impl WcojState<'_, '_, '_, '_> {
    fn build_bound_row(&self, base: Option<&Row>) -> Row {
        let mut row = base.cloned().unwrap_or_default();
        for (lvl, spec) in self.program.levels.iter().enumerate() {
            if let Some(var) = &spec.variable {
                row.insert(
                    var.to_string(),
                    bind_node_stub(self.ctx.graph, self.bound_nodes[lvl]),
                );
            }
        }
        for (slot, var) in self.program.edge_vars.iter().enumerate() {
            if let Some(var) = var {
                row.insert(
                    var.to_string(),
                    bind_rel_stub(self.ctx.graph, self.bound_rels[slot]),
                );
            }
        }
        row
    }

    fn emit_leaf(&mut self) -> Result<ControlFlow<()>> {
        let has_residual = !self.program.residual_conjuncts.is_empty();
        let row_opt = match &self.sink {
            WcojSink::Count { .. }
            | WcojSink::PerRootCount { .. }
            | WcojSink::GroupedByLevel { .. } => has_residual.then(|| self.build_bound_row(None)),
            WcojSink::Rows { entering, .. } => Some(self.build_bound_row(Some(entering))),
        };
        if has_residual {
            let row = row_opt.as_ref().expect("built when residual present");
            let residual =
                Residual::complete(&self.program.residual_conjuncts, &self.residual_scope);
            if !residual_ok(self.ctx.graph, row, self.ctx.params, &residual)? {
                return Ok(ControlFlow::Continue(()));
            }
        }
        match &mut self.sink {
            WcojSink::Count { total } => {
                **total = total.saturating_add(1);
                Ok(ControlFlow::Continue(()))
            }
            WcojSink::PerRootCount { current, .. } => {
                *current = current.saturating_add(1);
                Ok(ControlFlow::Continue(()))
            }
            WcojSink::GroupedByLevel {
                group_level,
                counts,
            } => {
                let key_node = self.bound_nodes[*group_level];
                let entry = counts.entry(key_node).or_insert(0);
                *entry = entry.saturating_add(1);
                Ok(ControlFlow::Continue(()))
            }
            WcojSink::Rows {
                tail, cap, on_row, ..
            } => {
                let row = row_opt.expect("built for rows sink");
                if let Some(finished) = tail.finish_row(self.ctx.graph, row, cap.as_deref_mut())? {
                    if on_row(finished)?.is_break() {
                        return Ok(ControlFlow::Break(()));
                    }
                }
                if tail.halted(cap.as_deref()) {
                    return Ok(ControlFlow::Break(()));
                }
                Ok(ControlFlow::Continue(()))
            }
        }
    }
}
