//! REL8-2570: a grouped label conjunction under `&` in a node pattern
//! (`(n:(City&Person)&City)`, `(n:City&(Person&City))`) matched every
//! node. A lowered node pattern's retained `labels` list is its label
//! expression's operand-name cache, and the cache was populated only
//! for flat chains while the static-conjunction criterion accepted
//! grouped ones — so every static consumer (the batched scan kernel,
//! `node_ok`'s label arm, the seek/fold/shortest-path guards) read an
//! empty list and dropped the whole requirement. The operand names are
//! now derived from the expression itself
//! (`LabelExpr::static_conjunction_labels`, one recursive flattening),
//! so a grouped conjunction carries exactly a flat chain's operands
//! and both spellings take the same batched label-seek path. The
//! relationship-type twin (a conjunction under `&` in a type
//! expression) dropped its requirement the same way: the kernel's
//! `types` list is a disjunction list, so the plain-pattern gate now
//! asks the named single-static-type predicate
//! (`RelPattern::type_expr_is_single_static_type`), and every other
//! type expression — conjunctive ones included — keeps the walker's
//! `type_expr` evaluation. This file pins the corrected answers (live
//! Neo4j 2026.11.0, Cypher 25, is the reference), the shapes both
//! engines already agreed on, and the plan parity: both grouped
//! spellings and the flat chain serve from the same batched
//! label-seek operator, the parenthesised disjunction under `&` keeps
//! the walker rung it always took, and a comma-merged grouped
//! conjunction keeps the batched kernel the merged shape serves.

use crate::common;

use common::fixtures::connection;
use common::plan::wire_arg;
use common::plan::{find_node, plan, rung, served};
use relate_model::wire::plan_keys;

/// The finding's graph — the probe's smallest repro plus one
/// both-labels node, so a grouped conjunction also has a true match to
/// find (an always-empty answer would pass a dropped predicate as
/// easily as a correct one).
fn graph() -> relate::Connection {
    let mut conn = connection();
    conn.query(
        "CREATE (erin:Person), (heat:Movie), \
         (erin)-[:ACTED_IN {role:'Hanna'}]->(heat), (kay:Person:Movie)",
    )
    .unwrap();
    conn
}

/// The finding: a node pattern whose label expression is a conjunction
/// with a grouped conjunction matched every node; Neo4j matches none —
/// no node carries `City` at all, let alone the whole chain.
#[test]
fn a_grouped_conjunction_under_and_matches_no_node_the_graph_lacks() {
    let mut conn = graph();
    for repro in [
        "MATCH (n:(City&Person)&City) RETURN count(*) AS c",
        "MATCH (n:City&(Person&City)) RETURN count(*) AS c",
        "MATCH (n:(City&Person)&City)-[:ACTED_IN]->(:Movie) RETURN count(*) AS c",
    ] {
        assert_eq!(common::rows::count(&mut conn, repro), 0, "{repro}");
    }
}

/// The shapes both engines already agreed on, pinned so the fix stays
/// specific to the grouped form: the plain group, the flat chain, the
/// disjunction under `&`, and the clause-`WHERE` spelling of the same
/// expression.
#[test]
fn the_agreeing_shapes_stay_specific_to_the_grouped_conjunction() {
    let mut conn = graph();
    for agree in [
        "MATCH (n:(City&Person)) RETURN count(*) AS c",
        "MATCH (n:City&Person&City) RETURN count(*) AS c",
        "MATCH (n:(City|Person)&City) RETURN count(*) AS c",
        "MATCH (n) WHERE n:(City&Person)&City RETURN count(*) AS c",
    ] {
        assert_eq!(common::rows::count(&mut conn, agree), 0, "{agree}");
    }
}

/// The grouped conjunction still finds its true matches: the
/// both-labels node satisfies `(Person&Movie)&Person` in both nestings
/// and the flat spelling alike — one row each, never the whole
/// population the dropped requirement answered.
#[test]
fn a_grouped_conjunction_finds_the_both_labels_node_like_the_flat_chain() {
    let mut conn = graph();
    for shape in [
        "MATCH (n:(Person&Movie)&Person) RETURN count(*) AS c",
        "MATCH (n:Person&(Movie&Person)) RETURN count(*) AS c",
        "MATCH (n:Person&Movie&Person) RETURN count(*) AS c",
    ] {
        assert_eq!(common::rows::count(&mut conn, shape), 1, "{shape}");
    }
    // The chain is conjunctive, never disjunctive: a third label the
    // node lacks excludes it.
    assert_eq!(
        common::rows::count(
            &mut conn,
            "MATCH (n:(Person&Movie)&City) RETURN count(*) AS c"
        ),
        0
    );
}

/// A grouped conjunction beside a foldable `WHERE` label conjunct stays
/// correct: the planner's label fold flattens grouped and flat chains
/// alike (the same operand-name derivation), so the fold applies and
/// the answer is the conjunction of both — the pattern's chain and the
/// `WHERE` conjunct.
#[test]
fn a_grouped_conjunction_with_a_where_label_conjunct_stays_correct() {
    let mut conn = graph();
    assert_eq!(
        common::rows::count(
            &mut conn,
            "MATCH (n:(City&Person)&City) WHERE n:Person RETURN count(*) AS c"
        ),
        0
    );
    assert_eq!(
        common::rows::count(
            &mut conn,
            "MATCH (n:(Person&Movie)&Person) WHERE n:Movie RETURN count(*) AS c"
        ),
        1
    );
}

/// The relationship-type twins of the same root cause: a conjunction
/// under `&` in a type expression — grouped or flat — reached the
/// kernel with an empty retained type list (the `types` list is a
/// disjunction list, populated for single types and `|`-disjunctions),
/// so every relationship matched. The plain-pattern gate now asks the
/// named single-static-type predicate; every other type expression
/// keeps the walker's `type_expr` evaluation, and no relationship
/// carries the missing type.
#[test]
fn type_conjunctions_under_and_match_no_relationship_they_lack() {
    let mut conn = graph();
    for shape in [
        "MATCH ()-[r:(ACTED_IN&X)&ACTED_IN]->() RETURN count(*) AS c",
        "MATCH ()-[r:ACTED_IN&X]->() RETURN count(*) AS c",
    ] {
        assert_eq!(common::rows::count(&mut conn, shape), 0, "{shape}");
    }
}

/// A grouped label expression survives DML unchanged: `CREATE` resolves
/// the expression itself, so the grouped spelling still creates one
/// node carrying every label of the chain.
#[test]
fn create_resolves_a_grouped_conjunction_to_every_label() {
    let mut conn = connection();
    conn.query("CREATE (m:(A&B)&C)").unwrap();
    assert_eq!(
        common::rows::scalar(&mut conn, "MATCH (m) RETURN labels(m) AS l"),
        common::rows::scalar(&mut conn, "RETURN ['A', 'B', 'C'] AS l"),
        "the grouped CREATE spelling still writes all three labels"
    );
}

/// Plan parity for the corrected dispatch: both grouped spellings and
/// the flat chain — semantically one query, `(City&Person)&City` ≡
/// `City&Person&City` — serve from the same batched label-seek
/// operator, every label of the chain in the scan's details. The wrong
/// head served the grouped shape from the BATCHED rung with the
/// requirement gone (`(n)` unconstrained, every node a row); the
/// parenthesised disjunction under `&` keeps the walker rung it has
/// always taken (`KernelRung: walker`) — its expression is not a
/// conjunction, and that family is unchanged.
#[test]
fn the_grouped_spellings_and_the_flat_chain_share_the_batched_seek() {
    let mut conn = graph();
    for conjunction in [
        "MATCH (n:(City&Person)&City) RETURN count(*) AS c",
        "MATCH (n:City&(Person&City)) RETURN count(*) AS c",
        "MATCH (n:City&Person&City) RETURN count(*) AS c",
    ] {
        let result = conn
            .query(&format!("PROFILE {conjunction}"))
            .unwrap_or_else(|e| panic!("{conjunction}: PROFILE failed: {e}"));
        let tree = plan(&result);
        assert!(
            served(tree).is_none(),
            "{conjunction}: a flat conjunction needs no rung: {tree:?}"
        );
        let scan = find_node(tree, "NodeByLabelScan")
            .unwrap_or_else(|| panic!("{conjunction}: the chain label-seeks: {tree:?}"));
        assert_eq!(
            wire_arg(scan, plan_keys::BATCHED),
            Some(relate::Value::Bool(true)),
            "{conjunction}: the chain keeps the batched scan/filter chain"
        );
        assert!(
            scan.details.contains("City:Person:City"),
            "{conjunction}: the scan names every label of the chain: {tree:?}"
        );
    }

    // The disjunction under `&` is a different family — not a
    // conjunction — and keeps the walker rung it always took.
    let disjunctive = conn
        .query("PROFILE MATCH (n:(City|Person)&City) RETURN count(*) AS c")
        .unwrap_or_else(|e| panic!("the disjunctive PROFILE failed: {e}"));
    let node = served(plan(&disjunctive)).expect("a rung serves the disjunctive family");
    assert_eq!(
        rung(node),
        Some(relate::KernelRung::Walker),
        "the disjunction under & keeps the walker rung"
    );
}

/// A node merged from comma-separated MATCH parts keeps the batched
/// kernel its grouped conjunction serves: `NodePattern::merged_with` combines two
/// patterns' label expressions into a grouped `And` beside the merged
/// operand list, and the derived list carries every operand — the
/// merged shape stays static, served from the kernel, never declined
/// to the per-row walker.
#[test]
fn a_comma_merged_grouped_conjunction_keeps_the_batched_kernel() {
    let mut conn = graph();
    conn.query(
        "CREATE (a:Actor {id: 1})-[:R]->(s:Stage {id: 1}), \
         (s)-[:S]->(b:Backstage {id: 1})",
    )
    .unwrap();
    let merged = "MATCH (a:Actor)-[:R]->(n:Person&Movie), (n:Movie&Person)-[:S]->(b) \
                  RETURN count(*) AS c";
    assert_eq!(
        common::rows::count(&mut conn, merged),
        0,
        "no merged node satisfies the grouped conjunction"
    );
    let result = conn
        .query(&format!("PROFILE {merged}"))
        .unwrap_or_else(|e| panic!("{merged}: PROFILE failed: {e}"));
    let tree = plan(&result);
    assert!(
        served(tree).is_none(),
        "{merged}: the merged grouped conjunction stays kernel-served: {tree:?}"
    );
}
