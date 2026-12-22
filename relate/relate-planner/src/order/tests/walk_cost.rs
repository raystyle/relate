//! Alternation degree summation and variable-length hop walk-cost tests.

use super::*;

#[test]
fn apply_degree_sums_alternation_types_and_walk_cost_compounds_var_length() {
    let stats = Stub {
        labels: &[("Tagclass", 71), ("Person", 1_528)],
        rels: &[("hasType", 16_080), ("isSubclassOf", 71), ("knows", 45_840)],
        ..Stub::EMPTY
    };
    let (tc, alt_rel) = first_hop("MATCH (tc:Tagclass)<-[:hasType|isSubclassOf]-(t:Tag) RETURN t");
    // 16_080 / 71 + 71 / 71 = 226 + 1 = 227 (never unscaled 1).
    assert_eq!(apply_degree(1, &tc, &alt_rel, false, &stats), 227);

    let (p, fixed_rel) = first_hop("MATCH (p:Person)-[:knows]-(f:Person) RETURN f");
    let fixed_cost = walk_cost(
        Estimate::Measured(1),
        std::iter::once(Hop::new(&p, &fixed_rel, false)),
        &stats,
    );
    let (p_vl, vl_rel) = first_hop("MATCH (p:Person)-[:knows*0..]-(f:Person) RETURN f");
    let vl_cost = walk_cost(
        Estimate::Measured(1),
        std::iter::once(Hop::new(&p_vl, &vl_rel, false)),
        &stats,
    );
    assert!(
        vl_cost > fixed_cost,
        "unbounded var-length ({vl_cost}) must cost more than 1-hop fixed ({fixed_cost})"
    );

    // High min_hops beyond MAX_VARLEN_COST_HOPS must never collapse to 0.
    let (p_hi, hi_rel) = first_hop("MATCH (p:Person)-[:knows*10..12]-(f:Person) RETURN f");
    let hi_cost = walk_cost(
        Estimate::Measured(1),
        std::iter::once(Hop::new(&p_hi, &hi_rel, false)),
        &stats,
    );
    assert!(
        hi_cost >= fixed_cost,
        "high-min var-length ({hi_cost}) must not price below 1-hop fixed ({fixed_cost})"
    );
}

#[test]
fn alternation_var_length_does_not_undercut_selective_fixed_hop_seed() {
    // LDBC SNB SF0.1 proportions with both Person(ID) and Tagclass(name) indexed:
    // (:Tagclass {name:'Actor'})<-[:hasType|isSubclassOf*0..]-(tag) must not
    // undercut (:Person {ID:'1'})-[:knows]-(friend) as the opening seed.
    let stats = Stub {
        labels: &[
            ("Person", 1_528),
            ("Comment", 151_043),
            ("Post", 135_701),
            ("Tag", 16_080),
            ("Tagclass", 71),
        ],
        equals: &[("Person", "ID", "1", 1), ("Tagclass", "name", "Actor", 1)],
        rels: &[
            ("knows", 45_840),
            ("commentHasCreator", 151_043),
            ("replyOfPost", 75_000),
            ("postHasTag", 300_000),
            ("hasType", 16_080),
            ("isSubclassOf", 71),
        ],
        ..Stub::EMPTY
    };
    let in12 = "MATCH (:Person {ID: '1'})-[:knows]-(friend:Person),
                      (friend)<-[:commentHasCreator]-(comment:Comment),
                      (comment)-[:replyOfPost]->(post:Post),
                      (post)-[:postHasTag]->(tag:Tag),
                      (tag)-[:hasType|isSubclassOf*0..]->(:Tagclass {name: 'Actor'})
                RETURN friend, collect(DISTINCT tag.name), count(DISTINCT comment)";
    let patterns = patterns_of(in12, &stats);
    let (first, _) = patterns[0].boundary_nodes().expect("boundary nodes");
    assert!(
        first.label_names().any(|l| l == "Person"),
        "expected :Person seed first, got {:?}",
        first.labels
    );

    // Standalone alternation var-length still reverses to the selective endpoint.
    let standalone = "MATCH (tag:Tag)-[:hasType|isSubclassOf*0..]->(:Tagclass {name: 'Actor'})
                      RETURN tag";
    let standalone_patterns = patterns_of(standalone, &stats);
    let (s_first, _) = standalone_patterns[0]
        .boundary_nodes()
        .expect("boundary nodes");
    assert!(
        s_first.label_names().any(|l| l == "Tagclass"),
        "expected standalone alternation var-length to reverse to :Tagclass, got {:?}",
        s_first.labels
    );
}
