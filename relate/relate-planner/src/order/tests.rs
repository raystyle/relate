//! `order` tests: the endpoint ladder's measured levels (equality, the
//! range window, CONTAINS provenance, label rows), the degree scaling's
//! mean/tail policy, and the orientation and part-order decisions they
//! drive.

use relate_names::RelTypeId;
use std::sync::Arc;

use relate_ir::{BinaryOp, Clause};
use relate_names::{NamedToken, PropKeyId};

use super::*;
use crate::plan_with_stats;
use crate::stats::{ContainsCount, KeyStats, NoPatternStats, Provenance, RowEstimate};

mod deferred_group;
mod range;
mod seek;
mod selectivity;
mod tail;
mod walk_cost;

/// One parse and leading-MATCH destructure — the front half every
/// endpoint consumer rides (the closure keeps the query alive for the
/// consumers' borrows).
fn with_leading_match<R>(cypher: &str, f: impl FnOnce(&PathPattern, Option<&Expr>) -> R) -> R {
    let query = relate_front::parse_and_lower(cypher).unwrap();
    let Clause::Match {
        patterns,
        where_clause,
        ..
    } = &query.parts[0].clauses[0]
    else {
        panic!("expected a leading MATCH");
    };
    f(&patterns[0], where_clause.as_ref())
}

/// The endpoint tests' one "nothing is bound" fact — the `Bound`
/// every endpoint estimate is called with.
fn unbound(_: &str) -> bool {
    false
}

/// One endpoint estimate over the parsed pieces — the single
/// `endpoint_estimate` spelling every consumer rides (with the
/// `unbound` fact every endpoint test uses).
fn endpoint_of(
    pattern: &PathPattern,
    where_clause: Option<&Expr>,
    stats: &dyn PatternStats,
) -> Estimate {
    endpoint_estimate(
        &pattern.nodes[0],
        &unbound,
        where_conjuncts_of(where_clause).iter().copied(),
        stats,
    )
}

/// One parse → leading MATCH → endpoint estimate.
fn estimate_of(cypher: &str, stats: &dyn PatternStats) -> Estimate {
    with_leading_match(cypher, |pattern, where_clause| {
        endpoint_of(pattern, where_clause, stats)
    })
}

fn label_stats(labels: &'static [(&'static str, u64)]) -> Stub {
    Stub {
        labels,
        ..Stub::EMPTY
    }
}

fn first_label(path: &PathPattern) -> String {
    path.nodes[0].labels[0].0.to_string()
}

struct Stub {
    labels: &'static [(&'static str, u64)],
    equals: &'static [(&'static str, &'static str, &'static str, u64)],
    ranges: &'static [(&'static str, &'static str, BinaryOp, i64, u64)],
    contains: &'static [(&'static str, &'static str, &'static str, ContainsCount)],
    rels: &'static [(&'static str, u64)],
    /// The per-key equality estimate (ADR-0696) answered for any
    /// `*.city` equality.
    estimate: Option<(u64, Provenance)>,
    /// The raw distinct count of the `*.gender` key's statistics.
    distinct: Option<u64>,
}

/// One name-keyed table lookup — the idiom every stub's `label_rows`
/// and `rel_type_rows` delegates to (one spelling, never a per-struct
/// copy).
fn rows_of(table: &[(&str, u64)], key: &str) -> Option<u64> {
    table
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, rows)| *rows)
}

impl Stub {
    /// Every table empty — the base each literal spreads, so a site
    /// spells only the tables its test reads.
    const EMPTY: Stub = Stub {
        labels: &[],
        equals: &[],
        ranges: &[],
        contains: &[],
        rels: &[],
        estimate: None,
        distinct: None,
    };
}

impl PatternStats for Stub {
    fn label_rows(&self, (label, _): &NamedToken<relate_names::LabelId>) -> Option<u64> {
        label.with_str(|text| rows_of(self.labels, text))
    }

    fn equality_rows(
        &self,
        (label, _): &NamedToken<relate_names::LabelId>,
        property: &NamedToken<PropKeyId>,
        value: &Expr,
    ) -> Option<u64> {
        let text = match value {
            Expr::String(text) => text.as_str(),
            _ => return None,
        };
        self.equals
            .iter()
            .find(|(l, p, v, _)| label == *l && property.0 == *p && *v == text)
            .map(|(_, _, _, rows)| *rows)
    }

    fn range_rows(
        &self,
        (label, _): &NamedToken<relate_names::LabelId>,
        property: &NamedToken<PropKeyId>,
        op: BinaryOp,
        bound: &Expr,
    ) -> Option<u64> {
        let Expr::Int(bound) = bound else {
            return None;
        };
        self.ranges
            .iter()
            .find(|(l, p, o, b, _)| label == *l && property.0 == *p && *o == op && *b == *bound)
            .map(|(_, _, _, _, rows)| *rows)
    }

    fn contains_rows(
        &self,
        (label, _): &NamedToken<relate_names::LabelId>,
        property: &NamedToken<PropKeyId>,
        needle: &Expr,
    ) -> Option<ContainsCount> {
        let text = match needle {
            Expr::String(text) => text.as_str(),
            _ => return None,
        };
        self.contains
            .iter()
            .find(|(l, p, n, _)| label == *l && property.0 == *p && *n == text)
            .map(|(_, _, _, count)| *count)
    }

    fn rel_type_rows(&self, (rel_type, _): &NamedToken<RelTypeId>) -> Option<u64> {
        rel_type.with_str(|text| rows_of(self.rels, text))
    }

    fn equality_estimate(
        &self,
        _: &NamedToken<relate_names::LabelId>,
        property: &NamedToken<PropKeyId>,
        _: &Expr,
    ) -> Option<RowEstimate> {
        self.estimate
            .filter(|_| property.0 == "city")
            .map(|(rows, provenance)| RowEstimate { rows, provenance })
    }

    fn key_stats(
        &self,
        _: &NamedToken<relate_names::LabelId>,
        property: &NamedToken<PropKeyId>,
    ) -> Option<Arc<KeyStats>> {
        self.distinct
            .filter(|_| property.0 == "gender")
            .map(|distinct| {
                Arc::new(KeyStats {
                    provenance: Provenance::Sketched,
                    count: 10_000,
                    declined: 0,
                    distinct,
                    min: None,
                    max: None,
                    numeric_count: 0,
                    int_sum: 0,
                    float_sum: 0.0,
                    heavy: Vec::new(),
                })
            })
    }
}

/// Parse `cypher`, plan it with `stats`, and return the leading MATCH's
/// patterns — the `order` test tree's shared recipe (the estimator
/// matrix tests read a planned first hop through it too).
pub(super) fn patterns_of(cypher: &str, stats: &dyn PatternStats) -> Vec<PathPattern> {
    let query = relate_front::parse_and_lower(cypher).unwrap();
    let plan = plan_with_stats(query, &mut |_| false, stats).unwrap();
    let Clause::Match { patterns, .. } = &plan.parts[0].clauses[0] else {
        panic!("expected a leading MATCH");
    };
    patterns.clone()
}

/// The pattern's written first hop — parse only, no planning: the
/// written spelling is what both walk orientations evaluate against
/// (the reversed evaluation walks it from the end side), so the
/// parity pins need the un-reversed, un-flipped form.
fn first_hop(cypher: &str) -> (NodePattern, RelPattern) {
    with_leading_match(cypher, |path, _| {
        (path.nodes[0].clone(), path.rels[0].clone())
    })
}

fn starts_with_label(path: &PathPattern, label: &str) -> bool {
    path.nodes
        .first()
        .is_some_and(|node| node.label_names().any(|got| got == label))
}

fn node_var_name(path: &PathPattern, idx: usize) -> Option<String> {
    path.nodes[idx].variable.as_ref().map(|v| v.to_string())
}

#[test]
fn no_stats_reorders_q22_and_q27_and_keeps_equal_scores() {
    let stats = NoPatternStats;
    let q22 = patterns_of(
        "MATCH (p:Person)-[:workAt]->(o:Organisation), \
         (c:Comment)-[:replyOfPost]->(post:Post), \
         (c)-[:commentHasCreator]->(p) \
         WHERE o.name = 'Linxair' RETURN p",
        &stats,
    );
    assert_eq!(q22.len(), 1, "q22 3-pattern chain splices into one chain");
    assert!(starts_with_label(&q22[0], "Organisation"));
    assert_eq!(node_var_name(&q22[0], 1), Some("p".to_string()));
    assert_eq!(node_var_name(&q22[0], 2), Some("c".to_string()));

    let q27 = patterns_of(
        "MATCH (c:Comment)-[:commentHasCreator]->(p:Person), \
         (p)-[:personIsLocatedIn]->(l:Place), \
         (c)-[:commentHasTag]->(t:Tag) \
         WHERE l.name = 'Toronto' AND t.name = 'Winston_Churchill' \
         RETURN c",
        &stats,
    );
    assert_eq!(q27.len(), 1, "q27 3-pattern chain splices into one chain");
    assert!(starts_with_label(&q27[0], "Place"));
    assert_eq!(node_var_name(&q27[0], 1), Some("p".to_string()));
    assert_eq!(node_var_name(&q27[0], 2), Some("c".to_string()));

    let tied = patterns_of(
        "MATCH (a:A)-[:R]->(b:B), (c:C)-[:S]->(d:D) RETURN a",
        &stats,
    );
    assert_eq!(node_var_name(&tied[0], 0), Some("a".to_string()));
    assert_eq!(node_var_name(&tied[1], 0), Some("c".to_string()));
    assert_eq!(tied[0].rels[0].direction, relate_ir::Direction::Outgoing);
}

/// The reversal's evaluation-order gate: a pattern whose element
/// predicate references a peer pattern variable keeps its written
/// orientation — the reference is legal in that order, and the strict
/// evaluator rejects it once the walk order is reversed (ADR-0335).
/// Without such a reference the bound-endpoint reversal still applies.
#[test]
fn peer_referenced_predicate_keeps_the_written_orientation() {
    let stats = NoPatternStats;
    let referencing = patterns_of(
        "MATCH (q:Question)<-[:COMMENTED_ON]-(first:Comment), \
         (u2:User)-[:COMMENTED]->(c2:Comment {seen: u2.name})-[:COMMENTED_ON]->(q) \
         RETURN u2.name AS name",
        &stats,
    );
    assert_eq!(
        referencing[1].nodes[0]
            .variable
            .as_ref()
            .map(|v| v.to_string()),
        Some("u2".to_string())
    );
    assert_eq!(
        referencing[1].nodes[1]
            .variable
            .as_ref()
            .map(|v| v.to_string()),
        Some("c2".to_string()),
        "the written order binds u2 before the referencing predicate"
    );

    let plain = patterns_of(
        "MATCH (q:Question)<-[:COMMENTED_ON]-(first:Comment), \
         (u2:User)-[:COMMENTED]->(c2:Comment {seen: 'x'})-[:COMMENTED_ON]->(q) \
         RETURN u2.name AS name",
        &stats,
    );
    assert_eq!(
        plain[1].nodes[0].variable.as_ref().map(|v| v.to_string()),
        Some("q".to_string()),
        "the bound-endpoint reversal still applies without a peer reference"
    );
}

#[test]
fn label_and_index_counts_seed_q19_and_q28() {
    let stats = Stub {
        labels: &[
            ("Comment", 2_000_000),
            ("Tag", 16_000),
            ("Place", 1_460),
            ("Tagclass", 71),
            ("Person", 9_892),
        ],
        equals: &[
            ("Place", "name", "Manila", 1),
            ("Tagclass", "name", "BritishRoyalty", 1),
        ],
        contains: &[(
            "Tag",
            "name",
            "Copernicus",
            ContainsCount::SampleScan {
                rows: 4,
                scan: 16_000,
            },
        )],
        rels: &[
            ("commentHasTag", 2_000_000),
            ("commentIsLocatedIn", 2_000_000),
            ("personIsLocatedIn", 9_892),
            ("hasType", 16_080),
            ("hasInterest", 229_166),
        ],
        ..Stub::EMPTY
    };
    let q19 = patterns_of(
        "MATCH (c:Comment)-[:commentHasTag]->(t:Tag), \
         (c)-[:commentIsLocatedIn]->(l:Place) \
         WHERE t.name CONTAINS 'Copernicus' RETURN l",
        &stats,
    );
    assert_eq!(q19.len(), 1, "q19 comma pair splices into one chain");
    assert!(starts_with_label(&q19[0], "Tag"));
    assert_eq!(node_var_name(&q19[0], 1), Some("c".to_string()));

    let q28 = patterns_of(
        "MATCH (t:Tag)-[:hasType]->(tc:Tagclass), \
         (p:Person)-[:hasInterest]->(t), \
         (p)-[:personIsLocatedIn]->(l:Place) \
         WHERE tc.name = 'BritishRoyalty' AND l.name = 'Manila' RETURN p",
        &stats,
    );
    assert_eq!(q28.len(), 1, "q28 3-pattern chain splices into one chain");
    assert!(starts_with_label(&q28[0], "Place"));
    assert!(q28[0].rels[1].type_names().any(|ty| ty == "hasInterest"));
    assert!(q28[0].rels[2].type_names().any(|ty| ty == "hasType"));
}

#[test]
fn named_variable_length_stays_written() {
    let stats = label_stats(&[("B", 1)]);
    let paths = patterns_of("MATCH (a)-[r*]->(b:B) RETURN a", &stats);
    assert_eq!(
        paths[0].nodes[0].variable.as_ref().map(|v| v.to_string()),
        Some("a".to_string())
    );
    assert_eq!(paths[0].rels[0].direction, relate_ir::Direction::Outgoing);
}

#[test]
fn unbound_part_reverses_toward_the_rare_label() {
    let stats = label_stats(&[("Hub", 200_000), ("Target", 10)]);
    let patterns = patterns_of("MATCH (h:Hub)-[:R]->(t:Target) RETURN h", &stats);
    assert_eq!(first_label(&patterns[0]), "Target");
    assert_eq!(
        patterns[0].nodes.last().unwrap().labels[0].0.to_string(),
        "Hub"
    );
    assert_eq!(
        patterns[0].rels[0].direction,
        relate_ir::Direction::Incoming
    );
}

// A typed hop scales both directions to the same edge count. The seed
// is still the rarer label: that is the scan ADR-0218 exists to avoid.
#[test]
fn degree_tie_still_seeds_the_rare_label() {
    let stats = Stub {
        labels: &[("Hub", 200_000), ("Target", 10)],
        rels: &[("R", 100)],
        ..Stub::EMPTY
    };
    let patterns = patterns_of("MATCH (h:Hub)-[:R]->(t:Target) RETURN h", &stats);
    assert_eq!(first_label(&patterns[0]), "Target");
}

/// The compound's flip side (ADR-0474, the GBL q8 shape): a sampled
/// CONTAINS seed whose 1,000-row label scan dwarfs its 1-row output
/// ties the rival's degree-scaled walk (both land on the 1,000 rels),
/// and the tie-break's seed comparison prices the sampled seed at its
/// scan — so the 10-row label scan keeps the start the raw selectivity
/// (1 survivor) would have stolen.
#[test]
fn sampled_contains_scan_floor_flips_the_seed_to_the_cheaper_scan() {
    let stats = Stub {
        labels: &[("A", 10), ("B", 1_000)],
        contains: &[(
            "B",
            "x",
            "needle",
            ContainsCount::SampleScan {
                rows: 1,
                scan: 1_000,
            },
        )],
        rels: &[("R", 1_000)],
        ..Stub::EMPTY
    };
    let patterns = patterns_of(
        "MATCH (a:A)<-[:R]-(b:B) WHERE b.x CONTAINS 'needle' RETURN a",
        &stats,
    );
    assert_eq!(first_label(&patterns[0]), "A");
}

/// The compound's keep side (ADR-0474, the GBL q19 shape): the scan
/// floor raises the selective sampled seed from its 10-row scaled
/// output to its 40-row label scan, and that still beats the rival
/// pattern's 200-row degree-scaled walk — the genuinely selective
/// seed keeps the anchor the floor gave it.
#[test]
fn sampled_contains_scan_floor_keeps_a_selective_seed_over_a_pricier_walk() {
    let stats = Stub {
        labels: &[("C", 200), ("B", 40), ("P", 30)],
        contains: &[(
            "B",
            "x",
            "needle",
            ContainsCount::SampleScan { rows: 2, scan: 40 },
        )],
        rels: &[("T", 200), ("L", 200)],
        ..Stub::EMPTY
    };
    let patterns = patterns_of(
        "MATCH (c:C)-[:T]->(b:B), (c)-[:L]->(p:P) \
         WHERE b.x CONTAINS 'needle' RETURN p",
        &stats,
    );
    assert_eq!(patterns.len(), 1);
    assert_eq!(first_label(&patterns[0]), "B");
    assert_eq!(node_var_name(&patterns[0], 1), Some("c".to_string()));
}

/// The TEXT-indexed measurement carries no scan floor (ADR-0474): the
/// index seeks, so the exact hit count prices the seed alone and the
/// 1-hit index-served side keeps the start over the 10-row label scan
/// — the compound never prices a scan the index did the work to skip.
#[test]
fn text_indexed_contains_keeps_the_exact_count_without_a_scan_floor() {
    let stats = Stub {
        labels: &[("A", 10), ("B", 1_000)],
        contains: &[("B", "x", "needle", ContainsCount::TextIndex(1))],
        rels: &[("R", 1_000)],
        ..Stub::EMPTY
    };
    let patterns = patterns_of(
        "MATCH (a:A)<-[:R]-(b:B) WHERE b.x CONTAINS 'needle' RETURN a",
        &stats,
    );
    assert_eq!(first_label(&patterns[0]), "B");
}

#[test]
fn selective_written_first_end_stays_first() {
    let stats = label_stats(&[("Hub", 200_000), ("Target", 10)]);
    let patterns = patterns_of("MATCH (t:Target)<-[:R]-(h:Hub) RETURN t", &stats);
    assert_eq!(first_label(&patterns[0]), "Target");
}

#[test]
fn equal_cardinalities_keep_written_order() {
    let stats = label_stats(&[("A", 5), ("B", 5)]);
    let patterns = patterns_of("MATCH (a:A)-[:R]->(b:B) RETURN a", &stats);
    assert_eq!(first_label(&patterns[0]), "A");
}

#[test]
fn no_stats_keeps_written_order() {
    let patterns = patterns_of("MATCH (h:Hub)-[:R]->(t:Target) RETURN h", &NoPatternStats);
    assert_eq!(first_label(&patterns[0]), "Hub");
}

#[test]
fn no_stats_keeps_written_part_order() {
    let patterns = patterns_of(
        "MATCH (h:Hub)-[:R]->(t:Target), (x:Tiny)-[:S]->(y:Tiny) RETURN x",
        &NoPatternStats,
    );
    assert_eq!(first_label(&patterns[0]), "Hub");
    assert_eq!(first_label(&patterns[1]), "Tiny");
}

#[test]
fn bound_node_still_wins_over_cardinality() {
    let stats = label_stats(&[("Hub", 200_000), ("Target", 10)]);
    let query =
        relate_front::parse_and_lower("MATCH (h:Hub) WITH h MATCH (h)-[:R]->(t:Target) RETURN t")
            .unwrap();
    let plan = plan_with_stats(query, &mut |_| false, &stats).unwrap();
    let Clause::Match { patterns, .. } = &plan.parts[0].clauses[2] else {
        panic!("expected the second MATCH");
    };
    assert_eq!(
        patterns[0].nodes[0]
            .variable
            .as_ref()
            .map(|v| v.to_string()),
        Some("h".to_string())
    );
}

#[test]
fn cheaper_independent_part_runs_first() {
    let stats = label_stats(&[("Hub", 200_000), ("Target", 10), ("Tiny", 3)]);
    let patterns = patterns_of(
        "MATCH (h:Hub)-[:R]->(t:Target), (x:Tiny)-[:S]->(y:Tiny) RETURN x",
        &stats,
    );
    assert_eq!(first_label(&patterns[0]), "Tiny");
}

#[test]
fn inline_where_on_start_still_folds_and_reverses_to_selective_end() {
    let stats = Stub {
        labels: &[("User", 1_000_000)],
        equals: &[("User", "id", "5867", 1)],
        rels: &[("KNOWS", 10_000_000)],
        ..Stub::EMPTY
    };
    let patterns = patterns_of(
        "MATCH (a:User WHERE a.age > 20)-[:KNOWS]->(b:User) WHERE b.id = '5867' RETURN count(*)",
        &stats,
    );
    let p = &patterns[0];
    // Reversed so `b` (with folded `{id: '5867'}`) is first in both `nodes` and `elements`.
    assert_eq!(
        p.nodes[0].variable.as_ref().map(|v| v.to_string()),
        Some("b".to_string())
    );
    assert!(
        p.nodes[0].properties.is_some(),
        "b.id = '5867' must fold into b.properties"
    );
    match p.elements.first() {
        Some(relate_ir::PatternElement::Node(first_elem)) => {
            assert_eq!(
                first_elem.variable.as_ref().map(|v| v.to_string()),
                Some("b".to_string())
            );
            assert!(
                first_elem.properties.is_some(),
                "elements[0] must mirror folded properties for the GPM walker"
            );
        }
        other => panic!("expected Node as elements[0], got {other:?}"),
    }
}

#[test]
fn inline_where_referencing_peer_keeps_written_order() {
    let stats = Stub {
        labels: &[("User", 1_000_000)],
        equals: &[("User", "id", "5867", 1)],
        rels: &[("KNOWS", 10_000_000)],
        ..Stub::EMPTY
    };
    let patterns = patterns_of(
        "MATCH (a:User)-[:KNOWS]->(b:User WHERE b.age > a.age) WHERE b.id = '5867' RETURN count(*)",
        &stats,
    );
    assert_eq!(
        patterns[0].nodes[0]
            .variable
            .as_ref()
            .map(|v| v.to_string()),
        Some("a".to_string())
    );
}

#[test]
fn right_bound_quantified_and_var_length_patterns_reverse_to_bound_endpoint() {
    let stats = Stub {
        labels: &[("N", 100_000)],
        equals: &[("N", "k", "7", 1)],
        rels: &[("R", 200_000)],
        ..Stub::EMPTY
    };

    // Inline right-bound postfixed quantifier and var-length both reverse to start at `w`.
    for query in [
        "MATCH (v:N)-[:R]->{0,3}(w:N {k: 7}) RETURN count(v)",
        "MATCH (v:N)-[:R*0..3]->(w:N {k: 7}) RETURN count(v)",
    ] {
        let patterns = patterns_of(query, &stats);
        let p = &patterns[0];
        let (first, last) = p.boundary_nodes().expect("boundary nodes");
        assert_eq!(
            first.variable.as_ref().map(ToString::to_string),
            Some("w".to_string()),
            "expected {query} to reverse to w"
        );
        assert_eq!(
            last.variable.as_ref().map(ToString::to_string),
            Some("v".to_string()),
            "expected {query} to end at v"
        );
        match &p.elements[1] {
            relate_ir::PatternElement::Quantified(qpp) => {
                let rel = qpp.implicit_var_length_rel().expect("implicit varlen rel");
                assert_eq!(
                    rel.direction,
                    relate_ir::Direction::Incoming,
                    "reversed quantifier direction for {query}"
                );
            }
            other => panic!("expected Quantified at elements[1] for {query}, got {other:?}"),
        }
    }

    // Cross-clause right-bound: `w` bound by first MATCH forces reversal of second MATCH.
    for query in [
        "MATCH (w:N {k: 7}) MATCH (v:N)-[:R]->{0,3}(w) RETURN count(v)",
        "MATCH (w:N {k: 7}) MATCH (v:N)-[:R*0..3]->(w) RETURN count(v)",
    ] {
        let stmt = relate_front::parse_and_lower(query).expect("parse");
        let plan = plan_with_stats(stmt, &mut |_| false, &stats).expect("plan");
        let second_match = match &plan.parts[0].clauses[1] {
            relate_ir::Clause::Match { patterns, .. } => &patterns[0],
            other => panic!("expected second MATCH for {query}, got {other:?}"),
        };
        let (first, _) = second_match.boundary_nodes().expect("boundary nodes");
        assert_eq!(
            first.variable.as_ref().map(ToString::to_string),
            Some("w".to_string()),
            "expected cross-clause {query} to reverse to bound w"
        );
    }

    // Named paths, named var-length rels, and peer-referencing endpoint WHERE
    // predicates remain locked in written order.
    for locked in [
        "MATCH p = (v:N)-[:R]->{0,3}(w:N {k: 7}) RETURN p",
        "MATCH (v:N)-[r:R*0..3]->(w:N {k: 7}) RETURN v, r",
        "MATCH (v:N)-[:R*0..3]->(w:N {k: 7} WHERE w.k > v.k) RETURN count(v)",
    ] {
        let patterns = patterns_of(locked, &stats);
        let (first, _) = patterns[0].boundary_nodes().expect("boundary nodes");
        assert_eq!(
            first.variable.as_ref().map(ToString::to_string),
            Some("v".to_string()),
            "expected locked {locked} to stay in written order"
        );
    }
}

#[test]
fn right_bound_mixed_fixed_and_var_length_chains_reverse_to_bound_endpoint() {
    let stats = Stub {
        labels: &[("Product", 50_000), ("Ingredient", 1_300), ("Recall", 10)],
        equals: &[("Ingredient", "id", "i0", 1)],
        rels: &[("HAS_INGREDIENT", 200_000), ("IS_A", 1_260)],
        ..Stub::EMPTY
    };

    // Cross-clause right-bound mixed chains (fixed hop followed by var-length /
    // postfixed quantifier, and var-length followed by fixed hop) must reverse
    // to seed at the bound endpoint `i`.
    for query in [
        "MATCH (i:Ingredient {id: 'i0'}) WITH DISTINCT i MATCH (p:Product)-[:HAS_INGREDIENT]->(:Ingredient)-[:IS_A*0..3]->(i) RETURN count(DISTINCT p)",
        "MATCH (i:Ingredient {id: 'i0'}) WITH DISTINCT i MATCH (p:Product)-[:HAS_INGREDIENT]->(:Ingredient)-[:IS_A]->{0,3}(i) RETURN count(DISTINCT p)",
        "MATCH (i:Ingredient {id: 'i0'}) WITH DISTINCT i MATCH (p:Product)-[:IS_A*1..2]->(:Ingredient)-[:HAS_INGREDIENT]->(i) RETURN count(DISTINCT p)",
    ] {
        let stmt = relate_front::parse_and_lower(query).expect("parse");
        let plan = plan_with_stats(stmt, &mut |_| false, &stats).expect("plan");
        let second_match = match &plan.parts[0].clauses[2] {
            relate_ir::Clause::Match { patterns, .. } => &patterns[0],
            other => panic!("expected second MATCH for {query}, got {other:?}"),
        };
        let (first, last) = second_match.boundary_nodes().expect("boundary nodes");
        assert_eq!(
            first.variable.as_ref().map(ToString::to_string),
            Some("i".to_string()),
            "expected cross-clause {query} to reverse to bound i"
        );
        assert_eq!(
            last.variable.as_ref().map(ToString::to_string),
            Some("p".to_string()),
            "expected cross-clause {query} to end at p"
        );
    }

    // Inline right-bound mixed chain also reverses to the selective endpoint `i`.
    for query in [
        "MATCH (p:Product)-[:HAS_INGREDIENT]->(:Ingredient)-[:IS_A*0..3]->(i:Ingredient {id: 'i0'}) RETURN count(DISTINCT p)",
        "MATCH (p:Product)-[:HAS_INGREDIENT]->(:Ingredient)-[:IS_A]->{0,3}(i:Ingredient {id: 'i0'}) RETURN count(DISTINCT p)",
    ] {
        let patterns = patterns_of(query, &stats);
        let (first, last) = patterns[0].boundary_nodes().expect("boundary nodes");
        assert_eq!(
            first.variable.as_ref().map(ToString::to_string),
            Some("i".to_string()),
            "expected inline {query} to reverse to selective i"
        );
        assert_eq!(
            last.variable.as_ref().map(ToString::to_string),
            Some("p".to_string()),
            "expected inline {query} to end at p"
        );
    }

    // Named paths, named var-length rels, and cross-variable inline WHERE
    // predicates on mixed chains remain locked in written order.
    for locked in [
        "MATCH (i:Ingredient {id: 'i0'}) WITH DISTINCT i MATCH path = (p:Product)-[:HAS_INGREDIENT]->(:Ingredient)-[:IS_A*0..3]->(i) RETURN path",
        "MATCH (i:Ingredient {id: 'i0'}) WITH DISTINCT i MATCH (p:Product)-[:HAS_INGREDIENT]->(:Ingredient)-[r:IS_A*0..3]->(i) RETURN count(r)",
        "MATCH (i:Ingredient {id: 'i0'}) WITH DISTINCT i MATCH (p:Product)-[:HAS_INGREDIENT]->(m:Ingredient WHERE m.id = p.id)-[:IS_A*0..3]->(i) RETURN count(p)",
    ] {
        let stmt = relate_front::parse_and_lower(locked).expect("parse");
        let plan = plan_with_stats(stmt, &mut |_| false, &stats).expect("plan");
        let second_match = match &plan.parts[0].clauses[2] {
            relate_ir::Clause::Match { patterns, .. } => &patterns[0],
            other => panic!("expected second MATCH for {locked}, got {other:?}"),
        };
        let (first, _) = second_match.boundary_nodes().expect("boundary nodes");
        assert_eq!(
            first.variable.as_ref().map(ToString::to_string),
            Some("p".to_string()),
            "expected locked mixed chain {locked} to stay in written order"
        );
    }
}

#[test]
fn shortest_path_waits_for_comma_separated_endpoint_patterns() {
    for query in [
        "MATCH (a:Person {id: 1}), (b:Person {id: 2}), p = shortestPath((a)-[:KNOWS*]-(b)) RETURN p",
        "MATCH p = shortestPath((a)-[:KNOWS*]-(b)), (a:Person {id: 1}), (b:Person {id: 2}) RETURN p",
        "MATCH (a:Person {id: 1}), (b:Person {id: 2}), p = allShortestPaths((a)-[:KNOWS*]-(b)) RETURN p",
    ] {
        let patterns = patterns_of(query, &NoPatternStats);
        assert_eq!(patterns.len(), 3, "{query}");
        assert!(
            patterns[2].is_shortest_path_function,
            "expected shortest-path pattern to run after both endpoint patterns in {query}, got {patterns:?}"
        );
    }
}

#[test]
fn selective_far_anchor_runs_before_qpp_and_varlen_while_unselective_scan_waits_behind_fixed_hop() {
    let stats = Stub {
        labels: &[("Person", 100_000)],
        equals: &[("Person", "id", "1", 1), ("Person", "id", "2", 1)],
        rels: &[("KNOWS", 500_000)],
        ..Stub::EMPTY
    };

    // Selective far-end anchors (QPP, path mode, inline WHERE) are priced
    // alongside connected expansions and chosen before the expensive walk.
    for query in [
        "MATCH (a:Person {id: '1'}), (b:Person {id: '2'}), p = (a)-[:KNOWS]->+(b) RETURN p",
        "MATCH (a:Person {id: '1'}), (b:Person WHERE b.id = '2'), (a)-[:KNOWS*1..6]->(b) RETURN b",
        "MATCH (a:Person {id: '1'}), (b:Person {id: '2'}), p = (a)-[:KNOWS*1..6]->(b) RETURN p",
    ] {
        let patterns = patterns_of(query, &stats);
        assert_eq!(patterns.len(), 3, "{query}");
        assert!(
            patterns[0].rels.is_empty() && patterns[0].elements.len() <= 1,
            "expected first pattern to be an endpoint anchor in {query}, got {patterns:?}"
        );
        assert!(
            patterns[1].rels.is_empty() && patterns[1].elements.len() <= 1,
            "expected second pattern to be the far endpoint anchor in {query}, got {patterns:?}"
        );
    }

    // Conversely, an unselective far-end node scan still stays behind a cheap
    // 1-hop fixed extension from a bound anchor (no accidental cross product).
    let patterns = patterns_of(
        "MATCH (a:Person {id: '1'}), (b:Person WHERE b.age > 0), (a)-[:KNOWS]->(b) RETURN b",
        &stats,
    );
    assert_eq!(patterns.len(), 2);
    assert_eq!(
        patterns[0].rels.len(),
        1,
        "expected cheap 1-hop expansion before unselective scan, got {patterns:?}"
    );
}
