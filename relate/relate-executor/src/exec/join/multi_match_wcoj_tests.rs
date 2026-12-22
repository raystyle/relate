//! Unit, differential parity, edge-uniqueness, parallel, and PROFILE plan-shape
//! tests for per-clause-group multi-`MATCH` WCOJ fusion.

use std::collections::BTreeMap;

use relate_core::{with_query_threads, Value};
use relate_front::parse_and_lower;
use relate_planner::{plan_with_stats, MatchStrategy};

use super::intersect::{take_wcoj_engagements, with_wcoj_disabled};
use crate::exec::graph_stats::GraphStats;
use crate::exec::kernels::with_kernels_disabled;
use crate::exec::parallel_budget::with_min_parallel_work_units;
use crate::exec::test_support::{exec_cypher, profiled, same_rows, try_exec_cypher_params};
use crate::graph::Graph;
use crate::metrics::KernelRung;

fn assert_fused_wcoj_parity(g: &Graph, query: &str) {
    let _ = take_wcoj_engagements();
    let wcoj = exec_cypher(g, query);
    assert!(
        take_wcoj_engagements() >= 1,
        "expected WcojIntersect to engage for: {query}"
    );
    let baseline = with_wcoj_disabled(|| exec_cypher(g, query));
    assert!(
        same_rows(&wcoj, &baseline),
        "multi-MATCH WCOJ parity mismatch for `{query}`:\nwcoj={:?}\nbaseline={:?}",
        wcoj.rows,
        baseline.rows
    );
}

fn assert_fused_wcoj_parity_params(g: &Graph, query: &str, params: &BTreeMap<String, Value>) {
    let _ = take_wcoj_engagements();
    let wcoj = try_exec_cypher_params(g, query, params).unwrap();
    assert!(
        take_wcoj_engagements() >= 1,
        "expected WcojIntersect to engage for parameterized: {query}"
    );
    let baseline = with_wcoj_disabled(|| try_exec_cypher_params(g, query, params).unwrap());
    assert!(
        same_rows(&wcoj, &baseline),
        "multi-MATCH WCOJ parameterized parity mismatch for `{query}`:\nwcoj={:?}\nbaseline={:?}",
        wcoj.rows,
        baseline.rows
    );
}

fn assert_head_strategy_wcoj(g: &Graph, query: &str) {
    let params = BTreeMap::new();
    let lowered = parse_and_lower(query).unwrap();
    let stats = GraphStats::new(g, &params);
    let plan = plan_with_stats(lowered, &mut |_| false, &stats).unwrap();
    assert!(
        matches!(
            plan.match_strategy(0, 0),
            Some(MatchStrategy::WcojIntersect(_))
        ),
        "expected planner to select WcojIntersect at (0, 0) for: {query}"
    );
}

/// Build an LSQB-shaped graph with Countries, Cities, Persons, KNOWS triangles,
/// and extra Tag/Comment/Forum nodes for LSQB Q3 and Q23-style queries.
fn build_lsqb_graph() -> Graph {
    let g = Graph::default();
    g.begin_write().unwrap();

    let mut countries = Vec::new();
    for i in 0..2i64 {
        countries.push(
            g.create_node(
                vec!["Country".into()],
                BTreeMap::from([("id".into(), Value::Int(i))]),
            )
            .unwrap(),
        );
    }

    let mut cities = Vec::new();
    for i in 0..4i64 {
        let city = g
            .create_node(
                vec!["City".into()],
                BTreeMap::from([("id".into(), Value::Int(i))]),
            )
            .unwrap();
        let country = countries[(i / 2) as usize];
        g.create_rel(city, country, "IS_PART_OF".into(), BTreeMap::new())
            .unwrap();
        cities.push(city);
    }

    let mut persons = Vec::new();
    for i in 0..8i64 {
        let person = g
            .create_node(
                vec!["Person".into()],
                BTreeMap::from([
                    ("id".into(), Value::Int(i)),
                    ("age".into(), Value::Int(20 + i * 5)),
                ]),
            )
            .unwrap();
        let city = cities[(i % 4) as usize];
        g.create_rel(person, city, "IS_LOCATED_IN".into(), BTreeMap::new())
            .unwrap();
        persons.push(person);
    }

    // KNOWS edges forming triangles within Country 0 (persons 0,1,4,5) and across countries.
    for (u, v) in [
        (0, 1),
        (1, 4),
        (4, 0),
        (0, 5),
        (1, 5),
        (4, 5),
        (2, 3),
        (3, 6),
        (6, 2),
        (2, 7),
        (6, 7),
        (0, 2),
        (1, 3),
    ] {
        g.create_rel(persons[u], persons[v], "KNOWS".into(), BTreeMap::new())
            .unwrap();
    }

    // Extra Comment/Post/Forum nodes for 4-cycle / 5-MATCH LSQB Q23-style shapes + OPTIONAL MATCH.
    for i in 0..4i64 {
        let tag = g
            .create_node(
                vec!["Tag".into()],
                BTreeMap::from([("id".into(), Value::Int(100 + i))]),
            )
            .unwrap();
        g.create_rel(
            persons[i as usize],
            tag,
            "HAS_INTEREST".into(),
            BTreeMap::new(),
        )
        .unwrap();
    }

    g.commit_write();
    g
}

/// Build a small multigraph with self-loops, undirected edges, and parallel edges
/// specifically designed to distinguish per-clause `DIFFERENT RELATIONSHIPS`
/// from single-`MATCH` comma-separated `DIFFERENT RELATIONSHIPS`.
fn build_multigraph_with_self_loops() -> Graph {
    let g = Graph::default();
    g.begin_write().unwrap();

    let mut nodes = Vec::new();
    for i in 0..5i64 {
        nodes.push(
            g.create_node(
                vec!["N".into()],
                BTreeMap::from([("id".into(), Value::Int(i))]),
            )
            .unwrap(),
        );
    }

    // Parallel edges, self-loops, and cycles.
    for (u, v) in [
        (0, 0), // self-loop
        (0, 1),
        (0, 1), // parallel edge
        (1, 2),
        (2, 0),
        (1, 1), // self-loop
        (2, 3),
        (3, 4),
        (4, 2),
        (2, 4), // reverse edge
    ] {
        g.create_rel(nodes[u], nodes[v], "R".into(), BTreeMap::new())
            .unwrap();
    }

    g.commit_write();
    g
}

#[test]
fn lsqb_q3_verbatim_multi_match_with_single_node_anchor_fuses_and_matches_walker() {
    let g = build_lsqb_graph();

    // LSQB Q3 verbatim 7-MATCH shape starting with single-node anchor `MATCH (country:Country)`.
    let q3_7 = "\
        MATCH (country:Country) \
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

    assert_head_strategy_wcoj(&g, q3_7);
    assert_fused_wcoj_parity(&g, q3_7);

    // Compact 7-MATCH LSQB Q3 variant (2-hop city->country legs + 3 KNOWS).
    let q3_compact = "\
        MATCH (country:Country) \
        MATCH (person1:Person)-[:IS_LOCATED_IN]->(:City)-[:IS_PART_OF]->(country) \
        MATCH (person2:Person)-[:IS_LOCATED_IN]->(:City)-[:IS_PART_OF]->(country) \
        MATCH (person3:Person)-[:IS_LOCATED_IN]->(:City)-[:IS_PART_OF]->(country) \
        MATCH (person1)-[:KNOWS]-(person2) \
        MATCH (person2)-[:KNOWS]-(person3) \
        MATCH (person3)-[:KNOWS]-(person1) \
        RETURN count(*)";

    assert_head_strategy_wcoj(&g, q3_compact);
    assert_fused_wcoj_parity(&g, q3_compact);

    // PROFILE plan-shape assertion: counting fold runs WCOJ directly without falling back to Walker.
    let records = profiled(&g, q3_compact);
    assert!(
        !records
            .iter()
            .any(|r| matches!(r.kernel, Some(KernelRung::Walker))),
        "LSQB Q3 verbatim must not fall back to Walker"
    );
}

#[test]
fn lsqb_q23_style_four_cycle_and_five_match_cyclic_shapes() {
    let g = build_lsqb_graph();

    let q_4cycle = "\
        MATCH (p1:Person)-[:KNOWS]-(p2:Person) \
        MATCH (p2)-[:KNOWS]-(p3:Person) \
        MATCH (p3)-[:KNOWS]-(p4:Person) \
        MATCH (p4)-[:KNOWS]-(p1) \
        RETURN count(*)";

    let q_5match_diamond = "\
        MATCH (p1:Person)-[:KNOWS]-(p2:Person) \
        MATCH (p2)-[:KNOWS]-(p3:Person) \
        MATCH (p3)-[:KNOWS]-(p4:Person) \
        MATCH (p4)-[:KNOWS]-(p1) \
        MATCH (p1)-[:KNOWS]-(p3) \
        RETURN count(*)";

    for q in [q_4cycle, q_5match_diamond] {
        assert_head_strategy_wcoj(&g, q);
        assert_fused_wcoj_parity(&g, q);
        let records = profiled(&g, q);
        assert!(
            !records
                .iter()
                .any(|r| matches!(r.kernel, Some(KernelRung::Walker))),
            "4-cycle/5-MATCH must not fall back to Walker: {q}"
        );
    }
}

#[test]
fn per_clause_edge_uniqueness_allows_cross_clause_reuse_and_differs_from_single_match() {
    let g = build_multigraph_with_self_loops();

    let multi_match = "\
        MATCH (a:N)-[:R]-(b:N) \
        MATCH (b)-[:R]-(c:N) \
        MATCH (c)-[:R]-(a) \
        RETURN count(*)";

    let single_match = "\
        MATCH (a:N)-[:R]-(b:N), (b)-[:R]-(c:N), (c)-[:R]-(a) \
        RETURN count(*)";

    assert_fused_wcoj_parity(&g, multi_match);
    assert_fused_wcoj_parity(&g, single_match);

    let multi_res = exec_cypher(&g, multi_match);
    let single_res = exec_cypher(&g, single_match);
    assert_ne!(
        multi_res.rows, single_res.rows,
        "multi-MATCH must allow cross-clause edge reuse and therefore exceed single-MATCH count on multigraph with self-loops"
    );

    // Row-emitting version of the same per-clause edge-reuse test.
    let multi_rows = "\
        MATCH (a:N)-[:R]-(b:N) \
        MATCH (b)-[:R]-(c:N) \
        MATCH (c)-[:R]-(a) \
        RETURN a.id, b.id, c.id ORDER BY a.id, b.id, c.id";
    assert_fused_wcoj_parity(&g, multi_rows);
}

#[test]
fn mixed_two_edge_different_relationships_and_repeatable_elements_clauses() {
    let g = build_multigraph_with_self_loops();

    // Clause 0 has 2 edges (DifferentRelationships -> group Some(0)),
    // Clause 1 has 1 edge (singleton -> group None, may reuse edges from Clause 0).
    let mixed_2_plus_1 = "\
        MATCH (a:N)-[:R]-(b:N)-[:R]-(c:N) \
        MATCH (c)-[:R]-(a) \
        RETURN count(*)";

    // Two multi-edge DifferentRelationships clauses: group Some(0) and group Some(1).
    let mixed_2_plus_2 = "\
        MATCH (a:N)-[:R]-(b:N)-[:R]-(c:N) \
        MATCH (c)-[:R]-(d:N)-[:R]-(a) \
        RETURN count(*)";

    // Mixed DifferentRelationships + REPEATABLE ELEMENTS.
    let mixed_repeatable = "\
        MATCH (a:N)-[:R]-(b:N)-[:R]-(c:N) \
        MATCH REPEATABLE ELEMENTS (c)-[:R]-(d:N)-[:R]-(a) \
        RETURN count(*)";

    // Mixed DifferentRelationships + REPEATABLE ELEMENTS in row-emitting mode.
    let mixed_repeatable_rows = "\
        MATCH (a:N)-[:R]-(b:N)-[:R]-(c:N) \
        MATCH REPEATABLE ELEMENTS (c)-[:R]-(d:N)-[:R]-(a) \
        RETURN a.id, b.id, c.id, d.id ORDER BY a.id, b.id, c.id, d.id";

    for q in [
        mixed_2_plus_1,
        mixed_2_plus_2,
        mixed_repeatable,
        mixed_repeatable_rows,
    ] {
        assert_head_strategy_wcoj(&g, q);
        assert_fused_wcoj_parity(&g, q);
    }
}

#[test]
fn disconnected_trailing_match_fuses_cyclic_prefix_and_streams_tail() {
    let g = build_lsqb_graph();

    let q = "\
        MATCH (p1:Person)-[:KNOWS]-(p2:Person) \
        MATCH (p2)-[:KNOWS]-(p3:Person) \
        MATCH (p3)-[:KNOWS]-(p1) \
        MATCH (c:Country) \
        RETURN p1.id, p2.id, p3.id, c.id ORDER BY p1.id, p2.id, p3.id, c.id";

    assert_head_strategy_wcoj(&g, q);
    assert_fused_wcoj_parity(&g, q);
}

#[test]
fn shared_relationship_variable_across_matches_declines_wcoj_cleanly() {
    let g = build_multigraph_with_self_loops();

    let q = "\
        MATCH (a:N)-[r:R]-(b:N) \
        MATCH (b)-[r]-(c:N) \
        MATCH (c)-[:R]-(a) \
        RETURN count(*)";

    let _ = take_wcoj_engagements();
    let res = exec_cypher(&g, q);
    assert_eq!(
        take_wcoj_engagements(),
        0,
        "shared rel var across MATCH clauses must decline WCOJ"
    );
    let baseline = with_wcoj_disabled(|| exec_cypher(&g, q));
    assert!(same_rows(&res, &baseline));
}

#[test]
fn where_or_inline_where_and_params_across_fused_clauses() {
    let g = build_lsqb_graph();

    let q_or_count = "\
        MATCH (p1:Person WHERE p1.age >= 20)-[:KNOWS]-(p2:Person) WHERE p1.id = 0 OR p2.id = 1 \
        MATCH (p2)-[:KNOWS]-(p3:Person) WHERE p3.age >= $min_age OR p3.id = 0 \
        MATCH (p3)-[:KNOWS]-(p1) WHERE p1.id < p3.id \
        RETURN count(*)";

    let q_or_rows = "\
        MATCH (p1:Person WHERE p1.age >= 20)-[:KNOWS]-(p2:Person) WHERE p1.id = 0 OR p2.id = 1 \
        MATCH (p2)-[:KNOWS]-(p3:Person) WHERE p3.age >= $min_age OR p3.id = 0 \
        MATCH (p3)-[:KNOWS]-(p1) WHERE p1.id < p3.id \
        RETURN p1.id, p2.id, p3.id ORDER BY p1.id, p2.id, p3.id";

    let params = BTreeMap::from([("min_age".into(), Value::Int(35))]);
    assert_fused_wcoj_parity_params(&g, q_or_count, &params);
    assert_fused_wcoj_parity_params(&g, q_or_rows, &params);
}

#[test]
fn row_emitting_fused_wcoj_order_agg_optional_with_and_limit() {
    let g = build_lsqb_graph();

    let queries = [
        // Ordered projection
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person) \
         MATCH (p2)-[:KNOWS]-(p3:Person) \
         MATCH (p3)-[:KNOWS]-(p1) \
         RETURN p1.id, p2.id, p3.id ORDER BY p1.id, p2.id, p3.id",
        // Grouped aggregation streamed via consumer
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person) \
         MATCH (p2)-[:KNOWS]-(p3:Person) \
         MATCH (p3)-[:KNOWS]-(p1) \
         RETURN p1.id, count(*) AS cnt ORDER BY p1.id",
        // OPTIONAL MATCH after fused MATCH run
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person) \
         MATCH (p2)-[:KNOWS]-(p3:Person) \
         MATCH (p3)-[:KNOWS]-(p1) \
         OPTIONAL MATCH (p1)-[:HAS_INTEREST]->(t:Tag) \
         RETURN p1.id, p2.id, p3.id, t.id ORDER BY p1.id, p2.id, p3.id, t.id",
        // WITH projection after fused MATCH run
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person) \
         MATCH (p2)-[:KNOWS]-(p3:Person) \
         MATCH (p3)-[:KNOWS]-(p1) \
         WITH p1, count(*) AS tri \
         RETURN p1.id, tri ORDER BY p1.id",
    ];

    for q in queries {
        assert_head_strategy_wcoj(&g, q);
        assert_fused_wcoj_parity(&g, q);
    }

    // LIMIT after fused MATCH (order-insensitive count check: exact row count + valid bindings).
    let q_limit = "\
        MATCH (p1:Person)-[:KNOWS]-(p2:Person) \
        MATCH (p2)-[:KNOWS]-(p3:Person) \
        MATCH (p3)-[:KNOWS]-(p1) \
        RETURN p1.id, p2.id, p3.id LIMIT 3";
    let _ = take_wcoj_engagements();
    let lim_res = exec_cypher(&g, q_limit);
    assert!(take_wcoj_engagements() >= 1);
    assert_eq!(lim_res.rows.len(), 3);

    // WHERE + LIMIT after fused MATCH.
    let q_where_limit = "\
        MATCH (p1:Person)-[:KNOWS]-(p2:Person) WHERE p1.id < p2.id \
        MATCH (p2)-[:KNOWS]-(p3:Person) WHERE p2.id < p3.id \
        MATCH (p3)-[:KNOWS]-(p1) \
        RETURN p1.id, p2.id, p3.id LIMIT 2";
    let _ = take_wcoj_engagements();
    let wlim_res = exec_cypher(&g, q_where_limit);
    assert!(take_wcoj_engagements() >= 1);
    assert_eq!(wlim_res.rows.len(), 2);
}

#[test]
fn fused_wcoj_parallel_vs_serial_parity() {
    let g = build_lsqb_graph();
    let queries = [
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
         RETURN count(*)",
        "MATCH (p1:Person)-[:KNOWS]-(p2:Person) WHERE p1.age >= 20 \
         MATCH (p2)-[:KNOWS]-(p3:Person) WHERE p1.id < p3.id \
         MATCH (p3)-[:KNOWS]-(p1) \
         RETURN count(*)",
    ];

    for q in queries {
        let serial = with_query_threads(1, || exec_cypher(&g, q));
        let parallel =
            with_min_parallel_work_units(1, || with_query_threads(4, || exec_cypher(&g, q)));
        assert_eq!(
            serial.rows, parallel.rows,
            "serial vs parallel mismatch for fused WCOJ query: {q}"
        );
    }
}

#[test]
fn miniature_snowflake_parity_and_profile_db_hits_avoid_city_cartesian() {
    // 5 countries x 6 cities/country (= 30 cities) x 5 persons/city (= 150 persons)
    // with sparse :KNOWS edges. The naive `country -> city1 x city2 x city3`
    // Cartesian product materializes 5 * 6^3 = 1,080 city triples and 5,400
    // person1 tuples before checking :KNOWS; cost-based directed-fanout
    // ordering must stay dramatically below that.
    let g = Graph::default();
    g.begin_write().unwrap();

    let n_countries = 5usize;
    let cities_per_country = 6usize;
    let persons_per_city = 5usize;

    let mut persons_by_country: Vec<Vec<i64>> = Vec::with_capacity(n_countries);
    for c_idx in 0..n_countries {
        let country = g
            .create_node(
                vec!["Country".into()],
                BTreeMap::from([("id".into(), Value::Int(c_idx as i64))]),
            )
            .unwrap();
        let mut country_persons = Vec::with_capacity(cities_per_country * persons_per_city);
        for ci in 0..cities_per_country {
            let city = g
                .create_node(
                    vec!["City".into()],
                    BTreeMap::from([("id".into(), Value::Int((c_idx * 100 + ci) as i64))]),
                )
                .unwrap();
            g.create_rel(city, country, "IS_PART_OF".into(), BTreeMap::new())
                .unwrap();
            for pi in 0..persons_per_city {
                let person = g
                    .create_node(
                        vec!["Person".into()],
                        BTreeMap::from([(
                            "id".into(),
                            Value::Int((c_idx * 1000 + ci * 10 + pi) as i64),
                        )]),
                    )
                    .unwrap();
                g.create_rel(person, city, "IS_LOCATED_IN".into(), BTreeMap::new())
                    .unwrap();
                country_persons.push(person);
            }
        }
        // Two sparse triangles within each country across different cities.
        for &(a, b, c) in &[(0usize, 5usize, 10usize), (15usize, 20usize, 25usize)] {
            g.create_rel(
                country_persons[a],
                country_persons[b],
                "KNOWS".into(),
                BTreeMap::new(),
            )
            .unwrap();
            g.create_rel(
                country_persons[b],
                country_persons[c],
                "KNOWS".into(),
                BTreeMap::new(),
            )
            .unwrap();
            g.create_rel(
                country_persons[c],
                country_persons[a],
                "KNOWS".into(),
                BTreeMap::new(),
            )
            .unwrap();
        }
        persons_by_country.push(country_persons);
    }

    // Add a few cross-country KNOWS edges (must not form same-country matches).
    for c_idx in 0..n_countries {
        let next_c = (c_idx + 1) % n_countries;
        g.create_rel(
            persons_by_country[c_idx][0],
            persons_by_country[next_c][0],
            "KNOWS".into(),
            BTreeMap::new(),
        )
        .unwrap();
    }

    g.commit_write();

    let query = "\
        MATCH (country:Country) \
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

    assert_head_strategy_wcoj(&g, query);

    let _ = take_wcoj_engagements();
    let wcoj_res = exec_cypher(&g, query);
    assert!(
        take_wcoj_engagements() >= 1,
        "WCOJ must engage on miniature snowflake"
    );
    let no_kernels_res = with_wcoj_disabled(|| with_kernels_disabled(|| exec_cypher(&g, query)));
    assert!(
        same_rows(&wcoj_res, &no_kernels_res),
        "miniature snowflake parity mismatch: wcoj={:?}, no_kernels={:?}",
        wcoj_res.rows,
        no_kernels_res.rows
    );
    // 5 countries x 2 triangles x 6 directed permutations of (p1, p2, p3) = 60.
    assert_eq!(wcoj_res.rows, vec![vec![Value::Int(60)]]);

    let wcoj_prof = profiled(&g, query);
    assert!(
        !wcoj_prof
            .iter()
            .any(|r| matches!(r.kernel, Some(KernelRung::Walker))),
        "miniature snowflake must not fall back to Walker"
    );
    let wcoj_hits: u64 = wcoj_prof.iter().map(|r| r.reads.total()).sum();
    // Naive `country -> city1 x city2 x city3 -> person1` expands 5 * 6^3 * 5 = 5,400
    // intermediate tuples before any :KNOWS check. Cost-based ordering stays well below
    // that threshold.
    assert!(
        wcoj_hits < 1_500,
        "cost-based WCOJ db_hits ({wcoj_hits}) must stay dramatically below naive city Cartesian product (>5,400)"
    );
}
