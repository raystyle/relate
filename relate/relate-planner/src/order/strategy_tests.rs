//! Unit tests for planner-owned cost-based `MatchStrategy` selection (ADR-0737).

use relate_names::RelTypeId;
use std::collections::HashMap;

use relate_ir::Expr;
use relate_names::{NamedToken, PropKeyId};

use crate::{plan_with_stats, ContainsCount, MatchStrategy, NoPatternStats, PatternStats};

pub(super) struct StubStats {
    labels: HashMap<String, u64>,
    rels: HashMap<String, u64>,
    eq_hits: HashMap<(String, String), u64>,
    degree_tails: HashMap<(String, String), u64>,
}

impl StubStats {
    pub(super) fn new() -> Self {
        Self {
            labels: HashMap::new(),
            rels: HashMap::new(),
            eq_hits: HashMap::new(),
            degree_tails: HashMap::new(),
        }
    }

    pub(super) fn label(mut self, name: &str, count: u64) -> Self {
        self.labels.insert(name.to_string(), count);
        self
    }

    pub(super) fn rel(mut self, name: &str, count: u64) -> Self {
        self.rels.insert(name.to_string(), count);
        self
    }

    pub(super) fn eq(mut self, label: &str, prop: &str, hits: u64) -> Self {
        self.eq_hits
            .insert((label.to_string(), prop.to_string()), hits);
        self
    }

    pub(super) fn tail(mut self, label: &str, rel: &str, tail: u64) -> Self {
        self.degree_tails
            .insert((label.to_string(), rel.to_string()), tail);
        self
    }
}

impl PatternStats for StubStats {
    fn label_rows(&self, (name, _): &NamedToken<relate_names::LabelId>) -> Option<u64> {
        name.with_str(|s| self.labels.get(s).copied())
    }

    fn equality_rows(
        &self,
        (label, _): &NamedToken<relate_names::LabelId>,
        (prop, _): &NamedToken<PropKeyId>,
        _value: &Expr,
    ) -> Option<u64> {
        self.eq_hits
            .get(&(label.to_string(), prop.to_string()))
            .copied()
    }

    fn contains_rows(
        &self,
        _label: &NamedToken<relate_names::LabelId>,
        _property: &NamedToken<PropKeyId>,
        _needle: &Expr,
    ) -> Option<ContainsCount> {
        None
    }

    fn rel_type_rows(&self, (name, _): &NamedToken<RelTypeId>) -> Option<u64> {
        name.with_str(|s| self.rels.get(s).copied())
    }

    fn degree_tail(
        &self,
        (label, _): &NamedToken<relate_names::LabelId>,
        (rel, _): &NamedToken<RelTypeId>,
    ) -> Option<u64> {
        self.degree_tails
            .get(&(label.to_string(), rel.to_string()))
            .copied()
    }
}

pub(super) fn plan_strategy(
    cypher: &str,
    clause_idx: usize,
    stats: &dyn PatternStats,
) -> MatchStrategy {
    let query = relate_front::parse_and_lower(cypher).expect("valid cypher");
    let plan = plan_with_stats(query, &mut |_| false, stats).expect("valid plan");
    plan.match_strategy(0, clause_idx)
        .cloned()
        .expect("MATCH clause has a strategy")
}

#[test]
fn junction_split_vs_frontier_flips_in_both_directions() {
    // Shape A (SNW q3/q4): 500 Person, dense KNOWS, selective Interest (1 of 50).
    let shape_a = StubStats::new()
        .label("Person", 500)
        .label("Interest", 50)
        .rel("KNOWS", 5_000)
        .rel("HAS_INTEREST", 500)
        .eq("Interest", "name", 1)
        .tail("Person", "KNOWS", 16);

    let q_a = "MATCH (p:Person)-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest) \
               WHERE i.name = 'Rust' RETURN p, i";
    assert_eq!(
        plan_strategy(q_a, 0, &shape_a),
        MatchStrategy::HashJoinJunctionSplit
    );

    // Syntactic perturbations on Shape A: inline WHERE, reversed direction, $param.
    let q_a_inline =
        "MATCH (p:Person)-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) \
         RETURN p, i";
    let q_a_param = "MATCH (p:Person)-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest) \
         WHERE i.name = $topic RETURN p, i";
    let q_a_rev = "MATCH (i:Interest)<-[:HAS_INTEREST]-(f:Person)<-[:KNOWS*1..2]-(p:Person) \
         WHERE i.name = 'Rust' RETURN p, i";
    for q in [q_a_inline, q_a_param, q_a_rev] {
        assert_eq!(
            plan_strategy(q, 0, &shape_a),
            MatchStrategy::HashJoinJunctionSplit,
            "perturbation must land on HashJoinJunctionSplit: {q}"
        );
    }

    // Shape B (flipped): 1 anchored Person with 2 KNOWS neighbors + 500 unselective Interests.
    let shape_b = StubStats::new()
        .label("Person", 500)
        .label("Interest", 500)
        .rel("KNOWS", 1_000)
        .rel("HAS_INTEREST", 5_000)
        .eq("Person", "name", 1)
        .tail("Person", "KNOWS", 2);

    let q_b =
        "MATCH (p:Person {name: 'Alice'})-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest) \
               RETURN p, i";
    assert_eq!(plan_strategy(q_b, 0, &shape_b), MatchStrategy::FrontierNfa);
}

#[test]
fn cross_clause_hash_join_vs_morsel_flips_in_both_directions() {
    // Shape A (SNW q7): large carried Person set (500) + selective Interest (1 of 50).
    let shape_a = StubStats::new()
        .label("Person", 500)
        .label("Interest", 50)
        .rel("HAS_INTEREST", 2_000)
        .eq("Interest", "name", 1)
        .tail("Person", "HAS_INTEREST", 4);

    let q_a = "MATCH (p:Person) WITH p \
               MATCH (p)-[:HAS_INTEREST]->(i:Interest) WHERE i.name = 'Rust' \
               RETURN count(p) AS c";
    assert_eq!(
        plan_strategy(q_a, 0, &shape_a),
        MatchStrategy::MorselPipeline
    );
    assert_eq!(
        plan_strategy(q_a, 2, &shape_a),
        MatchStrategy::HashJoinCrossClause
    );

    // Shape B (flipped): small carried Person set (LIMIT 2) + 500 unselective Interests.
    let shape_b = StubStats::new()
        .label("Person", 500)
        .label("Interest", 500)
        .rel("HAS_INTEREST", 2_500)
        .tail("Person", "HAS_INTEREST", 5);

    let q_b = "MATCH (p:Person) WITH p LIMIT 2 \
               MATCH (p)-[:HAS_INTEREST]->(i:Interest) \
               RETURN p, i";
    assert_eq!(
        plan_strategy(q_b, 2, &shape_b),
        MatchStrategy::MorselPipeline
    );
}

#[test]
fn cross_clause_inline_property_referencing_incoming_var_declines() {
    let shape_a = StubStats::new()
        .label("Person", 500)
        .label("Interest", 50)
        .rel("HAS_INTEREST", 2_000)
        .eq("Interest", "name", 1)
        .tail("Person", "HAS_INTEREST", 4);

    let q_inline_var = "MATCH (p:Person) WITH p, p.id AS want \
                        MATCH (p)-[:HAS_INTEREST]->(i:Interest {name: want}) \
                        RETURN count(p) AS c";
    assert_eq!(
        plan_strategy(q_inline_var, 2, &shape_a),
        MatchStrategy::MorselPipeline
    );

    let q_inline_lit = "MATCH (p:Person) WITH p \
                        MATCH (p)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) \
                        RETURN count(p) AS c";
    assert_eq!(
        plan_strategy(q_inline_lit, 2, &shape_a),
        MatchStrategy::HashJoinCrossClause
    );
}

#[test]
fn junction_split_var_leg_inline_property_referencing_incoming_var_declines() {
    let shape_a = StubStats::new()
        .label("Person", 500)
        .label("Interest", 50)
        .rel("KNOWS", 5_000)
        .rel("HAS_INTEREST", 500)
        .eq("Interest", "name", 1)
        .tail("Person", "KNOWS", 16);

    let q_var_inline = "UNWIND [1, 2] AS want \
                        MATCH (p:Person {id: want})-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) \
                        RETURN p, i";
    assert_ne!(
        plan_strategy(q_var_inline, 1, &shape_a),
        MatchStrategy::HashJoinJunctionSplit
    );
}

#[test]
fn no_pattern_stats_declines_speculative_joins() {
    let q_varlen =
        "MATCH (p:Person)-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) \
         RETURN p, i";
    assert_eq!(
        plan_strategy(q_varlen, 0, &NoPatternStats),
        MatchStrategy::FrontierNfa
    );

    let q_cross = "MATCH (p:Person) WITH p \
                   MATCH (p)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) \
                   RETURN p, i";
    assert_eq!(
        plan_strategy(q_cross, 2, &NoPatternStats),
        MatchStrategy::MorselPipeline
    );
}

#[test]
fn junction_split_declines_path_mode_selector_and_path_where() {
    let shape_a = StubStats::new()
        .label("Person", 500)
        .label("Interest", 50)
        .rel("KNOWS", 5_000)
        .rel("HAS_INTEREST", 500)
        .eq("Interest", "name", 1)
        .tail("Person", "KNOWS", 16);

    for q in [
        "MATCH ANY SHORTEST (p:Person)-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) RETURN p, i",
        "MATCH ACYCLIC (p:Person)-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) RETURN p, i",
        "MATCH ((p:Person)-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) WHERE p.id <> f.id) RETURN p, i",
    ] {
        let query = relate_front::parse_and_lower(q).expect("valid cypher");
        let plan = plan_with_stats(query, &mut |_| false, &shape_a).expect("valid plan");
        let crate::MatchStrategy::HashJoinJunctionSplit = plan.match_strategy(0, 0).unwrap() else {
            continue;
        };
        panic!("path mode/selector/path-WHERE must decline HashJoinJunctionSplit: {q}");
    }
}

#[test]
fn can_reverse_varlen_leg_declines_named_rel_and_inner_qpp_predicate() {
    let shape_a = StubStats::new()
        .label("Person", 500)
        .label("Interest", 50)
        .rel("KNOWS", 5_000)
        .rel("HAS_INTEREST", 500)
        .eq("Interest", "name", 1)
        .tail("Person", "KNOWS", 16);

    // Named varlen rel cannot be reversed safely (list order would invert).
    let named_rel =
        "MATCH (p:Person)-[r:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) \
         RETURN p, r, i";
    assert_eq!(
        plan_strategy(named_rel, 0, &shape_a),
        MatchStrategy::FrontierNfa
    );

    // Inner QPP rel predicate on a reversed-needed varlen leg must decline reversal.
    let inner_pred =
        "MATCH (p:Person)-[:KNOWS*1..2 {weight: 1}]->(f:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) \
         RETURN p, i";
    assert_eq!(
        plan_strategy(inner_pred, 0, &shape_a),
        MatchStrategy::FrontierNfa
    );
}

#[test]
fn cross_leg_inline_where_declines_junction_split() {
    let shape_a = StubStats::new()
        .label("Person", 500)
        .label("Interest", 50)
        .rel("KNOWS", 5_000)
        .rel("HAS_INTEREST", 500)
        .eq("Interest", "name", 1)
        .tail("Person", "KNOWS", 16);

    let cross_inline =
        "MATCH (i:Interest {name: 'Rust'})<-[:HAS_INTEREST]-(f:Person)<-[:KNOWS*1..2]-(p:Person WHERE p.name <> i.name) \
         RETURN p, i";
    assert_eq!(
        plan_strategy(cross_inline, 0, &shape_a),
        MatchStrategy::FrontierNfa
    );
}

#[test]
fn wcoj_intersect_selected_on_cyclic_patterns_and_declined_on_acyclic_or_guarded() {
    let stats = StubStats::new()
        .label("Person", 500)
        .rel("KNOWS", 5_000)
        .eq("Person", "name", 1);

    let cyclic = [
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person)-[:KNOWS]-(a) RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]->(b:Person), (b)-[:KNOWS]->(c:Person), (a)-[:KNOWS]->(c) RETURN count(*)",
        "MATCH (a:Person {name: 'Alice'})-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) RETURN a, b, c",
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) WHERE a.name = $who RETURN a, b, c",
        "MATCH (a)-[:KNOWS]->(b)-[:KNOWS]->(c), (a)-[:KNOWS]->(d)-[:KNOWS]->(c) RETURN count(*)",
        "MATCH (a)-[:T1|T2]->(b)-[:T1|T2]->(c)-[:T1|T2]->(a) RETURN count(*)",
        "MATCH REPEATABLE ELEMENTS (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) RETURN count(*)",
        // Multi-MATCH fused cyclic patterns (including single-node anchor)
        "MATCH (a:Person)-[:KNOWS]->(b:Person) MATCH (b)-[:KNOWS]->(c:Person) MATCH (c)-[:KNOWS]->(a) RETURN count(*)",
        "MATCH (c:Country) MATCH (p1:Person)-[:LIVES_IN]->(c) MATCH (p2:Person)-[:LIVES_IN]->(c) MATCH (p3:Person)-[:LIVES_IN]->(c) MATCH (p1)-[:KNOWS]-(p2) MATCH (p2)-[:KNOWS]-(p3) MATCH (p3)-[:KNOWS]-(p1) RETURN count(*)",
        "MATCH (a:Person)-[:KNOWS]->(b:Person) MATCH (b)-[:KNOWS]->(c:Person) MATCH (c)-[:KNOWS]->(a) MATCH (x:Country) RETURN a, b, c, x",
    ];
    for q in cyclic {
        assert!(
            matches!(plan_strategy(q, 0, &stats), MatchStrategy::WcojIntersect(_)),
            "expected WcojIntersect for: {q}"
        );
    }

    let non_wcoj = [
        // Acyclic 3-hop chain
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(d:Person) RETURN count(*)",
        // OPTIONAL MATCH
        "OPTIONAL MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) RETURN count(*)",
        // Named path variable
        "MATCH p = (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) RETURN p",
        // Varlen cycle
        "MATCH (a:Person)-[:KNOWS*1..2]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) RETURN count(*)",
        // Disconnected patterns
        "MATCH (a:Person)-[:KNOWS]->(b:Person), (c:Person)-[:KNOWS]->(d:Person) RETURN count(*)",
        // Conjunction rel-type expression (types_are_complete_filter is false)
        "MATCH (a)-[:T1&T2]->(b)-[:T1]->(c)-[:T2]->(a) RETURN count(*)",
    ];
    for q in non_wcoj {
        assert!(
            !matches!(plan_strategy(q, 0, &stats), MatchStrategy::WcojIntersect(_)),
            "expected non-WcojIntersect for: {q}"
        );
    }
}

#[test]
fn cross_clause_declines_unfiltered_high_fanin_unshared_end() {
    // SNW q6 shape: 100k Person, 100 City, 100k LIVES_IN (1 outgoing per Person,
    // 1,000 incoming per City). Carrying ~2,500 filtered Persons into
    // `MATCH (p)-[:LIVES_IN]->(c:City)` costs ~2,500 lookups via nested loop,
    // whereas reversing to scan from `c:City` walks all 100,000 incoming edges.
    let snw_q6 = StubStats::new()
        .label("Person", 100_000)
        .label("City", 100)
        .label("Interest", 500)
        .rel("LIVES_IN", 100_000)
        .rel("HAS_INTEREST", 500_000)
        .eq("Interest", "interest", 1);

    let q6 = "MATCH (p:Person)-[:HAS_INTEREST]->(i:Interest {interest: 'Rust'}) \
              WITH p, i \
              MATCH (p)-[:LIVES_IN]->(c:City) \
              RETURN count(p) AS n, c.city";
    // Because HashJoinCrossClause declines, pass-through `WITH p, i` erases into clause 0 (MorselPipeline).
    assert_eq!(
        plan_strategy(q6, 0, &snw_q6),
        MatchStrategy::MorselPipeline,
        "unfiltered high-fan-in unshared City end must not reverse into HashJoinCrossClause"
    );
}
