//! REL8-2951's engine-differential legs: the two forced pattern engines
//! (ADR-0519) — `RELATE_PATTERN_ENGINE=nfa` (the frontier rung forced
//! onto every frontier-compilable clause, its cost gate bypassed) versus
//! `=walk` (the traversal kernels stood down, the per-row walker and the
//! probe's depth-first seek serving) — answer the unbounded-`EXISTS`
//! matrix identically on the stores and spellings where the walker's
//! enumeration terminates: the true verdicts (the seek halts at the
//! first matching trail), the bounded windows (the enumeration ends
//! inside the window), and the structurally bounded digraphs. The
//! unbounded false verdicts over the branching cyclic stores are the
//! fix's own worst case — the walker never returns on them, its
//! documented diagnostic behavior — so their parity lives in the unit
//! matrix's stood-down legs instead.
//!
//! This file is its own test binary: `open_with_engine` mutates the
//! process environment (`RELATE_PATTERN_ENGINE` is read once per
//! `Database::open`), so a sibling test's open must never observe this
//! file's legs (docs/testing/test-binaries.md).

mod common;

use common::exists_matrix::{
    binary_tree_31, cycle_chords_31, two_blob_bridge_31, two_node_one_rel, two_node_two_rel,
};
use common::fixtures::open_with_engine;
use relate::Value;

/// One differential battery: a store (its seeding function) and the
/// legs every forced engine answers — each pinning its expected verdict,
/// so a differential that answered nothing fails its own expectations.
struct Battery {
    store: &'static str,
    seed: fn(&mut relate::Connection),
    legs: &'static [(&'static str, &'static str, bool)],
}

fn batteries() -> [Battery; 5] {
    [
        Battery {
            store: "the cycle+chords store",
            seed: cycle_chords_31,
            legs: &[
                (
                    "plus, near",
                    "MATCH (a:N {id:0}), (b:N {id:1}) \
                     RETURN EXISTS { (a)-[:R]->+(b) } AS e",
                    true,
                ),
                (
                    "plus, self-target",
                    "MATCH (a:N {id:5}) RETURN EXISTS { (a)-[:R]->+(a) } AS e",
                    true,
                ),
                (
                    "sole group, bare",
                    "RETURN EXISTS { ((x)-[:R]->(y)){1,} } AS e",
                    true,
                ),
                (
                    "attach form, near",
                    "MATCH (a:N {id:0}), (b:N {id:1}) \
                     RETURN EXISTS { (a)((x)-[:R]->(y)){1,}(b) } AS e",
                    true,
                ),
                (
                    "pair conjunct, satisfiable",
                    "MATCH (m:N {id:0}) \
                     RETURN EXISTS { (m)-[:R]->+(c) WHERE m.id > c.id - 1 } AS e",
                    true,
                ),
                (
                    "MATCH body, satisfiable",
                    "MATCH (a:N {id:0}) \
                     RETURN EXISTS { MATCH (a)-[:R*]->(b) WHERE b.id = 5 RETURN 1 } AS e",
                    true,
                ),
                (
                    "bounded window, false verdict",
                    "MATCH (a:N {id:0}) \
                     RETURN EXISTS { (a)-[:R*1..2]->(c) WHERE c.id = 30 } AS e",
                    false,
                ),
                (
                    "bounded window, NOT form",
                    "MATCH (a:N {id:0}) \
                     RETURN NOT EXISTS { (a)-[:R*1..2]->(c) WHERE c.id = 30 } AS e",
                    true,
                ),
            ],
        },
        Battery {
            store: "the two-blob bridge store",
            seed: two_blob_bridge_31,
            legs: &[
                (
                    "plus, 18-hop witness",
                    "MATCH (a:N {id:26}), (b:N {id:4}) \
                     RETURN EXISTS { (a)-[:R]->+(b) } AS e",
                    true,
                ),
                (
                    "MATCH body, 18-hop witness",
                    "MATCH (a:N {id:26}) \
                     RETURN EXISTS { MATCH (a)-[:R*]->(b) WHERE b.id = 4 RETURN 1 } AS e",
                    true,
                ),
                (
                    "undirected cross-blob, over the bridge",
                    "MATCH (a:N {id:0}), (b:N {id:25}) \
                     RETURN EXISTS { (a)-[:R]-+(b) } AS e",
                    true,
                ),
                (
                    "bounded attach form, cross-blob unreachable",
                    "MATCH (a:N {id:0}), (b:N {id:25}) \
                     RETURN EXISTS { (a)((x)-[:R]->(y)){1,2}(b) } AS e",
                    false,
                ),
                (
                    "bounded MATCH body, cross-blob unreachable",
                    "MATCH (a:N {id:0}) \
                     RETURN EXISTS { MATCH (a)-[:R*1..12]->(b) WHERE b.id = 25 RETURN 1 } AS e",
                    false,
                ),
            ],
        },
        Battery {
            store: "the one-rel digraph",
            seed: two_node_one_rel,
            legs: &[
                (
                    "sole group {1,}",
                    "RETURN EXISTS { ((x)-[:R]->(y)){1,} } AS e",
                    true,
                ),
                (
                    "sole group {2,}",
                    "RETURN EXISTS { ((x)-[:R]->(y)){2,} } AS e",
                    false,
                ),
                (
                    "NOT sole group {2,}",
                    "RETURN NOT EXISTS { ((x)-[:R]->(y)){2,} } AS e",
                    true,
                ),
            ],
        },
        Battery {
            store: "the two-node two-rel digraph",
            seed: two_node_two_rel,
            legs: &[(
                "two-hop floor keeps the re-arrival rule",
                "MATCH (s:N {id:0}), (v:N {id:1}) \
                 RETURN EXISTS { (s)-[:R*2..]->(v) } AS e",
                false,
            )],
        },
        Battery {
            store: "the binary tree store",
            seed: binary_tree_31,
            legs: &[
                (
                    "undirected self-target, the counter-case",
                    "MATCH (a:N {id:8}) \
                     RETURN EXISTS { (a)-[:R*1..]-(a) } AS e",
                    false,
                ),
                (
                    "undirected self-target, NOT form",
                    "MATCH (a:N {id:8}) \
                     RETURN NOT EXISTS { (a)-[:R*1..]-(a) } AS e",
                    true,
                ),
                (
                    "undirected self-target, bounded window",
                    "MATCH (a:N {id:8}) \
                     RETURN EXISTS { (a)-[:R*1..2]-(a) } AS e",
                    false,
                ),
                (
                    "undirected self-target, multi-seed",
                    "MATCH (n:N {id:0}) \
                     RETURN EXISTS { (x)-[:R*1..]-(x) } AS e",
                    false,
                ),
                (
                    "undirected self-target, empty window",
                    "MATCH (a:N {id:8}) \
                     RETURN EXISTS { (a)-[:R*0..]-(a) } AS e",
                    true,
                ),
                (
                    "directed self-target",
                    "MATCH (a:N {id:8}) \
                     RETURN EXISTS { (a)-[:R*1..]->(a) } AS e",
                    false,
                ),
                (
                    "undirected open pair",
                    "MATCH (a:N {id:8}), (b:N {id:17}) \
                     RETURN EXISTS { (a)-[:R*1..]-(b) } AS e",
                    true,
                ),
            ],
        },
    ]
}

/// The forced legs answer the whole battery identically: each store
/// opens once per engine (the switch is read once per open), the legs
/// run in the same order, and every leg's rows must be non-empty (a
/// vacuous differential proves nothing), equal across the legs, and
/// exactly its pinned verdict.
#[test]
fn the_forced_engines_answer_the_exists_matrix_identically() {
    for battery in batteries() {
        let mut nfa = open_with_engine("nfa");
        (battery.seed)(&mut nfa);
        let nfa_rows: Vec<Vec<Vec<Value>>> = battery
            .legs
            .iter()
            .map(|(_, query, _)| common::rows::rows(&mut nfa, query))
            .collect();
        drop(nfa);

        let mut walk = open_with_engine("walk");
        (battery.seed)(&mut walk);
        for ((leg, query, want), nfa_rows) in battery.legs.iter().zip(&nfa_rows) {
            let walk_rows = common::rows::rows(&mut walk, query);
            assert!(
                !walk_rows.is_empty() && !nfa_rows.is_empty(),
                "{}, {leg}: a vacuous differential proves nothing",
                battery.store
            );
            assert_eq!(
                nfa_rows, &walk_rows,
                "{}, {leg}: the forced legs disagree",
                battery.store
            );
            assert_eq!(
                walk_rows,
                vec![vec![Value::Bool(*want)]],
                "{}, {leg}: the walker leg's own verdict",
                battery.store
            );
        }
    }
}
