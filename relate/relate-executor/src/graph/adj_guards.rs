//! Per-morsel read-guard batching over adjacency (`IdVec<TypedAdj>` +
//! `SealedArena`) and relationship version (`IdVec<Chain<LiveRel>>`) stores.
//!
//! Acquiring guards once per bounded morsel (and dropping them before any
//! recursive stage flush or store re-entry) eliminates per-node/per-edge
//! `RwLock::read()` atomic RMW contention across parallel worker threads
//! without starving writers.

use relate_core::{NodeId, RelId};
use relate_ir::Direction;
use relate_names::PropKeyId;
use relate_names::RelTypeId;
use relate_names::{LabelId, SmallName};

use crate::adjacency::{ArenaReadGuard, TypedAdj};
use crate::store::{LiveNode, LiveRel, RelTypes};

use super::access::visible_version;
use super::chain::Chain;
use super::id_vec::IdReadGuard;
use super::Graph;

/// Resolved, satisfiable label-id filter borrowed from `InternedLabels`.
///
/// [`LabelRequest::resolve`] returns `None` when the request is statically
/// unsatisfiable (any `required` label is uninterned, or a non-empty `any_of`
/// has no interned label), so batch and per-node callers share one preflight
/// without duplicating the unsatisfiable check or unwrapping label ids.
#[derive(Clone, Copy)]
pub(crate) struct LabelRequest<'a> {
    required: &'a [(&'a SmallName, Option<LabelId>)],
    any_of: &'a [(&'a SmallName, Option<LabelId>)],
}

impl<'a> LabelRequest<'a> {
    #[inline]
    pub(crate) fn resolve(
        required: &'a [(&'a SmallName, Option<LabelId>)],
        any_of: &'a [(&'a SmallName, Option<LabelId>)],
    ) -> Option<Self> {
        if required.iter().any(|&(_, id)| id.is_none())
            || (!any_of.is_empty() && any_of.iter().all(|&(_, id)| id.is_none()))
        {
            return None;
        }
        Some(Self { required, any_of })
    }
}

/// Per-morsel read guard over `Graph::rels`.
pub(crate) struct RelReadGuard<'a>(IdReadGuard<'a, Chain<LiveRel>>);

impl RelReadGuard<'_> {
    #[inline]
    pub(crate) fn rel_ends_at(&self, id: RelId, ts: u64) -> Option<(NodeId, NodeId)> {
        self.0
            .get(&id)
            .and_then(|vers| visible_version(vers, ts).map(|v| (v.live.start, v.live.end)))
    }
}

/// Per-morsel read guard over `Graph::nodes`.
///
/// Acquired after adjacency and relationship guards in canonical lock order:
/// `out_delta -> out_sealed -> in_delta -> in_sealed -> rels -> nodes`.
pub(crate) struct NodeReadGuard<'a> {
    nodes: IdReadGuard<'a, Chain<LiveNode>>,
    /// The set table a live record's label ids resolve through
    /// (ADR-0900 decision 7).
    interner: &'a crate::store::Interner,
}

impl NodeReadGuard<'_> {
    /// Whether `id`'s version visible at `ts` exists and carries interned label
    /// `lid`.
    #[inline]
    pub(crate) fn has_label_at(&self, id: NodeId, lid: LabelId, ts: u64) -> bool {
        self.nodes
            .get(&id)
            .and_then(|vers| visible_version(vers, ts))
            .is_some_and(|v| v.live.has_label(self.interner, lid))
    }

    /// Whether `id`'s version visible at `ts` exists and satisfies `req`.
    #[inline]
    pub(crate) fn admits_labels_at(&self, id: NodeId, ts: u64, req: LabelRequest<'_>) -> bool {
        let Some(v) = self
            .nodes
            .get(&id)
            .and_then(|vers| visible_version(vers, ts))
        else {
            return false;
        };
        if !req
            .required
            .iter()
            .all(|&(_, lid)| lid.is_some_and(|l| v.live.has_label(self.interner, l)))
        {
            return false;
        }
        req.any_of.is_empty()
            || req
                .any_of
                .iter()
                .any(|&(_, lid)| lid.is_some_and(|l| v.live.has_label(self.interner, l)))
    }

    /// Fill `block` with the values of `kid` on `ids` (at most
    /// [`crate::store::STR_BLOCK`]) at `ts`, borrowed from the records under
    /// this guard. A node, version or key that is missing reads as the
    /// absent slot.
    pub(crate) fn fill_str_block<'g>(
        &'g self,
        block: &mut crate::store::StrBlock<'g>,
        ids: &[NodeId],
        kid: PropKeyId,
        ts: u64,
    ) {
        let mut hint = 0;
        block.fill(
            ids.iter()
                .map(|&id| super::prop_store::slot_of(&self.nodes, id, ts, kid, &mut hint)),
        );
    }

    /// [`Self::prop_at_hinted`] borrowed: the value read in place from the
    /// record, nothing allocated. `None` when the node, version or key is missing.
    #[inline]
    pub(crate) fn value_at_hinted(
        &self,
        id: NodeId,
        kid: PropKeyId,
        ts: u64,
        hint: &mut usize,
    ) -> Option<crate::store::ValueRef<'_>> {
        self.nodes
            .get(&id)
            .and_then(|vers| visible_version(vers, ts))
            .and_then(|v| v.live.props.view().slot_hinted(kid, hint))
            .map(|slot| slot.value())
    }

    /// A property read trying record position `*hint` first and leaving
    /// the position it found there: a morsel's records mostly lay their
    /// keys out alike, so the key is searched once and then confirmed per
    /// node.
    #[inline]
    pub(crate) fn prop_at_hinted(
        &self,
        id: NodeId,
        kid: PropKeyId,
        ts: u64,
        hint: &mut usize,
    ) -> Option<relate_core::Value> {
        self.nodes
            .get(&id)
            .and_then(|vers| visible_version(vers, ts))
            .and_then(|v| v.live.props.view().get_owned_hinted(kid, hint))
    }
}

/// Per-morsel read guards over both directions' delta (`IdVec<TypedAdj>`) and
/// sealed (`SealedArena`) adjacency stores.
///
/// Acquired once per bounded morsel (released between morsels so writers are
/// never starved) in canonical lock order:
/// `out_delta -> out_sealed -> in_delta -> in_sealed -> {rels, nodes}`.
/// Callers must drop all guards before any callback or recursive stage that
/// could re-enter store locks.
pub(crate) struct AdjReadGuards<'a> {
    out_delta: IdReadGuard<'a, TypedAdj>,
    out_sealed: ArenaReadGuard<'a>,
    in_delta: IdReadGuard<'a, TypedAdj>,
    in_sealed: ArenaReadGuard<'a>,
}

impl AdjReadGuards<'_> {
    #[inline]
    fn side_typed_len(
        delta: &IdReadGuard<'_, TypedAdj>,
        sealed: &ArenaReadGuard<'_>,
        id: NodeId,
        type_ids: impl Iterator<Item = RelTypeId>,
    ) -> usize {
        let Some(adj) = delta.get(&id) else {
            return 0;
        };
        type_ids
            .map(|tid| adj.total_len_with_arena(sealed, id, tid))
            .sum()
    }

    #[inline]
    fn side_len(
        delta: &IdReadGuard<'_, TypedAdj>,
        sealed: &ArenaReadGuard<'_>,
        id: NodeId,
    ) -> usize {
        delta
            .get(&id)
            .map_or(0, |adj| adj.all_chunks_len_with_arena(sealed, id))
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn visit_side_hops(
        delta: &IdReadGuard<'_, TypedAdj>,
        sealed: &ArenaReadGuard<'_>,
        rels: &RelReadGuard<'_>,
        id: NodeId,
        dir: Direction,
        ts: u64,
        types: &RelTypes,
        mut emit: impl FnMut(RelId, NodeId),
    ) {
        let Some(by_type) = delta.get(&id) else {
            return;
        };
        let mut on_hop = |hop: crate::adjacency::Hop| {
            if let Some((start, end)) = rels.rel_ends_at(hop.id, ts) {
                if let Some(peer) = crate::store::hop_other(id, start, end, dir) {
                    emit(hop.id, peer);
                }
            }
        };
        match types.ids() {
            None => by_type.for_each_hop_with_arena(sealed, id, ts, &mut on_hop),
            Some(type_ids) => {
                for tid in type_ids {
                    by_type.for_each_hop_of_with_arena(sealed, id, tid, ts, &mut on_hop);
                }
            }
        }
    }

    /// Typed adjacency length over an explicit deduplicated slice of interned
    /// type ids under the held morsel read guards.
    #[inline]
    pub(crate) fn typed_adj_len_ids(
        &self,
        id: NodeId,
        dir: Direction,
        type_ids: &[RelTypeId],
    ) -> usize {
        if type_ids.is_empty() {
            return 0;
        }
        match dir {
            Direction::Outgoing => Self::side_typed_len(
                &self.out_delta,
                &self.out_sealed,
                id,
                type_ids.iter().copied(),
            ),
            Direction::Incoming => Self::side_typed_len(
                &self.in_delta,
                &self.in_sealed,
                id,
                type_ids.iter().copied(),
            ),
            Direction::Both => {
                Self::side_typed_len(
                    &self.out_delta,
                    &self.out_sealed,
                    id,
                    type_ids.iter().copied(),
                ) + Self::side_typed_len(
                    &self.in_delta,
                    &self.in_sealed,
                    id,
                    type_ids.iter().copied(),
                )
            }
        }
    }

    /// Adjacency length without type filtering under the held morsel read guards.
    #[inline]
    pub(crate) fn adj_len(&self, id: NodeId, dir: Direction) -> usize {
        match dir {
            Direction::Outgoing => Self::side_len(&self.out_delta, &self.out_sealed, id),
            Direction::Incoming => Self::side_len(&self.in_delta, &self.in_sealed, id),
            Direction::Both => {
                Self::side_len(&self.out_delta, &self.out_sealed, id)
                    + Self::side_len(&self.in_delta, &self.in_sealed, id)
            }
        }
    }

    /// Typed adjacency length over resolved [`RelTypes`] under the held morsel
    /// read guards.
    #[inline]
    pub(crate) fn typed_adj_len(&self, id: NodeId, dir: Direction, types: &RelTypes) -> usize {
        let Some(ids) = types.ids() else {
            return self.adj_len(id, dir);
        };
        match dir {
            Direction::Outgoing => Self::side_typed_len(&self.out_delta, &self.out_sealed, id, ids),
            Direction::Incoming => Self::side_typed_len(&self.in_delta, &self.in_sealed, id, ids),
            Direction::Both => {
                Self::side_typed_len(&self.out_delta, &self.out_sealed, id, ids.clone())
                    + Self::side_typed_len(&self.in_delta, &self.in_sealed, id, ids)
            }
        }
    }

    /// Visit every visible `(rid, peer)` hop of `id` at `ts` under the already
    /// held adjacency and relationship read guards, reusing `seen_scratch` for
    /// `Direction::Both` deduplication. Callers must NOT re-enter graph locks
    /// from `f`.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub(crate) fn for_each_hop_at(
        &self,
        rels: &RelReadGuard<'_>,
        id: NodeId,
        dir: Direction,
        ts: u64,
        types: &RelTypes,
        seen_scratch: &mut crate::UsedSet,
        mut f: impl FnMut(RelId, NodeId),
    ) {
        match dir {
            Direction::Outgoing => {
                Self::visit_side_hops(
                    &self.out_delta,
                    &self.out_sealed,
                    rels,
                    id,
                    dir,
                    ts,
                    types,
                    &mut f,
                );
            }
            Direction::Incoming => {
                Self::visit_side_hops(
                    &self.in_delta,
                    &self.in_sealed,
                    rels,
                    id,
                    dir,
                    ts,
                    types,
                    &mut f,
                );
            }
            Direction::Both => {
                seen_scratch.clear();
                let mut dedup = |rid: RelId, peer: NodeId| {
                    if seen_scratch.insert(rid) {
                        f(rid, peer);
                    }
                };
                Self::visit_side_hops(
                    &self.out_delta,
                    &self.out_sealed,
                    rels,
                    id,
                    dir,
                    ts,
                    types,
                    &mut dedup,
                );
                Self::visit_side_hops(
                    &self.in_delta,
                    &self.in_sealed,
                    rels,
                    id,
                    dir,
                    ts,
                    types,
                    &mut dedup,
                );
            }
        }
    }
}

/// Combined per-morsel read guards acquired in canonical lock order
/// (`out_delta -> out_sealed -> in_delta -> in_sealed -> rels -> nodes`).
///
/// Shared by parallel WCOJ and batched `morsel_cross_filter` so the lock
/// acquisition order is enforced in one place and dropped between morsels.
pub(crate) struct MorselReadGuards<'a> {
    pub(crate) adj: AdjReadGuards<'a>,
    pub(crate) rels: RelReadGuard<'a>,
    pub(crate) nodes: NodeReadGuard<'a>,
}

impl Graph {
    /// Acquire per-morsel read guards over both directions' delta and sealed
    /// adjacency stores in canonical lock order.
    pub(crate) fn adj_read_guards(&self) -> AdjReadGuards<'_> {
        AdjReadGuards {
            out_delta: self.out_adj.read_guard(),
            out_sealed: self.sealed_out.read_guard(),
            in_delta: self.in_adj.read_guard(),
            in_sealed: self.sealed_in.read_guard(),
        }
    }

    /// Acquire a per-morsel read guard over the relationship version store.
    pub(crate) fn rels_read_guard(&self) -> RelReadGuard<'_> {
        RelReadGuard(self.rels.read_guard())
    }

    /// Acquire a per-morsel read guard over the node version store.
    pub(crate) fn nodes_read_guard(&self) -> NodeReadGuard<'_> {
        NodeReadGuard {
            nodes: self.nodes.read_guard(),
            interner: &self.interner,
        }
    }

    /// Acquire the full adjacency, relationship, and node read guards in
    /// canonical lock order (`out_delta -> out_sealed -> in_delta ->
    /// in_sealed -> rels -> nodes`).
    pub(crate) fn morsel_read_guards(&self) -> MorselReadGuards<'_> {
        let adj = self.adj_read_guards();
        let rels = self.rels_read_guard();
        let nodes = self.nodes_read_guard();
        MorselReadGuards { adj, rels, nodes }
    }
}
