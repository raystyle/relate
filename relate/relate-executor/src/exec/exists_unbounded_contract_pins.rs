//! REL8-2951's contract pins beyond the verdict matrix
//! ([`exists_unbounded_regression_tests`](super::exists_unbounded_regression_tests)):
//! the probe's fail-through streams instead of materializing (the
//! 400-node leg), the raise-carrying trailing returns' error parity
//! (the decode's skip-safety grammar keeps the engine's raise), the
//! pair-level witness contract's boundary (the
//! two-hop floor keeping the re-arrival rule), the sole group's hop
//! floors, the run-time decline's fail-through (a `TableBudget`
//! ceiling), and the memory/time independence of the existence fold
//! (ADR-0555) — every leg on the same budgeted harness
//! (`test_support::exists_legs`) as the matrix.

use std::collections::BTreeMap;
use std::time::Duration;

use relate_core::Value;

use super::test_support::{
    assert_leg, assert_leg_both_routings, assert_leg_metered, assert_leg_rides_frontier,
    assert_leg_routed, cycle_chords, cycle_chords_31, error_of, on_leg_worker, self_loop_only,
    try_exec_cypher, try_exec_cypher_params, two_blob_bridge_31, two_blob_pure_cycles_31,
    two_node_one_rel, two_node_two_rel, Routing,
};
use crate::exec::frontier::{with_frontier_disabled, with_frontier_table_budget};

/// The probe's fail-through streams: a WHERE-bearing unbounded body over
/// a cyclic store, the frontier family stood down, answers through the
/// depth-first seek — the walk with the early-exit rider — and not
/// through the nested body engine, whose materializing fold never
/// returns on this store. This is the leg that pins the fail-through
/// itself: before it, the probe declined a WHERE-bearing body straight
/// to the engine and this leg did not answer.
#[test]
fn a_where_ful_body_streams_through_the_seek_when_the_frontier_is_stood_down() {
    assert_leg_routed(
        || cycle_chords(400),
        "MATCH (a:N {id:0}) \
         RETURN EXISTS { MATCH (a)-[:R*]->(b) WHERE b.id = 5 RETURN 1 } AS e",
        "S5 body on the 400-node cycle+chords, frontier stood down",
        Value::Bool(true),
        Routing::StoodDown,
    );
}

/// One leg that must end in the engine's raise: the error text out of
/// the budgeted worker, with `error_of`'s panic the leg's own failure
/// when the run answers a verdict row instead.
fn leg_error(leg: &'static str, cypher: &'static str, params: BTreeMap<String, Value>) -> String {
    on_leg_worker(leg, move || {
        let g = cycle_chords_31();
        Ok(error_of(try_exec_cypher_params(&g, cypher, &params)))
    })
}

/// The raise-carrying trailing returns (REL8-2951's round-3 review
/// Medium, widened in round-6): a projection the decode may not skip
/// declines the body to the nested engine, and both spellings answer
/// the engine's own error, never a silent boolean. The round-3 legs
/// raise at evaluation — `b.id.name` reads `.name` over the store's
/// integer, `$p.id` reads `.id` over a scalar parameter. The round-6
/// legs (rust-review Medium) are the list-bound names — `r.id` over a
/// var-length relationship's `List<Relationship>` and `x.id` over a
/// quantified group's inner node list: the planner's static non-map
/// rejection answers before any row runs, the same text for either
/// spelling. The decode's exempt set carries only map-like bindings
/// (`map_like_bound_names`), so it declines the same bodies whatever
/// layer answers first. The bounded window keeps both spellings inside
/// the leg budget — the engine's fold over an unbounded window on this
/// cyclic store never returns.
#[test]
fn raise_carrying_trailing_returns_answer_the_engines_raise() {
    for (leg, probe_carried, engine_owned, params, raise) in [
        (
            "b.id.name over the store's integer property",
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { MATCH (a)-[:R*1..2]->(b) RETURN b.id.name } AS e",
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { MATCH (a)-[:R*1..2]->(b) WITH b RETURN b.id.name } AS e",
            BTreeMap::new(),
            "property access requires a map",
        ),
        (
            "$p.id over a scalar parameter",
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { MATCH (a)-[:R*1..2]->(b) RETURN $p.id } AS e",
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { MATCH (a)-[:R*1..2]->(b) WITH b RETURN $p.id } AS e",
            BTreeMap::from([("p".to_string(), Value::Int(1))]),
            "property access requires a map",
        ),
        (
            "r.id over a var-length relationship's list",
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { MATCH (a)-[r:R*1..2]->(b) RETURN r.id } AS e",
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { MATCH (a)-[r:R*1..2]->(b) WITH r RETURN r.id } AS e",
            BTreeMap::new(),
            "property access on a non-map value",
        ),
        (
            "x.id over a quantified group's inner node list",
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { MATCH ((x)-[:R]->(y)){1,} RETURN x.id } AS e",
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { MATCH ((x)-[:R]->(y)){1,} WITH x RETURN x.id } AS e",
            BTreeMap::new(),
            "property access on a non-map value",
        ),
    ] {
        let probe = leg_error(leg, probe_carried, params.clone());
        let engine = leg_error(leg, engine_owned, params);
        assert!(
            probe.contains(raise),
            "REL8-2951 leg `{leg}`: the probe-carried spelling must answer \
             the engine's raise, got: {probe}"
        );
        assert_eq!(
            probe, engine,
            "REL8-2951 leg `{leg}`: the probe-carried and engine-owned \
             spellings raise identically"
        );
    }
}

/// The two-node two-rel digraph: `s -r1-> v -r2-> s`. Every trail from
/// `s` to `v` is the single one-hop `r1` — the `>= 2`-hop walks
/// (`s -> v -> s -> v`) all reuse `r1` — so a quantifier floored at two
/// hops has no witness while a one-hop floor has one. This is the shape
/// that bounds REL8-2951's pair-level witness contract: an in-bounds
/// accepting arrival over a `min >= 2` quantifier is not a witness
/// (the BFS reaches `(v, accept)` at hop 3 through a walk whose every
/// realizing trail is one hop), so those runs keep the re-arrival rule's
/// per-arrival proofs — the arm must answer `false` here, where marking
/// the pair arrival outright would answer `true`.
#[test]
fn a_two_hop_floor_keeps_the_rearival_rule_on_the_two_node_digraph() {
    assert_leg(
        two_node_two_rel,
        "MATCH (s:N {id:0}), (v:N {id:1}) \
         RETURN EXISTS { (s)-[:R*2..]->(v) } AS e",
        "two-hop floor over the two-node digraph",
        Value::Bool(false),
    );
    assert_leg_routed(
        two_node_two_rel,
        "MATCH (s:N {id:0}), (v:N {id:1}) \
         RETURN EXISTS { (s)-[:R*2..]->(v) } AS e",
        "two-hop floor, stood-down frontier (the trail oracle)",
        Value::Bool(false),
        Routing::StoodDown,
    );
    assert_leg(
        two_node_two_rel,
        "MATCH (s:N {id:0}), (v:N {id:1}) \
         RETURN EXISTS { (s)-[:R*1..]->(v) } AS e",
        "one-hop floor over the two-node digraph",
        Value::Bool(true),
    );
}

/// The sole group's own hop floor, on the two-node one-rel digraph:
/// `{1,}` has the one-hop witness, while `{2,}` needs two distinct rels
/// and has none — the false verdict the pair-BFS fixpoint answers — and
/// the `NOT` form of the empty body is true. The stood-down frontier
/// agrees on every verdict (the seek's enumeration terminates on one
/// rel).
#[test]
fn sole_group_hop_floors_on_the_one_rel_digraph() {
    let cases = [
        (
            "RETURN EXISTS { ((x)-[:R]->(y)){1,} } AS e",
            "sole group {1,} over the one-rel digraph",
            Value::Bool(true),
        ),
        (
            "RETURN EXISTS { ((x)-[:R]->(y)){2,} } AS e",
            "sole group {2,} over the one-rel digraph",
            Value::Bool(false),
        ),
        (
            "RETURN NOT EXISTS { ((x)-[:R]->(y)){2,} } AS e",
            "NOT sole group {2,} over the one-rel digraph",
            Value::Bool(true),
        ),
    ];
    for (cypher, leg, want) in cases {
        assert_leg_rides_frontier(two_node_one_rel, cypher, leg, want.clone());
        assert_leg_routed(two_node_one_rel, cypher, leg, want, Routing::StoodDown);
    }
}

/// The multi-rel group unit's floor on the self-loop-only node — the
/// refuted counter-case suspect of the pair-level witness's boundary
/// (REL8-2951's review round): a two-rel round at `{1,}` floors the
/// run at two rels, not one repetition, so the only closed walk
/// (`s -r-> s -r-> s`, reusing the one self-loop) is no trail and the
/// verdict is false — the floor counts relationships, and the re-arrival
/// rule answers. The one-rel round at `{1,}` is the single self-loop
/// traversal — a trail — and answers true.
#[test]
fn a_multi_rel_group_floor_counts_rels_on_the_self_loop_only_node() {
    let cases = [
        (
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { (a)((x)-[:R]->(y)-[:R]->(z)){1,}(a) } AS e",
            "two-rel group at {1,} over the self-loop-only node",
            Value::Bool(false),
        ),
        (
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { (a)((x)-[:R]->(y)){1,}(a) } AS e",
            "one-rel group at {1,} over the self-loop-only node",
            Value::Bool(true),
        ),
        (
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { (a)-[:R*1..]->(a) } AS e",
            "directed self over the self-loop-only node",
            Value::Bool(true),
        ),
    ];
    for (cypher, leg, want) in cases {
        assert_leg_both_routings(self_loop_only, cypher, leg, want);
    }
}

/// A sole-group body the widened gate admits but the run cannot serve:
/// with the frontier tables' allocation ceiling held at zero — the test
/// seam standing in for a run whose exact table bytes cross the
/// production constant — the run starts (the frontier walked levels),
/// crosses the ceiling at a level boundary, and declines with
/// `TableBudget`; no kernel served the verdict, and the exists arm's
/// fail-through lands in the probe's depth-first seek — the streaming
/// first-row walk, never the materializing engine — whose answer is the
/// stood-down DFS's own (the one-rel digraph: the seek's enumeration
/// terminates).
#[test]
fn a_sole_group_the_run_cannot_serve_fails_through_to_the_seek() {
    let (held, dfs, engagements, levels) = on_leg_worker(
        "the budget-held sole-group leg, whose decline must fail through to the seek",
        move || {
            let g = two_node_one_rel();
            let cypher = "RETURN EXISTS { ((x)-[:R]->(y)){1,} } AS e";
            let held = with_frontier_table_budget(0, || try_exec_cypher(&g, cypher));
            let dfs = with_frontier_disabled(|| try_exec_cypher(&g, cypher));
            held.and_then(|held| {
                dfs.map(|dfs| {
                    (
                        held.rows,
                        dfs.rows,
                        crate::exec::kernels::take_kernel_engagements(),
                        crate::exec::take_frontier_counters().levels,
                    )
                })
            })
            .map_err(|error| error.to_string())
        },
    );
    assert_eq!(
        held, dfs,
        "the run-time decline's fail-through answers the stood-down DFS's own"
    );
    assert_eq!(
        held,
        vec![vec![Value::Bool(true)]],
        "the one-rel digraph's witness"
    );
    assert_eq!(engagements, 0, "no kernel served the declined run");
    assert!(levels > 0, "the frontier ran before the ceiling crossed");
}

/// The memory/time independence leg (ADR-0555): the two-blob long
/// witness — 26 -> 4 crosses the bridge and both cycles — over the
/// committed store and over its chords-removed twin, where every pair's
/// trail set is one cycle's linear few instead of blob A's exponential.
/// The two stores carry the same 31 nodes and the same one-boolean pair
/// answer, so the existence verdict's peak workspace charge and wall
/// time must not follow the trail count: the materializing fold the
/// probe's fail-through replaced held one row per trail, and the
/// trail-enumerating seek the decline used to land in never returns.
#[test]
fn the_exists_fold_peak_and_wall_are_independent_of_trail_count() {
    let long_witness = "MATCH (a:N {id:26}) \
                        RETURN EXISTS { MATCH (a)-[:R*]->(b) WHERE b.id = 4 RETURN 1 } AS e";
    let (few_trails_peak, few_trails_time) = assert_leg_metered(
        two_blob_pure_cycles_31,
        long_witness,
        "long witness over the pure-cycle store",
        Value::Bool(true),
    );
    let (many_trails_peak, many_trails_time) = assert_leg_metered(
        two_blob_bridge_31,
        long_witness,
        "long witness over the branching store",
        Value::Bool(true),
    );
    assert!(
        many_trails_time < Duration::from_secs(2) && few_trails_time < Duration::from_secs(2),
        "the long witness answered in {many_trails_time:?} (branching) and \
         {few_trails_time:?} (pure) — the trail enumeration is back"
    );
    assert!(
        many_trails_peak as f64 <= few_trails_peak as f64 * 1.25 + 4096.0,
        "the existence verdict's peak charge followed the trail count: \
         {many_trails_peak} bytes over the branching store vs {few_trails_peak} over the pure one"
    );
    eprintln!(
        "exists long-witness fold: peak {few_trails_peak} B / {few_trails_time:?} at linear \
         trails, {many_trails_peak} B / {many_trails_time:?} at exponential trails"
    );
}
