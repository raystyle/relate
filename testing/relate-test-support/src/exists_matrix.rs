//! The committed stores of the unbounded-`EXISTS` regression matrix
//! (REL8-2951), as one edge-list definition: `nodes` `:N` nodes (`id:
//! i`) and the edges between them, in creation order. The two seeded
//! sides of the matrix render this spec — the executor unit matrix's
//! in-memory `Graph` fixtures (`relate-executor`'s
//! `exec::test_support::exists_matrix`) and the integration tests'
//! Cypher seeders (`relate/relate/tests/common/exists_matrix.rs`) — so
//! the
//! stores cannot drift between the unit legs and the PROFILE /
//! engine-differential legs. The edge order is the Cypher seeding's own
//! (each ring fully before the next): the order the PROFILE plan-shape
//! pins' exact BFS counters were recorded against, kept identical when
//! both sides moved onto this spec.

/// One committed store: `nodes` nodes — node `i` carrying `label` and
/// `id: i` — and its edges by node index, in creation order.
pub struct StoreSpec {
    pub nodes: usize,
    pub label: &'static str,
    pub edges: Vec<(usize, usize, &'static str)>,
}

/// The ring+chords edge list `n` nodes share: the cycle edge
/// `i -> i+1` per node and, when `chords`, the chord `i -> i+7` (mod
/// `n`) — the one builder [`cycle_chords`] and the two-blob family's
/// blob A both render, so the two shapes cannot drift apart.
fn ring_chords(n: usize, chords: bool) -> Vec<(usize, usize, &'static str)> {
    let mut edges = Vec::with_capacity(n * 2);
    for i in 0..n {
        edges.push((i, (i + 1) % n, "R"));
    }
    if chords {
        for i in 0..n {
            edges.push((i, (i + 7) % n, "R"));
        }
    }
    edges
}

/// The strongly-connected cycle+chords digraph: `n` `:N` nodes where
/// every node `i` carries the cycle edge `i -> i+1` and the chord
/// `i -> i+7` (mod `n`) — out-degree 2, branching cyclic trails, every
/// pair mutually reachable, so no false verdict exists anywhere on it.
/// The unbounded-EXISTS regression matrix reads its committed 31-node
/// store ([`cycle_chords_31`]) for the true-verdict and self-target
/// legs; the larger sizes (the streaming fail-through pin) prove the
/// materializing engine the probe's fail-through replaced never returns
/// while the seek does.
pub fn cycle_chords(n: usize) -> StoreSpec {
    StoreSpec {
        nodes: n,
        label: "N",
        edges: ring_chords(n, true),
    }
}

/// The committed 31-node [`cycle_chords`] store — the regression
/// matrix's own size.
pub fn cycle_chords_31() -> StoreSpec {
    cycle_chords(31)
}

/// The two-blob family's one builder: blob A (ids 0..19) a cycle+chord
/// digraph like [`cycle_chords_31`] (out-degree 2, or a pure cycle with
/// the chords off), blob B (ids 20..30) a pure cycle (out-degree 1),
/// joined by the one-way bridge `25 -> 5`.
fn two_blob_31(with_chords: bool) -> StoreSpec {
    let mut edges = ring_chords(20, with_chords);
    for i in 20..30 {
        edges.push((i, i + 1, "R"));
    }
    edges.push((30, 20, "R"));
    edges.push((25, 5, "R"));
    StoreSpec {
        nodes: 31,
        label: "N",
        edges,
    }
}

/// The two-blob bridge store: blob A (ids 0..19) a cycle+chord digraph
/// like [`cycle_chords_31`] (out-degree 2), blob B (ids 20..30) a pure
/// cycle (out-degree 1), joined by the one-way bridge `25 -> 5`. Blob A
/// reaches nothing in blob B (the unreachable false-verdict pairs),
/// every blob-B node crosses the bridge (the long witnesses — `26 -> 4`
/// is an 18-hop shortest path), and both blobs cycle (the self-target
/// pairs, including seeds in the degree-1 blob whose walker run crosses
/// the bridge into blob A's branching trails).
pub fn two_blob_bridge_31() -> StoreSpec {
    two_blob_31(true)
}

/// The memory-independence leg's contrast store:
/// [`two_blob_bridge_31`] with blob A's chords removed — the same 31
/// nodes, the same one-way bridge and the same long-witness verdicts,
/// but every pair's trail set is one cycle's linear few where the
/// chords make blob A's exponential. The exists fold's peak charge and
/// wall time over the two must not follow that difference (ADR-0555).
pub fn two_blob_pure_cycles_31() -> StoreSpec {
    two_blob_31(false)
}

/// The committed tree store: 31 `:N` nodes where every node `i > 0`
/// carries the edge `(i - 1) / 2 -> i` — a binary tree, acyclic, so
/// the only closed walks are the undirected out-and-backs that
/// re-traverse one rel. This is the counter-case store of the
/// pair-level witness's self-target boundary (REL8-2951, the
/// rust-review HIGH): over an undirected hop, a self-target's shortest
/// closed walk is the out-and-back `s -r- u -r- s`, which reuses `r`
/// and contains no closed trail at all — a tree answers false where
/// the unsound pair arrival said true — so that one shape keeps the
/// re-arrival rule's per-arrival proofs, and every self-target verdict
/// on this store pins it.
pub fn binary_tree_31() -> StoreSpec {
    StoreSpec {
        nodes: 31,
        label: "N",
        edges: (1..31).map(|i| ((i - 1) / 2, i, "R")).collect(),
    }
}

/// The two-node one-rel digraph `s -r-> v` — the sole group's hop-floor
/// store: `{1,}` has the one-hop witness, `{2,}` needs two distinct rels
/// and answers at the pair-BFS fixpoint.
pub fn two_node_one_rel() -> StoreSpec {
    StoreSpec {
        nodes: 2,
        label: "N",
        edges: vec![(0, 1, "R")],
    }
}

/// The two-node two-rel digraph `s -r1-> v -r2-> s` — the pair-level
/// witness's hop-floor counter-case: every trail from `s` to `v` is the
/// one-hop `r1`, so a `>= 2`-hop floor has no witness while a one-hop
/// floor has one.
pub fn two_node_two_rel() -> StoreSpec {
    StoreSpec {
        nodes: 2,
        label: "N",
        edges: vec![(0, 1, "R"), (1, 0, "R")],
    }
}

/// The self-loop-only node — the multi-rel group's floor counter-case:
/// the only closed walk reuses the one self-loop, so a two-rel round at
/// `{1,}` is no trail.
pub fn self_loop_only() -> StoreSpec {
    StoreSpec {
        nodes: 1,
        label: "N",
        edges: vec![(0, 0, "R")],
    }
}
