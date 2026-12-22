//! Composable multi-hop morsel pipeline (ADR-0727).
//!
//! Replaces bespoke `chain.rs` and `chain_count.rs` with a composable,
//! columnar morsel execution pipeline:
//!
//! `Scan → Filter(NodeBytecode::eval_batch) → (Expand / ExpandInto → Filter)* → Sink(Count / Rows / Exists)`
//!
//! This module holds the expansion stages and the runner; the terminal
//! sink contract, its rows/exists mode, and the chain entry live in
//! `morsel_pipeline_sink.rs`, the count folds in `morsel_pipeline_count.rs`.
//!
//! # Invariants
//! - **Bounded morsels (ADR-0555)**: Every stage processes morsels of at most
//!   [`BATCH_ROWS`] (= 1024) rows. Intermediate buffers never accumulate unbounded
//!   path vectors; peak execution memory stays `O(k * BATCH_ROWS)` regardless of total
//!   paths.
//! - **Memory accounting (ADR-0463)**: Reusable stage column buffers are charged via
//!   [`WorkspaceCharge`] before allocation.
//! - **Predicate reuse (ADR-0720, ADR-0726)**: Node predicates compile to flat
//!   [`NodeBytecode`], evaluated over morsel chunks via [`PreparedBytecode::eval_batch`]
//!   with fixed-capacity [`SelectionMask`].
//! - **Bound-both-ends expansion (ADR-0722)**: Cycles and repeated pattern variables
//!   expand via adaptive-degree [`ExpandInto`], probing the smaller-degree endpoint in
//!   `O(1)` before lineage or property validation, and running the target node filter.
//! - **Unconstrained hop count**: Arbitrary fixed hop count `k >= 1`, lifting legacy
//!   `MAX_CHAIN_HOPS = 4` limitations.

use std::ops::ControlFlow;

use relate_core::tokens::WorkspaceCharge;
use relate_core::{Error, NodeId, RelId, Result};
use relate_ir::Direction;

use crate::ctx::ExecCtx;
use crate::eval::bytecode::{SelectionMask, BATCH_ROWS};
use crate::exec::kernels::matcher::Chain;
use crate::exec::kernels::program::NodeTarget;
use crate::exec::morsel_cross_filter::StageCrossFilters;
use crate::exec::morsel_node_filter::PreparedNodeFilter;
use crate::exec::morsel_pipeline_sink::MorselSink;
use crate::exec::WalkTallies;
use crate::graph::AdjReadGuards;
use crate::pattern_walk::CandidateStream;
use crate::store::RelTypes;

/// One columnar morsel chunk with fixed primitive ID vectors.
#[derive(Clone, Debug)]
pub(crate) struct MorselChunk {
    /// Primitive NodeId columns for node slots `0..=k`.
    pub(crate) nodes: Vec<Vec<NodeId>>,
    /// Primitive RelId columns for rel slots `0..k`.
    pub(crate) rels: Vec<Vec<RelId>>,
    /// Optional per-row multiplicity weight propagated when head-hop folding
    /// is active (empty when unweighted).
    pub(crate) weights: Vec<u64>,
}

impl MorselChunk {
    /// Allocate a morsel chunk with capacity for `k` hops (k + 1 node slots, k rel slots).
    fn with_hops_mode(k: usize, weighted: bool) -> Self {
        let mut nodes = Vec::with_capacity(k + 1);
        for _ in 0..=k {
            nodes.push(Vec::with_capacity(BATCH_ROWS));
        }
        let mut rels = Vec::with_capacity(k);
        for _ in 0..k {
            rels.push(Vec::with_capacity(BATCH_ROWS));
        }
        let weights = if weighted {
            Vec::with_capacity(BATCH_ROWS)
        } else {
            Vec::new()
        };
        Self {
            nodes,
            rels,
            weights,
        }
    }

    /// Number of active rows in this chunk (derived from the first node column).
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.nodes[0].len()
    }

    #[inline]
    pub(crate) fn is_full(&self) -> bool {
        self.len() >= BATCH_ROWS
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Clear all columns without reallocating underlying capacity.
    pub(crate) fn clear(&mut self) {
        for col in &mut self.nodes {
            col.clear();
        }
        for col in &mut self.rels {
            col.clear();
        }
        self.weights.clear();
    }

    /// Push a tuple derived from `input` row `r`, extending it with rel `rid` and `arrival`.
    #[inline]
    pub(crate) fn push_step(
        &mut self,
        input: &MorselChunk,
        r: usize,
        j: usize,
        rid: RelId,
        arrival: NodeId,
    ) {
        for slot in 0..=j {
            self.nodes[slot].push(input.nodes[slot][r]);
        }
        self.nodes[j + 1].push(arrival);
        for slot in 0..j {
            self.rels[slot].push(input.rels[slot][r]);
        }
        self.rels[j].push(rid);
        if !input.weights.is_empty() {
            self.weights.push(input.weights[r]);
        }
    }

    /// Compact this chunk in place according to `mask`, retaining rows where bit is set.
    pub(crate) fn compact_with_mask(
        &mut self,
        mask: &SelectionMask,
        active_nodes: usize,
        active_rels: usize,
    ) {
        let weighted = !self.weights.is_empty();
        let mut write_idx = 0;
        let count = self.len();
        for read_idx in 0..count {
            if mask.is_set(read_idx) {
                if write_idx != read_idx {
                    for slot in 0..active_nodes {
                        self.nodes[slot][write_idx] = self.nodes[slot][read_idx];
                    }
                    for slot in 0..active_rels {
                        self.rels[slot][write_idx] = self.rels[slot][read_idx];
                    }
                    if weighted {
                        self.weights[write_idx] = self.weights[read_idx];
                    }
                }
                write_idx += 1;
            }
        }
        for slot in 0..active_nodes {
            self.nodes[slot].truncate(write_idx);
        }
        for slot in 0..active_rels {
            self.rels[slot].truncate(write_idx);
        }
        if weighted {
            self.weights.truncate(write_idx);
        }
    }
}

/// Whether relationship `rid` was already traversed in row `r`'s lineage up to hop `j`.
#[inline]
fn lineage_contains(chunk: &MorselChunk, r: usize, j: usize, rid: RelId) -> bool {
    (0..j).any(|slot| chunk.rels[slot][r] == rid)
}

/// One hop stage prepared for morsel traversal.
pub(super) struct PreparedHop<'a> {
    pub(super) types: RelTypes,
    pub(super) traverse: Direction,
    pub(super) expand_into: Option<usize>,
    both_seen: crate::UsedSet,
    pub(super) filter: PreparedNodeFilter<'a>,
    pub(super) pattern: &'a relate_ir::NodePattern,
}

/// Pipeline core state without chunks.
pub(super) struct PipelineCore<'a> {
    k: usize,
    pub(super) hops: Vec<PreparedHop<'a>>,
    pub(super) cross_filters: StageCrossFilters<'a>,
    tallies: WalkTallies,
}

impl<'a> PipelineCore<'a> {
    /// Record one candidate `(rid, peer)` step into `rest[0]` after checking
    /// `expected_peer` (for `ExpandInto`) and relationship-uniqueness lineage.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn push_hop_candidate(
        tallies: &WalkTallies,
        input: &MorselChunk,
        out: &mut MorselChunk,
        r: usize,
        j: usize,
        expected_peer: Option<(NodeId, NodeId)>,
        rid: RelId,
        peer: NodeId,
    ) -> bool {
        let arrival = match expected_peer {
            Some((want, target)) => {
                if peer != want {
                    return false;
                }
                target
            }
            None => peer,
        };
        if lineage_contains(input, r, j, rid) {
            return false;
        }
        tallies.walk();
        tallies.expansion_hop(j);
        out.push_step(input, r, j, rid, arrival);
        true
    }

    /// Resolve `(anchor, scan_dir, expected_peer, degree)` for one input row
    /// using the caller's degree lookup (guarded or re-locking).
    #[inline]
    fn resolve_row_hop(
        input: &MorselChunk,
        r: usize,
        j: usize,
        hop_dir: Direction,
        expand_into: Option<usize>,
        degree_of: impl Fn(NodeId, Direction) -> usize,
    ) -> (NodeId, Direction, Option<(NodeId, NodeId, bool)>, usize) {
        let from = input.nodes[j][r];
        if let Some(target_slot) = expand_into {
            let target = input.nodes[target_slot][r];
            let deg_a = degree_of(from, hop_dir);
            let deg_b = degree_of(target, hop_dir.flip());
            if deg_b < deg_a {
                (target, hop_dir.flip(), Some((from, target, true)), deg_b)
            } else {
                (from, hop_dir, Some((target, target, false)), deg_a)
            }
        } else {
            let deg = degree_of(from, hop_dir);
            (from, hop_dir, None, deg)
        }
    }

    /// Expand one input row `r` via the streaming re-locking `try_for_each_hop_resolved`
    /// path (shared by the supernode fallback and the unbatched / `LIMIT` /
    /// uncommitted-overlay path).
    #[allow(clippy::too_many_arguments)]
    fn expand_row_unbatched(
        &mut self,
        ctx: ExecCtx<'a>,
        input: &MorselChunk,
        rest: &mut [MorselChunk],
        j: usize,
        r: usize,
        hop_types: &RelTypes,
        hop_dir: Direction,
        expand_into: Option<usize>,
        sink: &mut dyn MorselSink,
    ) -> Result<()> {
        let (anchor, scan_dir, expected, _) =
            Self::resolve_row_hop(input, r, j, hop_dir, expand_into, |n, d| {
                ctx.graph.typed_adj_len_resolved(n, d, hop_types)
            });
        let expected_peer = expected.map(|(want, target, rev)| {
            self.tallies.expand_into(rev);
            (want, target)
        });
        ctx.graph
            .try_for_each_hop_resolved::<Error>(anchor, scan_dir, hop_types, |rid, peer| {
                ctx.graph.cancel_tick()?;
                if sink.halted() {
                    return Ok(());
                }
                if !Self::push_hop_candidate(
                    &self.tallies,
                    input,
                    &mut rest[0],
                    r,
                    j,
                    expected_peer,
                    rid,
                    peer,
                ) {
                    return Ok(());
                }
                if rest[0].is_full() || sink.remaining_want().is_some_and(|w| rest[0].len() >= w) {
                    self.flush_and_filter_hop(ctx, rest, j, sink)?;
                }
                Ok(())
            })
    }

    fn expand_stage(
        &mut self,
        ctx: ExecCtx<'a>,
        chunks: &mut [MorselChunk],
        j: usize,
        sink: &mut dyn MorselSink,
    ) -> Result<()> {
        if j == self.k {
            // The sink contract: `consume` never sees an empty chunk.
            if !chunks[0].is_empty() {
                sink.consume(ctx, &chunks[0])?;
            }
            return Ok(());
        }

        let hop_types = self.hops[j].types.clone();
        let hop_dir = self.hops[j].traverse;
        let expand_into = self.hops[j].expand_into;

        let (curr, rest) = chunks.split_at_mut(1);
        let input = &curr[0];
        let input_len = input.len();

        // Fast batched path on read-only snapshots without a small LIMIT: hold
        // adjacency + rel read guards across consecutive input rows until
        // `rest[0]` fills to `BATCH_ROWS`, then drop guards before recursing
        // into `flush_and_filter_hop`.
        if ctx.graph.has_no_pending_writes() && sink.remaining_want().is_none() {
            let ts = ctx.graph.snapshot_ts();
            let mut r = 0usize;
            while r < input_len && !sink.halted() {
                let mut supernode_row = None;
                {
                    let guards = ctx.graph.base().adj_read_guards();
                    let rels = ctx.graph.base().rels_read_guard();
                    let seen = &mut self.hops[j].both_seen;
                    while r < input_len && !rest[0].is_full() {
                        ctx.graph.cancel_tick()?;
                        let (anchor, scan_dir, expected, deg) =
                            Self::resolve_row_hop(input, r, j, hop_dir, expand_into, |n, d| {
                                guards.typed_adj_len(n, d, &hop_types)
                            });
                        if deg > BATCH_ROWS {
                            supernode_row = Some(r);
                            break;
                        }
                        if !rest[0].is_empty() && rest[0].len() + deg > BATCH_ROWS {
                            break;
                        }
                        let expected_peer = expected.map(|(want, target, rev)| {
                            self.tallies.expand_into(rev);
                            (want, target)
                        });
                        guards.for_each_hop_at(
                            &rels,
                            anchor,
                            scan_dir,
                            ts,
                            &hop_types,
                            seen,
                            |rid, peer| {
                                Self::push_hop_candidate(
                                    &self.tallies,
                                    input,
                                    &mut rest[0],
                                    r,
                                    j,
                                    expected_peer,
                                    rid,
                                    peer,
                                );
                            },
                        );
                        r += 1;
                    }
                }
                if !rest[0].is_empty() && !sink.halted() {
                    self.flush_and_filter_hop(ctx, rest, j, sink)?;
                }
                if let Some(sr) = supernode_row {
                    if !sink.halted() {
                        self.expand_row_unbatched(
                            ctx,
                            input,
                            rest,
                            j,
                            sr,
                            &hop_types,
                            hop_dir,
                            expand_into,
                            sink,
                        )?;
                        if !rest[0].is_empty() && !sink.halted() {
                            self.flush_and_filter_hop(ctx, rest, j, sink)?;
                        }
                    }
                    r = sr + 1;
                }
            }
            return Ok(());
        }

        for r in 0..input_len {
            ctx.graph.cancel_tick()?;
            if sink.halted() {
                break;
            }
            self.expand_row_unbatched(
                ctx,
                input,
                rest,
                j,
                r,
                &hop_types,
                hop_dir,
                expand_into,
                sink,
            )?;
            if sink.halted() {
                break;
            }
        }

        if !rest[0].is_empty() && !sink.halted() {
            self.flush_and_filter_hop(ctx, rest, j, sink)?;
        }
        Ok(())
    }

    fn flush_and_filter_hop(
        &mut self,
        ctx: ExecCtx<'a>,
        rest: &mut [MorselChunk],
        j: usize,
        sink: &mut dyn MorselSink,
    ) -> Result<()> {
        let count = rest[0].len();
        if count == 0 {
            return Ok(());
        }

        let mut mask = SelectionMask::all_set(count);
        let arrivals = rest[0].nodes[j + 1].as_slice();
        self.hops[j].filter.filter_batch(ctx, arrivals, &mut mask)?;
        if mask.count_ones(count) > 0 {
            self.cross_filters.eval_hop(ctx, j, &rest[0], &mut mask)?;
        }

        let surviving = mask.count_ones(count);
        if surviving == 0 {
            rest[0].clear();
            return Ok(());
        }

        if surviving < count {
            let active_nodes = j + 2;
            let active_rels = j + 1;
            rest[0].compact_with_mask(&mask, active_nodes, active_rels);
        }

        self.expand_stage(ctx, rest, j + 1, sink)?;
        rest[0].clear();
        Ok(())
    }
}

/// Internal pipeline runner state holding pre-allocated stage buffers.
pub(crate) struct PipelineRunner<'a> {
    pub(super) ctx: ExecCtx<'a>,
    pub(super) core: PipelineCore<'a>,
    pub(super) stage_chunks: Vec<MorselChunk>,
    _charge: WorkspaceCharge,
}

/// Per-start multiplicity callback supplied by callers that fold an initial
/// homogeneous hop into row weights before driving the pipeline.
pub(crate) type StartWeightFn<'w> = &'w dyn Fn(&AdjReadGuards<'_>, NodeId, &WalkTallies) -> u64;

impl<'a> PipelineRunner<'a> {
    pub(crate) fn total_stage_bytes(k: usize, weighted: bool) -> usize {
        let mut total = 0;
        for stage in 0..=k {
            let node_bytes = (stage + 1) * BATCH_ROWS * std::mem::size_of::<NodeId>();
            let rel_bytes = stage * BATCH_ROWS * std::mem::size_of::<RelId>();
            let weight_bytes = if weighted {
                BATCH_ROWS * std::mem::size_of::<u64>()
            } else {
                0
            };
            let vec_overhead =
                (2 * stage + 1 + usize::from(weighted)) * std::mem::size_of::<Vec<u64>>();
            total += node_bytes + rel_bytes + weight_bytes + vec_overhead;
        }
        total
    }

    pub(crate) fn new(ctx: ExecCtx<'a>, chain: &'a Chain<'a>) -> Result<Self> {
        Self::new_window_inner(ctx, chain, 0, chain.hops.len(), false, true)
    }

    /// Construct a pipeline runner using batched static-label checks without
    /// per-hop `NodeMemo` (used by hub-split parallel workers so large first-hop
    /// fan-outs avoid per-node memo lookups and atomic `MemoLive` contention).
    pub(crate) fn new_unmemoized(ctx: ExecCtx<'a>, chain: &'a Chain<'a>) -> Result<Self> {
        Self::new_window_inner(ctx, chain, 0, chain.hops.len(), false, false)
    }

    /// Construct a pipeline runner over the first `prefix_hops` hops of
    /// `chain` (used when the terminal hop is answered in `O(1)` by degree
    /// count, ADR-0739).
    pub(crate) fn new_prefix(
        ctx: ExecCtx<'a>,
        chain: &'a Chain<'a>,
        prefix_hops: usize,
    ) -> Result<Self> {
        Self::new_window_inner(ctx, chain, 0, prefix_hops, false, true)
    }

    /// Construct a pipeline runner over `chain.hops[start_hop..start_hop + hop_count]`,
    /// shifting `expand_into` and `cross_filters` slot indices by `start_hop`.
    pub(crate) fn new_window(
        ctx: ExecCtx<'a>,
        chain: &'a Chain<'a>,
        start_hop: usize,
        hop_count: usize,
        weighted: bool,
    ) -> Result<Self> {
        Self::new_window_inner(ctx, chain, start_hop, hop_count, weighted, true)
    }

    fn new_window_inner(
        ctx: ExecCtx<'a>,
        chain: &'a Chain<'a>,
        start_hop: usize,
        hop_count: usize,
        weighted: bool,
        allow_hop_memo: bool,
    ) -> Result<Self> {
        let k = hop_count;
        if k == 0
            || start_hop + k > chain.hops.len()
            || k > crate::exec::kernels::matcher::MAX_UNROLL_HOPS
        {
            return Err(relate_core::Error::semantic(
                "morsel pipeline requires 1..=32 hops",
            ));
        }

        // Security: Charge workspace budget BEFORE allocating any heap buffer:
        let total_buffer_bytes = Self::total_stage_bytes(k, weighted);
        let charge = WorkspaceCharge::retain(total_buffer_bytes as u64)?;

        let mut hops = Vec::with_capacity(k);
        for hop in &chain.hops[start_hop..start_hop + k] {
            let expand_into = hop
                .expand_into
                .map(|slot| {
                    slot.checked_sub(start_hop).ok_or_else(|| {
                        relate_core::Error::semantic("expand_into slot precedes pipeline window")
                    })
                })
                .transpose()?;
            let filter = if allow_hop_memo {
                PreparedNodeFilter::prepare_hop(ctx, &hop.target)?
            } else {
                PreparedNodeFilter::prepare(ctx, &hop.target)?
            };
            hops.push(PreparedHop {
                types: ctx.graph.rel_types_of(hop.rel),
                traverse: hop.traverse,
                expand_into,
                both_seen: crate::UsedSet::default(),
                filter,
                pattern: hop.target.pattern,
            });
        }
        let cross_filters = StageCrossFilters::prepare(ctx, &chain.cross_filters, k, start_hop)?;

        // Allocate reusable stage buffers (stages 0..=k), each sized to its exact stage width:
        let mut stage_chunks = Vec::with_capacity(k + 1);
        for stage in 0..=k {
            stage_chunks.push(MorselChunk::with_hops_mode(stage, weighted));
        }

        Ok(Self {
            ctx,
            core: PipelineCore {
                k,
                hops,
                cross_filters,
                tallies: WalkTallies::default(),
            },
            stage_chunks,
            _charge: charge,
        })
    }

    fn apply_start_cross_filters(&mut self) -> Result<bool> {
        if !self.core.cross_filters.has_start_filters() {
            return Ok(true);
        }
        let n = self.stage_chunks[0].len();
        let mut mask = SelectionMask::all_set(n);
        self.core
            .cross_filters
            .eval_start(self.ctx, &self.stage_chunks[0], &mut mask)?;
        let surviving = mask.count_ones(n);
        if surviving == 0 {
            return Ok(false);
        }
        if surviving < n {
            self.stage_chunks[0].compact_with_mask(&mask, 1, 0);
        }
        Ok(true)
    }

    pub(crate) fn execute(
        &mut self,
        starts: &[NodeId],
        start_target: &'a NodeTarget<'a>,
        sink: &mut dyn MorselSink,
    ) -> Result<()> {
        if sink.halted() {
            return Ok(());
        }
        let mut start_filter = PreparedNodeFilter::prepare(self.ctx, start_target)?;
        if self.try_two_hop_intersect(starts, &mut start_filter, sink)? {
            return Ok(());
        }
        for batch in starts.chunks(BATCH_ROWS) {
            self.ctx.graph.cancel_tick()?;
            if sink.halted() {
                break;
            }
            self.execute_batch(batch, &mut start_filter, None, sink)?;
        }
        Ok(())
    }

    /// Filter `starts` through `start_target` and any slot-0 cross-filters,
    /// returning the surviving slot-0 `NodeId`s. Used by hub-row splitting
    /// when `starts` is small enough to inspect per-start degrees without
    /// rescanning the stream.
    pub(crate) fn collect_filtered_starts(
        &mut self,
        starts: &CandidateStream,
        start_target: &'a NodeTarget<'a>,
    ) -> Result<Vec<NodeId>> {
        let mut start_filter = PreparedNodeFilter::prepare(self.ctx, start_target)?;
        let mut out = Vec::new();
        starts.for_each_batch(self.ctx.graph, BATCH_ROWS, |batch| {
            self.ctx.graph.cancel_tick()?;
            let mut mask = SelectionMask::all_set(batch.len());
            start_filter.filter_batch(self.ctx, batch, &mut mask)?;
            if mask.count_ones(batch.len()) == 0 {
                return Ok(ControlFlow::Continue(()));
            }
            self.stage_chunks[0].clear();
            for idx in mask.iter_set(batch.len()) {
                self.stage_chunks[0].nodes[0].push(batch[idx]);
            }
            if !self.stage_chunks[0].is_empty() && self.apply_start_cross_filters()? {
                out.extend_from_slice(&self.stage_chunks[0].nodes[0]);
            }
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(out)
    }

    /// Drive an already-filtered slice of slot-0 start nodes (which have
    /// already passed both `start_filter` and `start_cross_filters`) through
    /// the pipeline hops in `BATCH_ROWS` chunks.
    pub(crate) fn execute_filtered_starts(
        &mut self,
        starts: &[NodeId],
        sink: &mut dyn MorselSink,
    ) -> Result<()> {
        for batch in starts.chunks(BATCH_ROWS) {
            self.ctx.graph.cancel_tick()?;
            if sink.halted() {
                break;
            }
            self.stage_chunks[0].clear();
            self.stage_chunks[0].nodes[0].extend_from_slice(batch);
            self.core
                .expand_stage(self.ctx, &mut self.stage_chunks, 0, sink)?;
        }
        Ok(())
    }

    /// Drive a contiguous span of pre-collected first-hop `(RelId, NodeId)`
    /// edges for one already-filtered hub `start` node through hop 0's target
    /// filter, cross-filters, and all remaining hop stages `1..k`.
    pub(crate) fn execute_first_hop_edges(
        &mut self,
        start: NodeId,
        edges: &[(RelId, NodeId)],
        sink: &mut dyn MorselSink,
    ) -> Result<()> {
        for chunk in edges.chunks(BATCH_ROWS) {
            self.ctx.graph.cancel_tick()?;
            if sink.halted() {
                break;
            }
            let out = &mut self.stage_chunks[1];
            out.clear();
            for &(rid, peer) in chunk {
                self.core.tallies.walk();
                self.core.tallies.expansion_hop(0);
                out.nodes[0].push(start);
                out.rels[0].push(rid);
                out.nodes[1].push(peer);
            }
            self.core
                .flush_and_filter_hop(self.ctx, &mut self.stage_chunks[1..], 0, sink)?;
        }
        Ok(())
    }

    /// Filter one bounded chunk of start nodes, optionally attach a per-start
    /// multiplicity weight, and drive the chunk through the hop stages.
    pub(crate) fn execute_batch(
        &mut self,
        batch: &[NodeId],
        start_filter: &mut PreparedNodeFilter<'a>,
        start_weight: Option<StartWeightFn<'_>>,
        sink: &mut dyn MorselSink,
    ) -> Result<()> {
        let mut mask = SelectionMask::all_set(batch.len());
        start_filter.filter_batch(self.ctx, batch, &mut mask)?;
        if mask.count_ones(batch.len()) == 0 {
            return Ok(());
        }

        self.stage_chunks[0].clear();
        if let Some(weight_of) = start_weight {
            let guards = self.ctx.graph.base().adj_read_guards();
            for idx in mask.iter_set(batch.len()) {
                let node = batch[idx];
                let weight = weight_of(&guards, node, &self.core.tallies);
                if weight == 0 {
                    continue;
                }
                self.stage_chunks[0].weights.push(weight);
                self.stage_chunks[0].nodes[0].push(node);
            }
        } else {
            for idx in mask.iter_set(batch.len()) {
                self.stage_chunks[0].nodes[0].push(batch[idx]);
            }
        }
        if self.stage_chunks[0].is_empty() || !self.apply_start_cross_filters()? {
            return Ok(());
        }

        self.core
            .expand_stage(self.ctx, &mut self.stage_chunks, 0, sink)
    }

    /// Stream `starts` (either chunked `IdVec` `AllNodes` or pre-selected `Ids`),
    /// optionally attaching a per-start multiplicity weight before entering the
    /// pipeline hops.
    pub(crate) fn execute_stream(
        &mut self,
        starts: &CandidateStream,
        start_target: &'a NodeTarget<'a>,
        start_weight: Option<StartWeightFn<'_>>,
        sink: &mut dyn MorselSink,
    ) -> Result<()> {
        if sink.halted() {
            return Ok(());
        }
        let mut start_filter = PreparedNodeFilter::prepare(self.ctx, start_target)?;
        if let (None, CandidateStream::Ids(ids)) = (start_weight, starts) {
            if self.try_two_hop_intersect(ids, &mut start_filter, sink)? {
                return Ok(());
            }
        }
        starts.for_each_batch(self.ctx.graph, BATCH_ROWS, |batch| {
            self.ctx.graph.cancel_tick()?;
            if sink.halted() {
                return Ok(ControlFlow::Break(()));
            }
            self.execute_batch(batch, &mut start_filter, start_weight, sink)?;
            if sink.halted() {
                Ok(ControlFlow::Break(()))
            } else {
                Ok(ControlFlow::Continue(()))
            }
        })
    }
}

pub(crate) use crate::exec::morsel_pipeline_count::try_fold_morsel_count;
