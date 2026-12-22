//! The `Exists` consumer's matcher decisions (REL8-2951): the
//! pair-level conjuncts, the self-target's `Same` pair, the sole
//! quantified group's boundary, and the group-list names that stay
//! outside the pair vocabulary — the decision layer the exists arm's
//! admission reads, split from the distinct-endpoint consumer's
//! boundary-pair suite (`frontier_pair_tests`) so each consumer's
//! decisions are chartered beside the arm they pin.

use crate::exec::test_support::{complete_graph, decide, declines_with};
use crate::frontier_decline::FrontierDecline;
use crate::row::Row;

use super::frontier_match::{BoundaryPair, Consumer};

/// REL8-2951: the Exists consumer's pair-level conjuncts — a conjunct
/// reading the two boundary variables together, or a boundary variable
/// beside an outer name the pattern never binds, rides the contract's
/// pair-check list; the pair comparison itself stays unset. Every other
/// consumer keeps the `Conjunct` decline, and a conjunct naming anything
/// a non-boundary element binds keeps it for the Exists consumer too.
#[test]
fn the_exists_consumer_admits_pair_level_conjuncts() {
    let graph = complete_graph();
    // The boundary pair together, either comparison shape.
    for cypher in [
        "MATCH (x:Person)-[:KNOWS*1..3]-(y:Person) WHERE x.id > y.id RETURN y",
        "MATCH (x:Person)-[:KNOWS*1..3]-(y:Person) WHERE y.id > 1 AND x.id < y.id RETURN y",
    ] {
        decide(cypher, &graph, true, &Row::new(), |decision| {
            let contract = decision.unwrap_or_else(|e| panic!("{cypher} engages: {e:?}"));
            assert_eq!(
                contract.pair_conjuncts.len(),
                1,
                "{cypher}: the pair conjunct rides the contract"
            );
            assert_eq!(
                contract.consumer.pair(),
                BoundaryPair::Unconstrained,
                "{cypher}: no comparison, no constraint"
            );
        });
    }
    // A boundary variable beside an outer name is pinned end to end by
    // the regression matrix's correlated-conjunct leg (the outer binding
    // is the enclosing statement's, a shape this unit's standalone parse
    // cannot spell); here the pair gate's decline set carries the rest.
    // The row consumers keep the decline.
    declines_with(
        "MATCH (x:Person)-[:KNOWS*1..]-(y:Person) WHERE x.id > y.id - 1 RETURN DISTINCT x, y",
        &graph,
        FrontierDecline::Conjunct,
    );
    // A name a non-boundary element binds — a quantified group's
    // variable, an interior node, a rel list — is not pair-checkable,
    // for the Exists consumer included. (A group's node and rel names
    // bind list values, so the leg compares rather than reads a
    // property — the planner rejects property access on a list before
    // the compile ever runs.)
    for cypher in [
        "MATCH (x:Person)((a)-[:KNOWS]-(b)){1,}(y:Person) WHERE a <> y RETURN y",
        "MATCH (x:Person)-[:KNOWS]->(m:Person)-[:KNOWS*1..3]-(y:Person) WHERE m.id > y.id RETURN y",
    ] {
        decide(cypher, &graph, true, &Row::new(), |decision| {
            assert_eq!(
                decision.err(),
                Some(FrontierDecline::Conjunct),
                "{cypher}: the Exists consumer keeps the Conjunct decline"
            );
        });
    }
}

/// REL8-2951: the Exists consumer's self-target — the two boundary node
/// patterns sharing one variable — compiles as the `Same` pair
/// comparison, the one repeat the verdict serves; every other repeat of
/// the name, the row consumers' self shape, and a `WHERE s <> s`
/// contradiction all keep their declines.
#[test]
fn the_exists_consumer_serves_the_self_target_as_the_same_pair() {
    let graph = complete_graph();
    decide(
        "MATCH (s:Person)-[:KNOWS*1..]->(s) RETURN s",
        &graph,
        true,
        &Row::new(),
        |decision| {
            let contract = decision.unwrap_or_else(|e| panic!("the self-target engages: {e:?}"));
            assert_eq!(
                contract.consumer,
                Consumer::Exists {
                    pair: BoundaryPair::Same
                }
            );
        },
    );
    // The row consumer's self shape keeps the PinnedBinding decline.
    declines_with(
        "MATCH (s:Person)-[:KNOWS*1..]->(s) RETURN DISTINCT s",
        &graph,
        FrontierDecline::PinnedBinding,
    );
    // A repeat past the two boundary slots — an interior node binding
    // the shared name — is a genuine pin. (A rel or quantified-group
    // name colliding with it is rejected by the parser's own
    // variable-type check before the compile ever runs.)
    decide(
        "MATCH (s:Person)-[:KNOWS]->(s:Person)-[:KNOWS*1..]->(s) RETURN s",
        &graph,
        true,
        &Row::new(),
        |decision| {
            assert_eq!(
                decision.err(),
                Some(FrontierDecline::PinnedBinding),
                "only the two boundary slots may share the name"
            );
        },
    );
    // `s <> s` is a contradiction the boundary admission's own vocabulary
    // answers, never the pair comparison.
    decide(
        "MATCH (s:Person)-[:KNOWS*1..]->(s) WHERE s <> s RETURN s",
        &graph,
        true,
        &Row::new(),
        |decision| {
            assert!(
                decision.is_err(),
                "`s <> s` on the self-target is not the pair comparison"
            );
        },
    );
}

/// REL8-2951 (e2): the sole quantified group — the whole pattern is the
/// one quantified element — compiles for the `Exists` consumer with the
/// group's own first/last node patterns as the boundary (the attach
/// form's chain minus the outer nodes), the pair unconstrained and the
/// contract's pair-check list empty. The attach form beside it keeps its
/// compile — the widened spelling, not a changed one.
#[test]
fn the_exists_consumer_serves_the_sole_quantified_group() {
    let graph = complete_graph();
    decide(
        "MATCH ((x)-[:KNOWS]->(y)){1,} RETURN 1",
        &graph,
        true,
        &Row::new(),
        |decision| {
            let contract = decision.unwrap_or_else(|e| panic!("the sole group engages: {e:?}"));
            assert_eq!(
                contract.consumer,
                Consumer::Exists {
                    pair: BoundaryPair::Unconstrained
                }
            );
            assert!(
                contract
                    .start
                    .pattern
                    .variable
                    .as_ref()
                    .is_some_and(|v| v == "x"),
                "the group's own first node pattern is the seed side"
            );
            assert!(
                contract
                    .target
                    .pattern
                    .variable
                    .as_ref()
                    .is_some_and(|v| v == "y"),
                "the group's own last node pattern is the target side"
            );
            assert_eq!(
                (contract.nfa.min_hops, contract.nfa.max_hops),
                (1, None),
                "the one unbounded round"
            );
        },
    );
    // The attach form: the same chain with the outer boundary nodes, the
    // compile it already had.
    decide(
        "MATCH (x:Person)((a)-[:KNOWS]-(b)){1,}(y:Person) RETURN 1",
        &graph,
        true,
        &Row::new(),
        |decision| {
            let contract = decision.unwrap_or_else(|e| panic!("the attach form engages: {e:?}"));
            assert_eq!(
                contract.consumer,
                Consumer::Exists {
                    pair: BoundaryPair::Unconstrained
                }
            );
        },
    );
}

/// REL8-2951 (e2): the sole group's own names are group vocabulary —
/// they bind lists, one entry per round — so no conjunct reading one is
/// decidable per (seed, endpoint) pair: the boundary-pair comparison
/// never forms for them (a sole group has no top-level pair) and every
/// such conjunct keeps the `Conjunct` decline, the `Exists` consumer
/// included. The row consumers keep the `NfaShape` decline — their
/// answers bind the lists, never the pair.
#[test]
fn the_sole_group_keeps_its_group_list_names_outside_the_pair_vocabulary() {
    let graph = complete_graph();
    decide(
        "MATCH ((x)-[:KNOWS]->(y)){1,} WHERE x <> y RETURN 1",
        &graph,
        true,
        &Row::new(),
        |decision| {
            assert_eq!(
                decision.err(),
                Some(FrontierDecline::Conjunct),
                "the group's own first/last names never form the pair comparison"
            );
        },
    );
    declines_with(
        "MATCH ((x)-[:KNOWS]->(y)){1,} RETURN DISTINCT y",
        &graph,
        FrontierDecline::NfaShape,
    );
    declines_with(
        "MATCH ((x)-[:KNOWS]->(y)){1,} RETURN y LIMIT 3",
        &graph,
        FrontierDecline::NfaShape,
    );
}
