//! The matcher's own pins, as the kernels' sibling convention: the
//! compiled-contract proofs the recognizer's suite pins, one file
//! beside the module it tests.

use crate::row::Row;
use relate_front::parse_and_lower;
use relate_ir::{Clause, Expr, MatchMode, PathPattern};
use relate_names::SmallName;

use super::matcher::*;
use super::program::{NodeTarget, Prog};

/// The planned `MATCH` of `cypher`: its patterns (the planner orients
/// and orders them the way the executor sees them) and its flattened
/// `WHERE` conjuncts — the two inputs `compile` reads.
fn planned(cypher: &str) -> (Vec<PathPattern>, Vec<Expr>) {
    let query = parse_and_lower(cypher).unwrap();
    let plan = relate_planner::plan(query, &mut |_| false).unwrap();
    match &plan.parts[0].clauses[0] {
        Clause::Match {
            patterns,
            where_clause: Some(w),
            ..
        } => (
            patterns.clone(),
            crate::exec::pushdown::flatten_and_owned(w),
        ),
        Clause::Match { patterns, .. } => (patterns.clone(), Vec::new()),
        other => panic!("not a MATCH: {other:?}"),
    }
}

/// The one compile step every gate assertion and family probe reads:
/// the planned patterns and conjuncts compiled in scope over `row` in
/// `mode`, under no VALUE scope — the two facts that differ per proof
/// are this helper's parameters, everything else is stated once.
fn contract<'p>(
    patterns: &'p [PathPattern],
    conjuncts: &'p [Expr],
    row: &Row,
    mode: MatchMode,
) -> Option<Contract<'p>> {
    compile_in_scope(
        patterns,
        mode,
        row,
        conjuncts,
        crate::eval::ValueScope::none(),
    )
}

fn family_of(cypher: &str) -> Option<&'static str> {
    let (patterns, conjuncts) = planned(cypher);
    match contract(
        &patterns,
        &conjuncts,
        &Row::new(),
        MatchMode::DifferentRelationships,
    ) {
        Some(Contract::Chain(_)) => Some("chain"),
        None => None,
    }
}

fn matched(cypher: &str, want: &str) {
    let got = family_of(cypher).unwrap_or_else(|| panic!("{cypher} should match a family"));
    assert_eq!(got, want, "{cypher}");
}

fn declined(cypher: &str) {
    assert!(family_of(cypher).is_none(), "{cypher} should decline");
}

// Acceptance 1: the matched plan shapes, one per family arm.
#[test]
fn matched_plan_shapes() {
    // (a) The unrolled chain: 2, 3, and 4 typed hops, predicates at
    // the ends and the middle.
    matched(
        "MATCH (a:Person)-[:knows]->(b:Person)-[:studyAt]->(o:Organisation) RETURN a",
        "chain",
    );
    matched(
        "MATCH (a)-[:x]->(b)-[:y]->(c)-[:z]->(d) WHERE b.k > 1 RETURN a",
        "chain",
    );
    // The planner folds `WHERE o.name = 'MIT'` into o's property map;
    // a single-entry map is exactly an equality program.
    matched(
        "MATCH (a:Person)-[:knows]->(b)-[:studyAt]->(o:Organisation) \
         WHERE o.name = 'MIT' RETURN a",
        "chain",
    );
    // A fully anonymous chain is the family (stellar B11): no element
    // names anything, so the breaker's projection is empty — one empty
    // row per complete binding. Both spellings; the labeled one is the
    // shape the cost gate engages (a bare start is unmeasurable).
    matched("MATCH ()-[:x]->()-[:y]->() RETURN 1", "chain");
    matched("MATCH (:X)-[:x]->(:Y)-[:y]->(:Z) RETURN 1", "chain");
    // Multi-entry property maps, multi-predicate conjunctions, and OR/NOT on
    // one variable compile via `Prog::Bytecode` (ADR-0720).
    matched(
        "MATCH (a:Person {ID: 7, k: 1})-[:x]->(b)-[:y]->(c) RETURN a",
        "chain",
    );
    matched(
        "MATCH (a)-[:x]->(b)-[:y]->(c) WHERE b.k > 1 AND b.j < 2 RETURN a",
        "chain",
    );
    matched(
        "MATCH (a)-[:x]->(b)-[:y]->(c) WHERE b.k = 1 OR NOT b.j IS NULL RETURN a",
        "chain",
    );
    // 1-hop, 5+ hops, cyclic patterns, and disjunctive static rel types
    // match the composable morsel pipeline:
    matched("MATCH (a)-[:x]->(b) RETURN a", "chain");
    matched(
        "MATCH (a)-[:x]->(b)-[:y]->(c)-[:z]->(d)-[:w]->(e)-[:v]->(f) RETURN a",
        "chain",
    );
    matched("MATCH (a)-[:x]->(a)-[:y]->(c) RETURN a", "chain");
    matched("MATCH (a)-[:x|:y]->(b)-[:z]->(c) RETURN a", "chain");
    // Static label disjunctions compile via InternedLabels + CandidateStream::LabelUnion:
    matched(
        "MATCH (a:Person|Place)-[:x]->(b)-[:y]->(c) RETURN a",
        "chain",
    );
}

// Acceptance 1: the unmatched plan shapes — every structural proof's
// decline, each keeping the per-row walker.
#[test]
fn unmatched_plan_shapes() {
    // Non-disjunctive relationship type expressions keep the walker's
    // `type_expr` evaluation (`types_are_complete_filter` is false).
    declined("MATCH (a)-[:!x]->(b)-[:z]->(c) RETURN a");
    declined("MATCH (a)-[:x&y]->(b)-[:z]->(c) RETURN a");
    declined("MATCH (a)-[:%]->(b)-[:z]->(c) RETURN a");
    // Scan segment only: the batch chain's family, not a traversal.
    declined("MATCH (c:Comment) WHERE c.k > 1 RETURN c");
    // Var-length past the unroll bound MAX_UNROLL_HOPS (32) keeps the recursive walker / frontier.
    declined("MATCH (a)-[:x*40]->(b) RETURN a");
    // Var-length and quantified hops keep the recursive walker.
    declined("MATCH (a)-[:x*2]->(b)-[:y]->(c) RETURN a");
    declined("MATCH (a)((n)-[:x]->(m)){1,2}(b) RETURN a");
    // A named path keeps the walker's path binding.
    declined("MATCH p = (a)-[:x]->(b)-[:y]->(c) RETURN p");
    // A rel property map keeps `rel_edge_ok`.
    declined("MATCH (a)-[:x {k: 1}]->(b)-[:y]->(c) RETURN a");
    // A repeated rel variable keeps the walker's reconciliation.
    declined("MATCH (a)-[r:x]->(b)-[r:y]->(c) RETURN a");
    // Negated or wildcard node label expressions keep the walker's label evaluation.
    declined("MATCH (a:!Person)-[:x]->(b)-[:y]->(c) RETURN a");
    declined("MATCH (a:%)-[:x]->(b)-[:y]->(c) RETURN a");
    // Predicates outside the bytecode vocabulary: a function over the row.
    declined("MATCH (a)-[:x]->(b)-[:y]->(c) WHERE size(b.k) > 1 RETURN a");
    // Hub-star declines: three patterns; no shared variable; a 3-hop
    // side; a rel variable shared across the pair. (A 2-hop side with
    // a mid node IS the family — the matched-shape suite covers it.)
    declined("MATCH (c)-[:a]->(t), (c)-[:b]->(l), (c)-[:d]->(m) RETURN c");
    declined("MATCH (c)-[:a]->(t), (d)-[:b]->(l) RETURN c");
    declined("MATCH (a:Person)-[:x]->(b)-[:y]->(c)-[:z]->(d), (a)-[:w]->(e) RETURN a");
    declined("MATCH (c)-[r:a]->(t), (c)-[r:b]->(l) RETURN c");
    // A one-node pattern is not a hub-star side (stellar B10): zero
    // hops, no side to expand — the ceiling alone admitted it, and the
    // cost gate's terminal estimate reads a side's hops. The
    // both-sides-one-node shape declines; a bare node beside a
    // relationship part reusing it is that node's constraint, absorbed by
    // the planner into the one pattern (a chain).
    matched("MATCH (a), (a)-[:x]->(b) RETURN a", "chain");
    matched("MATCH (a)-[:x]->(b), (a) RETURN a", "chain");
    declined("MATCH (a), (a) RETURN a");
    // A fully anonymous pair shares no hub variable (stellar B11's
    // pair arm): the hub-star is defined by one.
    declined("MATCH ()-[:a]->(), ()-[:b]->() RETURN 1");
}

// The row and mode gates: a carrying row and REPEATABLE ELEMENTS
// decline even a perfect family shape.
#[test]
fn row_and_mode_gates_decline() {
    let (patterns, conjuncts) = planned("MATCH (a)-[:x]->(b)-[:y]->(c) RETURN a");
    let carrying = Row::from_iter(vec![("outer".to_string(), relate_core::Value::Null)]);
    assert!(contract(
        &patterns,
        &conjuncts,
        &carrying,
        MatchMode::DifferentRelationships
    )
    .is_none());
    assert!(contract(
        &patterns,
        &conjuncts,
        &Row::new(),
        MatchMode::RepeatableElements
    )
    .is_none());
    assert!(contract(
        &patterns,
        &conjuncts,
        &Row::new(),
        MatchMode::DifferentRelationships
    )
    .is_some());
}

// The compiled chain walks the planner-oriented end: hop targets carry
// the written node patterns, seeds the nodes before them.
#[test]
fn chain_hops_carry_seed_and_target_patterns() {
    let (patterns, conjuncts) = planned(
        "MATCH (a:Person)-[:knows]->(b)-[:studyAt]->(o:Organisation) \
         WHERE o.name = 'MIT' RETURN a",
    );
    let Some(Contract::Chain(chain)) = contract(
        &patterns,
        &conjuncts,
        &Row::new(),
        MatchMode::DifferentRelationships,
    ) else {
        panic!("the chain shape compiles");
    };
    assert_eq!(chain.hops.len(), 2);
    // The planner may orient either end first (the selective end won
    // here); the kernel walks what it planned, so the assertions are
    // orientation-agnostic: the one compiled predicate — the folded
    // `o.name = 'MIT'` — sits on the Organisation node wherever the
    // planner put it, and the unpredicated nodes carry no program.
    let is_org = |target: &NodeTarget<'_>| {
        target
            .pattern
            .label_names()
            .any(|label| *label == SmallName::from_name("Organisation"))
    };
    let org = if is_org(&chain.start) {
        &chain.start
    } else {
        chain
            .hops
            .iter()
            .map(|hop| &hop.target)
            .find(|target| is_org(target))
            .expect("the Organisation is one of the chain's nodes")
    };
    assert!(
        matches!(org.prog, Prog::Cmp { .. }),
        "the folded equality compiled onto the Organisation"
    );
    let others: Vec<_> = std::iter::once(&chain.start)
        .chain(chain.hops.iter().map(|hop| &hop.target))
        .filter(|target| !is_org(target))
        .collect();
    assert_eq!(others.len(), 2);
    assert!(others
        .iter()
        .all(|target| matches!(target.prog, Prog::Bare)));
}

// Two-pattern queries decline contracted kernels (subsumed by HashJoin).
#[test]
fn two_pattern_queries_decline_contracted_kernels() {
    let (patterns, conjuncts) = planned(
        "MATCH (c:Comment)-[:hasCreator]->(p:Person), \
         (c)-[:replyOf]->(post:Post)-[:postHasCreator]->(p) RETURN c",
    );
    let compiled = contract(
        &patterns,
        &conjuncts,
        &Row::new(),
        MatchMode::DifferentRelationships,
    );
    assert!(
        compiled.is_none(),
        "two patterns decline kernel compilation"
    );
}

#[test]
fn hub_conjunct_declines_kernel_to_hash_join() {
    let (patterns, conjuncts) = planned(
        "MATCH (c:Comment)-[:hasTag]->(t:Tag), (c)-[:locatedIn]->(l:Place) \
         WHERE c.k > 1 RETURN c",
    );
    let compiled = contract(
        &patterns,
        &conjuncts,
        &Row::new(),
        MatchMode::DifferentRelationships,
    );
    assert!(compiled.is_none(), "hub star declines to hash join");
}
