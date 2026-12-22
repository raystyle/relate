//! The adjacency half of the admission estimate and wall (ADR-0529,
//! ADR-0551, ADR-0599): the adjacency-tier and sealed-tier byte terms of a
//! batch, the per-type adjacency limits, and the dense-span placement
//! shared with the group admission walk. Split from the parent so the
//! live-size accounting and the adjacency pricing grow independently.

use std::collections::HashMap;
use std::mem::size_of;

use relate_core::{Error, NodeId};
use relate_names::RelTypeId;

use crate::adjacency::{AdjHop, SealedRegion, Supersede, MAX_SPAN_TYPES};
use crate::graph::adjacency::AdjSide;

use super::adjacency_sim::{bump_adj, unbump_adj, SimChunk};
use crate::graph::*;

impl Graph {
    /// The adjacency share of a batch's live-size delta, split into the
    /// refusable growth — a create's hop and slot growth (dense span or the
    /// side-map entry a wide id takes, as the store's own estimator charges
    /// it), plus a founding delete's dense side-table span — and the spill
    /// the checkpoint fold reclaims: a delete's region, chunk, and tombstone
    /// terms, and the side-map entry a founding delete at a wide id takes
    /// (ADR-0529).
    ///
    /// Seeded from `spans` by the same protocol as the chain spans: the
    /// adjacency tier's dense spans and the sealed span table's take their
    /// start from the seed — not the committed graph — and come back
    /// advanced ([`AdjSpanAdvance`], the spans this walk owns and nothing
    /// else), so a group-mate inside a rung the group already reserved
    /// prices no adjacency growth; the caller merges the advance with the
    /// chain-span one at the admission entry point.
    pub(in crate::graph) fn estimate_adj_delta(
        &self,
        ops: &[RedoOp],
        spans: &crate::memory::DenseSpans,
    ) -> (AdjDelta, AdjSpanAdvance) {
        let mut out = SideAdmission::new(self.out_side(), spans.adj_out);
        let mut inn = SideAdmission::new(self.in_side(), spans.adj_in);
        let mut fresh_ids = FreshIds::new();
        let mut delta = AdjDelta::default();
        // One traversal carries both halves: the create terms, and the
        // batch's own rel identities and pending delete tombstones the
        // delete half prices. A rel created earlier in this batch is
        // invisible to the committed store, so its delete resolves from
        // `created` — only creates already walked are in it, so a delete
        // that precedes its create tombstones nothing, as in the apply path;
        // a rel the store holds comes from its live version.
        let mut created: HashMap<RelId, (NodeId, NodeId, RelTypeId)> = HashMap::new();
        let mut pending_out: PendingTombstones = HashMap::new();
        let mut pending_in: PendingTombstones = HashMap::new();
        // ADR-0850: with no reader pinned, the commit reclaims every
        // delete's delta hop — the estimate refunds the hop's delta terms
        // for the deletes it can prove resident. A pin acquired between
        // the estimate and the commit keeps the hop instead: the apply
        // then lands more than estimated, never less.
        let reclaimable = !self.snapshot_pinned();
        // Ids this batch already deleted: a second delete tombstones
        // nothing in the apply path (the chain's newest version is dead),
        // so it prices and refunds nothing here either.
        let mut deleted: HashSet<RelId> = HashSet::new();
        for op in ops {
            match op {
                RedoOp::CreateRel {
                    id,
                    start,
                    end,
                    rel_type,
                    ..
                } => {
                    let type_id = fresh_ids.resolve_rel_type(self, rel_type);
                    created.insert(*id, (*start, *end, type_id));
                    delta.refusable += out.create(*start, type_id) + inn.create(*end, type_id);
                }
                RedoOp::DeleteRel { id } => {
                    delta.refusable += self.price_delete(
                        *id,
                        &created,
                        &mut deleted,
                        reclaimable,
                        [(&mut pending_out, &mut out), (&mut pending_in, &mut inn)],
                    );
                }
                _ => {}
            }
        }
        // Each delete records one tombstone per endpoint that does not hold
        // one yet (ADR-0551); the region, chunk, and tombstone terms are
        // reclaimed at the checkpoint fold, so they are spill and never
        // refuse a batch (ADR-0529: a delete at the cap commits). The
        // founding side-table slot is the exception — the dense span only
        // grows (ADR-0086) — so it stays refusable.
        let (spilled, sealed) = self.estimate_delete_spill(&pending_out, &pending_in, spans);
        (
            delta + spilled,
            AdjSpanAdvance {
                adj_out: out.span,
                adj_in: inn.span,
                sealed_out: sealed.out,
                sealed_in: sealed.inn,
            },
        )
    }

    /// The adjacency tier's structural limits (ADR-0599), the ones its
    /// field widths state: a node holds at most [`MAX_SPAN_TYPES`] distinct
    /// rel types in one direction (the span length's `u16`), and one
    /// direction's arena at most `u32::MAX` stream bytes (the entry
    /// offset's `u32`). Enforced here, at admission, before the redo is
    /// logged — the tier's own mutation paths are infallible by design, so
    /// the wall they must never hit is refused upstream. A delete never
    /// breaches either: it founds a sealed entry only for a type the node
    /// already holds, and its tombstone terms reclaim at the fold.
    ///
    /// `earlier` are the ops of slots this group commit already accepted:
    /// the type wall is per group, not per slot — two slots that each add
    /// types under the bound must be refused when their combined types
    /// cross it, so this slot's creates are counted on top of the group's.
    /// Each earlier slot passed the same walk at its own admission, so the
    /// combined walk never fails on the earlier batches alone.
    pub fn enforce_adjacency_limits(&self, ops: &[RedoOp], earlier: &[&[RedoOp]]) -> Result<()> {
        let mut fresh_ids = FreshIds::new();
        let mut out = TypeWall::new(self.out_side());
        let mut inn = TypeWall::new(self.in_side());
        // A second accumulator beside `SideAdmission`, stated: the byte
        // estimate is per slot and only runs under a configured size limit,
        // while the wall is per group and unconditional — the two walks
        // cannot share a gate.
        let mut growth = 0u64;
        for batch in earlier.iter().copied().chain(std::iter::once(ops)) {
            for op in batch {
                if let RedoOp::CreateRel {
                    start,
                    end,
                    rel_type,
                    ..
                } = op
                {
                    let type_id = fresh_ids.resolve_rel_type(self, rel_type);
                    out.record(*start, type_id)?;
                    inn.record(*end, type_id)?;
                    // One stored hop per endpoint reaches an arena at the
                    // fold. A delete adds none: its tombstones live in the
                    // entry column, never in the arena's byte buffer, so a
                    // delete is never refused for a bound it shrinks toward
                    // (ADR-0529's rule for the byte cap, on the field bound).
                    growth = growth.saturating_add(2 * size_of::<AdjHop>() as u64);
                }
            }
        }
        // The arena wall, per direction — each arena's own streams plus this
        // batch's sealed-tier growth against its own offset field. The
        // store's whole live charge is deliberately not compared: it prices
        // structures no arena holds, and refusing on it would freeze a store
        // whose live bytes sit above the bound — deletes included. A fold
        // the arena itself refuses degrades instead (see `put_chunk`), so
        // this wall is the early, loud spelling of the same bound.
        for arena_bytes in self
            .sides(relate_ir::Direction::Both)
            .map(|(side, _)| side.sealed().arena_bytes())
        {
            if sealed_arena_breaches(arena_bytes, growth) {
                return Err(Error::capacity_sealed_arena(
                    arena_bytes.saturating_add(growth),
                    u32::MAX as u64,
                ));
            }
        }
        Ok(())
    }

    /// One delete's terms (ADR-0850): the tombstone it records per
    /// endpoint joins the pending maps the spill pass prices, and — when
    /// no reader is pinned — the commit's reclaim refunds the delta hop's
    /// terms here. A repeated delete of one id prices nothing, as the
    /// apply path's second tombstone is a no-op.
    fn price_delete(
        &self,
        id: RelId,
        created: &HashMap<RelId, (NodeId, NodeId, RelTypeId)>,
        deleted: &mut HashSet<RelId>,
        reclaimable: bool,
        // Each endpoint as one value: the pending map and the admission
        // sim travel together; the one `[start, end]` order fact lives at
        // the zip below (out first, as everywhere in this module).
        endpoints: [(&mut PendingTombstones, &mut SideAdmission<'_>); 2],
    ) -> i64 {
        if !deleted.insert(id) {
            return 0;
        }
        let in_batch = created.get(&id).copied();
        // The store's rels answer through the one live-identity spelling
        // (a dead version's delete tombstones nothing, as in the apply
        // path).
        let Some((start, end, type_id)) = in_batch.or_else(|| self.rel_live_identity(id)) else {
            return 0;
        };
        let mut refund = 0;
        for ((pending, side), node) in endpoints.into_iter().zip([start, end]) {
            pending
                .entry(node)
                .or_default()
                .entry(type_id)
                .or_default()
                .insert(id);
            // The commit prunes the delta hop: refund its delta-tier
            // terms. A hop that lives in a sealed chunk is the fold's,
            // not the reclaim's. The wrapped side is `Copy`: bind it, so
            // the sim's mutable borrow and the probe's shared one never
            // overlap.
            let adj = side.side;
            if reclaimable && (in_batch.is_some() || adj.delta_hop_present(node, type_id, id)) {
                refund += unbump_adj(&mut side.pending, node, type_id, || {
                    adj.chunk_lens_split(node)
                        .into_iter()
                        .map(SimChunk::from)
                        .collect()
                });
            }
        }
        refund
    }

    /// The batch's delete terms: every delete
    /// records one tombstone per endpoint that does not hold one yet
    /// (ADR-0551) — a sealed chunk grows its tombstone vec, a never-sealed
    /// type adds its on-demand chunk to the endpoint's region, all reclaimed
    /// at the next checkpoint fold and so spill that never refuses a batch
    /// (ADR-0529) — while a founding delete's dense side-table span is
    /// permanent (ADR-0086) and stays refusable; its side-map entry,
    /// reclaimed with the region, is spill like the rest.
    /// The delete half always supersedes as a delete: no batch-reposition
    /// path exists (a reposition prices per event through
    /// [`Graph::price_sealed_event`]), so `Supersede::Deleted` is stated
    /// here once, and the shared leaves keep the parameter for the
    /// per-event spelling.
    fn estimate_delete_spill(
        &self,
        pending_out: &PendingTombstones,
        pending_in: &PendingTombstones,
        spans: &crate::memory::DenseSpans,
    ) -> (AdjDelta, SealedSpanAdvance) {
        let sealed_slot = sealed_slot();
        let sealed_overflow = crate::memory::overflow_entry_bytes(sealed_slot);
        let (out, sealed_out) = price_side(
            self.out_side().sealed(),
            pending_out,
            sealed_slot,
            sealed_overflow,
            spans.sealed_out,
        );
        let (inn, sealed_in) = price_side(
            self.in_side().sealed(),
            pending_in,
            sealed_slot,
            sealed_overflow,
            spans.sealed_in,
        );
        (
            out + inn,
            SealedSpanAdvance {
                out: sealed_out,
                inn: sealed_in,
            },
        )
    }

    /// One write event's sealed-tier price on both endpoints' sides — the
    /// per-event spelling of [`price_side`], the one formula the admission
    /// estimate prices whole batches with. A delete records its tombstone on
    /// demand, founding the entry when the region holds none (ADR-0551); a
    /// reposition supersedes only a position a sealed chunk holds, so its
    /// missing-chunk arm prices nothing. Priced before the event lands, so
    /// the counts the terms read are the pre-mutation ones.
    pub(in crate::graph) fn price_sealed_event(
        &self,
        start: NodeId,
        end: NodeId,
        type_id: RelTypeId,
        id: RelId,
        supersede: Supersede,
    ) -> (i64, i64) {
        // The one-event spelling of [`price_side`]: the per-key and per-node
        // bodies called once per endpoint, no nested batch maps.
        let ids = HashSet::from([id]);
        let sealed_slot = sealed_slot();
        let sealed_overflow = crate::memory::overflow_entry_bytes(sealed_slot);
        let mut refusable = 0i64;
        let mut spill = 0i64;
        for (sealed, node) in [
            (self.out_side().sealed(), start),
            (self.in_side().sealed(), end),
        ] {
            let region = sealed.region(node);
            let (mut entries, mut tombstones) = sealed.entry_counts();
            spill += price_sealed_key(
                region,
                type_id,
                &ids,
                &mut entries,
                &mut tombstones,
                supersede,
            );
            let mut span = sealed.span();
            let (node_refusable, node_spill) = price_sealed_node(
                &mut span,
                region,
                node,
                sealed_slot,
                sealed_overflow,
                supersede,
            );
            refusable += node_refusable;
            spill += node_spill;
        }
        (refusable, spill)
    }
}

/// The admission estimates' fresh-name resolver (LABS-425, stellar round
/// 1): a name the interner does not know — a label or rel type the
/// not-yet-applied batch mints — resolves to a descending id below the
/// committed range, one id per distinct name. Both estimate terms
/// ([`Graph::estimate_adj_delta`] here,
/// [`Graph::estimate_stats_entry_growth`] in
/// graph/degree_stats_estimate.rs) resolved this ladder by hand before;
/// the descending-id collision invariant (fresh ids never collide with
/// committed ids or each other) now lives in exactly one place.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::graph) struct FreshIds {
    fresh: HashMap<String, RelTypeId>,
    /// Label names this batch minted: labels are their own id space
    /// (ADR-0900), so a label and a type of the same name mint apart.
    fresh_labels: HashMap<String, relate_names::LabelId>,
    next: u32,
}

impl FreshIds {
    pub(in crate::graph) fn new() -> Self {
        Self {
            fresh: HashMap::new(),
            fresh_labels: HashMap::new(),
            next: u32::MAX,
        }
    }

    /// The interned id, else this batch's earlier mint, else a new
    /// descending id minted and memoized.
    pub(in crate::graph) fn resolve_rel_type(&mut self, g: &Graph, name: &str) -> RelTypeId {
        g.interner
            .rel_type_id(name)
            .or_else(|| self.fresh.get(name).copied())
            .unwrap_or_else(|| {
                let id = RelTypeId::from_raw(self.next);
                self.next = self.next.saturating_sub(1);
                self.fresh.insert(name.to_string(), id);
                id
            })
    }

    /// [`FreshIds::resolve_rel_type`] for a node label, against the label dictionary.
    pub(in crate::graph) fn resolve_label(
        &mut self,
        g: &Graph,
        name: &str,
    ) -> relate_names::LabelId {
        g.interner
            .label_id(name)
            .or_else(|| self.fresh_labels.get(name).copied())
            .unwrap_or_else(|| {
                let id = relate_names::LabelId::from_raw(self.next);
                self.next = self.next.saturating_sub(1);
                self.fresh_labels.insert(name.to_string(), id);
                id
            })
    }
}

/// A batch's pending delete tombstones on one side: per node, per rel
/// type, the rel ids that will record one.
type PendingTombstones = HashMap<NodeId, HashMap<RelTypeId, HashSet<RelId>>>;

/// An adjacency estimate's two shares (ADR-0529): `refusable` growth is
/// committed structure an over-cap batch is refused for; `spill` is what the
/// checkpoint fold reclaims, so it never refuses a batch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::graph) struct AdjDelta {
    pub(in crate::graph) refusable: i64,
    pub(in crate::graph) spill: i64,
}

/// The adjacency half of a group seed's advance — the four spans
/// [`Graph::estimate_adj_delta`] owns. A walk returns only the spans it
/// prices, never a full copy with foreign fields echoed back; the one
/// merge into the group seed happens at the admission entry point
/// ([`Graph::estimate_redo_delta_with_constraint_growth`]). Mirrors the
/// chain half's (`memory::ChainSpanAdvance`) derives: one protocol, one
/// struct shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::graph) struct AdjSpanAdvance {
    pub(in crate::graph) adj_out: usize,
    pub(in crate::graph) adj_in: usize,
    pub(in crate::graph) sealed_out: usize,
    pub(in crate::graph) sealed_in: usize,
}

/// The two sealed span-table spans one delete-half estimate advanced —
/// named, so the same-typed pair cannot be transposed at
/// [`estimate_delete_spill`](Graph::estimate_delete_spill)'s seam (the
/// wrong-direction's-seed class this protocol exists to remove).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SealedSpanAdvance {
    out: usize,
    inn: usize,
}

impl std::ops::Add for AdjDelta {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            refusable: self.refusable + other.refusable,
            spill: self.spill + other.spill,
        }
    }
}

/// What one [`place_in_span`](crate::memory::place_in_span) answer charges
/// — the one mapping from the placement policy's result to bytes, shared by
/// the create loop and the delete phase: `dense` growth is permanent
/// structure, `side_entry` the reclaimable entry a wide id takes. An id the
/// array cannot index is refused by the commit's own validation before
/// anything applies, so it prices nothing.
struct PlacementCharge {
    dense: i64,
    side_entry: bool,
}

fn place(span: &mut usize, node: NodeId, slot: u64) -> PlacementCharge {
    match crate::memory::place_in_span(span, node, slot) {
        None | Some(crate::memory::SpanPlacement::Inside) => PlacementCharge {
            dense: 0,
            side_entry: false,
        },
        Some(crate::memory::SpanPlacement::Grew { bytes, .. }) => PlacementCharge {
            dense: bytes as i64,
            side_entry: false,
        },
        Some(crate::memory::SpanPlacement::SideEntry) => PlacementCharge {
            dense: 0,
            side_entry: true,
        },
    }
}

/// One side's create-admission state: the committed pair, the dense span the
/// batch has grown so far (seeded from the admission walk's
/// [`DenseSpans`](crate::memory::DenseSpans), not the committed graph — a
/// group-mate inside a rung the group reserved prices no growth), the wide
/// ids already priced, and the simulated chunk lists the batch's creates
/// have built. One op touches both sides by
/// the same rule, so the loop calls [`SideAdmission::create`] once per
/// endpoint.
struct SideAdmission<'a> {
    side: AdjSide<'a>,
    span: usize,
    wide: HashSet<NodeId>,
    pending: HashMap<NodeId, Vec<SimChunk>>,
    slot: u64,
    overflow: u64,
}

impl<'a> SideAdmission<'a> {
    fn new(side: AdjSide<'a>, seed_span: usize) -> Self {
        Self {
            span: seed_span,
            side,
            wide: HashSet::new(),
            pending: HashMap::new(),
            slot: adj_slot(),
            overflow: crate::memory::overflow_entry_bytes(adj_value()),
        }
    }

    /// The refusable bytes one created rel adds at `node` on this side: the
    /// node's slot when it has no adjacency entry yet, and the hop growth.
    fn create(&mut self, node: NodeId, type_id: RelTypeId) -> i64 {
        let mut bytes = 0;
        if !self.side.delta().contains_key(&node) {
            // A dense growth is committed structure (refusable); a
            // side-map entry is priced once per node per batch — the loop
            // can revisit a node across its ops, so the dedupe is here.
            let placed = place(&mut self.span, node, self.slot);
            bytes += placed.dense;
            if placed.side_entry && self.wide.insert(node) {
                bytes += self.overflow as i64;
            }
        }
        bytes
            + bump_adj(&mut self.pending, node, type_id, || {
                self.side
                    .chunk_lens_split(node)
                    .into_iter()
                    .map(SimChunk::from)
                    .collect()
            })
    }
}

/// One direction's share of the span-length limit
/// ([`Graph::enforce_adjacency_limits`]): per touched node, the distinct
/// types it already holds and the new types this batch would add. Held is
/// the sealed span's own entries unioned with the delta chunks — the same
/// vocabulary the span length counts, never the hop-bearing chunk list
/// alone (a type whose delta chunk a fold's fully-reclaimed arm removed
/// keeps its sealed entry, so `hop_counts` would undercount it). A type
/// the node holds is free; a fresh one counts against
/// [`MAX_SPAN_TYPES`].
struct TypeWall<'a> {
    side: AdjSide<'a>,
    nodes: HashMap<NodeId, (HashSet<RelTypeId>, HashSet<RelTypeId>)>,
}

impl<'a> TypeWall<'a> {
    fn new(side: AdjSide<'a>) -> Self {
        Self {
            side,
            nodes: HashMap::new(),
        }
    }

    /// One created rel's `(node, type)` pair. The held set is read once
    /// per touched node; the fresh set dedupes a batch that repeats a new
    /// type on the same node.
    fn record(&mut self, node: NodeId, type_id: RelTypeId) -> Result<()> {
        let (held, fresh) = self.nodes.entry(node).or_insert_with(|| {
            let mut held: HashSet<RelTypeId> = self
                .side
                .sealed()
                .region(node)
                .map(|r| r.type_ids().into_iter().collect())
                .unwrap_or_default();
            if let Some(adj) = self.side.delta().get(&node) {
                held.extend(adj.chunks.iter().map(|c| c.type_id));
            }
            (held, HashSet::new())
        });
        if !held.contains(&type_id) && fresh.insert(type_id) {
            let count = held.len() + fresh.len();
            if count > MAX_SPAN_TYPES {
                return Err(Error::capacity_adjacency_types(
                    count as u64,
                    MAX_SPAN_TYPES as u64,
                ));
            }
        }
        Ok(())
    }
}

/// The entry-offset bound ([`Graph::enforce_adjacency_limits`]): one
/// arena's own stream bytes plus the batch's growth stay under the `u32`
/// the entry offsets address. Saturating so an over-bound store refuses,
/// never wraps.
pub(in crate::graph) fn sealed_arena_breaches(arena_bytes: u64, growth: u64) -> bool {
    !crate::adjacency::arena_admits(arena_bytes, growth)
}

impl Graph {
    /// The sealed tier's whole reserved heap, both directions — the recount
    /// oracle's term ([`Graph::structure_bytes`]); the write path charges
    /// its events per region through [`Graph::price_sealed_event`] instead
    /// (ADR-0599).
    pub(in crate::graph) fn sealed_floor(&self) -> u64 {
        let mut n = 0u64;
        for sealed in self
            .sides(relate_ir::Direction::Both)
            .map(|(side, _)| side.sealed())
        {
            let tier = sealed.tier_bytes();
            n = n.saturating_add(tier.arena);
            n = n.saturating_add(tier.index);
        }
        n
    }
}

/// One side's share of the sealed-tier terms
/// ([`Graph::estimate_delete_spill`](Graph::estimate_delete_spill)'s phase
/// 2, and the write path's per-event spelling
/// [`Graph::price_sealed_event`]): per
/// node, the dense span-table growth (permanent, refusable), the entry-array
/// growth across every joining type — one before-and-after term per region,
/// never one per type, or the reserved model's pow2 steps misprice a batch
/// that joins several — then each key's own terms (all fold-reclaimed,
/// spill): a sealed chunk's tombstone-vec growth, or a joining chunk's
/// tombstones. `supersede` selects the missing-chunk arm: a delete records
/// its tombstone on demand and so founds the entry (ADR-0551); a
/// reposition only supersedes a position a sealed chunk holds
/// ([`AdjSide::reposition`]'s delta-only arm writes no tombstone), so a
/// missing chunk prices nothing. `seed_span` is the span-table span the
/// admission walk carries (a group-mate inside a rung the group reserved
/// prices no founding growth) — not `sealed.span()`, the committed one —
/// and the advanced span comes back beside the delta. This is the delete
/// half's spelling: it supersedes as a delete (`Supersede::Deleted`), the
/// only mode a batch ever prices here.
fn price_side(
    sealed: &SealedArena,
    pending: &PendingTombstones,
    sealed_slot: u64,
    sealed_overflow: u64,
    seed_span: usize,
) -> (AdjDelta, usize) {
    let mut span = seed_span;
    let (mut entries, mut tombstones) = sealed.entry_counts();
    let mut priced = AdjDelta::default();
    for (node, keys) in pending {
        // One key loop prices every key's own term: a chunk the region
        // already holds grows its tombstone vec (a delete after a
        // reposition updates the existing slot in place), a type the
        // region does not hold joins it, inserting its zero-hop entry and
        // bringing its tombstones — priced once, here, never again in a
        // region-level arm.
        let region = sealed.region(*node);
        for (type_id, ids) in keys {
            priced.spill += price_sealed_key(
                region,
                *type_id,
                ids,
                &mut entries,
                &mut tombstones,
                Supersede::Deleted,
            );
        }
        // The region-level term, once per node: a founding delete grows the
        // node's dense span permanently (refusable). Each node reaches this
        // arm once (`pending` is keyed by node), so the entry prices
        // unconditionally — the per-batch dedupe is the create loop's, where
        // a node can recur.
        let (node_refusable, node_spill) = price_sealed_node(
            &mut span,
            region,
            *node,
            sealed_slot,
            sealed_overflow,
            Supersede::Deleted,
        );
        priced.refusable += node_refusable;
        priced.spill += node_spill;
    }
    (priced, span)
}

/// One `(node, key)` entry's sealed-tier spill terms — the per-key body
/// [`price_side`] loops and [`Graph::price_sealed_event`] calls once per
/// endpoint. `entries`/`tombstones` are the running entry-column counts a
/// joining chunk grows.
fn price_sealed_key(
    region: Option<SealedRegion<'_>>,
    type_id: RelTypeId,
    ids: &HashSet<RelId>,
    entries: &mut usize,
    tombstones: &mut usize,
    supersede: Supersede,
) -> i64 {
    match region.and_then(|r| r.tombstone_growth_bytes(type_id, ids)) {
        Some(growth) => growth as i64,
        None if supersede == Supersede::Deleted => {
            let mut spill = crate::adjacency::fresh_sealed_chunk_floor_bytes(ids.len()) as i64;
            spill += crate::adjacency::entry_column_growth(*entries, *tombstones, 1) as i64;
            *entries += 1;
            *tombstones += 1;
            spill
        }
        None => 0,
    }
}

/// One node's founding-delete span term — the per-node body [`price_side`]
/// and [`Graph::price_sealed_event`] share: the dense span a founding delete
/// grows (refusable) or the side-map entry it takes (spill, reclaimed with
/// the region it founds).
fn price_sealed_node(
    span: &mut usize,
    region: Option<SealedRegion<'_>>,
    node: NodeId,
    sealed_slot: u64,
    sealed_overflow: u64,
    supersede: Supersede,
) -> (i64, i64) {
    if region.is_none() && supersede == Supersede::Deleted {
        // The one placement mapping, shared with the create loop: dense
        // growth is permanent structure, the side entry reclaimable.
        let charge = place(span, node, sealed_slot);
        return (
            charge.dense,
            i64::from(charge.side_entry) * sealed_overflow as i64,
        );
    }
    (0, 0)
}
