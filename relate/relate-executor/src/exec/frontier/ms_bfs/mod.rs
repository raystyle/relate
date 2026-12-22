//! Multi-Source Bit-Parallel BFS (`MS-BFS`, 64-lane `u64` frontiers) for
//! flat 1-state `FrontierNfa` traversals.
//!
//! When a flat 1-state NFA (`min_hops <= 1`, no epsilon edges, no state guards,
//! no transition predicates) runs over multiple seeds, scanning shared
//! adjacency lists once per active node across up to [`LANES`] (64) concurrent
//! sources amortizes graph reads by up to 64x compared to per-seed BFS.
//!
//! Memory is strictly charged via [`WorkspaceCharge::retain_with`] ahead of
//! allocation, and dense tables are reset in O(touched) between chunks so
//! sparse multi-chunk runs never re-zero untouched slots.

mod distinct_fold;
mod exists;

pub(crate) use exists::has_batch_exists_conjunct;

use std::collections::{HashMap, VecDeque};
use std::mem::size_of;
use std::ops::ControlFlow;

use relate_core::tokens::WorkspaceCharge;
use relate_core::{Error, NodeId, RelId, Result};
use relate_ir::Direction;

use crate::ctx::ExecCtx;
use crate::metrics::FrontierCounters;
use crate::overlay::ExecGraph;
use crate::store::RelTypes;

use super::frontier::{walk_budget_exceeded, FRONTIER_WALK_BUDGET};
use super::frontier_match::{BoundaryPair, FrontierContract};
use super::frontier_run::record_run;
use super::frontier_tables::arms;
use super::nfa::SelfArrivals;

pub(crate) use distinct_fold::try_fold_ms_bfs_distinct;
pub(crate) use exists::{
    prepare_batch_exists, try_filter_rows_exists_batch, try_match_exists_batch, BatchExistsOutcome,
};

/// Concurrent source lanes carried in one `u64` bitmask word.
pub(crate) const LANES: usize = 64;

/// Maximum node-id span tabled by dense per-node `u64` arrays.
const MAX_SPAN: usize = 1 << 23;

/// Bytes charged per node-id slot: `visited`, `frontier`, `next` (3 × 8 = 24),
/// plus `frontier_nodes`, `next_nodes`, `touched` with `Vec` doubling headroom
/// (3 × 16 = 48).
const BYTES_PER_ID: u64 = 72;

#[cfg(test)]
thread_local! {
    static MS_BFS_DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static MS_BFS_ENGAGED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Test helper: run `f` with MS-BFS disabled so differential tests compare
/// bit-parallel multi-source BFS directly against per-seed `frontier::run`.
#[cfg(test)]
pub(crate) fn with_ms_bfs_disabled<R>(f: impl FnOnce() -> R) -> R {
    crate::exec::test_support::with_flag_disabled(&MS_BFS_DISABLED, f)
}

/// Test helper: drain and return the MS-BFS engagement counter.
#[cfg(test)]
pub(crate) fn take_ms_bfs_engagements() -> u32 {
    MS_BFS_ENGAGED.with(|c| c.replace(0))
}

#[cfg(test)]
fn ms_bfs_disabled() -> bool {
    MS_BFS_DISABLED.with(std::cell::Cell::get)
}

/// Whether MS-BFS is stood down by a test hook.
pub(crate) fn ms_bfs_stood_down() -> bool {
    #[cfg(test)]
    return ms_bfs_disabled();
    #[cfg(not(test))]
    false
}

#[cfg(test)]
pub(super) fn record_engagement() {
    MS_BFS_ENGAGED.with(|c| c.set(c.get().saturating_add(1)));
}

/// Whether `graph`'s node-id span fits inside the dense MS-BFS table ceiling
/// and table budget (and MS-BFS is not disabled in tests).
pub(super) fn span_fits(graph: &ExecGraph<'_>) -> bool {
    #[cfg(test)]
    if ms_bfs_disabled() {
        return false;
    }
    usize::try_from(graph.node_id_bound()).is_ok_and(|span| {
        span <= MAX_SPAN
            && super::frontier_tables::within_table_budget(
                span.saturating_mul(BYTES_PER_ID as usize),
            )
    })
}

/// Whether `contract` over `graph` is eligible for 64-lane bit-parallel MS-BFS:
/// - flat 1-state self-loop NFA with no epsilon edges, no state guards, and no
///   transition predicates;
/// - `min_hops <= 1` (guarantees exact trail semantics on first arrival without
///   re-arrival search);
/// - node-id span within [`MAX_SPAN`] and table budget.
pub(crate) fn eligible(contract: &FrontierContract<'_>, graph: &ExecGraph<'_>) -> bool {
    if !span_fits(graph) {
        return false;
    }
    let nfa = &contract.nfa;
    if nfa.states != 1
        || nfa.start != 0
        || nfa.min_hops > 1
        || !nfa.epsilons.is_empty()
        || !nfa.state_guards.iter().all(Vec::is_empty)
        || !nfa.predicates.iter().all(Option::is_none)
        || nfa.transitions.len() != 1
    {
        return false;
    }
    let t = &nfa.transitions[0];
    t.from == 0 && t.to == 0 && t.accepts && nfa.accepting.first().copied().unwrap_or(false)
}

/// Reusable, memory-charged dense arrays and sparse active-node lists for
/// 64-lane MS-BFS chunks.
pub(crate) struct MsBfsWorkspace {
    _charge: WorkspaceCharge,
    span: usize,
    visited: Vec<u64>,
    frontier: Vec<u64>,
    next: Vec<u64>,
    frontier_nodes: Vec<NodeId>,
    next_nodes: Vec<NodeId>,
    touched: Vec<NodeId>,
}

impl MsBfsWorkspace {
    /// Byte footprint charged for one workspace of `span` node-id slots.
    pub(crate) fn estimated_bytes(span: usize) -> u64 {
        u64::try_from(span).map_or(u64::MAX, |n| n.saturating_mul(BYTES_PER_ID))
    }

    /// Allocate a charged workspace sized to `graph.node_id_bound()`.
    pub(crate) fn new(graph: &ExecGraph<'_>) -> Result<Self> {
        let span = slot_of(graph.node_id_bound())?;
        let charge = WorkspaceCharge::retain_with(|| Self::estimated_bytes(span))?;
        Ok(Self {
            _charge: charge,
            span,
            visited: vec![0u64; span],
            frontier: vec![0u64; span],
            next: vec![0u64; span],
            frontier_nodes: Vec::new(),
            next_nodes: Vec::new(),
            touched: Vec::new(),
        })
    }

    /// Reset all touched slots in O(touched) between 64-lane chunks.
    fn reset(&mut self) {
        for id in self.touched.drain(..) {
            self.visited[id as usize] = 0;
        }
        for id in self.frontier_nodes.drain(..) {
            self.frontier[id as usize] = 0;
        }
        for id in self.next_nodes.drain(..) {
            self.next[id as usize] = 0;
        }
    }
}

/// One 64-lane chunk's deduplicated seeds and the reverse mapping from each
/// lane to its original indices in the caller's slice.
pub(super) struct ChunkLanes {
    pub(super) unique: Vec<NodeId>,
    /// Parallel to `unique`: original indices in the caller's slice sharing
    /// each unique seed.
    pub(super) members: Vec<Vec<usize>>,
}

impl ChunkLanes {
    pub(super) fn new() -> Self {
        Self {
            unique: Vec::with_capacity(LANES),
            members: Vec::with_capacity(LANES),
        }
    }

    pub(super) fn clear(&mut self) {
        self.unique.clear();
        self.members.clear();
    }

    /// Insert `(orig_idx, seed)` into the chunk, deduplicating identical seed
    /// `NodeId`s. Returns `false` if the chunk already holds [`LANES`] distinct
    /// seeds and `seed` is not among them.
    pub(super) fn try_push(&mut self, orig_idx: usize, seed: NodeId) -> bool {
        if let Some(lane) = self.unique.iter().position(|&s| s == seed) {
            self.members[lane].push(orig_idx);
            return true;
        }
        if self.unique.len() == LANES {
            return false;
        }
        self.unique.push(seed);
        self.members.push(vec![orig_idx]);
        true
    }
}

/// Core 64-lane level-synchronous sweep over `unique_seeds` (1..=64 distinct
/// live node ids).
///
/// Calls `on_arrival(node, arrived_lanes, &mut active)` for every `(node, lanes)`
/// arriving at a valid depth in `[min_hops, max_hops]`. The callback may retire
/// lanes by clearing bits in `active`, or return `ControlFlow::Break(())` to
/// halt the chunk early.
#[allow(clippy::too_many_arguments)]
pub(super) fn sweep_chunk(
    ws: &mut MsBfsWorkspace,
    view: &ExecGraph<'_>,
    contract: &FrontierContract<'_>,
    types: &RelTypes,
    unique_seeds: &[NodeId],
    mut wants_undirected_self: impl FnMut(NodeId) -> Result<bool>,
    mut on_arrival: impl FnMut(NodeId, u64, &mut u64) -> Result<ControlFlow<()>>,
) -> Result<ControlFlow<()>> {
    debug_assert!(!unique_seeds.is_empty() && unique_seeds.len() <= LANES);
    ws.reset();

    let nfa = &contract.nfa;
    let direction = nfa.transitions[0].direction;
    let min_hops = nfa.min_hops;
    let max_level = nfa.max_hops.unwrap_or(u32::MAX);

    let mut active: u64 = if unique_seeds.len() == LANES {
        u64::MAX
    } else {
        (1u64 << unique_seeds.len()) - 1
    };

    let self_arrivals = nfa.self_arrivals(contract.pool);
    let track_self_on_arrival = self_arrivals == SelfArrivals::Emitted;
    let seed_count = unique_seeds.len();

    for (lane, &seed) in unique_seeds.iter().enumerate() {
        let idx = slot_in(seed, ws.span)?;
        let bit = 1u64 << lane;
        ws.visited[idx] = bit;
        ws.touched.push(seed);
        ws.frontier[idx] = bit;
        ws.frontier_nodes.push(seed);
    }
    let self_lookup = track_self_on_arrival.then(|| SeedLookup::from_seeds(unique_seeds));

    let mut edge_visits = 0u64;
    let mut cells = seed_count as u64;
    let mut endpoints = 0u64;
    let mut depth = 0u32;
    let mut halted = false;

    // Depth-0 arrival when `min_hops == 0`.
    if min_hops == 0 {
        for (lane, &seed) in unique_seeds.iter().enumerate() {
            let bit = 1u64 << lane;
            if (active & bit) == 0 {
                continue;
            }
            endpoints += 1;
            if on_arrival(seed, bit, &mut active)?.is_break() || active == 0 {
                halted = true;
                break;
            }
        }
    }

    let mut reached_self = 0u64;

    while !halted && active != 0 && !ws.frontier_nodes.is_empty() && depth < max_level {
        if edge_visits > FRONTIER_WALK_BUDGET {
            return Err(walk_budget_exceeded());
        }
        view.cancel_tick()?;
        depth += 1;

        for i in 0..ws.frontier_nodes.len() {
            let u = ws.frontier_nodes[i];
            let u_idx = u as usize;
            let u_lanes = ws.frontier[u_idx] & active;
            ws.frontier[u_idx] = 0;
            if u_lanes == 0 || halted {
                continue;
            }
            if edge_visits > FRONTIER_WALK_BUDGET {
                return Err(walk_budget_exceeded());
            }
            view.cancel_tick()?;

            view.try_for_each_hop_resolved::<Error>(u, direction, types, |_rid, v| {
                edge_visits += 1;
                if edge_visits > FRONTIER_WALK_BUDGET {
                    return Err(walk_budget_exceeded());
                }
                if halted {
                    return Ok(());
                }
                let live_lanes = u_lanes & active;
                if live_lanes == 0 {
                    return Ok(());
                }
                let v_idx = slot_in(v, ws.span)?;
                let prev_visited = ws.visited[v_idx];
                let mut emit_lanes = live_lanes & !prev_visited;
                if emit_lanes != 0 {
                    if prev_visited == 0 {
                        ws.touched.push(v);
                    }
                    ws.visited[v_idx] = prev_visited | emit_lanes;
                    if ws.next[v_idx] == 0 {
                        ws.next_nodes.push(v);
                    }
                    ws.next[v_idx] |= emit_lanes;
                    cells += u64::from(emit_lanes.count_ones());
                }
                if let Some(ref lookup) = self_lookup {
                    let bit = lookup.self_bit(v);
                    if bit != 0 && (live_lanes & bit) != 0 && (reached_self & bit) == 0 {
                        reached_self |= bit;
                        emit_lanes |= bit;
                    }
                }
                if emit_lanes != 0 {
                    endpoints += u64::from(emit_lanes.count_ones());
                    if on_arrival(v, emit_lanes, &mut active)?.is_break() || active == 0 {
                        halted = true;
                    }
                }
                Ok(())
            })?;
        }
        ws.frontier_nodes.clear();
        if halted || active == 0 {
            break;
        }
        std::mem::swap(&mut ws.frontier, &mut ws.next);
        std::mem::swap(&mut ws.frontier_nodes, &mut ws.next_nodes);
    }

    // The undirected trail case (`SelfArrivals::UndirectedCycle`'s own
    // doc): the sweep's tail pass proves each surviving seed's cycle.
    if !halted && active != 0 && self_arrivals == SelfArrivals::UndirectedCycle {
        for (lane, &seed) in unique_seeds.iter().enumerate() {
            let bit = 1u64 << lane;
            if (active & bit) == 0 {
                continue;
            }
            if !wants_undirected_self(seed)? {
                continue;
            }
            if has_undirected_cycle_from(view, seed, types, max_level, &mut edge_visits)? {
                endpoints += 1;
                if on_arrival(seed, bit, &mut active)?.is_break() || active == 0 {
                    halted = true;
                    break;
                }
            }
        }
    }

    record_run(FrontierCounters {
        edge_visits,
        levels: u64::from(depth) + 1,
        endpoints,
        cells,
        ..Default::default()
    });

    Ok(if halted {
        ControlFlow::Break(())
    } else {
        ControlFlow::Continue(())
    })
}

/// Exact undirected trail-cycle test through `seed` with length in `1..=max_hops`.
///
/// Charges its sparse `info` map and `queue` growth against the statement's
/// expression memory budget (ADR-0463).
fn has_undirected_cycle_from(
    view: &ExecGraph<'_>,
    seed: NodeId,
    types: &RelTypes,
    max_hops: u32,
    edge_visits: &mut u64,
) -> Result<bool> {
    if max_hops == 0 {
        return Ok(false);
    }
    const INFO_ENTRY_BYTES: u64 = (size_of::<(NodeId, (RelId, u32))>() + 16) as u64;
    const QUEUE_ENTRY_BYTES: u64 = size_of::<NodeId>() as u64;

    let mut retained = view.retain_bytes(0)?;
    let mut found = false;
    // Map node -> (first_hop_rel_id, dist_from_seed).
    let mut info: HashMap<NodeId, (RelId, u32)> = HashMap::new();
    let mut queue: VecDeque<NodeId> = VecDeque::new();

    view.try_for_each_hop_resolved::<Error>(seed, Direction::Both, types, |rid, v| {
        *edge_visits += 1;
        if *edge_visits > FRONTIER_WALK_BUDGET {
            return Err(walk_budget_exceeded());
        }
        if found {
            return Ok(());
        }
        if v == seed {
            found = true;
            return Ok(());
        }
        if max_hops >= 2 {
            match info.get(&v) {
                Some(&(prev_rid, _)) if prev_rid != rid => {
                    found = true;
                }
                None => {
                    retained.add_bytes(view, INFO_ENTRY_BYTES + QUEUE_ENTRY_BYTES)?;
                    info.insert(v, (rid, 1));
                    queue.push_back(v);
                }
                _ => {}
            }
        }
        Ok(())
    })?;
    if found || max_hops <= 2 {
        return Ok(found);
    }

    // Only expand nodes with `dist <= (max_hops - 1) / 2`: any shortest cycle
    // of length `L <= max_hops` has an edge `(u, v)` connecting two distinct
    // branches with `dist[u] + dist[v] + 1 <= L`.
    let expand_limit = (max_hops - 1) / 2;
    while let Some(u) = queue.pop_front() {
        if *edge_visits > FRONTIER_WALK_BUDGET {
            return Err(walk_budget_exceeded());
        }
        view.cancel_tick()?;
        let (u_branch, u_dist) = info[&u];
        if u_dist > expand_limit {
            continue;
        }
        view.try_for_each_hop_resolved::<Error>(u, Direction::Both, types, |_rid, v| {
            *edge_visits += 1;
            if *edge_visits > FRONTIER_WALK_BUDGET {
                return Err(walk_budget_exceeded());
            }
            if found || v == seed {
                return Ok(());
            }
            if let Some(&(v_branch, v_dist)) = info.get(&v) {
                if v_branch != u_branch
                    && u_dist.saturating_add(v_dist).saturating_add(1) <= max_hops
                {
                    found = true;
                }
            } else {
                let next_dist = u_dist + 1;
                let extra = if next_dist <= expand_limit {
                    INFO_ENTRY_BYTES + QUEUE_ENTRY_BYTES
                } else {
                    INFO_ENTRY_BYTES
                };
                retained.add_bytes(view, extra)?;
                info.insert(v, (u_branch, next_dist));
                if next_dist <= expand_limit {
                    queue.push_back(v);
                }
            }
            Ok(())
        })?;
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Stream `(seed_idx, endpoint)` pairs for a slice of seeds in 64-lane chunks,
/// deduplicating identical seed `NodeId`s within each chunk.
///
/// The caller's `on_endpoint` callback applies target admission (`Memoized`)
/// and `BoundaryPair::admits`, and may return `ControlFlow::Break(())` for
/// early exit (`LIMIT` or `EXISTS`).
pub(crate) fn run_endpoints_batch(
    ctx: ExecCtx<'_>,
    contract: &FrontierContract<'_>,
    ws: &mut MsBfsWorkspace,
    seeds: &[NodeId],
    mut on_endpoint: impl FnMut(usize, NodeId) -> Result<ControlFlow<()>>,
) -> Result<ControlFlow<()>> {
    if seeds.is_empty() {
        return Ok(ControlFlow::Continue(()));
    }
    #[cfg(test)]
    record_engagement();

    let resolved = arms(ctx.graph, &contract.nfa);
    let types = &resolved[0][0].types;
    let check_self_pair = contract.consumer.pair() == BoundaryPair::Unconstrained;

    let mut chunk = ChunkLanes::new();
    let mut pos = 0usize;
    while pos < seeds.len() {
        chunk.clear();
        while pos < seeds.len() && chunk.try_push(pos, seeds[pos]) {
            pos += 1;
        }
        let flow = sweep_chunk(
            ws,
            ctx.graph,
            contract,
            types,
            &chunk.unique,
            |_seed| Ok(check_self_pair),
            |endpoint, arrived_lanes, _active| {
                let mut bits = arrived_lanes;
                while bits != 0 {
                    let lane = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    for &seed_idx in &chunk.members[lane] {
                        if on_endpoint(seed_idx, endpoint)?.is_break() {
                            return Ok(ControlFlow::Break(()));
                        }
                    }
                }
                Ok(ControlFlow::Continue(()))
            },
        )?;
        if flow.is_break() {
            return Ok(ControlFlow::Break(()));
        }
    }
    Ok(ControlFlow::Continue(()))
}

/// Stack-allocated bloom + sorted lookup mapping a chunk's unique seed node
/// ids back to their lane bit (`1u64 << lane`) in O(1) fast-path / O(log 64).
pub(super) struct SeedLookup {
    bloom: u64,
    len: usize,
    entries: [(NodeId, u8); LANES],
}

impl SeedLookup {
    pub(super) fn from_seeds(seeds: &[NodeId]) -> Self {
        let mut bloom = 0u64;
        let mut entries = [(0 as NodeId, 0u8); LANES];
        let len = seeds.len();
        for (lane, &seed) in seeds.iter().enumerate() {
            bloom |= 1u64 << (seed as u64 & 63);
            entries[lane] = (seed, lane as u8);
        }
        entries[..len].sort_unstable_by_key(|&(id, _)| id);
        Self {
            bloom,
            len,
            entries,
        }
    }

    /// Return the lane bit (`1u64 << lane`) if `node` is one of the chunk's
    /// seeds, or `0` otherwise.
    #[inline]
    pub(super) fn self_bit(&self, node: NodeId) -> u64 {
        if (self.bloom & (1u64 << (node as u64 & 63))) == 0 {
            return 0;
        }
        let slice = &self.entries[..self.len];
        match slice.binary_search_by_key(&node, |&(id, _)| id) {
            Ok(pos) => 1u64 << slice[pos].1,
            Err(_) => 0,
        }
    }
}

/// Convert a non-negative engine `NodeId` to a table slot index.
fn slot_of(id: NodeId) -> Result<usize> {
    usize::try_from(id).map_err(|_| Error::internal("ms-bfs: negative node id"))
}

/// Validate `id` against `span` and return its slot index.
fn slot_in(id: NodeId, span: usize) -> Result<usize> {
    match slot_of(id)? {
        at if at < span => Ok(at),
        _ => Err(Error::internal("ms-bfs: node id past the view's id bound")),
    }
}
