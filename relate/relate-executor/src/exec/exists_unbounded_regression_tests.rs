//! REL8-2951's red-first regression matrix on the two committed stores:
//! an `[NOT] EXISTS { … }` body over an unbounded path pattern — `->+`,
//! `-+`, the `*` spelling, a sole `{1,}` group, its attach form, a
//! `MATCH … WHERE … RETURN 1` body — must answer promptly and correctly
//! on branching cyclic stores, halting on the first witness for true
//! verdicts and terminating at the pair-BFS fixpoint for false ones,
//! never declining to the materializing trail walker (rel-distinct
//! trails on a cycle with out-degree ≥ 2 do not terminate).
//!
//! The three committed stores carry the legs — one edge-list definition
//! (`relate-test-support`'s `exists_matrix`, rendered to a `Graph` by
//! `test_support::exists_matrix` and to Cypher by the integration tests'
//! `common::exists_matrix`): [`cycle_chords_31`] (strongly connected,
//! out-degree 2 — every pair a true verdict), [`two_blob_bridge_31`]
//! (branching blob A, pure-cycle blob B, the one-way bridge `25 -> 5` —
//! self-target pairs, the 18-hop cross-blob witness `26 -> 4`,
//! unreachable cross-blob pairs), and [`binary_tree_31`] (acyclic — the
//! pair-level witness's self-target counter-case, the rust-review HIGH:
//! an undirected self-target's shortest closed walk is the rel-reusing
//! out-and-back that contains no closed trail, so those shapes keep
//! the re-arrival rule and a tree's every self-target verdict is
//! false). At HEAD three classes hang and fail the budget: the
//! `MATCH … RETURN 1` body (S5), the two-variable conjunct (S6), and a
//! self-target seeded in the degree-1 blob (the cost gate leaves it to
//! the walker, whose trails cross the bridge into blob A's branching
//! cycles). The legs the frontier arm already serves stay green and pin
//! current behavior; post-fix every leg passes unchanged.
//!
//! Every leg runs on the one budgeted harness (`test_support::exists_legs`):
//! a regression fails as a named timeout within the budget, never a hung
//! test process, and the verdict assert on the test thread makes the same
//! leg prove correctness once promptness holds. The parity table runs
//! each row under both routings — the frontier family engaged and stood
//! down — so the legs the stood-down walker answers prove A/B parity in
//! the same row that pins the engaged verdict; the legs the walker
//! cannot answer (the unbounded false and `NOT` verdicts, whose DFS
//! never returns, and the blob-B self targets, whose stood-down trail
//! order behind the bridge fork is not contractual) stay as single
//! engaged legs. The structural pins beyond the verdict matrix — the
//! streaming fail-through, the re-arrival boundary, the hop floors, the
//! run-time decline, the memory independence — live in
//! `exists_unbounded_contract_pins`.

use relate_core::Value;

use super::test_support::{
    assert_leg, assert_leg_both_routings, assert_leg_rides_frontier, binary_tree_31,
    cycle_chords_31, two_blob_bridge_31, CORRELATED_SELF_TARGET_LEGS,
};
use crate::graph::Graph;

/// A/B parity for the legs the stood-down baseline answers: the walker's
/// DFS halts at the first matching trail on every TRUE verdict (its own
/// early exit), so the same verdict must come back with the frontier
/// family stood down. Each row runs both routings, so the engaged
/// verdict — the leg the matrix exists to keep green — is pinned by the
/// same row that proves parity. The false-verdict and cross-bridge
/// twins have no terminating baseline — their DFS never returns, which
/// is the regression this feature fixes — so their parity lives in the
/// bounded windows of [`bounded_false_verdicts_agree_with_the_stood_down_frontier`]
/// and their engaged verdicts in the single legs below. A blob-B self
/// target sits behind the bridge fork: a DFS that takes the bridge
/// branch first enumerates blob A's trail space before backtracking to
/// the cycle branch holding the witness, so those legs carry the
/// bounded spelling of the same reachability fact (blob B's cycle is
/// exactly 11 rels, and a trail across the one-way bridge can never
/// return) — one directed, one undirected, the two bounded spellings —
/// while their unbounded spellings stay pinned by the single legs below.
#[test]
fn legs_the_walker_answers_agree_with_the_stood_down_frontier() {
    for (fixture, cypher, leg, want) in [
        (
            cycle_chords_31 as fn() -> Graph,
            "MATCH (a:N {id:0}), (b:N {id:1}) \
             RETURN EXISTS { (a)-[:R]->+(b) } AS e",
            "plus near",
            Value::Bool(true),
        ),
        (
            cycle_chords_31,
            "MATCH (a:N {id:0}), (b:N {id:30}) \
             RETURN EXISTS { (a)-[:R]->+(b) } AS e",
            "plus far",
            Value::Bool(true),
        ),
        (
            cycle_chords_31,
            "MATCH (a:N {id:5}) RETURN EXISTS { (a)-[:R]->+(a) } AS e",
            "plus self",
            Value::Bool(true),
        ),
        (
            cycle_chords_31,
            "MATCH (a:N {id:0}), (b:N {id:1}) \
             RETURN EXISTS { (a)-[:R]-+(b) } AS e",
            "undirected near",
            Value::Bool(true),
        ),
        (
            cycle_chords_31,
            "MATCH (a:N {id:0}) RETURN EXISTS { (a)-[:R]-+(a) } AS e",
            "undirected self",
            Value::Bool(true),
        ),
        (
            cycle_chords_31,
            "MATCH (a:N {id:0}), (b:N {id:1}) \
             RETURN EXISTS { (a)-[:R*]->(b) } AS e",
            "star near",
            Value::Bool(true),
        ),
        (
            cycle_chords_31,
            "RETURN EXISTS { ((x)-[:R]->(y)){1,} } AS e",
            "sole group, bare",
            Value::Bool(true),
        ),
        (
            cycle_chords_31,
            "MATCH (a:N {id:0}), (b:N {id:1}) \
             RETURN EXISTS { (a)((x)-[:R]->(y)){1,}(b) } AS e",
            "attach form near",
            Value::Bool(true),
        ),
        (
            cycle_chords_31,
            "MATCH (m:N {id:0}), (k:N {id:5}) \
             RETURN EXISTS { ((x)-[:R]->(y)){1,} WHERE m.id < k.id } AS e",
            "sole group, satisfiable outer conjunct",
            Value::Bool(true),
        ),
        (
            cycle_chords_31,
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { MATCH (a)-[:R*]->(b) WHERE b.id = 5 RETURN 1 } AS e",
            "S5 body, satisfiable WHERE",
            Value::Bool(true),
        ),
        (
            cycle_chords_31,
            "MATCH (m:N {id:0}) \
             RETURN EXISTS { (m)-[:R]->+(c) WHERE m.id > c.id - 1 } AS e",
            "S6 conjunct over the boundary pair, satisfiable",
            Value::Bool(true),
        ),
        (
            two_blob_bridge_31,
            "MATCH (a:N {id:5}) RETURN EXISTS { (a)-[:R]->+(a) } AS e",
            "plus self in branching blob A",
            Value::Bool(true),
        ),
        (
            two_blob_bridge_31,
            "MATCH (a:N {id:22}) RETURN EXISTS { (a)-[:R*1..11]->(a) } AS e",
            "bounded star self in pure-cycle blob B",
            Value::Bool(true),
        ),
        (
            two_blob_bridge_31,
            "MATCH (a:N {id:22}) RETURN EXISTS { (a)-[:R*1..11]-(a) } AS e",
            "bounded undirected self in pure-cycle blob B",
            Value::Bool(true),
        ),
        (
            two_blob_bridge_31,
            "MATCH (a:N {id:26}), (b:N {id:4}) \
             RETURN EXISTS { (a)-[:R]->+(b) } AS e",
            "plus 18-hop cross-blob witness",
            Value::Bool(true),
        ),
        (
            two_blob_bridge_31,
            "MATCH (a:N {id:26}), (b:N {id:4}) \
             RETURN EXISTS { (a)((x)-[:R]->(y)){1,}(b) } AS e",
            "attach form, 18-hop cross-blob witness",
            Value::Bool(true),
        ),
        (
            two_blob_bridge_31,
            "MATCH (a:N {id:26}) \
             RETURN EXISTS { MATCH (a)-[:R*]->(b) WHERE b.id = 4 RETURN 1 } AS e",
            "S5 body, 18-hop witness",
            Value::Bool(true),
        ),
        (
            two_blob_bridge_31,
            "MATCH (a:N {id:0}), (b:N {id:25}) \
             RETURN EXISTS { (a)-[:R]-+(b) } AS e",
            "undirected cross-blob",
            Value::Bool(true),
        ),
        (
            two_blob_bridge_31,
            "MATCH (m:N {id:0}), (c:N {id:1}) \
             RETURN EXISTS { (m)-[:R]->+(x) WHERE x.id > c.id - 1 } AS e",
            "S6 conjunct over the inner endpoint and an outer variable",
            Value::Bool(true),
        ),
    ] {
        assert_leg_both_routings(fixture, cypher, leg, want);
    }
}

/// The false-verdict half of the parity matrix: an unbounded spelling's
/// false verdict exhausts the stood-down DFS on a branching cyclic
/// store — never returning — but a bounded window's enumeration ends
/// inside the window, so the same false (and `NOT`-form true) verdicts
/// carry a stood-down baseline and must agree with it — and with the
/// engaged routing, like every matrix row.
#[test]
fn bounded_false_verdicts_agree_with_the_stood_down_frontier() {
    for (fixture, cypher, leg, want) in [
        (
            cycle_chords_31 as fn() -> Graph,
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { (a)-[:R*1..2]->(c) WHERE c.id = 30 } AS e",
            "bounded window, false verdict",
            Value::Bool(false),
        ),
        (
            cycle_chords_31,
            "MATCH (a:N {id:0}) \
             RETURN NOT EXISTS { (a)-[:R*1..2]->(c) WHERE c.id = 30 } AS e",
            "bounded window, NOT form",
            Value::Bool(true),
        ),
        (
            two_blob_bridge_31,
            "MATCH (a:N {id:0}), (b:N {id:25}) \
             RETURN EXISTS { (a)((x)-[:R]->(y)){1,2}(b) } AS e",
            "bounded attach form, cross-blob unreachable",
            Value::Bool(false),
        ),
        (
            two_blob_bridge_31,
            "MATCH (a:N {id:0}) \
             RETURN EXISTS { MATCH (a)-[:R*1..12]->(b) WHERE b.id = 25 RETURN 1 } AS e",
            "bounded S5 body, cross-blob unreachable",
            Value::Bool(false),
        ),
    ] {
        assert_leg_both_routings(fixture, cypher, leg, want);
    }
}

/// S5's false verdict on the committed store: no reachable `b` satisfies
/// the `WHERE`, so the body is empty and the verdict is the pair-BFS
/// fixpoint's. At HEAD this leg hangs.
#[test]
fn store1_match_body_false_verdict() {
    assert_leg(
        cycle_chords_31,
        "MATCH (a:N {id:0}) \
         RETURN EXISTS { MATCH (a)-[:R*]->(b) WHERE b.id = 99 RETURN 1 } AS e",
        "store1 MATCH body, unsatisfiable WHERE",
        Value::Bool(false),
    );
}

/// S6's false twin: no reachable `c` satisfies the conjunct. At HEAD
/// this leg hangs.
#[test]
fn store1_conjunct_boundary_pair_false() {
    assert_leg(
        cycle_chords_31,
        "MATCH (m:N {id:0}) \
         RETURN EXISTS { (m)-[:R]->+(c) WHERE m.id > c.id + 5 } AS e",
        "store1 conjunct over the boundary pair, unsatisfiable",
        Value::Bool(false),
    );
}

/// The e2 arm pins: the sole quantified group — whose boundary the arm
/// reads from the group's own first/last node patterns — and the attach
/// form beside it (the already-compiling spelling) answer through the
/// frontier exists arm, not the probe's seek (the arm the engagement
/// counter names, d-4's observable for a nested body).
#[test]
fn store1_sole_group_rides_the_frontier_arm() {
    assert_leg_rides_frontier(
        cycle_chords_31,
        "RETURN EXISTS { ((x)-[:R]->(y)){1,} } AS e",
        "store1 sole group, the arm's pin",
        Value::Bool(true),
    );
    assert_leg_rides_frontier(
        cycle_chords_31,
        "MATCH (a:N {id:0}), (b:N {id:1}) \
         RETURN EXISTS { (a)((x)-[:R]->(y)){1,}(b) } AS e",
        "store1 attach form, the arm's pin",
        Value::Bool(true),
    );
}

/// A sole-group body whose `WHERE` reads only outer names: the conjunct
/// is a pair-level fact over the entering row (the group's own names
/// never enter the vocabulary — they bind lists), so the arm serves it
/// — the satisfiable verdict at the first witness, and the
/// unsatisfiable one at the pair-BFS fixpoint, bounded by distinct
/// (node, state) pairs on the cyclic store where the seek's
/// rel-distinct enumeration never returns.
#[test]
fn store1_sole_group_outer_conjunct_true_and_false() {
    assert_leg_rides_frontier(
        cycle_chords_31,
        "MATCH (m:N {id:0}), (k:N {id:5}) \
         RETURN EXISTS { ((x)-[:R]->(y)){1,} WHERE m.id < k.id } AS e",
        "store1 sole group, satisfiable outer conjunct",
        Value::Bool(true),
    );
    assert_leg_rides_frontier(
        cycle_chords_31,
        "MATCH (m:N {id:0}), (k:N {id:5}) \
         RETURN EXISTS { ((x)-[:R]->(y)){1,} WHERE m.id > k.id } AS e",
        "store1 sole group, unsatisfiable outer conjunct",
        Value::Bool(false),
    );
}

/// Self-target seeded in the degree-1 blob: the cost gate leaves it to
/// the walker, whose trails cross the bridge into blob A's branching
/// cycles. At HEAD this leg hangs.
#[test]
fn store2_plus_self_in_cycle_blob_true() {
    assert_leg(
        two_blob_bridge_31,
        "MATCH (a:N {id:22}) RETURN EXISTS { (a)-[:R]->+(a) } AS e",
        "store2 plus self in pure-cycle blob B",
        Value::Bool(true),
    );
}

/// The `*` spelling of the self-target in the degree-1 blob. At HEAD
/// this leg hangs.
#[test]
fn store2_star_self_in_cycle_blob_true() {
    assert_leg(
        two_blob_bridge_31,
        "MATCH (a:N {id:22}) RETURN EXISTS { (a)-[:R*]->(a) } AS e",
        "store2 star self in pure-cycle blob B",
        Value::Bool(true),
    );
}

#[test]
fn store2_plus_cross_blob_false() {
    assert_leg(
        two_blob_bridge_31,
        "MATCH (a:N {id:0}), (b:N {id:25}) RETURN EXISTS { (a)-[:R]->+(b) } AS e",
        "store2 plus cross-blob unreachable",
        Value::Bool(false),
    );
}

/// The NOT form of the unreachable pair: the inner body is false, so the
/// negation is true.
#[test]
fn store2_not_plus_cross_blob_true() {
    assert_leg(
        two_blob_bridge_31,
        "MATCH (a:N {id:0}), (b:N {id:25}) RETURN NOT EXISTS { (a)-[:R]->+(b) } AS e",
        "store2 NOT plus cross-blob unreachable",
        Value::Bool(true),
    );
}

#[test]
fn store2_star_cross_blob_false() {
    assert_leg(
        two_blob_bridge_31,
        "MATCH (a:N {id:0}), (b:N {id:25}) RETURN EXISTS { (a)-[:R*]->(b) } AS e",
        "store2 star cross-blob unreachable",
        Value::Bool(false),
    );
}

#[test]
fn store2_attach_form_cross_blob_false() {
    assert_leg(
        two_blob_bridge_31,
        "MATCH (a:N {id:0}), (b:N {id:25}) \
         RETURN EXISTS { (a)((x)-[:R]->(y)){1,}(b) } AS e",
        "store2 attach form cross-blob unreachable",
        Value::Bool(false),
    );
}

/// S5 across the blobs: blob A never reaches the WHERE's target, so the
/// body is empty. At HEAD this leg hangs.
#[test]
fn store2_match_body_cross_blob_false() {
    assert_leg(
        two_blob_bridge_31,
        "MATCH (a:N {id:0}) \
         RETURN EXISTS { MATCH (a)-[:R*]->(b) WHERE b.id = 25 RETURN 1 } AS e",
        "store2 MATCH body cross-blob unreachable",
        Value::Bool(false),
    );
}

/// The NOT form of the S5 body: the inner body is false across the
/// blobs, so the negation is true. At HEAD this leg hangs.
#[test]
fn store2_not_match_body_cross_blob_true() {
    assert_leg(
        two_blob_bridge_31,
        "MATCH (a:N {id:0}) \
         RETURN NOT EXISTS { MATCH (a)-[:R*]->(b) WHERE b.id = 25 RETURN 1 } AS e",
        "store2 NOT MATCH body cross-blob unreachable",
        Value::Bool(true),
    );
}

/// The round-8 rust-review Medium: the body's trailing `RETURN` is the
/// front-folded temporal constant (`date('1990-01-01')` lowers to an
/// `Expr::RuntimeValue` item), a literal leaf whose evaluation is a
/// plain value clone — so the existence-neutral decode admits it and
/// the unbounded body rides the probe ladder. Before the `is_literal`
/// fix the item declined the decode, the body fell to the subquery
/// engine's materializing fold, and this leg timed out on the cyclic
/// store under both routings; the decodes row in `exists_probe`'s span
/// tests pins the decode itself.
#[test]
fn store1_match_body_folded_temporal_return_true() {
    assert_leg_both_routings(
        cycle_chords_31,
        "MATCH (a:N {id:0}) \
         RETURN EXISTS { MATCH (a)-[:R*]->(b) RETURN date('1990-01-01') } AS e",
        "store1 MATCH body, folded temporal RETURN",
        Value::Bool(true),
    );
}

/// The pair-level witness's self-target counter-case (the rust-review
/// HIGH, REL8-2951): over an undirected hop, a self-target's shortest
/// closed walk is the out-and-back `s -r- u -r- s`, which reuses `r`
/// and contains no closed trail at all — so on the committed acyclic
/// store every undirected self-target verdict is false, the pair
/// arrival that said true before the fix now keeps the re-arrival
/// rule's per-arrival proofs, and the walker agrees under both
/// routings. The round-4 identity spellings — two distinct variables
/// bound to one node, and the `WHERE a = b` conjunct that forces the
/// endpoint onto the seed — admit the same out-and-back when the
/// exclusion keys on the variable spelling alone, so every spelling of
/// the self-target is gated on the arrival identity (the seed's own
/// re-arrival marked only when the rule proves its trail), with the
/// cyclic store's true verdicts pinning the gate's other side. The
/// directed self-target and the undirected open pair stay pair-level
/// witnesses (a directed closed walk contains a simple directed cycle,
/// an open walk a simple path) and still ride the frontier arm; the
/// empty window's zero-length arrival stays the outright witness it
/// is.
#[test]
fn the_tree_store_pins_the_self_target_counter_case() {
    for (fixture, cypher, leg, want) in [
        (
            binary_tree_31 as fn() -> Graph,
            "MATCH (a:N {id:8}) \
             RETURN EXISTS { (a)-[:R*1..]-(a) } AS e",
            "undirected self, unbounded, on the tree",
            Value::Bool(false),
        ),
        (
            binary_tree_31,
            "MATCH (a:N {id:8}) \
             RETURN NOT EXISTS { (a)-[:R*1..]-(a) } AS e",
            "NOT undirected self, unbounded, on the tree",
            Value::Bool(true),
        ),
        (
            binary_tree_31,
            "MATCH (a:N {id:8}) \
             RETURN EXISTS { (a)-[:R*1..2]-(a) } AS e",
            "undirected self, bounded window, on the tree",
            Value::Bool(false),
        ),
        (
            binary_tree_31,
            "MATCH (a:N {id:8}) \
             RETURN EXISTS { (a)-[:R*]-(a) } AS e",
            "undirected self, the * spelling, on the tree",
            Value::Bool(false),
        ),
        (
            binary_tree_31,
            "MATCH (n:N {id:0}) \
             RETURN EXISTS { (x)-[:R*1..]-(x) } AS e",
            "undirected self, multi-seed, on the tree",
            Value::Bool(false),
        ),
        (
            binary_tree_31,
            "MATCH (a:N {id:8}) \
             RETURN EXISTS { (a)-[:R*0..]-(a) } AS e",
            "undirected self, empty window, on the tree",
            Value::Bool(true),
        ),
        (
            binary_tree_31,
            "MATCH (a:N {id:8}), (b:N {id:17}) \
             RETURN EXISTS { (a)-[:R*1..]-(b) } AS e",
            "undirected open pair, on the tree",
            Value::Bool(true),
        ),
        (
            cycle_chords_31,
            "MATCH (n:N {id:0}) \
             RETURN EXISTS { (x)-[:R*1..]-(x) } AS e",
            "undirected self, multi-seed, on the cyclic store",
            Value::Bool(true),
        ),
        (
            binary_tree_31,
            "MATCH (a:N {id:8}), (b:N {id:8}) \
             RETURN EXISTS { (a)-[:R*1..]-(b) } AS e",
            "undirected self, two variables one node, on the tree",
            Value::Bool(false),
        ),
        (
            binary_tree_31,
            "MATCH (a:N {id:8}), (b:N {id:8}) \
             RETURN NOT EXISTS { (a)-[:R*1..]-(b) } AS e",
            "NOT undirected self, two variables one node, on the tree",
            Value::Bool(true),
        ),
        (
            binary_tree_31,
            "MATCH (a:N {id:8}) \
             RETURN EXISTS { (a)-[:R*1..]-(b) WHERE a = b } AS e",
            "undirected self, the WHERE a = b spelling, on the tree",
            Value::Bool(false),
        ),
        (
            cycle_chords_31,
            "MATCH (a:N {id:8}), (b:N {id:8}) \
             RETURN EXISTS { (a)-[:R*1..]-(b) } AS e",
            "undirected self, two variables one node, on the cyclic store",
            Value::Bool(true),
        ),
        (
            cycle_chords_31,
            "MATCH (a:N {id:8}) \
             RETURN EXISTS { (a)-[:R*1..]-(b) WHERE a = b } AS e",
            "undirected self, the WHERE a = b spelling, on the cyclic store",
            Value::Bool(true),
        ),
    ] {
        assert_leg_both_routings(fixture, cypher, leg, want);
    }
    assert_leg_rides_frontier(
        binary_tree_31,
        "MATCH (a:N {id:8}) RETURN EXISTS { (a)-[:R*1..]->(a) } AS e",
        "directed self, unbounded, on the tree — the arm's pin",
        Value::Bool(false),
    );
    assert_leg_rides_frontier(
        binary_tree_31,
        "MATCH (a:N {id:8}), (b:N {id:8}) RETURN EXISTS { (a)-[:R*1..]-(b) } AS e",
        "undirected self, two variables one node, on the tree — the arm's pin",
        Value::Bool(false),
    );
}

/// The correlated top-level `WHERE EXISTS` self-target (REL8-2951's
/// round-5 HIGH): the single-node `MATCH`'s MS-BFS batch must consult
/// the `Same` pair its contract carries — the attach form and the flat
/// spelling both compile to it, directed and undirected — marking a
/// lane hit only when its own seed re-reaches itself. The six shared
/// legs ([`CORRELATED_SELF_TARGET_LEGS`], the table the batch test also
/// iterates) run under both routings — the stood-down walker agrees on
/// every one (a tree's rel-distinct trails are its simple paths,
/// finite; a true verdict halts the seek at its first closed trail) —
/// and the multi-row filter path (`prepare_batch_exists` over an
/// already-matched batch) answers the same pair per row.
#[test]
fn correlated_self_targets_answer_the_pair_the_batch_receives() {
    for leg in CORRELATED_SELF_TARGET_LEGS {
        assert_leg_both_routings(leg.fixture, leg.cypher, leg.leg, Value::Int(leg.want));
    }
    for (fixture, cypher, leg, want) in [
        (
            binary_tree_31 as fn() -> Graph,
            "MATCH (b:N)-[:R]->(c:N) WHERE EXISTS { (b)-[:R*1..]->(b) } \
             WITH b RETURN count(b)",
            "the multi-row filter path's self-target over the tree",
            Value::Int(0),
        ),
        (
            cycle_chords_31,
            "MATCH (b:N)-[:R]->(c:N) WHERE EXISTS { (b)-[:R*1..]->(b) } \
             WITH b RETURN count(b)",
            "the multi-row filter path's self-target over the cyclic store",
            Value::Int(62),
        ),
    ] {
        assert_leg_both_routings(fixture, cypher, leg, want);
    }
}
