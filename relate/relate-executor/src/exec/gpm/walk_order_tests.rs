//! Golden order and counter pins for the walk machine (ADR-0758 §2): the
//! machine replaced three recursive walks, and its contract is that it
//! enumerates identically — the same sink-call order (row order, cap
//! halts, probe answers), the same admission and predicate call points,
//! the same PROFILE tallies. These pins were captured from the recursive
//! engine before the rewrite, on the fixture below, over every spelling
//! the machine serves: bracket var-length, postfix quantifier, QPP group,
//! mixed patterns, pre-bound trails, REPEATABLE ELEMENTS, and the
//! path-variable cap that rides the walk. The fixture is built by the
//! same statements the capture ran, so the store layout — the adjacency
//! order the DFS reads — is identical by construction.

use super::*;
use crate::exec::test_support::{exec_autocommit, exec_cypher, int_cell};
use crate::graph::Graph;

/// The branching fixture: a spine `0-1-2-3-4` with a second route into 3
/// (`1-5-3`) and a second route into 4 (`2-6-4`), so a var-length walk
/// branches and backtracks — three trails reach 4, in an order the goldens
/// pin. Built by the same statements the recursive engine's capture ran,
/// so the store layout — the adjacency order the DFS reads — is identical
/// by construction.
fn branching() -> Graph {
    let g = Graph::default();
    exec_autocommit(&g, "UNWIND range(0, 6) AS i CREATE (:C {id: i})").unwrap();
    exec_autocommit(
        &g,
        "UNWIND [[0,1],[1,2],[2,3],[3,4],[1,5],[5,3],[2,6],[6,4]] AS p \
         MATCH (a:C {id: p[0]}), (b:C {id: p[1]}) \
         CREATE (a)-[:NEXT_TO]->(b)",
    )
    .unwrap();
    g
}

/// Every integer of `q`'s rows over `g`, in row order — the columns
/// flattened left to right and list cells flattened element-wise, so a
/// multi-column or list-valued pin reads as one vector.
fn ids(g: &Graph, q: &str) -> Vec<i64> {
    fn cells(value: &Value, out: &mut Vec<i64>) {
        match value {
            Value::List(xs) => xs.iter().for_each(|x| cells(x, out)),
            other => out.push(int_cell(other).expect("an integer cell")),
        }
    }
    let mut out = Vec::new();
    for cell in exec_cypher(g, q).rows.iter().flat_map(|row| row.iter()) {
        cells(cell, &mut out);
    }
    out
}

/// The plain var-length bracket spelling enumerates in the recursive
/// engine's DFS order: every stop along the first branch before the
/// branch's own backtrack.
#[test]
fn var_length_bracket_order_is_pinned() {
    let g = branching();
    assert_eq!(
        ids(&g, "MATCH (s:C {id:0})-[:NEXT_TO*]->(e:C) RETURN e.id"),
        vec![1, 5, 3, 4, 2, 6, 4, 3, 4]
    );
}

/// A filtered endpoint declines the frontier (conjunct) and the walk
/// answers it; three trails reach 4.
#[test]
fn var_length_filtered_endpoint_counts_the_three_trails() {
    let g = branching();
    assert_eq!(
        ids(
            &g,
            "MATCH (s:C {id:0})-[:NEXT_TO*]->(e:C {id:4}) RETURN count(*)"
        ),
        vec![3]
    );
}

/// The quantified group spelling enumerates in the recursive engine's
/// order — the repetition levels' interleaving, not a level-by-level
/// concatenation.
#[test]
fn qpp_group_order_is_pinned() {
    let g = branching();
    assert_eq!(
        ids(
            &g,
            "MATCH (s:C {id:0}) (()-[:NEXT_TO]->()){1,3} (e:C) RETURN e.id"
        ),
        vec![1, 5, 3, 2, 6, 3]
    );
}

/// The postfix quantifier spelling — the rel arm's own expansion —
/// enumerates the same order the quantified group spelling does over the
/// same shape.
#[test]
fn postfix_quantifier_order_is_pinned() {
    let g = branching();
    assert_eq!(
        ids(&g, "MATCH (s:C {id:0})-[:NEXT_TO]->{1,3}(e:C) RETURN e.id"),
        vec![1, 5, 3, 2, 6, 3]
    );
}

/// A mixed pattern — a plain rel, a bounded var-length, a plain rel —
/// pins the element walk's in-place advance across expansions.
#[test]
fn mixed_pattern_order_is_pinned() {
    let g = branching();
    assert_eq!(
        ids(
            &g,
            "MATCH (a:C {id:0})-[:NEXT_TO]->(b:C)-[:NEXT_TO*1..2]->(c:C)-[:NEXT_TO]->(d:C) \
             RETURN d.id"
        ),
        vec![3, 4, 6, 3, 4, 4]
    );
}

/// A bound path variable declines the frontier (path consumer) and the
/// walk reconstructs each trail in enumeration order.
#[test]
fn path_variable_order_is_pinned() {
    let g = branching();
    assert_eq!(
        ids(
            &g,
            "MATCH p = (s:C {id:0})-[:NEXT_TO*]->(e:C {id:4}) \
             RETURN [n IN nodes(p) | n.id]"
        ),
        vec![0, 1, 5, 3, 4, 0, 1, 2, 6, 4, 0, 1, 2, 3, 4]
    );
}

/// A cap riding the walk (the path-variable shape) halts the enumeration
/// at the cap, in the walk's own order, with answers left past the cap —
/// three more paths of at most three hops follow the third row, so the
/// pin covers the early halt, not just the enumeration's end. The
/// quantified group keeps the shape on the machine: the frontier
/// declines it, where the plain var-length spelling of the same capped
/// path list now rides the frontier NFA's level order (the rebase moved
/// that spelling off the walk, and the carrying-row decline the `WITH`
/// prefix used to buy no longer holds). The rows were verified
/// row-for-row against main's engine when the rebase moved the routing.
#[test]
fn a_path_bound_cap_halts_in_walk_order() {
    let g = branching();
    assert_eq!(
        crate::exec::frontier::with_frontier_disabled(|| {
            ids(
                &g,
                "WITH 0 AS start MATCH p = (s:C {id: start}) (()-[:NEXT_TO]->()){1,3} (e:C) \
                 RETURN [n IN nodes(p) | n.id] LIMIT 3",
            )
        }),
        vec![0, 1, 0, 1, 5, 0, 1, 5, 3]
    );
}

/// REPEATABLE ELEMENTS takes the same machine (the rel-uniqueness gate
/// is the only difference) and enumerates in the same order.
#[test]
fn repeatable_elements_order_is_pinned() {
    let g = branching();
    assert_eq!(
        ids(
            &g,
            "MATCH REPEATABLE ELEMENTS (s:C {id:0})-[:NEXT_TO*1..3]->(e:C) RETURN e.id"
        ),
        vec![1, 5, 3, 2, 6, 3]
    );
}

/// A named inner element binds the group list (the accumulated
/// vocabulary), in the repetition levels' order.
#[test]
fn group_list_order_is_pinned() {
    let g = branching();
    assert_eq!(
        ids(
            &g,
            "MATCH (s:C {id:0}) ((x)-[:NEXT_TO]->(y)){1,2} (e:C) \
             RETURN e.id, size(y)"
        ),
        vec![1, 1, 5, 2, 2, 2]
    );
}

/// A pre-bound group list (the legacy exact-trail pin) walks exactly the
/// pinned trail.
#[test]
fn prebound_trail_walks_exactly_it() {
    let g = branching();
    assert_eq!(
        ids(
            &g,
            "MATCH (a:C {id:0})-[r1:NEXT_TO]->(m)-[r2:NEXT_TO]->(b:C {id:2}) \
             WITH [r1, r2] AS rs \
             MATCH (x:C {id:0})-[rs:NEXT_TO*]->(y:C) RETURN y.id"
        ),
        vec![2]
    );
}

/// The postfix quantifier and the quantified group spellings agree on the
/// three-trail answer, and the profile tallies the recursive engine
/// produced are the machine's: nine walked relationships for the
/// filtered-endpoint bracket shape (every edge of the three trails,
/// counted once per walk), six for the quantified group shape.
#[test]
fn walk_tallies_match_the_recursive_engine() {
    let g = branching();
    let walks = |q: &str| {
        let _ = super::super::take_neighbor_walks();
        exec_cypher(&g, q);
        super::super::take_neighbor_walks()
    };
    assert_eq!(
        walks("MATCH (s:C {id:0})-[:NEXT_TO*]->(e:C {id:4}) RETURN count(*)"),
        9,
        "the bracket shape walks the same edges the recursive engine did"
    );
    assert_eq!(
        walks("MATCH (s:C {id:0}) (()-[:NEXT_TO]->()){1,3} (e:C) RETURN count(*)"),
        6,
        "the quantified group shape walks the same edges the recursive engine did"
    );
    assert_eq!(
        walks("MATCH (s:C {id:0})-[:NEXT_TO]->{1,3}(e:C {id:4}) RETURN count(*)"),
        6,
        "the postfix shape walks the same edges the recursive engine did"
    );
}
