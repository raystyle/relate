//! The two-hop tally fold's suite (REL8-2214): the fold answers what the
//! kernels-stood-down walker answers, engages exactly where its gates say,
//! visits edges in proportion to the first-hop edges and the distinct
//! middle nodes (never the path count), and keeps counting exactly when
//! its memo is full.

use crate::graph::Graph;

use super::super::take_neighbor_walks;
use super::super::test_support::{count_of, exec_autocommit, try_exec_cypher, Builder};
use super::{adversarial_graph, differential, ExpectedEngagement};

/// One hub with `n` in-spokes and `n` out-spokes: `n * n` two-hop paths
/// through one middle node.
fn hub(n: usize) -> Graph {
    let g = Builder::new().done();
    exec_autocommit(
        &g,
        &format!(
            "CREATE (m:Mid {{k: 1}})
             WITH m UNWIND range(1, {n}) AS i
             CREATE (:S {{i: i}})-[:R]->(m), (m)-[:T]->(:E {{i: i}})"
        ),
    )
    .unwrap();
    g
}

/// The hub graph's one statement.
const HUB_QUERY: &str = "MATCH (a:S)-[:R]->(m:Mid)-[:T]->(b:E) RETURN count(*)";

#[test]
fn the_tally_matches_the_walker_across_types_directions_and_predicates() {
    let g = adversarial_graph();
    let mut nonzero = 0usize;
    for q in [
        // same type, both ways, with the head and the middle labelled
        "MATCH (a:U)-[:F]->(m:U)-[:F]->(b) RETURN count(*)",
        "MATCH (a:U)<-[:F]-(m:U)<-[:F]-(b) RETURN count(*)",
        // different types per hop
        "MATCH (a:U)-[:F]->(m)-[:G]->(b) RETURN count(*)",
        "MATCH (a:U)-[:G]->(m)-[:F]->(b) RETURN count(b)",
        // a predicate at the start, the middle and the end
        "MATCH (a:U {id:'a'})-[:F]->(m)-[:F]->(b) RETURN count(*)",
        "MATCH (a:U)-[:F]->(m)-[:F]->(b) WHERE m.id <> 'a' RETURN count(*)",
        "MATCH (a:U)-[:F]->(m)-[:F]->(b) WHERE b.id <> 'a' RETURN count(*)",
        "MATCH (a:U)-[:F]->(m)-[:F]->(b) WHERE m.id <> 'a' AND b.id <> 'b' RETURN count(*)",
        // named rels and an unlabelled head
        "MATCH (a)-[r1:F]->(m:U)-[r2:F]->(b:U) RETURN count(*)",
        // the exact `*2` spelling unrolls to the same two hops
        "MATCH (a:U)-[:F*2]->(b) RETURN count(*)",
    ] {
        let result = differential(&g, q, ExpectedEngagement::Engaged);
        nonzero += usize::from(count_of(&result) > 0);
    }
    assert!(nonzero > 0, "the corpus never answered nonzero");
}

#[test]
fn a_self_loop_at_the_start_excludes_its_own_rel() {
    // `a` carries a self-loop; the first hop may arrive back at `a`, and
    // its rel must not be reused by the second hop. Two nodes, so the
    // answer is small enough to state.
    let g = Builder::new().done();
    exec_autocommit(
        &g,
        "CREATE (a:N {k: 1}), (b:N {k: 2}),
                (a)-[:L]->(a), (a)-[:L]->(b), (b)-[:L]->(a)",
    )
    .unwrap();
    // Walk-by-walk, rels pairwise distinct: from `a` the first hops are
    // loop, a->b; from `b` the first hop is b->a.
    //   a -loop-> a, second hop over {a->b, a->loop excluded}: 1
    //   a -a->b-> b, second hop over {b->a}: 1
    //   b -b->a-> a, second hop over {loop, a->b}: 2
    let result = differential(
        &g,
        "MATCH (x:N)-[:L]->(y:N)-[:L]->(z:N) RETURN count(*)",
        ExpectedEngagement::Engaged,
    );
    assert_eq!(count_of(&result), 4);
}

#[test]
fn opposite_directions_and_undirected_hops_match_the_walker() {
    let g = adversarial_graph();
    for q in [
        // opposite directions and undirected hops are served by morsel_pipeline_count
        "MATCH (a:U)-[:F]->(m)<-[:F]-(b) RETURN count(*)",
        "MATCH (a:U)<-[:F]-(m)-[:F]->(b) RETURN count(*)",
        "MATCH (a:U)-[:F]-(m)-[:F]-(b) RETURN count(*)",
    ] {
        differential(&g, q, ExpectedEngagement::Engaged);
    }
}

#[test]
fn disjunctive_rel_types_engage_tally_and_match_the_walker() {
    let g = adversarial_graph();
    differential(
        &g,
        "MATCH (a:U)-[:F|G]->(m)-[:F|G]->(b) RETURN count(*)",
        ExpectedEngagement::Engaged,
    );
}

#[test]
fn edge_visits_follow_the_edges_not_the_paths() {
    // 400 x 400 = 160,000 paths through one middle node; past the memo's
    // short warm-up the tally is read, not re-walked, so the visits stay
    // an order of magnitude under the path count.
    let g = hub(400);
    let result = differential(&g, HUB_QUERY, ExpectedEngagement::Engaged);
    assert_eq!(count_of(&result), 160_000);
    // `differential` ran both the kernel and the walker; run the kernel
    // path alone for the visit count.
    take_neighbor_walks();
    let again = try_exec_cypher(&g, HUB_QUERY).unwrap();
    assert_eq!(count_of(&again), 160_000);
    let walks = take_neighbor_walks();
    assert!(
        walks <= 10_000,
        "the fold must visit edges, not paths: {walks} walked rels for 160,000 paths"
    );
}

#[test]
fn filtered_two_hop_streams_under_tight_expression_budget() {
    // Streaming morsel_pipeline_count answers filtered 2-hop chains without
    // retaining an unbounded start-candidate list (ADR-0555).
    let mut g = hub(50);
    g.configure_expression_memory_limit(Some(4_096));
    let res = try_exec_cypher(
        &g,
        "MATCH (a:S)-[:R]->(m:Mid)-[:T]->(b:E) WHERE a.i > 0 AND b.i > 0 RETURN count(*)",
    )
    .expect("streaming 2-hop count fits within a small expression budget");
    assert_eq!(count_of(&res), 2_500);
}
