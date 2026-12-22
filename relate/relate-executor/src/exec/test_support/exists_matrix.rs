//! The REL8-2951 exists-matrix stores, executor side: the committed
//! edge-list specs (`relate-test-support`'s `exists_matrix`, the one
//! definition the integration tests' Cypher seeders render too) as
//! in-memory `Graph`s — the unit matrix's own fixtures, kept in their
//! own home beside the general-purpose graph builders.

use relate_test_support::exists_matrix;

use super::graphs::build;
use crate::graph::Graph;

/// The REL8-2951 fixtures' one rendering: a committed store's edge-list
/// spec (`relate-test-support`'s `exists_matrix`, the one definition the
/// integration tests' Cypher seeders render too) as an in-memory
/// [`Graph`].
fn graph_of(spec: &exists_matrix::StoreSpec) -> Graph {
    let label = [spec.label];
    let labels = vec![&label[..]; spec.nodes];
    build(&labels, &spec.edges).graph
}

/// The REL8-2951 strongly-connected fixture, at any size — the
/// cycle+chords digraph whose shape `exists_matrix::cycle_chords`
/// states once. The larger sizes (the streaming fail-through pin) prove
/// the materializing engine the probe's fail-through replaced never
/// returns while the seek does.
pub(crate) fn cycle_chords(n: usize) -> Graph {
    graph_of(&exists_matrix::cycle_chords(n))
}

/// The committed 31-node store of [`cycle_chords`] — the regression
/// matrix's own size.
pub(crate) fn cycle_chords_31() -> Graph {
    graph_of(&exists_matrix::cycle_chords_31())
}

/// The REL8-2951 two-blob bridge fixture — branching blob A, pure-cycle
/// blob B, the one-way bridge `25 -> 5`; the shape
/// `exists_matrix::two_blob_bridge_31` states once.
pub(crate) fn two_blob_bridge_31() -> Graph {
    graph_of(&exists_matrix::two_blob_bridge_31())
}

/// The memory-independence leg's contrast store —
/// `exists_matrix::two_blob_pure_cycles_31`, the two-blob store with
/// blob A's chords removed (same 31 nodes, linear trail sets where the
/// chords make blob A's exponential).
pub(crate) fn two_blob_pure_cycles_31() -> Graph {
    graph_of(&exists_matrix::two_blob_pure_cycles_31())
}

/// The REL8-2951 counter-case fixture —
/// `exists_matrix::binary_tree_31`, the committed acyclic store whose
/// only closed walks are the undirected out-and-backs: the graph that
/// pins the pair-level witness's self-target boundary.
pub(crate) fn binary_tree_31() -> Graph {
    graph_of(&exists_matrix::binary_tree_31())
}

/// The two-node two-rel digraph `s -r1-> v -r2-> s` — the pair-level
/// witness's hop-floor counter-case: every trail from `s` to `v` is the
/// one-hop `r1`, so a `>= 2`-hop floor has no witness while a one-hop
/// floor has one. The shape `exists_matrix::two_node_two_rel` states
/// once.
pub(crate) fn two_node_two_rel() -> Graph {
    graph_of(&exists_matrix::two_node_two_rel())
}

/// The two-node one-rel digraph `s -r-> v` — the sole group's hop-floor
/// store: `{1,}` has the one-hop witness, `{2,}` needs two distinct rels
/// and answers at the pair-BFS fixpoint. The shape
/// `exists_matrix::two_node_one_rel` states once.
pub(crate) fn two_node_one_rel() -> Graph {
    graph_of(&exists_matrix::two_node_one_rel())
}

/// The self-loop-only node — the multi-rel group's floor counter-case:
/// the only closed walk reuses the one self-loop, so a two-rel round at
/// `{1,}` is no trail. The shape `exists_matrix::self_loop_only` states
/// once.
pub(crate) fn self_loop_only() -> Graph {
    graph_of(&exists_matrix::self_loop_only())
}
