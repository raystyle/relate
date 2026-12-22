//! REL8-2951's committed exists-matrix stores, seeded through Cypher
//! from the one edge-list definition both sides of the matrix render
//! (`relate-test-support`'s `exists_matrix` — the executor unit matrix's
//! in-memory `Graph` fixtures render the same spec): the PROFILE
//! plan-shape file and the engine-differential binary's one shared
//! seed, shape-identical to the unit fixtures by construction.

use relate_test_support::exists_matrix::{self, StoreSpec};

use super::rows::run;

/// The committed 31-node cycle+chords store — the shape
/// `exists_matrix::cycle_chords_31` states once: strongly connected,
/// out-degree 2, every pair mutually reachable.
pub fn cycle_chords_31(conn: &mut relate::Connection) {
    seed(conn, &exists_matrix::cycle_chords_31());
}

/// The committed two-blob bridge store — the shape
/// `exists_matrix::two_blob_bridge_31` states once: branching blob A,
/// pure-cycle blob B, the one-way bridge `25 -> 5`.
pub fn two_blob_bridge_31(conn: &mut relate::Connection) {
    seed(conn, &exists_matrix::two_blob_bridge_31());
}

/// The committed tree store — the shape `exists_matrix::binary_tree_31`
/// states once: 31 nodes in a binary tree, acyclic, whose only closed
/// walks are the undirected out-and-backs (the pair-level witness's
/// self-target counter-case).
pub fn binary_tree_31(conn: &mut relate::Connection) {
    seed(conn, &exists_matrix::binary_tree_31());
}

/// The committed two-node one-rel digraph — the shape
/// `exists_matrix::two_node_one_rel` states once: the sole group's
/// hop-floor store.
pub fn two_node_one_rel(conn: &mut relate::Connection) {
    seed(conn, &exists_matrix::two_node_one_rel());
}

/// The committed two-node two-rel digraph — the shape
/// `exists_matrix::two_node_two_rel` states once: the pair-level
/// witness's hop-floor counter-case.
pub fn two_node_two_rel(conn: &mut relate::Connection) {
    seed(conn, &exists_matrix::two_node_two_rel());
}

/// One committed store, rendered: the spec's nodes and edges as one
/// pattern `CREATE` — the clause list built and joined, node variables
/// by index then every edge between them in the spec's creation order —
/// so the Cypher side spells no shape of its own, only the rendering.
fn seed(conn: &mut relate::Connection, spec: &StoreSpec) {
    let mut items = Vec::with_capacity(spec.nodes + spec.edges.len());
    for i in 0..spec.nodes {
        items.push(format!("(n{i}:{} {{id: {i}}})", spec.label));
    }
    for &(from, to, t) in &spec.edges {
        items.push(format!("(n{from})-[:{t}]->(n{to})"));
    }
    run(conn, &format!("CREATE {}", items.join(", ")));
}
