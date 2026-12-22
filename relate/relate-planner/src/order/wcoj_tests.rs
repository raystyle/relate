//! Unit tests for cost-based directed-fanout WCOJ vertex elimination ordering.

use relate_names::RelTypeId;
use std::collections::{HashMap, HashSet};

use relate_ir::Expr;
use relate_names::{NamedToken, PropKeyId};

use crate::{
    ContainsCount, DegreeDir, DegreeMoments, DirectionalDegreeStats, NoPatternStats, PatternStats,
    TwoHopShape,
};

use super::wcoj::{collect_fused_wcoj_run, WcojPlan};

/// Test `PatternStats` supporting `directional_degree_stats` / `two_hop_count`,
/// `degree_moments` / `in_degree_sum`, and the `rel_type_rows`-only fallback.
struct DirectedStubStats {
    labels: HashMap<String, u64>,
    rels: HashMap<String, u64>,
    eq_hits: HashMap<(String, String), u64>,
    out_sums: HashMap<(String, String), u128>,
    in_sums: HashMap<(String, String), u128>,
    dir_stats: HashMap<(String, String, DegreeDir), DirectionalDegreeStats>,
    two_hops: HashMap<(TwoHopShape, Option<String>, String, String), u128>,
    enable_directed_sums: bool,
}

impl DirectedStubStats {
    fn new() -> Self {
        Self {
            labels: HashMap::new(),
            rels: HashMap::new(),
            eq_hits: HashMap::new(),
            out_sums: HashMap::new(),
            in_sums: HashMap::new(),
            dir_stats: HashMap::new(),
            two_hops: HashMap::new(),
            enable_directed_sums: false,
        }
    }

    fn label(mut self, name: &str, count: u64) -> Self {
        self.labels.insert(name.to_string(), count);
        self
    }

    fn rel(mut self, name: &str, count: u64) -> Self {
        self.rels.insert(name.to_string(), count);
        self
    }

    fn eq(mut self, label: &str, prop: &str, hits: u64) -> Self {
        self.eq_hits
            .insert((label.to_string(), prop.to_string()), hits);
        self
    }

    fn out_sum(mut self, label: &str, rel: &str, sum: u128) -> Self {
        self.enable_directed_sums = true;
        self.out_sums
            .insert((label.to_string(), rel.to_string()), sum);
        self
    }

    fn in_sum(mut self, label: &str, rel: &str, sum: u128) -> Self {
        self.enable_directed_sums = true;
        self.in_sums
            .insert((label.to_string(), rel.to_string()), sum);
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
        let (a, b) = match shape {
            TwoHopShape::InOut => (t1.to_string(), t2.to_string()),
            TwoHopShape::OutOut | TwoHopShape::InIn => {
                if t1 <= t2 {
                    (t1.to_string(), t2.to_string())
                } else {
                    (t2.to_string(), t1.to_string())
                }
            }
        };
        self.two_hops
            .insert((shape, mid_label.map(str::to_string), a, b), count);
        self
    }
}

impl PatternStats for DirectedStubStats {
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

    fn degree_moments(
        &self,
        labels: &[NamedToken<relate_names::LabelId>],
        rel_types: &[NamedToken<RelTypeId>],
    ) -> Option<DegreeMoments> {
        if !self.enable_directed_sums || labels.is_empty() || rel_types.is_empty() {
            return None;
        }
        let sum = labels
            .iter()
            .map(|(l, _)| {
                rel_types
                    .iter()
                    .map(|(r, _)| {
                        self.out_sums
                            .get(&(l.to_string(), r.to_string()))
                            .copied()
                            .unwrap_or(0)
                    })
                    .sum::<u128>()
            })
            .min()?;
        Some(DegreeMoments { sum, sum_sq: sum })
    }

    fn in_degree_sum(
        &self,
        labels: &[NamedToken<relate_names::LabelId>],
        rel_types: &[NamedToken<RelTypeId>],
    ) -> Option<u128> {
        if !self.enable_directed_sums || labels.is_empty() || rel_types.is_empty() {
            return None;
        }
        labels
            .iter()
            .map(|(l, _)| {
                rel_types
                    .iter()
                    .map(|(r, _)| {
                        self.in_sums
                            .get(&(l.to_string(), r.to_string()))
                            .copied()
                            .unwrap_or(0)
                    })
                    .sum::<u128>()
            })
            .min()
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

fn plan_wcoj_for_query(cypher: &str, stats: &dyn PatternStats) -> WcojPlan {
    let query = relate_front::parse_and_lower(cypher).expect("valid cypher");
    let bound = HashSet::new();
    let (_run, plan) = collect_fused_wcoj_run(&query.parts[0].clauses, &bound, stats)
        .expect("query should produce a WcojPlan");
    plan
}

fn vertex_names(plan: &WcojPlan) -> Vec<String> {
    plan.vertices
        .iter()
        .map(|v| {
            v.variable
                .as_ref()
                .map_or_else(|| "<anon>".to_string(), ToString::to_string)
        })
        .collect()
}

fn lsqb_q3_query() -> &'static str {
    "MATCH (country:Country) \
     MATCH (city1:City)-[:IS_PART_OF]->(country) \
     MATCH (city2:City)-[:IS_PART_OF]->(country) \
     MATCH (city3:City)-[:IS_PART_OF]->(country) \
     MATCH (person1:Person)-[:IS_LOCATED_IN]->(city1) \
     MATCH (person2:Person)-[:IS_LOCATED_IN]->(city2) \
     MATCH (person3:Person)-[:IS_LOCATED_IN]->(city3) \
     MATCH (person1)-[:KNOWS]-(person2) \
     MATCH (person2)-[:KNOWS]-(person3) \
     MATCH (person3)-[:KNOWS]-(person1) \
     RETURN count(*)"
}

fn lsqb_q3_stats_directed() -> DirectedStubStats {
    DirectedStubStats::new()
        .label("Country", 111)
        .label("City", 1_343)
        .label("Person", 10_000)
        .rel("IS_PART_OF", 1_343)
        .rel("IS_LOCATED_IN", 10_000)
        .rel("KNOWS", 180_000)
        .out_sum("City", "IS_PART_OF", 1_343)
        .in_sum("Country", "IS_PART_OF", 1_343)
        .out_sum("Person", "IS_LOCATED_IN", 10_000)
        .in_sum("City", "IS_LOCATED_IN", 10_000)
        .out_sum("Person", "KNOWS", 180_000)
        .in_sum("Person", "KNOWS", 180_000)
}

#[test]
fn lsqb_q3_snowflake_avoids_city_cartesian_product() {
    let stats_directed = lsqb_q3_stats_directed();
    let stats_fallback = DirectedStubStats::new()
        .label("Country", 111)
        .label("City", 1_343)
        .label("Person", 10_000)
        .rel("IS_PART_OF", 1_343)
        .rel("IS_LOCATED_IN", 10_000)
        .rel("KNOWS", 180_000);

    for stats in [&stats_directed, &stats_fallback] {
        let plan = plan_wcoj_for_query(lsqb_q3_query(), stats);
        let names = vertex_names(&plan);

        // Must NOT expand city1, city2, city3 consecutively before binding a person
        // (the old cardinality-only order produced [country, city1, city2, city3, ...]).
        let first_person_pos = names
            .iter()
            .position(|n| n.starts_with("person"))
            .expect("plan must contain person vertices");
        let cities_before_first_person = names[..first_person_pos]
            .iter()
            .filter(|n| n.starts_with("city"))
            .count();
        assert!(
            cities_before_first_person <= 1,
            "at most 1 city should be expanded before binding the first person, got order: {names:?}"
        );

        // Exact subset DP must defer BOTH city2 and city3 until after their
        // respective persons are bound (O(1) 2-way verification against country),
        // never expanding city2 before person2.
        let pos = |name: &str| names.iter().position(|n| n == name).unwrap();
        assert!(
            pos("person2") < pos("city2"),
            "person2 must be bound before city2 so city2 closes with O(1) fanout, got: {names:?}"
        );
        assert!(
            pos("person3") < pos("city3"),
            "person3 must be bound before city3 so city3 closes with O(1) fanout, got: {names:?}"
        );
        assert_eq!(
            names,
            vec!["country", "city1", "person1", "person2", "city2", "person3", "city3"]
        );
    }
}

#[test]
fn sparse_person_snowflake_starts_at_person_not_country() {
    // When Person population is smaller than City population (sparse persons
    // across many cities), starting at person1 (1:1 -> city1 -> country) avoids
    // expanding through empty cities from country.
    let stats = DirectedStubStats::new()
        .label("Country", 111)
        .label("City", 10_000)
        .label("Person", 2_000)
        .rel("IS_PART_OF", 10_000)
        .rel("IS_LOCATED_IN", 2_000)
        .rel("KNOWS", 20_000)
        .out_sum("City", "IS_PART_OF", 10_000)
        .in_sum("Country", "IS_PART_OF", 10_000)
        .out_sum("Person", "IS_LOCATED_IN", 2_000)
        .in_sum("City", "IS_LOCATED_IN", 2_000)
        .out_sum("Person", "KNOWS", 20_000)
        .in_sum("Person", "KNOWS", 20_000);

    let plan = plan_wcoj_for_query(lsqb_q3_query(), &stats);
    let names = vertex_names(&plan);
    assert!(
        names[0].starts_with("person"),
        "expected sparse-person snowflake to start at person*, got: {names:?}"
    );
}

#[test]
fn selective_anchor_snowflake_starts_at_filtered_country() {
    let query = "MATCH (country:Country {id: 1}) \
                 MATCH (city1:City)-[:IS_PART_OF]->(country) \
                 MATCH (city2:City)-[:IS_PART_OF]->(country) \
                 MATCH (city3:City)-[:IS_PART_OF]->(country) \
                 MATCH (person1:Person)-[:IS_LOCATED_IN]->(city1) \
                 MATCH (person2:Person)-[:IS_LOCATED_IN]->(city2) \
                 MATCH (person3:Person)-[:IS_LOCATED_IN]->(city3) \
                 MATCH (person1)-[:KNOWS]-(person2) \
                 MATCH (person2)-[:KNOWS]-(person3) \
                 MATCH (person3)-[:KNOWS]-(person1) \
                 RETURN count(*)";

    // Even when Person < City, a selective filter on Country (est = 1) must
    // anchor at country.
    let stats = DirectedStubStats::new()
        .label("Country", 111)
        .label("City", 10_000)
        .label("Person", 2_000)
        .eq("Country", "id", 1)
        .rel("IS_PART_OF", 10_000)
        .rel("IS_LOCATED_IN", 2_000)
        .rel("KNOWS", 20_000)
        .out_sum("City", "IS_PART_OF", 10_000)
        .in_sum("Country", "IS_PART_OF", 10_000)
        .out_sum("Person", "IS_LOCATED_IN", 2_000)
        .in_sum("City", "IS_LOCATED_IN", 2_000)
        .out_sum("Person", "KNOWS", 20_000)
        .in_sum("Person", "KNOWS", 20_000);

    let plan = plan_wcoj_for_query(query, &stats);
    let names = vertex_names(&plan);
    assert_eq!(
        names[0], "country",
        "selective anchor on country must start at country, got: {names:?}"
    );
}

#[test]
fn asymmetric_density_triangle_traverses_rare_edges_before_dense() {
    // B and C have slightly lower cardinality (900) than A (1000), so a
    // cardinality-only heuristic starts at b and expands the DENSE b->c edge
    // first. Directed-fanout ordering must traverse the RARE edge (b<-a) first
    // and only verify the DENSE edge during the final intersection on c.
    let query = "MATCH (a:A)-[:RARE]->(b:B)-[:DENSE]->(c:C)-[:RARE]->(a) RETURN count(*)";
    let stats = DirectedStubStats::new()
        .label("A", 1_000)
        .label("B", 900)
        .label("C", 900)
        .rel("RARE", 1_000)
        .rel("DENSE", 50_000)
        .out_sum("A", "RARE", 1_000)
        .in_sum("B", "RARE", 1_000)
        .out_sum("B", "DENSE", 50_000)
        .in_sum("C", "DENSE", 50_000)
        .out_sum("C", "RARE", 1_000)
        .in_sum("A", "RARE", 1_000);

    let plan = plan_wcoj_for_query(query, &stats);
    let names = vertex_names(&plan);
    // The first two vertices must be connected by a RARE edge (i.e. NOT {b, c}).
    let first_pair = (&names[0][..], &names[1][..]);
    assert!(
        first_pair != ("b", "c") && first_pair != ("c", "b"),
        "must traverse RARE edge before DENSE edge, got order: {names:?}"
    );
    assert_eq!(names, vec!["b", "a", "c"]);
}

#[test]
fn symmetric_homogeneous_triangle_preserves_deterministic_order() {
    // Pokec Q35 shape: homogeneous Person/FOLLOWS triangle.
    let query = "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person)-[:FOLLOWS]->(a) \
                 RETURN count(*)";
    let stats = DirectedStubStats::new()
        .label("Person", 10_000)
        .rel("FOLLOWS", 100_000)
        .out_sum("Person", "FOLLOWS", 100_000)
        .in_sum("Person", "FOLLOWS", 100_000);

    let plan = plan_wcoj_for_query(query, &stats);
    assert_eq!(vertex_names(&plan), vec!["a", "b", "c"]);
}

#[test]
fn missing_and_empty_stats_degrade_cleanly_without_nan() {
    let triangle = "MATCH (a:N {id: 1})-[:R]-(b:N)-[:R]-(c)-[:R]-(a) RETURN count(*)";
    let plan = plan_wcoj_for_query(triangle, &NoPatternStats);
    // a has RANK_EQ, b has RANK_LABEL, c has RANK_BARE.
    assert_eq!(vertex_names(&plan), vec!["a", "b", "c"]);

    // 4-vertex diamond with NoPatternStats: closing vertex (back_count=2) still
    // precedes an unclosed extension (back_count=1).
    let diamond = "MATCH (a:N {id: 1})-[:R]-(b:N), (b)-[:R]-(c:N), (c)-[:R]-(a), (b)-[:R]-(d:N) \
                   RETURN count(*)";
    let plan_diamond = plan_wcoj_for_query(diamond, &NoPatternStats);
    let names = vertex_names(&plan_diamond);
    assert_eq!(names[0], "a");
    assert_eq!(names[1], "b");
    assert_eq!(
        names[2], "c",
        "back_count=2 vertex c must precede back_count=1 vertex d under NoPatternStats, got: {names:?}"
    );

    // Zero-row label population must not divide by zero or produce NaN.
    let empty_stats = DirectedStubStats::new()
        .label("N", 0)
        .rel("R", 0)
        .out_sum("N", "R", 0)
        .in_sum("N", "R", 0);
    let plan_empty = plan_wcoj_for_query(triangle, &empty_stats);
    assert_eq!(plan_empty.vertices.len(), 3);
}

#[test]
fn eleven_vertex_cycle_exercises_greedy_fallback() {
    // 11 vertices (> EXACT_DP_MAX_VERTS = 10) exercises the multi-start greedy
    // fallback path while verifying it still avoids expanding a dense edge first.
    let query = "\
        MATCH (n0:N)-[:RARE]->(n1:N)-[:RARE]->(n2:N)-[:RARE]->(n3:N)\
              -[:RARE]->(n4:N)-[:RARE]->(n5:N)-[:RARE]->(n6:N)\
              -[:RARE]->(n7:N)-[:RARE]->(n8:N)-[:RARE]->(n9:N)\
              -[:DENSE]->(n10:N)-[:RARE]->(n0) \
        RETURN count(*)";
    let stats = DirectedStubStats::new()
        .label("N", 1_000)
        .rel("RARE", 1_000)
        .rel("DENSE", 50_000)
        .out_sum("N", "RARE", 1_000)
        .in_sum("N", "RARE", 1_000)
        .out_sum("N", "DENSE", 50_000)
        .in_sum("N", "DENSE", 50_000);

    let plan = plan_wcoj_for_query(query, &stats);
    let names = vertex_names(&plan);
    assert_eq!(names.len(), 11);
    // The closing vertex (level 10) closes the cycle with 2 backward edges;
    // the DENSE edge (n9 -> n10) must not be expanded as the first hop.
    let first_pair = (names[0].as_str(), names[1].as_str());
    assert!(
        first_pair != ("n9", "n10") && first_pair != ("n10", "n9"),
        "11-vertex greedy fallback must not expand DENSE edge first, got: {names:?}"
    );
    assert!(
        plan.vertices
            .last()
            .is_some_and(|v| v.backward_edges.len() >= 2),
        "11-vertex cycle must close with >= 2 backward edges"
    );
}

#[test]
fn skewed_supernode_hub_avoids_expanding_second_leg_from_hub() {
    // 4-cycle through a skewed supernode Hub (China/India shape):
    // Hub has only 100 nodes and moderate avg in-degree 5.0 (500 edges),
    // BUT one supernode has 400 incoming edges (sum_sq = 160_100,
    // size_biased_degree = 320.2, uncertainty = 80.0).
    // Without skew-aware stats, expanding [h, a, b, c] looks cheap (5.0 * 5.0).
    // With DirectionalDegreeStats::size_biased_degree() or two_hop_count(),
    // expanding a second reverse leg from `h` costs ~320 per row, so WCOJ
    // must NOT expand both `a` and `b` directly from `h` before binding `c`.
    let query = "MATCH (a:A)-[:IN_HUB]->(h:Hub)<-[:IN_HUB]-(b:B), \
                       (a)-[:LINK]->(c:C)<-[:LINK]-(b) \
                 RETURN count(*)";

    let base_skewed = || {
        DirectedStubStats::new()
            .label("Hub", 100)
            .label("A", 500)
            .label("B", 500)
            .label("C", 500)
            .rel("IN_HUB", 500)
            .rel("LINK", 1_000)
            .dir(
                "Hub",
                "IN_HUB",
                DegreeDir::In,
                DirectionalDegreeStats {
                    edges: 500,
                    label_rows: 100,
                    max_degree: 400,
                    tail: 256,
                    sum_sq: 160_100,
                },
            )
            .dir(
                "A",
                "IN_HUB",
                DegreeDir::Out,
                DirectionalDegreeStats {
                    edges: 500,
                    label_rows: 500,
                    max_degree: 1,
                    tail: 1,
                    sum_sq: 500,
                },
            )
            .dir(
                "B",
                "IN_HUB",
                DegreeDir::Out,
                DirectionalDegreeStats {
                    edges: 500,
                    label_rows: 500,
                    max_degree: 1,
                    tail: 1,
                    sum_sq: 500,
                },
            )
            .dir(
                "A",
                "LINK",
                DegreeDir::Out,
                DirectionalDegreeStats {
                    edges: 1_000,
                    label_rows: 500,
                    max_degree: 2,
                    tail: 2,
                    sum_sq: 2_000,
                },
            )
            .dir(
                "B",
                "LINK",
                DegreeDir::Out,
                DirectionalDegreeStats {
                    edges: 1_000,
                    label_rows: 500,
                    max_degree: 2,
                    tail: 2,
                    sum_sq: 2_000,
                },
            )
            .dir(
                "C",
                "LINK",
                DegreeDir::In,
                DirectionalDegreeStats {
                    edges: 1_000,
                    label_rows: 500,
                    max_degree: 2,
                    tail: 2,
                    sum_sq: 2_000,
                },
            )
    };

    // Case 1: size_biased_degree() alone (two_hop_count = None).
    let stats_size_biased = base_skewed();
    // Case 2: exact Markov-2 two_hop_count(InIn, Hub, IN_HUB, IN_HUB) = 160_100.
    let stats_two_hop =
        base_skewed().two_hop(TwoHopShape::InIn, Some("Hub"), "IN_HUB", "IN_HUB", 160_100);

    for stats in [&stats_size_biased, &stats_two_hop] {
        let plan = plan_wcoj_for_query(query, stats);
        let names = vertex_names(&plan);
        let pos = |name: &str| names.iter().position(|n| n == name).unwrap();
        // `c` must be bound before the second of `{a, b}` so that WCOJ never
        // expands a second unclosed reverse leg out of the skewed Hub `h`.
        let second_ab = pos("a").max(pos("b"));
        assert!(
            pos("c") < second_ab || pos("h") == 3,
            "skewed supernode Hub must not expand both reverse legs before binding c, got: {names:?}"
        );
    }
}

#[test]
fn wcoj_uses_directional_rate_with_zero_degree_denominator() {
    // Sparse A (10_000 nodes, only 500 have outgoing RARE -> rate 0.05) vs
    // dense B/C (1_000 nodes, 50_000 DENSE -> rate 50.0).
    // Even without degree_moments / in_degree_sum, directional_degree_stats
    // must steer WCOJ away from expanding DENSE first.
    let query = "MATCH (a:A)-[:RARE]->(b:B)-[:DENSE]->(c:C)-[:RARE]->(a) RETURN count(*)";
    let stats = DirectedStubStats::new()
        .label("A", 10_000)
        .label("B", 1_000)
        .label("C", 1_000)
        .dir(
            "A",
            "RARE",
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
            "A",
            "RARE",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 500,
                label_rows: 10_000,
                max_degree: 1,
                tail: 1,
                sum_sq: 500,
            },
        )
        .dir(
            "B",
            "RARE",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 500,
                label_rows: 1_000,
                max_degree: 1,
                tail: 1,
                sum_sq: 500,
            },
        )
        .dir(
            "C",
            "RARE",
            DegreeDir::Out,
            DirectionalDegreeStats {
                edges: 500,
                label_rows: 1_000,
                max_degree: 1,
                tail: 1,
                sum_sq: 500,
            },
        )
        .dir(
            "B",
            "DENSE",
            DegreeDir::Out,
            DirectionalDegreeStats {
                edges: 50_000,
                label_rows: 1_000,
                max_degree: 50,
                tail: 32,
                sum_sq: 2_500_000,
            },
        )
        .dir(
            "C",
            "DENSE",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 50_000,
                label_rows: 1_000,
                max_degree: 50,
                tail: 32,
                sum_sq: 2_500_000,
            },
        );

    let plan = plan_wcoj_for_query(query, &stats);
    let names = vertex_names(&plan);
    let first_pair = (names[0].as_str(), names[1].as_str());
    assert!(
        first_pair != ("b", "c") && first_pair != ("c", "b"),
        "directional_degree_stats rate() must avoid expanding DENSE first, got: {names:?}"
    );
}

/// REL8-2254: post-delete high-water `sum_sq` drift on a low-degree hub
/// (`max_degree = 2`, stale `sum_sq = 10_000_000`) must be clamped to
/// `max_degree` so WCOJ still expands the true low-degree leg before a denser
/// leg (`max_degree = 50`).
#[test]
fn wcoj_clamps_post_delete_high_water_sum_sq_to_max_degree() {
    let query =
        "MATCH (a:A)-[:SPARSE]->(b:B), (a)-[:SPARSE]->(c:C), (b)-[:DENSE]->(c) RETURN a, b, c";
    let stats = DirectedStubStats::new()
        .label("A", 1_000)
        .label("B", 1_000)
        .label("C", 1_000)
        .rel("SPARSE", 1_000)
        .rel("DENSE", 50_000)
        .dir(
            "A",
            "SPARSE",
            DegreeDir::Out,
            DirectionalDegreeStats {
                edges: 1_000,
                label_rows: 1_000,
                max_degree: 2,
                tail: 2,
                // Stale high-water sum_sq after hub deletion: raw sum_sq / edges = 10_000,
                // which would falsely out-cost DENSE (50) without the max_degree clamp.
                sum_sq: 10_000_000,
            },
        )
        .dir(
            "B",
            "SPARSE",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 1_000,
                label_rows: 1_000,
                max_degree: 2,
                tail: 2,
                sum_sq: 2_000,
            },
        )
        .dir(
            "C",
            "SPARSE",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 1_000,
                label_rows: 1_000,
                max_degree: 2,
                tail: 2,
                sum_sq: 2_000,
            },
        )
        .dir(
            "B",
            "DENSE",
            DegreeDir::Out,
            DirectionalDegreeStats {
                edges: 50_000,
                label_rows: 1_000,
                max_degree: 50,
                tail: 32,
                sum_sq: 2_500_000,
            },
        )
        .dir(
            "C",
            "DENSE",
            DegreeDir::In,
            DirectionalDegreeStats {
                edges: 50_000,
                label_rows: 1_000,
                max_degree: 50,
                tail: 32,
                sum_sq: 2_500_000,
            },
        );

    let plan = plan_wcoj_for_query(query, &stats);
    let names = vertex_names(&plan);
    assert_eq!(
        names[0], "a",
        "clamped SPARSE (max_degree=2) must still start from a before DENSE (50), got: {names:?}"
    );
}

#[test]
fn logical_plan_caches_wcoj_plan_for_single_and_fused_cycles() {
    let stats = DirectedStubStats::new().label("N", 1_000).rel("E", 5_000);
    let mut no_writes = |_: &str| false;

    let single = crate::plan_with_stats(
        relate_front::parse_and_lower(
            "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N), (a)-[:E]->(c) RETURN count(*)",
        )
        .unwrap(),
        &mut no_writes,
        &stats,
    )
    .unwrap();
    let cached_single = single
        .wcoj_plan(0, 0)
        .expect("single-MATCH cycle must cache WcojPlan on LogicalPlan");
    assert_eq!(cached_single.clause_count, 1);
    assert_eq!(cached_single.plan.vertices.len(), 3);

    let fused = crate::plan_with_stats(
        relate_front::parse_and_lower(
            "MATCH (a:N)-[:E]->(b:N) MATCH (b)-[:E]->(c:N) MATCH (a)-[:E]->(c) RETURN count(*)",
        )
        .unwrap(),
        &mut no_writes,
        &stats,
    )
    .unwrap();
    let cached_fused = fused
        .wcoj_plan(0, 0)
        .expect("fused 3-MATCH cycle must cache WcojPlan on LogicalPlan");
    assert_eq!(cached_fused.clause_count, 3);
    assert_eq!(cached_fused.plan.vertices.len(), 3);

    let acyclic = crate::plan_with_stats(
        relate_front::parse_and_lower("MATCH (a:N)-[:E]->(b:N) RETURN count(*)").unwrap(),
        &mut no_writes,
        &stats,
    )
    .unwrap();
    assert!(acyclic.wcoj_plan(0, 0).is_none());
}
