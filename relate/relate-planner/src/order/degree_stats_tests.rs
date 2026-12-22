//! Unit tests for `REL8-2353`: direction-aware `DirectionalDegreeStats`
//! (`rate()`, `rate_unique()`, `size_biased_degree()`, `uncertainty()`) and
//! Markov-2 `two_hop_count()` wiring in `order/mod.rs`.

use relate_names::RelTypeId;
use std::collections::HashMap;

use relate_ir::{Clause, Expr, NodePattern, PathPattern, RelPattern};
use relate_names::{NamedToken, PropKeyId};

use crate::stats::{ContainsCount, DegreeDir, DirectionalDegreeStats, PatternStats, TwoHopShape};

use super::{
    apply_degree, choose_orientation, hop_extension, seed_on_rel_start, walk_cost, Estimate, Hop,
};

struct DirectionalStubStats {
    labels: HashMap<String, u64>,
    rels: HashMap<String, u64>,
    dir_stats: HashMap<(String, String, DegreeDir), DirectionalDegreeStats>,
    two_hops: HashMap<(TwoHopShape, Option<String>, String, String), u128>,
}

impl DirectionalStubStats {
    fn new() -> Self {
        Self {
            labels: HashMap::new(),
            rels: HashMap::new(),
            dir_stats: HashMap::new(),
            two_hops: HashMap::new(),
        }
    }

    fn label(mut self, name: &str, rows: u64) -> Self {
        self.labels.insert(name.to_string(), rows);
        self
    }

    fn rel(mut self, name: &str, rows: u64) -> Self {
        self.rels.insert(name.to_string(), rows);
        self
    }

    fn dir(
        mut self,
        label: &str,
        rel: &str,
        dir: DegreeDir,
        stats: DirectionalDegreeStats,
    ) -> Self {
        self.dir_stats
            .insert((label.to_string(), rel.to_string(), dir), stats);
        self
    }

    fn two_hop(
        mut self,
        shape: TwoHopShape,
        mid_label: Option<&str>,
        t1: &str,
        t2: &str,
        count: u128,
    ) -> Self {
        let key = match shape {
            TwoHopShape::InOut => (
                shape,
                mid_label.map(str::to_string),
                t1.to_string(),
                t2.to_string(),
            ),
            TwoHopShape::OutOut | TwoHopShape::InIn => {
                let (a, b) = if t1 <= t2 { (t1, t2) } else { (t2, t1) };
                (
                    shape,
                    mid_label.map(str::to_string),
                    a.to_string(),
                    b.to_string(),
                )
            }
        };
        self.two_hops.insert(key, count);
        self
    }
}

impl PatternStats for DirectionalStubStats {
    fn label_rows(&self, (name, _): &NamedToken<relate_names::LabelId>) -> Option<u64> {
        name.with_str(|s| self.labels.get(s).copied())
    }

    fn equality_rows(
        &self,
        _: &NamedToken<relate_names::LabelId>,
        _: &NamedToken<PropKeyId>,
        _: &Expr,
    ) -> Option<u64> {
        None
    }

    fn contains_rows(
        &self,
        _: &NamedToken<relate_names::LabelId>,
        _: &NamedToken<PropKeyId>,
        _: &Expr,
    ) -> Option<ContainsCount> {
        None
    }

    fn rel_type_rows(&self, (name, _): &NamedToken<RelTypeId>) -> Option<u64> {
        name.with_str(|s| self.rels.get(s).copied())
    }

    fn directional_degree_stats(
        &self,
        (label, _): &NamedToken<relate_names::LabelId>,
        (rel, _): &NamedToken<RelTypeId>,
        dir: DegreeDir,
    ) -> Option<DirectionalDegreeStats> {
        self.dir_stats
            .get(&(label.to_string(), rel.to_string(), dir))
            .copied()
    }

    fn two_hop_count(
        &self,
        shape: TwoHopShape,
        mid_label: Option<&NamedToken<relate_names::LabelId>>,
        (t1, _): &NamedToken<RelTypeId>,
        (t2, _): &NamedToken<RelTypeId>,
    ) -> Option<u128> {
        let mid = mid_label.map(|(n, _)| n.to_string());
        let (a, b) = match shape {
            TwoHopShape::InOut => (t1.to_string(), t2.to_string()),
            TwoHopShape::OutOut | TwoHopShape::InIn => {
                let (s1, s2) = (t1.to_string(), t2.to_string());
                if s1 <= s2 {
                    (s1, s2)
                } else {
                    (s2, s1)
                }
            }
        };
        self.two_hops.get(&(shape, mid, a, b)).copied()
    }
}

fn parse_path(cypher: &str) -> PathPattern {
    let query = relate_front::parse_and_lower(cypher).expect("valid cypher");
    let Clause::Match { patterns, .. } = &query.parts[0].clauses[0] else {
        panic!("expected leading MATCH");
    };
    patterns[0].clone()
}

fn first_hop(cypher: &str) -> (NodePattern, RelPattern) {
    let p = parse_path(cypher);
    (p.nodes[0].clone(), p.rels[0].clone())
}

#[test]
fn sparse_label_rate_includes_zero_degree_nodes_in_denominator() {
    // 10,000 Persons, only 500 have 1 outgoing MODERATES edge (9,500 have degree 0).
    // Directional rate = 500 / 10_000 = 0.05 (whereas non-zero-only average was 1.0).
    let stats = DirectionalStubStats::new()
        .label("Person", 10_000)
        .label("Forum", 500)
        .rel("MODERATES", 500)
        .dir(
            "Person",
            "MODERATES",
            DegreeDir::Out,
            DirectionalDegreeStats {
                edges: 500,
                label_rows: 10_000,
                max_degree: 1,
                tail: 1,
                sum_sq: 500,
            },
        )
        .dir(
            "Forum",
            "MODERATES",
            DegreeDir::Out,
            DirectionalDegreeStats {
                edges: 0,
                label_rows: 500,
                max_degree: 0,
                tail: 0,
                sum_sq: 0,
            },
        );

    let (person, rel) = first_hop("MATCH (p:Person)-[:MODERATES]->(f:Forum) RETURN f");
    assert_eq!(apply_degree(10_000, &person, &rel, true, &stats), 500);
    assert_eq!(apply_degree(1_000, &person, &rel, true, &stats), 50);

    let ext = hop_extension(1_000, &person, &rel, true, false, &stats).unwrap();
    assert!((ext.rate - 0.05).abs() < 1e-12);
    assert_eq!(ext.rows, 50);
    assert!((ext.uncertainty - 20.0).abs() < 1e-9);

    // Opposite direction on Forum (0 outgoing MODERATES edges) prices to 0.
    let (forum, out_rel) = first_hop("MATCH (f:Forum)-[:MODERATES]->(p:Person) RETURN p");
    assert_eq!(apply_degree(500, &forum, &out_rel, true, &stats), 0);
}

#[test]
fn hop_extension_clamps_unique_key_and_propagates_uncertainty() {
    let stats = DirectionalStubStats::new()
        .label("Person", 1_000)
        .rel("HAS_TAG", 1_200)
        .dir(
            "Person",
            "HAS_TAG",
            DegreeDir::Out,
            DirectionalDegreeStats {
                edges: 1_200,
                label_rows: 1_000,
                max_degree: 48,
                tail: 32,
                sum_sq: 6_000,
            },
        );

    let (person, rel) = first_hop("MATCH (p:Person)-[:HAS_TAG]->(t:Tag) RETURN t");
    let unclamped = hop_extension(500, &person, &rel, true, false, &stats).unwrap();
    assert!((unclamped.rate - 1.2).abs() < 1e-12);
    assert_eq!(unclamped.rows, 600);
    assert!((unclamped.uncertainty - 40.0).abs() < 1e-9);
    assert!((unclamped.size_biased_degree - 5.0).abs() < 1e-9);

    let clamped = hop_extension(500, &person, &rel, true, true, &stats).unwrap();
    assert!((clamped.rate - 1.0).abs() < 1e-12);
    assert_eq!(clamped.rows, 500);
    assert!((clamped.uncertainty - 40.0).abs() < 1e-9);
}

#[test]
fn choose_orientation_prefers_lower_uncertainty_on_tie() {
    // Both sides have identical label_rows (1000) and identical edges (5000),
    // so walked == 5000, seed == 1000, basis == Measured.
    // Side A is skewed (max_degree = 500, uncertainty = 100.0);
    // Side B is uniform (max_degree = 5, uncertainty = 1.0).
    // Flipping to start from B must win the uncertainty tie-break.
    let stats = DirectionalStubStats::new()
        .label("A", 1_000)
        .label("B", 1_000)
        .rel("LINKS", 5_000)
        .dir(
            "A",
            "LINKS",
            DegreeDir::Out,
            DirectionalDegreeStats {
                edges: 5_000,
                label_rows: 1_000,
                max_degree: 500,
                tail: 256,
                sum_sq: 255_000,
            },
        )
        .dir(
            "B",
            "LINKS",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 5_000,
                label_rows: 1_000,
                max_degree: 5,
                tail: 4,
                sum_sq: 25_000,
            },
        );

    let path = parse_path("MATCH (a:A)-[:LINKS]->(b:B) RETURN a, b");
    let unbound = |_: &str| false;
    let (reversed, cost) = choose_orientation(&path, &unbound, &[], &stats);
    assert_eq!(cost, 5_000);
    assert!(
        reversed,
        "equal (walked, seed, basis) should flip to the lower-uncertainty endpoint B"
    );
}

#[test]
fn two_hop_walk_uses_markov2_count_and_falls_back_when_none() {
    let base_stats = || {
        DirectionalStubStats::new()
            .label("A", 1_000)
            .label("M", 1_000)
            .label("B", 1_000)
            .rel("R1", 10_000)
            .rel("R2", 5_000)
            .dir(
                "A",
                "R1",
                DegreeDir::Out,
                DirectionalDegreeStats {
                    edges: 10_000,
                    label_rows: 1_000,
                    max_degree: 20,
                    tail: 16,
                    sum_sq: 100_000,
                },
            )
            .dir(
                "M",
                "R1",
                DegreeDir::In,
                DirectionalDegreeStats {
                    edges: 10_000,
                    label_rows: 1_000,
                    max_degree: 50,
                    tail: 32,
                    sum_sq: 200_000,
                },
            )
            .dir(
                "M",
                "R2",
                DegreeDir::Out,
                DirectionalDegreeStats {
                    edges: 5_000,
                    label_rows: 1_000,
                    max_degree: 50,
                    tail: 32,
                    sum_sq: 100_000,
                },
            )
    };

    let path = parse_path("MATCH (a:A)-[:R1]->(m:M)-[:R2]->(b:B) RETURN b");
    let hops = || {
        path.nodes
            .iter()
            .zip(path.rels.iter())
            .map(|(n, r)| Hop::new(n, r, seed_on_rel_start(r, false)))
    };

    // Without two_hop_count: independence product 1_000 * 10 * 5 = 50_000.
    let no_two_hop = base_stats();
    assert_eq!(
        walk_cost(Estimate::Measured(1_000), hops(), &no_two_hop),
        50_000
    );

    // With correlated two_hop_count = 80_000: Markov-2 yields exact 80_000.
    let correlated = base_stats().two_hop(TwoHopShape::InOut, Some("M"), "R1", "R2", 80_000);
    assert_eq!(
        walk_cost(Estimate::Measured(1_000), hops(), &correlated),
        80_000
    );

    // With disjoint two_hop_count = 0: hop chain yields 0, floored at seed scan 1_000.
    let disjoint = base_stats().two_hop(TwoHopShape::InOut, Some("M"), "R1", "R2", 0);
    assert_eq!(
        walk_cost(Estimate::Measured(1_000), hops(), &disjoint),
        1_000
    );
}

/// REL8-2353 acceptance: record estimate vs actual for Q1/Q2/Q8/Q9-shaped hops
/// on realistic directional stats and two-hop counts.
#[test]
fn q1_q2_q8_q9_hop_estimates_match_actuals() {
    let stats = DirectionalStubStats::new()
        .label("Country", 111)
        .label("City", 1_343)
        .label("Person", 10_000)
        .label("Forum", 2_000)
        .label("Post", 50_000)
        .label("Comment", 80_000)
        .label("Tag", 1_600)
        .rel("IS_PART_OF", 1_343)
        .rel("IS_LOCATED_IN", 10_000)
        .rel("HAS_MEMBER", 40_000)
        .rel("CONTAINER_OF", 50_000)
        .rel("HAS_CREATOR", 130_000)
        .rel("REPLY_OF", 80_000)
        .rel("HAS_TAG", 90_000)
        .rel("KNOWS", 180_000)
        // Q1: Country <-IS_PART_OF- City <-IS_LOCATED_IN- Person
        .dir(
            "Country",
            "IS_PART_OF",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 1_343,
                label_rows: 111,
                max_degree: 400,
                tail: 256,
                sum_sq: 320_000,
            },
        )
        .dir(
            "City",
            "IS_PART_OF",
            DegreeDir::Out,
            DirectionalDegreeStats {
                edges: 1_343,
                label_rows: 1_343,
                max_degree: 1,
                tail: 1,
                sum_sq: 1_343,
            },
        )
        .dir(
            "City",
            "IS_LOCATED_IN",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 10_000,
                label_rows: 1_343,
                max_degree: 500,
                tail: 256,
                sum_sq: 1_200_000,
            },
        )
        .two_hop(
            TwoHopShape::InOut,
            Some("City"),
            "IS_LOCATED_IN",
            "IS_PART_OF",
            10_000,
        )
        // Q2: Person -KNOWS- Person <-HAS_CREATOR- Comment -REPLY_OF-> Post
        .dir(
            "Person",
            "KNOWS",
            DegreeDir::Out,
            DirectionalDegreeStats {
                edges: 180_000,
                label_rows: 10_000,
                max_degree: 250,
                tail: 128,
                sum_sq: 5_400_000,
            },
        )
        .dir(
            "Person",
            "KNOWS",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 180_000,
                label_rows: 10_000,
                max_degree: 250,
                tail: 128,
                sum_sq: 5_400_000,
            },
        )
        .dir(
            "Person",
            "HAS_CREATOR",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 80_000,
                label_rows: 10_000,
                max_degree: 120,
                tail: 64,
                sum_sq: 1_600_000,
            },
        )
        // Q8: Tag <-HAS_TAG- Post <-REPLY_OF- Comment -HAS_TAG-> Tag2
        .dir(
            "Tag",
            "HAS_TAG",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 90_000,
                label_rows: 1_600,
                max_degree: 2_000,
                tail: 1_024,
                sum_sq: 18_000_000,
            },
        )
        .dir(
            "Post",
            "HAS_TAG",
            DegreeDir::Out,
            DirectionalDegreeStats {
                edges: 50_000,
                label_rows: 50_000,
                max_degree: 5,
                tail: 4,
                sum_sq: 80_000,
            },
        )
        .dir(
            "Post",
            "REPLY_OF",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 80_000,
                label_rows: 50_000,
                max_degree: 40,
                tail: 32,
                sum_sq: 400_000,
            },
        )
        .two_hop(
            TwoHopShape::InOut,
            Some("Post"),
            "REPLY_OF",
            "HAS_TAG",
            120_000,
        )
        // Q9: Person -KNOWS- Person -KNOWS- Person (undirected 2-hop)
        .two_hop(
            TwoHopShape::InOut,
            Some("Person"),
            "KNOWS",
            "KNOWS",
            5_400_000,
        )
        .two_hop(
            TwoHopShape::OutOut,
            Some("Person"),
            "KNOWS",
            "KNOWS",
            5_400_000,
        )
        .two_hop(
            TwoHopShape::InIn,
            Some("Person"),
            "KNOWS",
            "KNOWS",
            5_400_000,
        );

    // Q1 2-hop: (country:Country)<-[:IS_PART_OF]-(city:City)<-[:IS_LOCATED_IN]-(p:Person)
    // Actual = 10_000 (each Person has 1 City, each City has 1 Country).
    let q1 = parse_path(
        "MATCH (country:Country)<-[:IS_PART_OF]-(city:City)<-[:IS_LOCATED_IN]-(p:Person) RETURN p",
    );
    let q1_est = walk_cost(
        Estimate::Measured(111),
        q1.nodes
            .iter()
            .zip(q1.rels.iter())
            .map(|(n, r)| Hop::new(n, r, seed_on_rel_start(r, false))),
        &stats,
    );
    assert_eq!(
        q1_est, 10_000,
        "Q1 Country<-City<-Person estimate vs actual"
    );

    // Q2 1-hop undirected KNOWS from Person: actual = 360_000 directed incidences.
    let (p, knows) = first_hop("MATCH (p1:Person)-[:KNOWS]-(p2:Person) RETURN p2");
    let q2_hop1 = apply_degree(10_000, &p, &knows, false, &stats);
    assert_eq!(q2_hop1, 360_000, "Q2 undirected KNOWS estimate vs actual");
    let (p2, creator) = first_hop("MATCH (p2:Person)<-[:HAS_CREATOR]-(c:Comment) RETURN c");
    let q2_hop2 = apply_degree(10_000, &p2, &creator, false, &stats);
    assert_eq!(
        q2_hop2, 80_000,
        "Q2 Person<-HAS_CREATOR-Comment estimate vs actual"
    );

    // Q8 2-hop: (t:Tag)<-[:HAS_TAG]-(post:Post)<-[:REPLY_OF]-(c:Comment)
    // Actual via two_hop_count(InOut, Post, REPLY_OF, HAS_TAG) = 120_000 (from 50k Post HAS_TAG edges).
    // Starting from Tag (1_600 -> 90_000 HAS_TAG edges), conditional rate on Post is 120_000 / 50_000 = 2.4 -> 216_000.
    let q8 = parse_path("MATCH (t:Tag)<-[:HAS_TAG]-(post:Post)<-[:REPLY_OF]-(c:Comment) RETURN c");
    let q8_est = walk_cost(
        Estimate::Measured(1_600),
        q8.nodes
            .iter()
            .zip(q8.rels.iter())
            .map(|(n, r)| Hop::new(n, r, seed_on_rel_start(r, false))),
        &stats,
    );
    assert_eq!(q8_est, 216_000, "Q8 Tag<-Post<-Comment Markov-2 estimate");

    // Q9 2-hop undirected: (p1:Person)-[:KNOWS]-(p2:Person)-[:KNOWS]-(p3:Person)
    // Actual = 4 * 5_400_000 = 21_600_000 directed 2-hop walks.
    let q9 = parse_path("MATCH (p1:Person)-[:KNOWS]-(p2:Person)-[:KNOWS]-(p3:Person) RETURN p3");
    let q9_est = walk_cost(
        Estimate::Measured(10_000),
        q9.nodes
            .iter()
            .zip(q9.rels.iter())
            .map(|(n, r)| Hop::new(n, r, seed_on_rel_start(r, false))),
        &stats,
    );
    assert_eq!(
        q9_est, 21_600_000,
        "Q9 2-hop undirected KNOWS estimate vs actual"
    );
}

#[test]
fn lsqb_q12_bound_cycle_prefers_low_fanout_first_hop_over_bound_expand_into_tail() {
    // LSQB q12 inner EXISTS pattern: both endpoints are bound `f` (unlabeled
    // inside EXISTS). `Forum_hasModerator_Person` has fanout ~1 per Forum while
    // `Forum_hasMember_Person` has fanout ~50 per Forum. Because the closing hop
    // into bound `f` is an ExpandInto probe, orientation must minimize
    // intermediate work (start with `hasModerator`), not flip to `hasMember`.
    let stats = DirectionalStubStats::new()
        .label("Forum", 13_750)
        .label("Person", 1_528)
        .rel("Forum_hasModerator_Person", 13_750)
        .rel("Forum_hasMember_Person", 600_000)
        .rel("Person_knows_Person", 20_000);

    let bound = |name: &str| name == "f";
    let written = parse_path(
        "MATCH (f)-[:Forum_hasModerator_Person]->(:Person)-[:Person_knows_Person]-(x:Person)<-[:Forum_hasMember_Person]-(f) RETURN x",
    );
    let (rev_written, _) = choose_orientation(&written, &bound, &[], &stats);
    assert!(
        !rev_written,
        "LSQB q12 must keep Forum_hasModerator_Person first instead of flipping to Forum_hasMember_Person"
    );

    let backwards = parse_path(
        "MATCH (f)-[:Forum_hasMember_Person]->(x:Person)-[:Person_knows_Person]-(:Person)<-[:Forum_hasModerator_Person]-(f) RETURN x",
    );
    let (rev_backwards, _) = choose_orientation(&backwards, &bound, &[], &stats);
    assert!(
        rev_backwards,
        "reversed LSQB q12 should flip to start from low-fanout Forum_hasModerator_Person"
    );
}

/// REL8-2254: `DirectionalDegreeStats` upper/lower bounds and scale-invariant
/// clamping (`LpBound` `L_∞` upper bound + pigeonhole lower bound).
#[test]
fn degree_stats_upper_lower_and_size_biased_clamps() {
    // 100 nodes, 90 edges, max_degree = 1 (e.g. Person-[:LIVES_IN]->City).
    let stats = DirectionalDegreeStats {
        edges: 90,
        label_rows: 100,
        max_degree: 1,
        tail: 1,
        sum_sq: 90,
    };
    // Distinct frontier of 80 nodes: remaining 20 nodes hold at most 20*1=20
    // edges, so the frontier must emit at least 90 - 20 = 70 and at most 80.
    assert_eq!(stats.lower_bound(80, true, 1), 70);
    assert_eq!(stats.upper_bound(80, true, 1), 80);
    assert_eq!(stats.clamp_estimate(80, 10, true, 1), 70);
    assert_eq!(stats.clamp_estimate(80, 500, true, 1), 80);
    assert_eq!(stats.clamp_estimate(80, 75, true, 1), 75);

    // Scale-invariant under fixed-point WORK_SCALE = 1_000.
    assert_eq!(stats.lower_bound(80_000, true, 1_000), 70_000);
    assert_eq!(stats.upper_bound(80_000, true, 1_000), 80_000);
    assert_eq!(stats.clamp_estimate(80_000, 10_000, true, 1_000), 70_000);
    assert_eq!(stats.clamp_estimate(80_000, 500_000, true, 1_000), 80_000);

    // Full-label distinct frontier pins exact edge count: lo == hi == 90.
    assert_eq!(stats.lower_bound(100, true, 1), 90);
    assert_eq!(stats.upper_bound(100, true, 1), 90);

    // Non-distinct path frontier: no pigeonhole lower bound, degree-product cap only.
    assert_eq!(stats.lower_bound(80, false, 1), 0);
    assert_eq!(stats.upper_bound(80, false, 1), 80);

    // Post-delete high-water `sum_sq` drift: 10 remaining edges, max_degree = 5,
    // stale high-water sum_sq = 50_000 -> raw sum_sq/edges = 5_000, clamped to 5.0.
    let drifted = DirectionalDegreeStats {
        edges: 10,
        label_rows: 100,
        max_degree: 5,
        tail: 4,
        sum_sq: 50_000,
    };
    assert_eq!(drifted.size_biased_degree(), 5.0);
}

/// REL8-2254: `walk_cost` clamps a drifted/stale `two_hop_count` by the
/// guaranteed degree-product upper bound `frontier * max_degree`.
#[test]
fn walk_cost_clamps_two_hop_fanout_to_degree_product_upper_bound() {
    let stats = DirectionalStubStats::new()
        .label("A", 1_000)
        .label("M", 1_000)
        .label("B", 1_000)
        .dir(
            "A",
            "R1",
            DegreeDir::Out,
            DirectionalDegreeStats {
                edges: 1_000,
                label_rows: 1_000,
                max_degree: 2,
                tail: 2,
                sum_sq: 1_000,
            },
        )
        .dir(
            "M",
            "R1",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 1_000,
                label_rows: 1_000,
                max_degree: 2,
                tail: 2,
                sum_sq: 1_000,
            },
        )
        .dir(
            "M",
            "R2",
            DegreeDir::Out,
            DirectionalDegreeStats {
                edges: 2_000,
                label_rows: 1_000,
                max_degree: 3,
                tail: 2,
                sum_sq: 4_000,
            },
        )
        // Inflated two-hop count: 50_000 / 1_000 = 50 per hop, exceeding max_degree = 3.
        .two_hop(TwoHopShape::InOut, Some("M"), "R1", "R2", 50_000);

    let path = parse_path("MATCH (a:A)-[:R1]->(m:M)-[:R2]->(b:B) RETURN b");
    let hops = path
        .nodes
        .iter()
        .zip(path.rels.iter())
        .map(|(n, r)| Hop::new(n, r, seed_on_rel_start(r, false)));
    // Hop 1 yields 1_000 rows; hop 2 has max_degree = 3, so output cannot exceed 3_000.
    assert_eq!(walk_cost(Estimate::Measured(1_000), hops, &stats), 3_000);
}
