//! Broad cost-estimator test matrix verifying general-case strategy and
//! orientation selection across asymmetric cardinalities (N:1, 1:N, M:N),
//! heterogeneous graphs, multi-hop cross-clause joins, hub skew, and
//! mixed fixed+varlen crossovers.

use super::strategy_tests::{plan_strategy as strategy_at, StubStats as MatrixStats};
use crate::{evaluate_cross_clause_cost, AnchorRows, CrossClauseSearchEnd, MatchStrategy};

#[test]
fn asymmetric_n_to_1_cross_clause_flips_on_selectivity() {
    // N:1 graph: 100k Person, 100 City, 100k LIVES_IN (1 out per Person, 1,000 in per City).
    let stats = MatrixStats::new()
        .label("Person", 100_000)
        .label("City", 100)
        .label("Interest", 500)
        .rel("LIVES_IN", 100_000)
        .rel("HAS_INTEREST", 500_000)
        .eq("Interest", "name", 1)
        .eq("City", "name", 1);

    // Unfiltered City: walking from City scans all 100k LIVES_IN edges vs ~1,000 nested lookups.
    // Because HashJoinCrossClause declines, pass-through `WITH p, i` erases into clause 0 (MorselPipeline).
    let unfiltered = "MATCH (p:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) \
                      WITH p, i \
                      MATCH (p)-[:LIVES_IN]->(c:City) \
                      RETURN count(p), c.name";
    assert_eq!(
        strategy_at(unfiltered, 0, &stats),
        MatchStrategy::MorselPipeline,
        "unfiltered N:1 City must not reverse into full LIVES_IN scan"
    );

    // Selective City (1 City -> 1,000 edges) vs 100k carried Persons -> HashJoinCrossClause
    // only pays when nested_cost (100k * 1) >= build_walked (1k) + probe (100k).
    // With 2 hops or degree > 1 on Person, selective City wins cleanly:
    let selective_multi = MatrixStats::new()
        .label("Person", 50_000)
        .label("City", 500)
        .rel("VISITED", 250_000) // avg 5 out per Person, 500 in per City
        .eq("City", "name", 1);
    let q_selective = "MATCH (p:Person) WITH p \
                       MATCH (p)-[:VISITED]->(c:City {name: 'Berlin'}) \
                       RETURN count(p)";
    assert_eq!(
        strategy_at(q_selective, 2, &selective_multi),
        MatchStrategy::HashJoinCrossClause,
        "selective 500-edge City build + 50k probe beats 250k nested lookups"
    );
}

#[test]
fn asymmetric_1_to_n_cross_clause_flips_on_carried_row_count() {
    // 1:N graph: 500 Company <-[:WORKS_AT]- 100k Person (200 in per Company, 1 out per Person).
    let stats = MatrixStats::new()
        .label("Company", 500)
        .label("Person", 100_000)
        .rel("WORKS_AT", 100_000)
        .eq("Person", "email", 1);

    // 500 carried Companies * 200 employees = 100k nested lookups vs 1 Person * 1 edge + 500 probes.
    let q_large_carried = "MATCH (co:Company) WITH co \
                           MATCH (co)<-[:WORKS_AT]-(p:Person {email: 'a@b.c'}) \
                           RETURN co.name, p.email";
    assert_eq!(
        strategy_at(q_large_carried, 2, &stats),
        MatchStrategy::HashJoinCrossClause,
        "selective Person (1 edge) beats 500 * 200 nested lookups"
    );

    // 500 carried Companies with unfiltered Person: build walks 100k edges + 500 probes > 100k nested.
    let q_unfiltered = "MATCH (co:Company) WITH co \
                        MATCH (co)<-[:WORKS_AT]-(p:Person) \
                        RETURN count(p)";
    assert_eq!(
        strategy_at(q_unfiltered, 2, &stats),
        MatchStrategy::MorselPipeline,
        "unfiltered 100k Person build + 500 probes must not beat 100k nested lookups"
    );

    // Small carried Company set (LIMIT 2): 2 * 200 = 400 lookups, below hash-join threshold.
    let q_small_carried = "MATCH (co:Company) WITH co LIMIT 2 \
                           MATCH (co)<-[:WORKS_AT]-(p:Person {email: 'a@b.c'}) \
                           RETURN co.name, p.email";
    assert_eq!(
        strategy_at(q_small_carried, 2, &stats),
        MatchStrategy::MorselPipeline,
        "small carried set must stay on MorselPipeline"
    );
}

#[test]
fn label_propagation_across_with_matches_explicit_label_in_heterogeneous_graph() {
    // Heterogeneous graph: 1M unrelated :Post nodes dominate total_nodes,
    // while :Person is only 10k with 50k HAS_INTEREST edges (degree 5 per Person).
    let stats = MatrixStats::new()
        .label("Post", 1_000_000)
        .label("Person", 10_000)
        .label("Interest", 500)
        .rel("HAS_INTEREST", 50_000)
        .eq("Interest", "name", 1);

    let unlabeled_carried = "MATCH (p:Person) WITH p \
                             MATCH (p)-[:HAS_INTEREST]->(i:Interest {name: 'Graph'}) \
                             RETURN count(p)";
    let labeled_carried = "MATCH (p:Person) WITH p \
                           MATCH (p:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Graph'}) \
                           RETURN count(p)";

    assert_eq!(
        strategy_at(unlabeled_carried, 2, &stats),
        MatchStrategy::HashJoinCrossClause,
        "propagated :Person label prices degree 5 (50k nested) vs 100-edge Interest build"
    );
    assert_eq!(
        strategy_at(unlabeled_carried, 2, &stats),
        strategy_at(labeled_carried, 2, &stats),
        "carried unlabeled variable must match explicitly re-labeled variable"
    );
}

#[test]
fn multi_hop_cross_clause_uses_full_walk_cost_not_bare_seed() {
    // 2-hop cross-clause: (p)-[:A]->(m:Mid)-[:B]->(t:Tag)
    // Tag has only 10 nodes, but fans out 10 -> 1,000 -> 100,000 edges across 2 hops!
    let explosive = MatrixStats::new()
        .label("Person", 2_000)
        .label("Mid", 1_000)
        .label("Tag", 10)
        .rel("A", 4_000) // 2 out per Person, 4 in per Mid
        .rel("B", 10_000); // 1,000 in per Tag, 10 out per Mid

    let q = "MATCH (p:Person) WITH p \
             MATCH (p)-[:A]->(m:Mid)-[:B]->(t:Tag) \
             RETURN count(t)";
    assert_eq!(
        strategy_at(q, 2, &explosive),
        MatchStrategy::MorselPipeline,
        "2-hop explosive fan-out from small 10-node Tag must not trigger HashJoinCrossClause"
    );

    // Flip: selective Tag (1 node) with tight fan-in (20 edges total) vs 2,000 * 20 nested.
    let selective = MatrixStats::new()
        .label("Person", 2_000)
        .label("Mid", 1_000)
        .label("Tag", 500)
        .rel("A", 40_000) // 20 out per Person, 40 in per Mid
        .rel("B", 1_000) // 2 in per Tag
        .eq("Tag", "name", 1);

    let q_sel = "MATCH (p:Person) WITH p \
                 MATCH (p)-[:A]->(m:Mid)-[:B]->(t:Tag {name: 'Rare'}) \
                 RETURN count(t)";
    assert_eq!(
        strategy_at(q_sel, 2, &selective),
        MatchStrategy::HashJoinCrossClause,
        "selective 2-hop Tag walk (80 edges + 2k probes) beats 40k nested lookups"
    );
}

#[test]
fn junction_split_vs_frontier_flips_monotonically_across_selectivity_sweep() {
    let q = "MATCH (p:Person {id: 1})-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest {name: 'X'}) \
             RETURN p, i";

    // Monotonic sweep over fixed-leg selectivity on the SAME query:
    // As `Interest.name` hits grow from 1 to 10_000, the strategy flips at most
    // once from HashJoinJunctionSplit -> FrontierNfa and never oscillates back.
    let mut saw_frontier = false;
    let mut strategies = Vec::new();
    for interest_hits in [1_u64, 5, 25, 100, 1_000, 10_000] {
        let stats = MatrixStats::new()
            .label("Person", 10_000)
            .label("Interest", 10_000)
            .rel("KNOWS", 200_000)
            .rel("HAS_INTEREST", 100_000)
            .eq("Person", "id", 100)
            .eq("Interest", "name", interest_hits)
            .tail("Person", "KNOWS", 32);
        let strat = strategy_at(q, 0, &stats);
        if strat == MatchStrategy::FrontierNfa {
            saw_frontier = true;
        } else if saw_frontier {
            panic!("strategy oscillated back to {strat:?} at interest_hits={interest_hits}");
        }
        strategies.push(strat);
    }
    assert_eq!(strategies[0], MatchStrategy::HashJoinJunctionSplit);
    assert_eq!(
        *strategies.last().expect("non-empty sweep"),
        MatchStrategy::FrontierNfa
    );
}

#[test]
fn symmetric_m_to_n_and_hub_skew_cross_clause_decisions() {
    // Symmetric M:N graph: 10k Author, 10k Paper, 100k WROTE (avg deg 10 each way).
    let mn_stats = MatrixStats::new()
        .label("Author", 10_000)
        .label("Paper", 10_000)
        .rel("WROTE", 100_000)
        .eq("Paper", "doi", 1);

    let q_unfiltered = "MATCH (a:Author) WITH a MATCH (a)-[:WROTE]->(p:Paper) RETURN count(p)";
    assert_eq!(
        strategy_at(q_unfiltered, 2, &mn_stats),
        MatchStrategy::MorselPipeline,
        "unfiltered M:N walks 100k edges either way — must not pay hash build"
    );

    let q_selective =
        "MATCH (a:Author) WITH a MATCH (a)-[:WROTE]->(p:Paper {doi: '10.1/x'}) RETURN count(p)";
    assert_eq!(
        strategy_at(q_selective, 2, &mn_stats),
        MatchStrategy::HashJoinCrossClause,
        "selective Paper (10 edges + 10k build) beats 100k nested edges"
    );

    // Hub-skew graph: Person->KNOWS has mean deg 2, but degree_tail = 256 (supernode).
    // Even with a moderate-selectivity target (500 edges), the supernode tail
    // prices nested expansion high enough that HashJoinCrossClause wins.
    let skew_stats = MatrixStats::new()
        .label("Person", 1_000)
        .label("Topic", 1_000)
        .rel("FOLLOWS", 2_000)
        .eq("Topic", "slug", 100)
        .tail("Person", "FOLLOWS", 256);
    let q_skew =
        "MATCH (p:Person) WITH p MATCH (p)-[:FOLLOWS]->(t:Topic {slug: 'rust'}) RETURN count(t)";
    assert_eq!(
        strategy_at(q_skew, 2, &skew_stats),
        MatchStrategy::HashJoinCrossClause,
        "hub skew degree_tail on carried start variable tips toward HashJoinCrossClause"
    );
}

#[test]
fn with_aliasing_shadowing_star_and_multilabel_propagation() {
    // Heterogeneous graph: Person (avg deg 10) vs City (avg deg 1000) on LINK.
    let stats = MatrixStats::new()
        .label("Person", 10_000)
        .label("Admin", 10_000)
        .label("City", 100)
        .label("Tag", 10_000)
        .rel("LIVES_IN", 10_000)
        .rel("LINK", 100_000)
        .eq("Tag", "name", 500)
        .tail("Person", "LINK", 10)
        .tail("Admin", "LINK", 2)
        .tail("City", "LINK", 1_000);

    // Aliasing: `WITH p AS person` preserves `:Person` label onto `person`.
    let q_alias = "MATCH (p:Person) WITH p AS person \
                   MATCH (person)-[:LINK]->(t:Tag {name: 'x'}) RETURN count(t)";
    let q_explicit = "MATCH (p:Person) WITH p AS person \
                      MATCH (person:Person)-[:LINK]->(t:Tag {name: 'x'}) RETURN count(t)";
    assert_eq!(
        strategy_at(q_alias, 2, &stats),
        strategy_at(q_explicit, 2, &stats),
        "WITH aliasing must carry source labels to the alias"
    );

    // `WITH *` preserves `:Person` onto `p`.
    let q_star = "MATCH (p:Person) WITH * \
                  MATCH (p)-[:LINK]->(t:Tag {name: 'x'}) RETURN count(t)";
    assert_eq!(
        strategy_at(q_star, 2, &stats),
        strategy_at(q_explicit, 2, &stats),
        "WITH * must preserve carried labels"
    );

    // Shadowing: `WITH c AS p` replaces `p`'s `:Person` label with `c`'s `:City` label
    // (tail 1000 instead of 10), so HashJoinCrossClause wins over high-fanout City expansion.
    let q_shadow_node = "MATCH (p:Person)-[:LIVES_IN]->(c:City) WITH c AS p \
                         MATCH (p)-[:LINK]->(t:Tag {name: 'x'}) RETURN count(t)";
    assert_eq!(
        strategy_at(q_shadow_node, 2, &stats),
        MatchStrategy::HashJoinCrossClause,
        "shadowing p with c:City must replace p's label with :City, not keep :Person"
    );

    // Multi-label carried variable: `(p:Person:Admin)` re-labeled partially as `(p:Person)`
    // still retains `:Admin` (tighter tail 2 -> nested 20k vs build 5k + 10k).
    let q_multi = "MATCH (p:Person:Admin) WITH p \
                   MATCH (p:Person)-[:LINK]->(t:Tag {name: 'x'}) RETURN count(t)";
    let q_multi_explicit = "MATCH (p:Person:Admin) WITH p \
                            MATCH (p:Person:Admin)-[:LINK]->(t:Tag {name: 'x'}) RETURN count(t)";
    assert_eq!(
        strategy_at(q_multi, 2, &stats),
        strategy_at(q_multi_explicit, 2, &stats),
        "partially re-labeled carried variable must keep tighter carried labels"
    );
}

#[test]
fn shared_variable_at_end_and_no_pattern_stats_decline() {
    let stats = MatrixStats::new()
        .label("Person", 10_000)
        .label("City", 500)
        .rel("LIVES_IN", 10_000)
        .eq("Person", "email", 1);

    // Shared variable `c` is at the END of the second MATCH pattern.
    let q_shared_end = "MATCH (c:City) WITH c \
                        MATCH (p:Person {email: 'a@b'})-[:LIVES_IN]->(c) RETURN count(p)";
    assert_eq!(
        strategy_at(q_shared_end, 2, &stats),
        MatchStrategy::HashJoinCrossClause,
        "shared variable at End with selective Start must engage HashJoinCrossClause"
    );

    // With NoPatternStats, planner has no measured counts and declines HashJoinCrossClause.
    assert_eq!(
        strategy_at(q_shared_end, 2, &crate::NoPatternStats),
        MatchStrategy::MorselPipeline,
        "NoPatternStats must decline HashJoinCrossClause cleanly"
    );
}

#[test]
fn cross_clause_search_end_respects_walk_cost_and_named_path_lock() {
    let stats = MatrixStats::new()
        .label("Person", 10_000)
        .label("Interest", 500)
        .rel("HAS_INTEREST", 50_000)
        .eq("Interest", "name", 1);

    let unnamed = relate_front::parse_and_lower(
        "MATCH (p:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) RETURN p, i",
    )
    .expect("valid");
    let relate_ir::Clause::Match { patterns, .. } = &unnamed.parts[0].clauses[0] else {
        panic!("expected MATCH");
    };
    let p_var = patterns[0].nodes[0].variable.as_ref().expect("p variable");
    let cost = evaluate_cross_clause_cost(
        &patterns[0],
        &[p_var],
        &[],
        5_000,
        &stats,
        AnchorRows::Multiset,
    );
    assert_eq!(cost.cheapest_end, CrossClauseSearchEnd::End);
    assert!(cost.pays);

    // Zero carried rows must decline cleanly.
    let zero_cost =
        evaluate_cross_clause_cost(&patterns[0], &[p_var], &[], 0, &stats, AnchorRows::Multiset);
    assert!(!zero_cost.pays);

    // Single-node pattern must decline without underflow.
    let single = relate_front::parse_and_lower("MATCH (p:Person) RETURN p").expect("valid");
    let relate_ir::Clause::Match {
        patterns: single_pats,
        ..
    } = &single.parts[0].clauses[0]
    else {
        panic!("expected MATCH");
    };
    let single_var = single_pats[0].nodes[0]
        .variable
        .as_ref()
        .expect("p variable");
    let single_cost = evaluate_cross_clause_cost(
        &single_pats[0],
        &[single_var],
        &[],
        5_000,
        &stats,
        AnchorRows::Multiset,
    );
    assert_eq!(single_cost.cheapest_end, CrossClauseSearchEnd::Start);
    assert!(!single_cost.pays);

    // Named path cannot reverse — must keep Start and decline reversing into End.
    let named = relate_front::parse_and_lower(
        "MATCH path = (p:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) RETURN path",
    )
    .expect("valid");
    let relate_ir::Clause::Match { patterns, .. } = &named.parts[0].clauses[0] else {
        panic!("expected MATCH");
    };
    let p_var = patterns[0].nodes[0].variable.as_ref().expect("p variable");
    let named_cost = evaluate_cross_clause_cost(
        &patterns[0],
        &[p_var],
        &[],
        5_000,
        &stats,
        AnchorRows::Multiset,
    );
    assert_eq!(named_cost.cheapest_end, CrossClauseSearchEnd::Start);
    assert!(!named_cost.pays);

    // Function-wrapped parameter equality (SNW q7 shape):
    // 2000 Persons, 500 carried, 20 Interests, 2000 HAS_INTEREST (deg 1 out, 100 in).
    let q7_stats = MatrixStats::new()
        .label("Person", 2_000)
        .label("Interest", 20)
        .rel("HAS_INTEREST", 2_000);
    let q7 = relate_front::parse_and_lower(
        "MATCH (p)-[:HAS_INTEREST]->(i:Interest) WHERE tolower(i.interest) = tolower($interest) RETURN p",
    )
    .expect("valid");
    let relate_ir::Clause::Match {
        patterns: q7_pats,
        where_clause: q7_where,
        ..
    } = &q7.parts[0].clauses[0]
    else {
        panic!("expected MATCH");
    };
    let q7_p = q7_pats[0].nodes[0].variable.as_ref().expect("p var");
    let q7_conj = crate::where_conjuncts_of(q7_where.as_ref());
    let q7_cost = evaluate_cross_clause_cost(
        &q7_pats[0],
        &[q7_p],
        &q7_conj,
        500,
        &q7_stats,
        AnchorRows::Multiset,
    );
    assert_eq!(q7_cost.cheapest_end, CrossClauseSearchEnd::End);
    assert!(
        q7_cost.pays,
        "SNW q7 with 500 carried rows and tolower(i.interest)=tolower($interest) must pay"
    );

    // Full multi-clause SNW q7 query planned end-to-end:
    let full_q7 = "MATCH (p:Person)-[:LIVES_IN]->(s:City {name: 'Berlin'}) WITH p, s \
                   MATCH (p)-[:HAS_INTEREST]->(i:Interest) WHERE tolower(i.interest) = tolower($interest) \
                   RETURN count(p) AS c, s.name AS city";
    let full_q7_stats = MatrixStats::new()
        .label("Person", 2_000)
        .label("City", 2)
        .label("Interest", 20)
        .rel("LIVES_IN", 2_000)
        .rel("HAS_INTEREST", 2_000);
    assert_eq!(
        strategy_at(full_q7, 2, &full_q7_stats),
        MatchStrategy::HashJoinCrossClause,
        "end-to-end SNW q7 must plan HashJoinCrossClause"
    );
}

#[test]
fn measured_seed_scan_floor_keeps_indexed_start_past_degree_256_hub() {
    // Regression for #1163: one node reaching out-degree 256 raises the
    // log2-bucketed `degree_tail(:Case, :CITES)` from 128 to 256, which
    // previously exceeded `rel_type_rows(:OVERRULES) = 142` and flipped a
    // 1-row unique index seek on `c` to a full 50k-node label scan on `by`.
    for tail in [128_u64, 256, 1024] {
        let stats = MatrixStats::new()
            .label("Case", 50_000)
            .rel("CITES", 100_298)
            .rel("OVERRULES", 142)
            .eq("Case", "id", 1)
            .tail("Case", "CITES", tail)
            .tail("Case", "OVERRULES", 1);

        let q = "MATCH (c:Case {id: 'C1'})-[r:CITES]->(m:Case)<-[o:OVERRULES]-(by:Case) \
                 WHERE m.status IS NOT NULL AND by.year >= c.year AND by.id <> c.id \
                 RETURN m.id AS m, by.id AS by";
        let patterns = super::tests::patterns_of(q, &stats);
        assert_eq!(
            patterns[0].nodes[0]
                .variable
                .as_ref()
                .map(|v| v.to_string()),
            Some("c".to_string()),
            "tail={tail}: planner must keep the 1-row unique-indexed `c` as the walk start, not flip to 50k-node `by`"
        );
    }
}

#[test]
fn a_build_that_walks_nearly_as_many_edges_as_the_nested_expansion_does_not_pay() {
    // 100k Person, 1.8M FOLLOWS (mean out-degree 18). The second pattern is
    // `(a)-[:FOLLOWS]->(b:Person)` with `a` carried: the unshared end `b`
    // walks every FOLLOWS edge. With 130k carried rows (the nested side's
    // degree estimate overshooting the true walk, as a bucketed degree does)
    // the nested expansion prices 2.34M edges against a 1.8M walk: under the
    // old comparison the join paid and held a row table of all 1.8M edges for
    // no saving. It must not pay unless the build walks at most half the
    // nested edges.
    let stats = MatrixStats::new()
        .label("Person", 100_000)
        .rel("FOLLOWS", 1_800_000);
    let patterns = super::tests::patterns_of(
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person) RETURN count(*)",
        &stats,
    );
    let a_var = patterns[0].nodes[0].variable.as_ref().expect("a variable");
    let near = evaluate_cross_clause_cost(
        &patterns[0],
        &[a_var],
        &[],
        130_000,
        &stats,
        AnchorRows::Multiset,
    );
    assert!(
        !near.pays,
        "a 1.8M-edge build against 2.34M nested edges must not pay"
    );
    // The same pattern with enough carried rows that the build walks under
    // half the nested edges still pays.
    let far = evaluate_cross_clause_cost(
        &patterns[0],
        &[a_var],
        &[],
        400_000,
        &stats,
        AnchorRows::Multiset,
    );
    assert!(
        far.pays,
        "a 1.8M-edge build against 7.2M nested edges still pays"
    );
}

#[test]
fn a_distinct_anchor_over_an_unfiltered_one_hop_expansion_does_not_pay() {
    // Distinct carried anchor on a skewed 1-hop full-graph expansion (e.g.
    // `MATCH (u:N)-[:E]->(:N) WITH u, count(*) AS od MATCH (u)-[:E]->(v:N)`):
    // even when `(u)` is unlabeled in the second MATCH and has a large degree
    // tail, distinct anchors can traverse at most `rel_type_rows` directed edges,
    // so building a hash table over all `rel_type_rows` edges must not pay.
    let skewed = MatrixStats::new()
        .label("N", 81_306)
        .rel("E", 1_768_149)
        .tail("N", "E", 1_000);
    let q24_pats = super::tests::patterns_of("MATCH (u)-[:E]->(v:N) RETURN count(*)", &skewed);
    let u_var = q24_pats[0].nodes[0].variable.as_ref().expect("u variable");
    let q24_cost = evaluate_cross_clause_cost(
        &q24_pats[0],
        &[u_var],
        &[],
        81_306,
        &skewed,
        AnchorRows::Distinct,
    );
    assert!(
        !q24_cost.pays,
        "distinct anchor over unfiltered 1-hop expansion must not build an O(|E|) hash table"
    );

    // End-to-end strategy selection: `WITH u, count(*) AS od` proves `u` is
    // distinct, so the planner itself selects `MorselPipeline`, not
    // `HashJoinCrossClause`.
    let q24_full = "MATCH (u:N)-[:E]->(:N) WITH u, count(*) AS od \
                    MATCH (u)-[:E]->(v:N) RETURN v.id, sum(od)";
    let plan = crate::plan_with_stats(
        relate_front::parse_and_lower(q24_full).expect("valid"),
        &mut |_| false,
        &skewed,
    )
    .expect("valid plan");
    assert_eq!(
        plan.match_strategy(0, 2),
        Some(&MatchStrategy::MorselPipeline),
        "planner must propagate single-key WITH grouping distinctness to the cross-clause cost gate"
    );
}
