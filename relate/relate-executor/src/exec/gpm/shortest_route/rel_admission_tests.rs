//! ADR-0776 conformance: relationship predicates ride the shortest-route
//! search. The pattern's inline rel `WHERE` and property map, and the
//! function spellings' universal per-relationship clause folds, compile
//! into a per-relationship admission the shared search consults — every
//! test pins the routing (the route ran), the answers (parity with the
//! forced GPM walk, whose per-edge check is the same predicate), and the
//! boundary (what declines keeps the walk).

use std::collections::BTreeMap;

use relate_core::Value::{self, Int};

use crate::exec::test_support::{exec_autocommit, Builder};
use crate::graph::Graph;

use super::fixtures::{
    gpm, guard_accepts, parity, parity_params, run, run_params, shortcut, sorted,
};

/// A quantified hop's inline rel `WHERE` takes the route (ADR-0776) and
/// answers what GPM's per-edge walk answers. The shortcut's 0→3 trails
/// are 0-1-2-3 over relationships k 0,1,2 and 0-4-3 over k 3,4: cutting
/// k 3 leaves the longer chain, cutting k 0 leaves the shortcut, and an
/// always-true predicate is the shape whose whole cost used to be the
/// decline.
#[test]
fn inner_rel_where_takes_the_route() {
    let g = shortcut();
    for q in [
        "MATCH p = ANY SHORTEST (a {id: 0})-[r:R WHERE r.k <> 3]->{1,3}(b {id: 3}) RETURN length(p)",
        "MATCH p = ALL SHORTEST (a {id: 0})-[r:R WHERE r.k <> 3]->{1,3}(b {id: 3}) RETURN length(p)",
        "MATCH p = ANY SHORTEST (a {id: 0})-[r:R WHERE r.k >= 0]->{1,3}(b {id: 3}) RETURN length(p)",
        // Clause spelling beside the inline one, incoming direction.
        "MATCH (a {id: 0}), (b {id: 3}) \
         MATCH p = SHORTEST 1 (a)<-[r:R WHERE r.k <> 4]-{1,3}(b) RETURN length(p)",
    ] {
        assert!(guard_accepts(q), "guard rejected {q}");
        parity(&g, q);
    }
    // The cut answers: k 3 gone leaves the 3-hop chain, k 0 gone leaves
    // the 2-hop shortcut.
    let q = "MATCH p = ANY SHORTEST (a {id: 0})-[r:R WHERE r.k <> 3]->{1,3}(b {id: 3}) RETURN length(p)";
    let (rows, counts) = run(&g, q);
    assert_eq!(rows, vec![vec![Int(3)]]);
    assert!(counts.route_runs > 0, "route declined {q}");
    let q = "MATCH p = ANY SHORTEST (a {id: 0})-[r:R WHERE r.k <> 0]->{1,3}(b {id: 3}) RETURN length(p)";
    let (rows, counts) = run(&g, q);
    assert_eq!(rows, vec![vec![Int(2)]]);
    assert!(counts.route_runs > 0, "route declined {q}");
}

/// The rel's property-map spelling rides the same admission (ADR-0776):
/// `{k: 3}` admits only the 0→4 edge, so the shortest 0→4 trail is that
/// one hop.
#[test]
fn rel_property_map_takes_the_route() {
    let g = shortcut();
    let q = "MATCH p = ANY SHORTEST (a {id: 0})-[:R {k: 3}]->{1,3}(b {id: 4}) RETURN length(p)";
    assert!(guard_accepts(q), "guard rejected {q}");
    let (rows, counts) = run(&g, q);
    assert_eq!(rows, vec![vec![Int(1)]]);
    assert!(counts.route_runs > 0, "route declined {q}");
    assert_eq!(gpm(&g, q), vec![vec![Int(1)]]);
}

/// A rel `WHERE` reading its quantified group's node variable is not
/// decidable per relationship: the group's nodes bind per iteration in
/// the walk, never in the route's input row, so the shape keeps the
/// walk. (A `WHERE` reading the path name or a prebound relationship
/// variable is parser-unreachable — `UndefinedVariable` and
/// `GroupVariableReuse` — so the group variable is the one spellable
/// undecidable shape.)
#[test]
fn inner_rel_where_reading_a_group_variable_stays_on_gpm() {
    let g = shortcut();
    let q =
        "MATCH p = ANY SHORTEST (a {id: 0}) ((n)-[r:R WHERE r.k >= n.id]->(m)){1,3}(b {id: 3}) \
             RETURN length(p)";
    assert!(!guard_accepts(q), "guard accepted {q}");
    let (rows, counts) = run(&g, q);
    assert_eq!(counts.route_runs, 0, "the route ran for {q}");
    assert_eq!(sorted(rows), gpm(&g, q), "{q}");
}

/// A rel `WHERE` reading a row-bound outer name is decidable and takes
/// the route (ADR-0776): the admission reads the input row, so it is
/// row-varying — the reach cache keys it per route.
#[test]
fn inner_rel_where_reading_the_row_takes_the_route() {
    let g = shortcut();
    let q = "MATCH (a {id: 0}), (b {id: 3}) WITH a, b, 3 AS cut \
             MATCH p = ANY SHORTEST (a)-[r:R WHERE r.k <> cut]->{1,3}(b) RETURN length(p)";
    let (rows, counts) = run(&g, q);
    assert_eq!(rows, vec![vec![Int(3)]]);
    assert!(counts.route_runs > 0, "route declined {q}");
    assert_eq!(gpm(&g, q), vec![vec![Int(3)]]);
}

/// A 1-hop QPP's inner rel `WHERE` rides the same admission (ADR-0776):
/// the general quantified spelling routes, and answers what GPM answers.
#[test]
fn one_hop_qpp_inner_rel_where_takes_the_route() {
    let g = shortcut();
    let q = "MATCH p = ANY SHORTEST (a {id: 0}) ((n)-[r:R WHERE r.k <> 3]->(m)){1,3} (b {id: 3}) \
             RETURN length(p)";
    let (rows, counts) = run(&g, q);
    assert_eq!(rows, vec![vec![Int(3)]]);
    assert!(counts.route_runs > 0, "route declined {q}");
    assert_eq!(gpm(&g, q), vec![vec![Int(3)]]);
}

/// The function spellings' universal per-relationship fold lowers into
/// the admission (ADR-0776): the search filters edges during the BFS, so
/// cutting the shortcut's bridge leaves the longer chain — the same rows
/// the filtered trail walk answered, in search time — and cutting every
/// 0-adjacent edge is proven unreachable by search exhaustion, not by
/// enumerating trails.
///
/// The parity leg runs only for the cut that leaves the shortest path
/// satisfying: the forced GPM fallback post-filters the selected paths
/// for every spelling (its long-standing behaviour), where the function
/// spellings' route filters the search (ADR-0600) — the two diverge
/// exactly when the fold kills the shortest path but not every path, a
/// divergence that predates this ADR and is unchanged by it.
#[test]
fn universal_rel_fold_lowers_into_the_search() {
    let g = shortcut();
    let params = |items: &[i64]| {
        BTreeMap::from([(
            "cut".to_string(),
            Value::List(items.iter().map(|&i| Int(i)).collect::<Vec<_>>().into()),
        )])
    };
    let q = "MATCH p = shortestPath((a {id: 0})-[:R*]->(b {id: 3})) \
             WHERE none(r IN relationships(p) WHERE r.k IN $cut) RETURN length(p)";
    // Nothing cut: the 2-hop shortcut, and parity with the walk.
    let counts = parity_params(&g, q, &params(&[]));
    assert!(counts.route_runs > 0, "route declined {q}");
    // k 3 cut (the 0→4 edge): the shortest route over the remaining
    // edges is the 3-hop chain.
    let (rows, counts) = run_params(&g, q, &params(&[3]));
    assert_eq!(rows, vec![vec![Int(3)]]);
    assert!(counts.route_runs > 0, "route declined {q}");
    // Every 0-adjacent edge cut: no route.
    let (rows, counts) = run_params(&g, q, &params(&[0, 3]));
    assert!(rows.is_empty());
    assert!(counts.route_runs > 0, "route declined {q}");
}

/// The `all` spelling of the fold lowers too, and the pattern's rel
/// variable — the trail's relationship list — is the same list the fold
/// iterates.
#[test]
fn all_fold_and_rel_variable_list_lower() {
    let g = shortcut();
    let q = "MATCH p = allShortestPaths((a {id: 0})-[r:R*]->(b {id: 3})) \
             WHERE all(x IN r WHERE x.k <> 3) RETURN length(p)";
    let (rows, counts) = run(&g, q);
    assert_eq!(rows, vec![vec![Int(3)]]);
    assert!(counts.route_runs > 0, "route declined {q}");
}

/// A keyword selector's clause fold is a post-filter (ADR-0600) and is
/// not lowered (ADR-0776): the selector picks the shortest paths first,
/// the fold drops them afterwards, so cutting the only shortest route
/// leaves no row instead of promoting the longer one — while the
/// function spelling answers the longer route for the same cut.
#[test]
fn keyword_selector_rel_fold_stays_a_postfilter() {
    let g = shortcut();
    let params = BTreeMap::from([("cut".to_string(), Value::List(vec![Int(3)].into()))]);
    let keyword = "MATCH p = ALL SHORTEST (a {id: 0})-[:R]->{1,3}(b {id: 3}) \
                   WHERE none(r IN relationships(p) WHERE r.k IN $cut) RETURN length(p)";
    let (rows, counts) = run_params(&g, keyword, &params);
    assert!(rows.is_empty(), "the post-filter kept a row for {keyword}");
    assert!(counts.route_runs > 0, "route declined {keyword}");
    let function = "MATCH p = allShortestPaths((a {id: 0})-[:R*]->(b {id: 3})) \
                    WHERE none(r IN relationships(p) WHERE r.k IN $cut) RETURN length(p)";
    let (rows, counts) = run_params(&g, function, &params);
    assert_eq!(rows, vec![vec![Int(3)]]);
    assert!(counts.route_runs > 0, "route declined {function}");
}

/// An existential fold is not edge admission (ADR-0776): it stays with
/// the filtered trail walk, which answers the first length at which a
/// trail satisfies it — here the 2-hop shortcut, the shortest trail
/// that carries the k 3 edge.
#[test]
fn existential_rel_fold_keeps_the_filtered_walk() {
    let g = shortcut();
    let q = "MATCH p = shortestPath((a {id: 0})-[:R*]->(b {id: 3})) \
             WHERE any(r IN relationships(p) WHERE r.k = 3) RETURN length(p)";
    let (rows, counts) = run(&g, q);
    assert_eq!(rows, vec![vec![Int(2)]]);
    assert!(counts.route_runs > 0, "route declined {q}");
    assert_eq!(gpm(&g, q), vec![vec![Int(2)]]);
}

/// A null fold body admits no relationship (ADR-0776): the quantifier's
/// own three-valued policy makes the fold's verdict null there, which
/// drops the row — so no edge may open a trail the search could ride,
/// and the route agrees with the walk's empty answer.
#[test]
fn a_null_fold_body_admits_no_relationship() {
    let g = shortcut();
    let q = "MATCH p = shortestPath((a {id: 0})-[:R*]->(b {id: 3})) \
             WHERE none(r IN relationships(p) WHERE r.absent = 1) RETURN length(p)";
    let (rows, counts) = run(&g, q);
    assert!(rows.is_empty(), "a null body opened an edge: {rows:?}");
    assert!(counts.route_runs > 0, "route declined {q}");
}

/// A row-reading admission does not poison the pair partition's reach
/// cache across rows (ADR-0776): consecutive pairs from one start, each
/// under its own row's cut, each answer under their own admission. X
/// reaches Y0 only over k 0 and Y1 only over k 1, so a reach set cached
/// from one cut's row must not answer another cut's pair.
#[test]
fn row_reading_admission_keys_its_reach_sets_per_route() {
    let g = Graph::default();
    exec_autocommit(
        &g,
        "CREATE (x:X {id: 0}), (y0:Y {id: 1}), (y1:Y {id: 2}), (c0:C {cut: 0}), (c1:C {cut: 1}), \
         (x)-[:R {k: 0}]->(y0), (x)-[:R {k: 1}]->(y1)",
    )
    .unwrap();
    let q = "MATCH (a:X), (b:Y), (c:C) \
             MATCH p = ANY SHORTEST (a)-[r:R WHERE r.k = c.cut]->{1,2}(b) RETURN b.id AS id";
    let (rows, counts) = run(&g, q);
    let mut ids: Vec<_> = rows.into_iter().map(|r| r[0].clone()).collect();
    ids.sort_by(|a, b| a.order_by_cmp(b));
    assert_eq!(
        ids,
        vec![Int(1), Int(2)],
        "one row per (Y, C) pair whose cut matches its edge"
    );
    assert!(counts.route_runs > 0, "route declined {q}");
    // The forced walk answers the same two rows.
    assert_eq!(gpm(&g, q).len(), 2);
}

/// The reported shape (ADR-0776's Context): a chain whose trail count
/// doubles per bypass, under a wide hop bound, with a predicate that
/// skips nothing. The route answers it in search work — expansions stay
/// linear in the relationships — where the walk it used to decline to
/// enumerates every trail; 16 bypasses keep the shape fast on both
/// engines.
#[test]
fn braided_chain_with_predicate_is_bounded() {
    const BYPASSES: usize = 16;
    let b = Builder::new();
    let mut prev = b.node("s", &[]);
    let mut rels = 0usize;
    for i in 0..BYPASSES {
        let next = b.node(&format!("n{i}"), &[]);
        b.rel(prev, next, "R", &[("k", Value::Int(rels as i64))]);
        rels += 1;
        if i % 2 == 0 {
            // The bypass: a second edge over the pair the chain also
            // crosses — the braid that doubles the trail count.
            b.rel(prev, next, "R", &[("k", Value::Int(rels as i64))]);
            rels += 1;
        }
        prev = next;
    }
    let g = b.done();
    let far = format!("n{}", BYPASSES - 1);
    for q in [
        // An always-true predicate: the decline used to be the whole
        // cost, selectivity is irrelevant.
        "MATCH (s {id: 's'}), (t {id: 'FAR'}) \
         MATCH p = ALL SHORTEST (s)-[r:R WHERE r.k >= 0]->{0,200}(t) RETURN length(p)",
        // The same always-true fact in another vocabulary.
        "MATCH (s {id: 's'}), (t {id: 'FAR'}) \
         MATCH p = ANY SHORTEST (s)-[r:R WHERE r.k < 10000]->{0,200}(t) RETURN length(p)",
    ] {
        let q = q.replace("FAR", &far);
        let (rows, counts) = run(&g, &q);
        assert!(!rows.is_empty(), "{q}");
        assert!(counts.route_runs > 0, "fell back to GPM: {q}");
        assert!(
            counts.expands <= 4 * rels as u64,
            "expands={} > 4 x {rels} relationships: {q}",
            counts.expands
        );
    }
}

/// Parity across the perturbation grid the ADR names (ADR-0776 (d)):
/// parameter versus literal, negated membership, mirrored predicate,
/// reversed direction — each spelling routes and answers what the forced
/// walk answers.
#[test]
fn rel_predicate_perturbations_route_and_agree() {
    let g = shortcut();
    let params = BTreeMap::from([("cut".to_string(), Int(3))]);
    for q in [
        "MATCH p = ANY SHORTEST (a {id: 0})-[r:R WHERE r.k <> $cut]->{1,3}(b {id: 3}) RETURN length(p)",
        "MATCH p = ANY SHORTEST (a {id: 0})-[r:R WHERE r.k <> 3]->{1,3}(b {id: 3}) RETURN length(p)",
        // Reversed direction, the mirrored spelling.
        "MATCH p = ANY SHORTEST (a {id: 3})<-[r:R WHERE r.k <> 0]-{1,3}(b {id: 0}) RETURN length(p)",
        // The negated membership the report asks with, spelled both ways.
        "MATCH p = ANY SHORTEST (a {id: 0})-[r:R WHERE NOT r.k IN [3]]->{1,3}(b {id: 3}) RETURN length(p)",
        "MATCH p = ANY SHORTEST (a {id: 0})-[r:R WHERE NOT (r.k IN [3] OR r.k IN [4])]->{1,3}(b {id: 3}) RETURN length(p)",
    ] {
        let counts = parity_params(&g, q, &params);
        assert!(counts.route_runs > 0, "route declined {q}");
    }
    // The predicate-free control still routes and agrees.
    let counts = parity(
        &g,
        "MATCH p = ANY SHORTEST (a {id: 0})-[:R]->{1,3}(b {id: 3}) RETURN length(p)",
    );
    assert!(counts.route_runs > 0);
}
