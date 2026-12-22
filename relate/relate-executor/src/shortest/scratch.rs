//! Reusable bidirectional BFS scratchpad with lazy generation-stamped dense
//! tree storage.
//!
//! A shortest-path route running across many input rows (for example,
//! `UNWIND ... MATCH SHORTEST 1 (a)-[:R*]->(b)`) hoists one [`BfsScratch`]
//! inside [`RouteCaches`](crate::exec::gpm::RouteCaches) and reuses its
//! hop buffer, frontier queues, and visited trees across rows. When the
//! graph's node-id span fits within the dense cap and the active workspace
//! pool can accommodate it, visited trees promote lazily to a pair of
//! generation-stamped dense arrays (`O(1)` reset per row without clearing
//! memory); under tight memory pools or huge spans, the scratchpad stays
//! silently on its reusable sparse hash maps.

use std::collections::hash_map::Entry;
use std::collections::VecDeque;

use relate_core::tokens::WorkspaceCharge;
use relate_core::{NodeId, RelId, Result};

use crate::graph::HopBuf;
use crate::hash_seed::IdMap;

/// Sparse visited tree: maps each reached node to `(depth, parent)`.
/// The origin has `depth == 0` and `parent == None`.
pub(super) type Tree = IdMap<NodeId, (u32, Option<(NodeId, RelId)>)>;

/// Maximum node-id span eligible for dense promotion (1M nodes → 48 MiB for
/// both bidirectional sides combined).
const BFS_DENSE_MAX_SPAN: usize = 1 << 20;

/// Small-graph span promoted immediately on first shared use (≤ 192 KiB for
/// both bidirectional sides combined).
const SMALL_DENSE_SPAN: usize = 4096;

/// One slot of a generation-stamped dense BFS tree.
///
/// `depth == 0` denotes the BFS root (which has no parent); every non-root
/// node has `depth >= 1` and valid `(parent_node, parent_rel)`.
#[derive(Clone, Copy)]
struct DenseEntry {
    gen: u32,
    depth: u32,
    parent_node: NodeId,
    parent_rel: RelId,
}

const _: () = assert!(std::mem::size_of::<DenseEntry>() == 24);

/// Generation-stamped dense visited table for one side of a bidirectional BFS.
pub(super) struct DenseSide {
    entries: Vec<DenseEntry>,
    gen: u32,
}

impl DenseSide {
    fn new(span: usize) -> Self {
        Self {
            entries: vec![
                DenseEntry {
                    gen: 0,
                    depth: 0,
                    parent_node: 0,
                    parent_rel: 0,
                };
                span
            ],
            gen: 1,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    /// O(1) logical clear by bumping the generation stamp. On `u32::MAX`
    /// wrap-around, clears every slot's generation to `0` and restarts at `1`.
    pub(super) fn reset(&mut self) {
        self.gen = self.gen.wrapping_add(1);
        if self.gen == 0 {
            for entry in &mut self.entries {
                entry.gen = 0;
            }
            self.gen = 1;
        }
    }

    #[inline]
    pub(super) fn contains(&self, id: NodeId) -> bool {
        let Ok(idx) = usize::try_from(id) else {
            return false;
        };
        self.entries
            .get(idx)
            .is_some_and(|entry| entry.gen == self.gen)
    }

    #[inline]
    pub(super) fn get(&self, id: NodeId) -> Option<(u32, Option<(NodeId, RelId)>)> {
        let idx = usize::try_from(id).ok()?;
        let entry = self.entries.get(idx)?;
        if entry.gen != self.gen {
            return None;
        }
        let parent = (entry.depth != 0).then_some((entry.parent_node, entry.parent_rel));
        Some((entry.depth, parent))
    }

    #[inline]
    pub(super) fn insert_if_vacant(
        &mut self,
        id: NodeId,
        depth: u32,
        parent: Option<(NodeId, RelId)>,
    ) -> bool {
        debug_assert_eq!(depth == 0, parent.is_none());
        let Ok(idx) = usize::try_from(id) else {
            return false;
        };
        let Some(entry) = self.entries.get_mut(idx) else {
            return false;
        };
        if entry.gen == self.gen {
            return false;
        }
        let (parent_node, parent_rel) = parent.unwrap_or((0, 0));
        *entry = DenseEntry {
            gen: self.gen,
            depth,
            parent_node,
            parent_rel,
        };
        true
    }
}

/// Both bidirectional dense sides paired with their single workspace charge.
struct DensePair {
    front: DenseSide,
    back: DenseSide,
    _charge: WorkspaceCharge,
}

impl DensePair {
    fn try_new(span: usize) -> Option<Self> {
        let bytes = u64::try_from(span)
            .ok()?
            .checked_mul(2 * std::mem::size_of::<DenseEntry>() as u64)?;
        let charge = WorkspaceCharge::try_retain_with(|| bytes)?;
        Some(Self {
            front: DenseSide::new(span),
            back: DenseSide::new(span),
            _charge: charge,
        })
    }

    fn len(&self) -> usize {
        self.front.len()
    }

    fn reset(&mut self) {
        self.front.reset();
        self.back.reset();
    }
}

/// Unified view over either a generation-stamped [`DenseSide`] or a reusable
/// sparse [`Tree`].
pub(super) enum TreeView<'s> {
    Dense(&'s mut DenseSide),
    Sparse(&'s mut Tree),
}

impl TreeView<'_> {
    #[inline]
    pub(super) fn get(&self, id: NodeId) -> Option<(u32, Option<(NodeId, RelId)>)> {
        match self {
            TreeView::Dense(d) => d.get(id),
            TreeView::Sparse(m) => m.get(&id).copied(),
        }
    }

    #[inline]
    pub(super) fn insert_root(&mut self, origin: NodeId) {
        match self {
            TreeView::Dense(d) => {
                let inserted = d.insert_if_vacant(origin, 0, None);
                debug_assert!(inserted, "origin id must fit within dense span");
            }
            TreeView::Sparse(m) => {
                m.insert(origin, (0, None));
            }
        }
    }

    /// Insert `(depth, parent)` for `id` if `id` is not yet visited and
    /// `admit()` returns `Ok(true)`. Returns `Ok(true)` iff inserted.
    #[inline]
    pub(super) fn try_insert_with(
        &mut self,
        id: NodeId,
        depth: u32,
        parent: Option<(NodeId, RelId)>,
        admit: impl FnOnce() -> Result<bool>,
    ) -> Result<bool> {
        match self {
            TreeView::Dense(d) => {
                if d.contains(id) {
                    return Ok(false);
                }
                if !admit()? {
                    return Ok(false);
                }
                Ok(d.insert_if_vacant(id, depth, parent))
            }
            TreeView::Sparse(m) => match m.entry(id) {
                Entry::Occupied(_) => Ok(false),
                Entry::Vacant(v) => {
                    if !admit()? {
                        return Ok(false);
                    }
                    v.insert((depth, parent));
                    Ok(true)
                }
            },
        }
    }

    /// Number of visited nodes when backed by a sparse map, or `0` when dense
    /// (dense promotion has already occurred).
    #[inline]
    pub(super) fn sparse_len(&self) -> usize {
        match self {
            TreeView::Dense(_) => 0,
            TreeView::Sparse(m) => m.len(),
        }
    }
}

/// Disjoint mutable handles borrowed out of [`BfsScratch`] for one
/// bidirectional BFS run.
pub(super) struct BidirBorrow<'s> {
    pub(super) hop_buf: &'s mut HopBuf,
    pub(super) front_q: &'s mut VecDeque<(NodeId, u32)>,
    pub(super) back_q: &'s mut VecDeque<(NodeId, u32)>,
    pub(super) front_tree: TreeView<'s>,
    pub(super) back_tree: TreeView<'s>,
}

/// Reusable scratchpad hoisted per shortest-path clause inside `RouteCaches`.
///
/// The backing state is lazily boxed on first use so `RouteCaches` (and the
/// `PathFilters` enum that embeds it) pays only one pointer when a GPM
/// pattern does not run a shortest-path search.
#[derive(Default)]
pub(crate) struct BfsScratch {
    state: Option<Box<BfsScratchState>>,
}

enum BfsStorage {
    Sparse { total_visited: usize },
    Dense(DensePair),
    DenseRefused,
}

impl Default for BfsStorage {
    fn default() -> Self {
        Self::Sparse { total_visited: 0 }
    }
}

impl BfsStorage {
    fn select_dense(&mut self, span: usize, allow_dense: bool) -> Option<&mut DensePair> {
        self.select_dense_with(span, allow_dense, DensePair::try_new)
    }

    fn select_dense_with(
        &mut self,
        span: usize,
        allow_dense: bool,
        try_alloc: impl FnOnce(usize) -> Option<DensePair>,
    ) -> Option<&mut DensePair> {
        if !allow_dense || span == 0 {
            return None;
        }
        match self {
            Self::Dense(pair) => {
                if span <= pair.len() {
                    pair.reset();
                    note_dense_reset();
                    Some(pair)
                } else {
                    None
                }
            }
            Self::DenseRefused => None,
            Self::Sparse { total_visited } => {
                if !should_promote(span, *total_visited) {
                    return None;
                }
                match try_alloc(span) {
                    Some(pair) => {
                        *self = Self::Dense(pair);
                        note_dense_promotion();
                        match self {
                            Self::Dense(pair) => Some(pair),
                            Self::Sparse { .. } | Self::DenseRefused => {
                                unreachable!("BfsStorage was just promoted to Dense")
                            }
                        }
                    }
                    None => {
                        *self = Self::DenseRefused;
                        None
                    }
                }
            }
        }
    }

    fn record_visited(&mut self, visited: usize) {
        if let Self::Sparse { total_visited } = self {
            *total_visited = total_visited.saturating_add(visited);
        }
    }
}

#[derive(Default)]
struct BfsScratchState {
    hop_buf: HopBuf,
    front_q: VecDeque<(NodeId, u32)>,
    back_q: VecDeque<(NodeId, u32)>,
    front_map: Tree,
    back_map: Tree,
    storage: BfsStorage,
    runs: u32,
}

impl BfsScratch {
    fn state_mut(&mut self) -> &mut BfsScratchState {
        self.state.get_or_insert_with(Default::default)
    }

    /// Borrow the hoisted hop buffer, lazily allocating the scratchpad state.
    pub(super) fn hop_buf_mut(&mut self) -> &mut HopBuf {
        &mut self.state_mut().hop_buf
    }

    /// Prepare queues and visited trees for a bidirectional BFS over a view
    /// whose node ids are strictly less than `span`.
    ///
    /// When `allow_dense` is true, promotes to generation-stamped dense arrays
    /// once the adaptive threshold is met and the workspace pool grants the
    /// charge; falls back cleanly to reusable sparse maps otherwise or if
    /// `span` has grown past an existing dense allocation.
    pub(super) fn prepare_bidir(&mut self, span: usize, allow_dense: bool) -> BidirBorrow<'_> {
        let state = self.state_mut();
        if state.runs > 0 {
            note_reuse();
        }
        state.front_q.clear();
        state.back_q.clear();

        let (front_tree, back_tree) =
            if let Some(pair) = state.storage.select_dense(span, allow_dense) {
                (
                    TreeView::Dense(&mut pair.front),
                    TreeView::Dense(&mut pair.back),
                )
            } else {
                state.front_map.clear();
                state.back_map.clear();
                (
                    TreeView::Sparse(&mut state.front_map),
                    TreeView::Sparse(&mut state.back_map),
                )
            };

        BidirBorrow {
            hop_buf: &mut state.hop_buf,
            front_q: &mut state.front_q,
            back_q: &mut state.back_q,
            front_tree,
            back_tree,
        }
    }

    /// Record completion of one bidirectional BFS run for reuse and promotion
    /// accounting.
    pub(super) fn finish_bidir(&mut self, visited: usize) {
        let state = self.state_mut();
        state.runs = state.runs.saturating_add(1);
        state.storage.record_visited(visited);
    }
}

#[inline]
fn should_promote(span: usize, total_visited: usize) -> bool {
    if span == 0 || span > BFS_DENSE_MAX_SPAN {
        return false;
    }
    span <= SMALL_DENSE_SPAN || total_visited >= span / 4
}

#[cfg(test)]
thread_local! {
    static BFS_REUSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static BFS_DENSE_PROMOTIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static BFS_DENSE_RESETS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_reuse() {
    BFS_REUSES.with(|c| c.set(c.get() + 1));
}

#[cfg(not(test))]
fn note_reuse() {}

#[cfg(test)]
fn note_dense_promotion() {
    BFS_DENSE_PROMOTIONS.with(|c| c.set(c.get() + 1));
}

#[cfg(not(test))]
fn note_dense_promotion() {}

#[cfg(test)]
fn note_dense_reset() {
    BFS_DENSE_RESETS.with(|c| c.set(c.get() + 1));
}

#[cfg(not(test))]
fn note_dense_reset() {}

/// Take and reset this thread's `(reuses, dense_promotions, dense_resets)`
/// counters for [`BfsScratch`].
#[cfg(test)]
pub(crate) fn take_bfs_scratch_stats() -> (u64, u64, u64) {
    (
        BFS_REUSES.with(|c| c.replace(0)),
        BFS_DENSE_PROMOTIONS.with(|c| c.replace(0)),
        BFS_DENSE_RESETS.with(|c| c.replace(0)),
    )
}

#[cfg(test)]
mod tests {
    use relate_core::tokens::LedgerGuard;

    use super::*;
    use crate::test_support::capped_ledger;

    #[test]
    fn dense_side_insert_get_reset_and_generation_wrap() {
        let mut side = DenseSide::new(8);
        assert_eq!(side.get(0), None);
        assert!(side.insert_if_vacant(0, 0, None));
        assert!(!side.insert_if_vacant(0, 0, None));
        assert_eq!(side.get(0), Some((0, None)));

        assert!(side.insert_if_vacant(3, 1, Some((0, 42))));
        assert_eq!(side.get(3), Some((1, Some((0, 42)))));
        assert_eq!(side.get(99), None);
        assert!(!side.insert_if_vacant(99, 1, Some((0, 1))));
        assert!(!side.insert_if_vacant(-1, 1, Some((0, 1))));

        // Regular O(1) reset clears all entries logically.
        side.reset();
        assert_eq!(side.get(0), None);
        assert_eq!(side.get(3), None);

        // Force generation to u32::MAX, insert an entry, then wrap around.
        side.gen = u32::MAX;
        assert!(side.insert_if_vacant(5, 2, Some((3, 7))));
        assert_eq!(side.get(5), Some((2, Some((3, 7)))));

        side.reset();
        assert_eq!(side.gen, 1);
        assert_eq!(side.get(5), None);
        assert!(side.entries.iter().all(|e| e.gen == 0));

        // Entries remain usable after wrap.
        assert!(side.insert_if_vacant(5, 0, None));
        assert_eq!(side.get(5), Some((0, None)));
    }

    #[test]
    fn tight_memory_pool_falls_back_to_sparse_without_error() {
        let _ = take_bfs_scratch_stats();
        // Pool smaller than a 4096-node DensePair (4096 * 48 = 196_608 bytes).
        let mut ledger = capped_ledger(4096);
        let _guard = LedgerGuard::install(&mut ledger);

        let mut scratch = BfsScratch::default();
        {
            let borrow = scratch.prepare_bidir(4096, true);
            assert!(
                matches!(borrow.front_tree, TreeView::Sparse(_)),
                "expected sparse fallback under tight pool"
            );
            assert!(matches!(borrow.back_tree, TreeView::Sparse(_)));
        }
        scratch.finish_bidir(10);

        // Speculative refusal must NOT latch the ledger's sticky error.
        assert!(
            relate_core::tokens::poll().is_ok(),
            "dense fallback must not poison the token ledger"
        );
        let (reuses, promotions, resets) = take_bfs_scratch_stats();
        assert_eq!((reuses, promotions, resets), (0, 0, 0));

        // Subsequent run reuses the sparse maps cleanly.
        {
            let borrow = scratch.prepare_bidir(4096, true);
            assert!(matches!(borrow.front_tree, TreeView::Sparse(_)));
        }
        scratch.finish_bidir(10);
        assert!(relate_core::tokens::poll().is_ok());
        let (reuses, promotions, resets) = take_bfs_scratch_stats();
        assert_eq!((reuses, promotions, resets), (1, 0, 0));
    }

    #[test]
    fn adaptive_promotion_waits_for_threshold_and_handles_span_growth() {
        let _ = take_bfs_scratch_stats();
        let mut scratch = BfsScratch::default();
        let span = SMALL_DENSE_SPAN + 4096; // 8192 -> threshold = 2048

        // Run 1: total_visited = 0 < 2048 -> stays Sparse.
        {
            let borrow = scratch.prepare_bidir(span, true);
            assert!(matches!(borrow.front_tree, TreeView::Sparse(_)));
        }
        scratch.finish_bidir(1000);

        // Run 2: total_visited = 1000 < 2048 -> still Sparse.
        {
            let borrow = scratch.prepare_bidir(span, true);
            assert!(matches!(borrow.front_tree, TreeView::Sparse(_)));
        }
        scratch.finish_bidir(1100);

        // Run 3: total_visited = 2100 >= 2048 -> promotes to Dense.
        {
            let borrow = scratch.prepare_bidir(span, true);
            assert!(matches!(borrow.front_tree, TreeView::Dense(_)));
        }
        scratch.finish_bidir(0);

        // Run 4: reuses and resets Dense.
        {
            let borrow = scratch.prepare_bidir(span, true);
            assert!(matches!(borrow.front_tree, TreeView::Dense(_)));
        }
        scratch.finish_bidir(0);

        // Run 5: span grows past allocated dense capacity -> safe Sparse fallback.
        {
            let mut borrow = scratch.prepare_bidir(span + 10, true);
            assert!(matches!(borrow.front_tree, TreeView::Sparse(_)));
            borrow.front_tree.insert_root((span + 5) as NodeId);
            assert_eq!(borrow.front_tree.get((span + 5) as NodeId), Some((0, None)));
        }
        scratch.finish_bidir(1);

        let (reuses, promotions, resets) = take_bfs_scratch_stats();
        assert_eq!(reuses, 4);
        assert_eq!(promotions, 1);
        assert_eq!(resets, 1);
    }
}

#[cfg(test)]
mod model_check;
