//! REL8-2951's PROFILE plan-shape assertions: an `EXISTS` body over an
//! unbounded path pattern is served by the frontier arm — the body's
//! evaluation runs inside a clause arm, so the arm's run counters land
//! on that clause's operator row as the `[frontier …]` details and the
//! `Frontier*` wire args — and the serving operator, its rung, and (for
//! the pure syntactic perturbations) its exact counters are the same as
//! the base query's, never a silent decline to the trail walker.
//!
//! The base and every perturbation (inline vs clause `WHERE`, `$param`
//! vs literal, reversed direction, mirrored and two-property and `OR`
//! predicates, the `NOT` form, the sole quantified group's interior
//! filter, the attach form) ride the same arm on the committed stores
//! (`common::exists_matrix`'s Cypher seeders — the one edge-list
//! definition the unit matrix's `Graph` fixtures render too): the
//! 31-node cycle+chords digraph and the two-blob bridge store. Two
//! contrast shapes prove the counters are the arm's signature, not a
//! constant: an interior conjunct reading the group's own names and a
//! bounded window — both outside the widened admission — carry no
//! frontier counters anywhere while still answering.
//!
//! Every leg runs on the budgeted harness the unit matrix canonized
//! (`relate-executor`'s `exec::test_support::exists_legs`): a fresh
//! store from the seeder on a big-stack worker, bounded by
//! `recv_timeout(LEG_BUDGET)` on the test thread — a leg that declined
//! to the trail walker fails as its own named timeout, never a hung
//! test process. An in-thread elapsed assert could only fire after the
//! query returned, which is exactly what a declined leg never does.

use std::collections::BTreeMap;

use relate::Value;
use relate_model::wire::plan_keys;
use relate_test_support::{budgeted_leg, LEG_BUDGET};

use crate::common;
use common::exists_matrix::{cycle_chords_31, two_blob_bridge_31};
use common::fixtures::connection;
use common::plan::{find_nodes_where, metrics, plan, rung, wire_arg};
use common::values::params;

/// One PROFILEd leg's worker: a fresh connection, `seed`ed inside the
/// worker, runs `body` and sends its answer back, bounded by
/// [`LEG_BUDGET`] on the test thread — the shared budgeted worker
/// (`relate_test_support::budgeted_leg`), the canonical home the unit
/// matrix's leg runner consumes too. A body error or panic fails as
/// the leg's own message.
fn on_profile_leg<T: Send + 'static>(
    leg: &str,
    seed: fn(&mut relate::Connection),
    body: impl FnOnce(&mut relate::Connection) -> relate::Result<T> + Send + 'static,
) -> T {
    budgeted_leg(LEG_BUDGET, leg, move || {
        let mut conn = connection();
        seed(&mut conn);
        body(&mut conn).map_err(|error| error.to_string())
    })
}

/// One PROFILEd leg's full pin: the verdict, the budget, the serving
/// operator's counters, and the same facts on the wire args of that
/// operator's row. Returns the result so the caller holds the node its
/// family comparisons read.
fn assert_leg(
    seed: fn(&mut relate::Connection),
    query: String,
    leg: &str,
    want: bool,
) -> relate::QueryResult {
    let result = on_profile_leg(leg, seed, move |conn| conn.query(&query));
    pin_leg(&result, leg, want);
    result
}

/// [`assert_leg`] for the one `$param` perturbation — the leg whose
/// statement carries a parameter map.
fn assert_leg_with_params(
    seed: fn(&mut relate::Connection),
    query: String,
    params: BTreeMap<String, Value>,
    leg: &str,
    want: bool,
) -> relate::QueryResult {
    let result = on_profile_leg(leg, seed, move |conn| {
        conn.query_with_params(&query, params)
    });
    pin_leg(&result, leg, want);
    result
}

/// The leg's shared pin: the verdict row, the one serving operator with
/// its arm facts, and that operator's own counters on the wire args of
/// its row.
fn pin_leg(result: &relate::QueryResult, leg: &str, want: bool) {
    assert_eq!(
        result.rows,
        vec![vec![Value::Bool(want)]],
        "REL8-2951 PROFILE leg `{leg}` verdict"
    );
    let node = frontier_served(result, leg);
    let counters = counters_of(node);
    for (key, value) in [
        (plan_keys::FRONTIER_EDGES, counters.edge_visits),
        (plan_keys::FRONTIER_LEVELS, counters.levels),
        (plan_keys::FRONTIER_ENDPOINTS, counters.endpoints),
    ] {
        assert_eq!(
            wire_arg(node, key),
            Some(Value::Int(i64::try_from(value).expect("a counter fits"))),
            "{leg}: the {key} wire arg carries the operator's own counter"
        );
    }
}

/// Whether a plan node carries the frontier arm's engagement — the one
/// predicate behind both the serving-operator finder and the zero-count
/// contrast assertion, so "the arm served" has one definition.
fn serves_frontier(node: &relate::PlanNode) -> bool {
    metrics(node).is_some_and(|m| m.frontier.levels > 0)
}

/// The one operator whose metrics carry the frontier arm's engagement —
/// exactly one such row, or the leg names what the tree carried
/// instead. Returns the node so its counters, its wire args, and its
/// operator identity read the same row.
fn frontier_served<'a>(result: &'a relate::QueryResult, leg: &str) -> &'a relate::PlanNode {
    let served = find_nodes_where(plan(result), serves_frontier);
    let [node] = served.as_slice() else {
        panic!("REL8-2951 PROFILE leg `{leg}`: {served:?} operators carry the frontier counters — expected exactly the one clause arm that evaluated the body")
    };
    let m = metrics(node).expect("the finder matched on its metrics");
    assert!(m.frontier.edge_visits > 0, "{leg}: the BFS visited edges");
    assert!(
        m.frontier.endpoints > 0,
        "{leg}: the BFS accepted endpoints"
    );
    assert!(
        m.frontier_decline.is_none(),
        "{leg}: the arm served, so no decline is recorded"
    );
    node
}

/// The serving operator's frontier counter trio — the fact the family
/// comparisons assert equal across a base and its perturbations, and
/// the pinned fixpoints name field by field instead of a positional
/// triple.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FrontierCounters {
    levels: u64,
    edge_visits: u64,
    endpoints: u64,
}

/// The serving operator's [`FrontierCounters`].
fn counters_of(node: &relate::PlanNode) -> FrontierCounters {
    let counters = &metrics(node)
        .expect("the serving operator's metrics")
        .frontier;
    FrontierCounters {
        levels: counters.levels,
        edge_visits: counters.edge_visits,
        endpoints: counters.endpoints,
    }
}

/// The base query and its syntactic perturbations — every spelling that
/// keeps the outer statement's shape (`MATCH (a) RETURN EXISTS { … }`)
/// and the reached pair — land on the same serving operator with the
/// same rung and the same run counters: the base's exact `6 levels /
/// 30 edges / 19 endpoints` BFS (seed 0's walk to the first `id = 5`
/// arrival) is what every pure perturbation of the conjunct must
/// reproduce, and the direction-changing spellings (the backward
/// traversal, the undirected hop) keep the operator and the rung while
/// their BFS walks the store the other way.
#[test]
fn the_base_query_and_its_perturbations_land_on_the_frontier_arm() {
    let seed = cycle_chords_31 as fn(&mut relate::Connection);

    let base = "MATCH (a:N {id:0}) \
                RETURN EXISTS { (a)-[:R]->+(c) WHERE c.id = 5 } AS e";
    let base_result = assert_leg(seed, format!("PROFILE {base}"), "base, inline WHERE", true);
    let base_node = frontier_served(&base_result, "base, inline WHERE");
    let base_counters = counters_of(base_node);
    assert_eq!(
        base_counters,
        FrontierCounters {
            levels: 6,
            edge_visits: 30,
            endpoints: 19
        },
        "the base's pinned BFS: seed 0 to the first id = 5 arrival"
    );
    let base_rung = rung(base_node);

    let same_count_perturbations = [
        (
            "the * spelling",
            "RETURN EXISTS { (a)-[:R*]->(c) WHERE c.id = 5 } AS e",
        ),
        (
            "clause WHERE, the MATCH body",
            "RETURN EXISTS { MATCH (a)-[:R*]->(c) WHERE c.id = 5 RETURN 1 } AS e",
        ),
        (
            "mirrored predicate",
            "RETURN EXISTS { (a)-[:R]->+(c) WHERE 5 = c.id } AS e",
        ),
        (
            "two-property predicate",
            "RETURN EXISTS { (a)-[:R]->+(c) WHERE c.id > 4 AND c.id < 6 } AS e",
        ),
        (
            "OR predicate",
            "RETURN EXISTS { (a)-[:R]->+(c) WHERE c.id = 5 OR c.id = 99 } AS e",
        ),
        (
            "reversed direction, mirrored spelling",
            "RETURN EXISTS { (c)<-[:R]-+(a) WHERE c.id = 5 } AS e",
        ),
    ];
    let mut one_operator: Option<String> = None;
    common::plan::assert_one_operator(&mut one_operator, base_node);
    for (leg, body) in same_count_perturbations {
        let query = format!("PROFILE MATCH (a:N {{id:0}}) {body}");
        let result = assert_leg(seed, query, leg, true);
        let node = frontier_served(&result, leg);
        assert_eq!(
            counters_of(node),
            base_counters,
            "{leg}: the perturbation answers the base's own BFS"
        );
        assert_eq!(
            rung(node),
            base_rung,
            "{leg}: the same rung serves the family"
        );
        common::plan::assert_one_operator(&mut one_operator, node);
    }

    let param_result = assert_leg_with_params(
        seed,
        "PROFILE MATCH (a:N {id:0}) \
         RETURN EXISTS { (a)-[:R]->+(c) WHERE c.id = $target } AS e"
            .to_string(),
        params(&[("target", Value::Int(5))]),
        "$param vs literal",
        true,
    );
    let param_node = frontier_served(&param_result, "$param vs literal");
    assert_eq!(
        counters_of(param_node),
        base_counters,
        "the $param spelling answers the literal's own BFS"
    );
    assert_eq!(rung(param_node), base_rung, "the $param spelling's rung");
    common::plan::assert_one_operator(&mut one_operator, param_node);

    for (leg, body, want) in [
        (
            "reversed traversal",
            "RETURN EXISTS { (a)<-[:R]-+(c) WHERE c.id = 5 } AS e",
            true,
        ),
        (
            "undirected hop",
            "RETURN EXISTS { (a)-[:R]-+(c) WHERE c.id = 5 } AS e",
            true,
        ),
        (
            "NOT form over a false inner body",
            "RETURN NOT EXISTS { (a)-[:R]->+(c) WHERE c.id = 99 } AS e",
            true,
        ),
    ] {
        let query = format!("PROFILE MATCH (a:N {{id:0}}) {body}");
        let result = assert_leg(seed, query, leg, want);
        let node = frontier_served(&result, leg);
        assert_eq!(
            rung(node),
            base_rung,
            "{leg}: the same rung serves the family"
        );
        common::plan::assert_one_operator(&mut one_operator, node);
    }

    let fixpoint = "MATCH (a:N {id:0}) \
                    RETURN EXISTS { (a)-[:R]->+(c) WHERE c.id = 99 } AS e";
    let leg = "the false verdict at the pair-BFS fixpoint";
    let fixpoint_result = assert_leg(seed, format!("PROFILE {fixpoint}"), leg, false);
    let fixpoint_node = frontier_served(&fixpoint_result, leg);
    assert_eq!(
        counters_of(fixpoint_node),
        FrontierCounters {
            levels: 11,
            edge_visits: 62,
            endpoints: 31
        },
        "the false verdict's pinned fixpoint: the BFS saturated the store"
    );
    assert_eq!(rung(fixpoint_node), base_rung);
    common::plan::assert_one_operator(&mut one_operator, fixpoint_node);
}

/// The sole quantified group and its attach form (the widened e2 arms):
/// the group's own boundary read and its outer-only interior filter ride
/// the frontier arm on the same serving operator as the attach form's —
/// the satisfiable outer conjunct halting at the first witness, the
/// unsatisfiable one saturating the store's fixpoint, and the attach
/// form's pair conjunct keeping the attach base's own BFS.
#[test]
fn the_sole_group_and_attach_form_ride_the_frontier_arm() {
    let seed = cycle_chords_31 as fn(&mut relate::Connection);

    let attach = "MATCH (a:N {id:0}), (b:N {id:5}) \
                  RETURN EXISTS { (a)((x)-[:R]->(y)){1,}(b) } AS e";
    let attach_result = assert_leg(seed, format!("PROFILE {attach}"), "attach form, base", true);
    let attach_node = frontier_served(&attach_result, "attach form, base");
    let attach_counters = counters_of(attach_node);
    let attach_rung = rung(attach_node);

    let conjunct = "MATCH (a:N {id:0}), (b:N {id:5}) \
                    RETURN EXISTS { (a)((x)-[:R]->(y)){1,}(b) WHERE b.id = 5 } AS e";
    let conjunct_result = assert_leg(
        seed,
        format!("PROFILE {conjunct}"),
        "attach form with a pair conjunct",
        true,
    );
    let conjunct_node = frontier_served(&conjunct_result, "attach form with a pair conjunct");
    assert_eq!(
        counters_of(conjunct_node),
        attach_counters,
        "the pair conjunct keeps the attach base's own BFS"
    );
    assert_eq!(rung(conjunct_node), attach_rung);

    for (leg, query, want) in [
        (
            "attach form, reversed pair",
            "MATCH (a:N {id:5}), (b:N {id:0}) \
             RETURN EXISTS { (b)((x)-[:R]->(y)){1,}(a) } AS e",
            true,
        ),
        (
            "sole group with a satisfiable outer conjunct",
            "MATCH (m:N {id:0}), (k:N {id:5}) \
             RETURN EXISTS { ((x)-[:R]->(y)){1,} WHERE m.id < k.id } AS e",
            true,
        ),
    ] {
        let result = assert_leg(seed, format!("PROFILE {query}"), leg, want);
        let node = frontier_served(&result, leg);
        assert_eq!(
            rung(node),
            attach_rung,
            "{leg}: the same rung serves the family"
        );
    }
    let fixpoint = "MATCH (m:N {id:0}), (k:N {id:5}) \
                    RETURN EXISTS { ((x)-[:R]->(y)){1,} WHERE m.id > k.id } AS e";
    let leg = "sole group with an unsatisfiable outer conjunct";
    let fixpoint_result = assert_leg(seed, format!("PROFILE {fixpoint}"), leg, false);
    let fixpoint_node = frontier_served(&fixpoint_result, leg);
    assert_eq!(
        counters_of(fixpoint_node),
        FrontierCounters {
            levels: 11,
            edge_visits: 620,
            endpoints: 961
        },
        "the sole group's pinned fixpoint: every seed's BFS saturated the store"
    );
    assert_eq!(rung(fixpoint_node), attach_rung);
}

/// The two-blob bridge store's legs: the 18-hop cross-blob witness (the
/// `MATCH … RETURN 1` body answering at its first row 18 hops out), the
/// unreachable cross-blob pairs answering false at the pair-BFS
/// fixpoint, and the undirected spelling crossing the bridge — every
/// one served by the frontier arm, never the trail walker whose
/// rel-distinct enumeration never returns on this store.
#[test]
fn the_two_blob_store_legs_ride_the_frontier_arm() {
    let seed = two_blob_bridge_31 as fn(&mut relate::Connection);
    for (leg, query, want) in [
        (
            "the 18-hop witness, MATCH body",
            "MATCH (a:N {id:26}) \
             RETURN EXISTS { MATCH (a)-[:R*]->(b) WHERE b.id = 4 RETURN 1 } AS e",
            true,
        ),
        (
            "the 18-hop witness, plus spelling",
            "MATCH (a:N {id:26}), (b:N {id:4}) \
             RETURN EXISTS { (a)-[:R]->+(b) } AS e",
            true,
        ),
        (
            "the 18-hop witness, attach form",
            "MATCH (a:N {id:26}), (b:N {id:4}) \
             RETURN EXISTS { (a)((x)-[:R]->(y)){1,}(b) } AS e",
            true,
        ),
        (
            "cross-blob unreachable, MATCH body",
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { MATCH (a)-[:R*]->(b) WHERE b.id = 25 RETURN 1 } AS e",
            false,
        ),
        (
            "cross-blob unreachable, attach form",
            "MATCH (a:N {id:0}), (b:N {id:25}) \
             RETURN EXISTS { (a)((x)-[:R]->(y)){1,}(b) } AS e",
            false,
        ),
        (
            "undirected cross-blob, over the bridge",
            "MATCH (a:N {id:0}), (b:N {id:25}) \
             RETURN EXISTS { (a)-[:R]-+(b) } AS e",
            true,
        ),
    ] {
        assert_leg(seed, format!("PROFILE {query}"), leg, want);
    }
}

/// The contrast that keeps the arm pin honest: a conjunct reading the
/// sole group's own inner names (inner names bind lists, so the widened
/// admission declines it) and a bounded hop window — both outside the
/// frontier exists arm — answer with no frontier counters anywhere in
/// the tree, so `frontier.levels > 0` on the serving operator is the
/// arm's signature, never a constant of the spelling. Like every other
/// leg in the file these run through the budgeted harness, fresh store
/// and all.
#[test]
fn shapes_the_arm_declines_carry_no_frontier_counters() {
    for (leg, query, want) in [
        (
            "an interior conjunct over the group's own names",
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { ((x)-[:R]->(y) WHERE x.id < y.id){1,} } AS e",
            true,
        ),
        (
            "a bounded hop window",
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { (a)-[:R*2..2]->(c) WHERE c.id = 30 } AS e",
            false,
        ),
    ] {
        let result = on_profile_leg(leg, cycle_chords_31, move |conn| {
            conn.query(&format!("PROFILE {query}"))
        });
        assert_eq!(
            result.rows,
            vec![vec![Value::Bool(want)]],
            "REL8-2951 contrast leg `{leg}` verdict"
        );
        assert_eq!(
            find_nodes_where(plan(&result), serves_frontier).len(),
            0,
            "{leg}: a shape the arm declines carries no frontier counters anywhere"
        );
    }
}
