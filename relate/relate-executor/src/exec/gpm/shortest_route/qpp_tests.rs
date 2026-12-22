//! Conformance and parity tests for 1-hop quantified path pattern (QPP) interior
//! node predicates routed through `shortest_route`.

use std::collections::BTreeMap;

use relate_core::Value;
use relate_ir::Direction;

use crate::exec::test_support::{exec_autocommit, try_exec_cypher_params};
use crate::graph::Graph;

use super::fixtures::{
    declines, parity, parity_params, rich_mixed_graph, DirectionExt, EndpointCase, InnerPlanKind,
};

#[test]
fn one_hop_qpp_interior_predicates_bytecode_and_fallback() {
    let g = Graph::default();
    exec_autocommit(
        &g,
        "CREATE (a:User {id: 1, age: 30, active: true, blocked: false, min_age: 18}),
                (b:User {id: 2, age: 15, active: true, blocked: true, min_age: 20}),
                (c:User {id: 3, age: 25, active: false, blocked: false, min_age: 18}),
                (d:User {id: 4, age: 40, active: true, blocked: false, min_age: 20}),
                (e:User {id: 5, age: 10, active: false, blocked: false, min_age: 5}),
                (a)-[:FOLLOWS]->(b)-[:FOLLOWS]->(d),
                (a)-[:FOLLOWS]->(c)-[:FOLLOWS]->(d),
                (a)-[:FOLLOWS]->(e)-[:FOLLOWS]->(c)",
    )
    .unwrap();

    // Parameter-free query perturbations driven from a compact table:
    // 1. Simple comparison (bytecode)
    // 2. Boolean OR + NOT (bytecode)
    // 3. Mirrored literal (bytecode)
    // 4. Two-property comparison on same node (bytecode)
    // 5. Outer-row variable reference (declines bytecode, engages clean fallback parity)
    let cases = [
        (
            "simple comparison",
            "MATCH p = SHORTEST 1 (a:User {id: 1}) ((u:User)-[:FOLLOWS]->(m:User WHERE m.age > 20)){1,5} (b:User {id: 4}) \
             RETURN [n IN nodes(p) | n.id]",
            InnerPlanKind::Bytecode,
        ),
        (
            "boolean OR + NOT",
            "MATCH p = SHORTEST 1 (a:User {id: 1}) \
             ((u:User)-[:FOLLOWS]->(m:User WHERE (m.age > 20 OR m.active = true) AND NOT (m.blocked = true))){1,5} (b:User {id: 4}) \
             RETURN [n IN nodes(p) | n.id]",
            InnerPlanKind::Bytecode,
        ),
        (
            "mirrored literal",
            "MATCH p = SHORTEST 1 (a:User {id: 1}) ((u:User)-[:FOLLOWS]->(m:User WHERE 20 < m.age)){1,5} (b:User {id: 4}) \
             RETURN [n IN nodes(p) | n.id]",
            InnerPlanKind::Bytecode,
        ),
        (
            "two-property comparison",
            "MATCH p = SHORTEST 1 (a:User {id: 1}) ((u:User)-[:FOLLOWS]->(m:User WHERE m.age > m.min_age)){1,5} (b:User {id: 4}) \
             RETURN [n IN nodes(p) | n.id]",
            InnerPlanKind::Bytecode,
        ),
        (
            "outer-row variable reference fallback",
            "MATCH (a:User {id: 2}) \
             MATCH p = SHORTEST 1 (start:User {id: 1}) ((u:User)-[:FOLLOWS]->(m:User WHERE m.age > a.age)){1,5} (b:User {id: 4}) \
             RETURN [n IN nodes(p) | n.id]",
            InnerPlanKind::Fallback,
        ),
    ];

    for (label, q, expected_kind) in cases {
        let counts = parity(&g, q);
        assert!(counts.route_runs > 0, "{label} must engage route: {q}");
        assert!(
            counts.qpp_plans.contains(&expected_kind),
            "{label} must prepare {expected_kind:?}, got {:?}",
            counts.qpp_plans
        );
        let unexpected = match expected_kind {
            InnerPlanKind::Bytecode => InnerPlanKind::Fallback,
            InnerPlanKind::Fallback => InnerPlanKind::Bytecode,
            InnerPlanKind::LabelsOnly => InnerPlanKind::Fallback,
        };
        assert!(
            !counts.qpp_plans.contains(&unexpected),
            "{label} must not prepare {unexpected:?}"
        );
    }

    // Parameterized constant: m.age > $min_age (evaluates param once in bytecode prepare)
    let q_param = "MATCH p = SHORTEST 1 (a:User {id: 1}) ((u:User)-[:FOLLOWS]->(m:User WHERE m.age > $min_age)){1,5} (b:User {id: 4}) \
                   RETURN [n IN nodes(p) | n.id]";
    let mut params = BTreeMap::new();
    params.insert("min_age".to_string(), Value::Int(20));
    let counts = parity_params(&g, q_param, &params);
    assert!(
        counts.route_runs > 0,
        "parameterized constant must engage route: {q_param}"
    );
    assert!(
        counts.qpp_plans.contains(&InnerPlanKind::Bytecode),
        "parameterized query must prepare bytecode: {q_param}"
    );
    assert!(
        !counts.qpp_plans.contains(&InnerPlanKind::Fallback),
        "parameterized query must not prepare fallback: {q_param}"
    );
}

#[test]
fn pair_anchor_counted_selectors_on_one_hop_qpp_match_gpm() {
    let g = rich_mixed_graph();

    let selectors = [
        "ANY",
        "ANY 1",
        "ANY 2",
        "SHORTEST 1",
        "SHORTEST 2",
        "SHORTEST 2 GROUPS",
        "SHORTEST GROUP",
    ];
    let endpoints = [
        EndpointCase {
            lhs: "(a {id: 0})",
            rhs: "(b {id: 5})",
            closed: false,
        },
        EndpointCase {
            lhs: "(a {id: 0})",
            rhs: "(b {id: 0})",
            closed: false,
        },
    ];
    let dirs = [
        (
            Direction::Outgoing,
            "u:X WHERE u.active = true",
            "v:Y WHERE v.age > 20",
        ),
        (Direction::Incoming, "u WHERE u.age > 10", "v:Y"),
        (Direction::Both, "u WHERE u.active = true", "v"),
    ];

    for sel in selectors {
        for ep in &endpoints {
            let ret = ep.projection(true);
            for (dir, u_pat, v_pat) in dirs {
                let (l, r) = dir.arrows();
                let edge = format!("({u_pat}){l}[r:A|B]{r}({v_pat})");
                for quant in ["{0,3}", "{1,3}"] {
                    let q = format!(
                        "MATCH p = {sel} {} ({edge}){quant} {} RETURN {ret}",
                        ep.lhs, ep.rhs
                    );
                    let counts = parity(&g, &q);
                    assert!(counts.route_runs > 0, "must engage route: {q}");
                }
            }
        }
    }
}

#[test]
fn pair_anchor_qpp_single_path_selectors_match_gpm_tie_break() {
    let g = Graph::default();
    exec_autocommit(
        &g,
        "CREATE (s:N {id: 0, ok: true}), (t:N {id: 9, ok: true}),
                (m1:N {id: 1, ok: true}), (m2:N {id: 2, ok: true}), (m3:N {id: 3, ok: true}),
                (s)-[:B]->(m1)-[:B]->(t),
                (s)-[:A]->(m2)-[:A]->(t),
                (s)-[:A]->(m3)-[:A]->(t)",
    )
    .unwrap();
    for sel in ["ANY", "ANY 1", "ANY SHORTEST", "SHORTEST 1"] {
        let q = format!(
            "MATCH p = {sel} (a:N {{id: 0}}) ((u:N WHERE u.ok = true)-[r:A|B]->(v:N WHERE v.ok = true))+ (b:N {{id: 9}}) \
             RETURN [n IN nodes(p) | n.id], [x IN r | type(x)]"
        );
        let counts = parity(&g, &q);
        assert!(counts.route_runs > 0, "must engage route: {q}");
    }
}

/// The route's outcome on `q` against GPM's — rows, or the same error variant —
/// with the counts the routed run caused.
fn same_outcome(g: &Graph, q: &str) -> super::fixtures::Counts {
    let (routed, counts) =
        super::fixtures::counting(|| try_exec_cypher_params(g, q, &BTreeMap::new()));
    let oracle = super::with_forced_gpm(|| try_exec_cypher_params(g, q, &BTreeMap::new()));
    assert_eq!(
        routed
            .map(|r| super::fixtures::sorted(r.rows))
            .map_err(|e| std::mem::discriminant(&e)),
        oracle
            .map(|r| super::fixtures::sorted(r.rows))
            .map_err(|e| std::mem::discriminant(&e)),
        "{q}"
    );
    counts
}

#[test]
fn non_pair_qpp_anchors_match_gpm() {
    let g = rich_mixed_graph();

    let selectors = [
        "ANY",
        "ANY 1",
        "ANY 2",
        "ANY SHORTEST",
        "ALL SHORTEST",
        "SHORTEST 1",
        "SHORTEST 2",
        "SHORTEST 1 GROUPS",
        "SHORTEST 2 GROUPS",
    ];
    let endpoints = [
        // Forward fan: start bound/seeked, end unbound
        (
            "(a {id: 0})",
            "(b)",
            "a.id, b.id, length(p), [n IN nodes(p) | n.id]",
        ),
        // Backward fan: start unbound, end seeked
        (
            "(a)",
            "(b {id: 5})",
            "a.id, b.id, length(p), [n IN nodes(p) | n.id]",
        ),
        // Open-open fan
        (
            "(a)",
            "(b)",
            "a.id, b.id, length(p), [n IN nodes(p) | n.id]",
        ),
        // Loop anchor
        ("(a)", "(a)", "a.id, length(p), [n IN nodes(p) | n.id]"),
        // Anonymous endpoints
        ("()", "()", "length(p), [n IN nodes(p) | n.id]"),
    ];
    let inners = [
        ("u:X WHERE u.active = true", "v:Y WHERE v.age > 20"),
        ("u WHERE u.age > 10", "v:Y"),
        ("u:X|Y", "v:!Z"),
        ("u:%", "v"),
    ];
    for sel in selectors {
        for (lhs, rhs, ret) in endpoints {
            for (u_pat, v_pat) in inners {
                for dir in [Direction::Outgoing, Direction::Incoming, Direction::Both] {
                    let (l, r) = dir.arrows();
                    for quant in ["{0,3}", "{1,3}"] {
                        let q = format!(
                            "MATCH p = {sel} {lhs} (({u_pat}){l}[r:A|B]{r}({v_pat})){quant} {rhs} RETURN {ret}"
                        );
                        let counts = parity(&g, &q);
                        assert!(counts.route_runs > 0, "must engage route: {q}");
                    }
                }
            }
        }
    }
}

#[test]
fn probe_qpp_where_and_edge_cases() {
    let g = rich_mixed_graph();
    // Add a self-loop and extra properties for rich testing.
    exec_autocommit(&g, "MATCH (n {id: 0}) CREATE (n)-[:A {w: 5}]->(n)").unwrap();

    let selectors = [
        "ANY",
        "ANY SHORTEST",
        "ALL SHORTEST",
        "SHORTEST 1",
        "SHORTEST 2",
        "SHORTEST 1 GROUPS",
        "SHORTEST 2 GROUPS",
    ];
    let endpoints = [
        (
            "(a {id: 0})",
            "(b {id: 5})",
            "a.id, b.id, length(p), [n IN nodes(p) | n.id]",
        ),
        (
            "(a {id: 0})",
            "(b {id: 0})",
            "a.id, b.id, length(p), [n IN nodes(p) | n.id]",
        ),
        // Fans and the loop: the route's own anchors.
        (
            "(a {id: 0})",
            "(b)",
            "a.id, b.id, length(p), [n IN nodes(p) | n.id]",
        ),
        (
            "(a)",
            "(b {id: 5})",
            "a.id, b.id, length(p), [n IN nodes(p) | n.id]",
        ),
        (
            "(a)",
            "(b)",
            "a.id, b.id, length(p), [n IN nodes(p) | n.id]",
        ),
        ("(a)", "(a)", "a.id, length(p), [n IN nodes(p) | n.id]"),
    ];
    // Raise-free QPP-level WHEREs run on the route; any that can raise
    // (dynamic IN, functions, fallible quantifiers, arithmetic) keep the walker.
    let wheres = [
        "u.active = true",
        "v.age > 20",
        "u.active = true AND v.age > 20",
        "u.age < v.age",
        "u.id <> v.id",
        "u.age > 10 OR v.age > 30",
        "false",
        "NOT (u.age < 15) AND v.age IS NOT NULL",
        "u.age IN [15, 25, 30, 40]",
        "all(x IN [1, 2] WHERE x > 0) AND u.age < v.age",
    ];
    let walker_wheres = [
        "u.age IN u.list",
        "u.age + 1 > 20",
        "startNode(r) = u",
        "endNode(r) = v",
        "startNode(r).id < endNode(r).id",
        "type(r) = 'A' AND u.age <= v.age",
        "all(x IN [1, 2] WHERE x + 1 > 0) AND u.age < v.age",
    ];

    fn run_qpp_matrix(
        selectors: &[&str],
        endpoints: &[(&str, &str, &str)],
        predicates: &[&str],
        mut check: impl FnMut(&str),
    ) {
        for sel in selectors {
            for (lhs, rhs, ret) in endpoints {
                for w in predicates {
                    for dir in [Direction::Outgoing, Direction::Incoming, Direction::Both] {
                        let (l, r) = dir.arrows();
                        for quant in ["{0,3}", "{1,3}"] {
                            let q = format!(
                                "MATCH p = {sel} {lhs} ((u){l}[r:A|B]{r}(v) WHERE {w}){quant} {rhs} RETURN {ret}"
                            );
                            check(&q);
                        }
                    }
                }
            }
        }
    }

    run_qpp_matrix(&selectors, &endpoints, &wheres, |q| {
        let counts = parity(&g, q);
        assert!(counts.route_runs > 0, "must engage route: {q}");
    });

    run_qpp_matrix(&selectors, &endpoints, &walker_wheres, |q| {
        declines(&g, q);
    });

    // Extra edge cases: OPTIONAL MATCH, WHERE on group vars, LIMIT, NULL/non-node start,
    // end prop map referencing start, multi-MATCH with outer row variable (ReachCache!),
    // EXISTS subquery and ADR-0754 later-declared variable (both must decline cleanly & match GPM).
    let routed_edge_cases = [
        "MATCH p = ALL SHORTEST (a {id: 0}) ((u)-[r:A|B]->(v) WHERE u.age < v.age){1,3} (b) WHERE size(u) >= 2 RETURN a.id, b.id, [n IN u | n.id]",
        "MATCH p = ALL SHORTEST (a) ((u:X)-[r:A|B]->(v:Y)){1,3} (b {age: a.age}) RETURN a.id, b.id, length(p)",
        "MATCH p = ALL SHORTEST (a {id: 0}) ((u)-[r:A|B]->(v) WHERE u.age < v.age){1,3} (b) RETURN a.id, b.id, length(p) ORDER BY b.id LIMIT 2",
        "OPTIONAL MATCH p = ALL SHORTEST (a {id: 0}) ((u:X)-[r:A|B]->(v:Y) WHERE u.age < v.age){1,3} (b {id: 999}) RETURN a.id, b.id, length(p)",
        "UNWIND [10, 25, 40] AS cutoff MATCH p = ALL SHORTEST (a {id: 0}) ((u)-[r:A|B]->(v) WHERE v.age > cutoff){1,3} (b {id: 5}) RETURN cutoff, length(p), [n IN nodes(p) | n.id]",
    ];
    for q in routed_edge_cases {
        let counts = parity(&g, q);
        assert!(counts.route_runs > 0, "must engage route: {q}");
    }

    // Declined edge cases (still must match GPM exactly):
    let declined_cases = [
        "MATCH (k) MATCH p = ALL SHORTEST (a {id: 0}) ((u)-[r:A|B]->(v) WHERE v.age > k.age){1,3} (b {id: 5}) RETURN k.id, length(p), [n IN nodes(p) | n.id]",
        "MATCH p = ALL SHORTEST (a {id: 0}) ((u)-[r:A|B]->(v) WHERE EXISTS { (u)-[:A]->() }){1,3} (b) RETURN a.id, b.id, length(p)",

        "WITH null AS a MATCH p = ALL SHORTEST (a) ((u)-[r:A|B]->(v) WHERE u.age < v.age){1,3} (b) RETURN a, b, length(p)",
        "MATCH p = ALL SHORTEST (a {id: 0}) ((u)-[r:A|B]->(v) WHERE u.age < b.age){1,3} (b) RETURN a.id, b.id, length(p)",
        "MATCH p = ALL SHORTEST (a {id: 0}) ((u)-[r:A|B]->(v) WHERE EXISTS { (u)-[:A]->(z) }){1,3} (b) RETURN a.id, b.id, length(p)",
        "MATCH p = ALL SHORTEST (a {id: 0}) ((u)-[r:A|B]->(v)){1,3} (b {id: size(u)}) RETURN a.id, b.id, length(p)",
        "MATCH p = ALL SHORTEST (a {id: 0}) ((u)-[r:A|B]->(v)){1,3} (b {id: size(v)}) RETURN a.id, b.id, length(p)",
    ];
    for q in declined_cases {
        declines(&g, q);
    }

    // Single-variable QPP-level WHERE conjuncts promote to head/tail NodeBytecode.
    for q in [
        "MATCH p = ALL SHORTEST (a {id: 0}) ((u)-[r:A|B]->(v) WHERE u.active = true){1,3} (b {id: 5}) RETURN a.id, b.id, length(p)",
        "MATCH p = ALL SHORTEST (a {id: 0}) ((u)-[r:A|B]->(v) WHERE v.age > 20){1,3} (b {id: 5}) RETURN a.id, b.id, length(p)",
        "MATCH p = ALL SHORTEST (a {id: 0}) ((u)-[r:A|B]->(v) WHERE u.active = true AND v.age > 20 AND u.age < v.age){1,3} (b {id: 5}) RETURN a.id, b.id, length(p)",
    ] {
        let counts = parity(&g, q);
        assert!(counts.route_runs > 0, "must engage route: {q}");
        assert!(
            counts.qpp_plans.contains(&InnerPlanKind::Bytecode),
            "promoted QPP WHERE must prepare Bytecode, got {:?} for {q}",
            counts.qpp_plans
        );
        assert!(
            !counts.qpp_plans.contains(&InnerPlanKind::Fallback),
            "promoted QPP WHERE must not prepare Fallback for {q}"
        );
    }
}

#[test]
fn batched_fan_with_qpp_interior_and_where_matches_gpm() {
    let g = Graph::default();
    // Create enough :S origins and :T targets to trigger batched fan (origins >= 2, FarSet listed)
    // with invalid interior nodes on shorter paths than valid interior paths.
    exec_autocommit(
        &g,
        "UNWIND range(1, 20) AS i CREATE (:S {id: i, ok: true, v: i})
         WITH count(*) AS _
         UNWIND range(101, 120) AS j CREATE (:T {id: j, ok: true, v: j})
         WITH count(*) AS _
         CREATE (bad:M {id: 500, ok: false, v: 500}),
                (g1:M {id: 501, ok: true, v: 50}),
                (g2:M {id: 502, ok: true, v: 80})",
    )
    .unwrap();
    exec_autocommit(
        &g,
        "MATCH (s:S), (bad:M {id: 500}), (g1:M {id: 501})
         CREATE (s)-[:R]->(bad), (s)-[:R]->(g1)",
    )
    .unwrap();
    exec_autocommit(
        &g,
        "MATCH (g1:M {id: 501}), (g2:M {id: 502})
         CREATE (g1)-[:R]->(g2)",
    )
    .unwrap();
    exec_autocommit(
        &g,
        "MATCH (bad:M {id: 500}), (g2:M {id: 502}), (t:T)
         CREATE (bad)-[:R]->(t), (g2)-[:R]->(t)",
    )
    .unwrap();

    for sel in ["ALL SHORTEST", "ANY SHORTEST", "SHORTEST 2"] {
        for q in [
            format!("MATCH p = {sel} (s:S) ((u WHERE u.ok = true)-[:R]->(v WHERE v.ok = true)){{1,4}} (t:T) RETURN s.id, t.id, [n IN nodes(p) | n.id]"),
            format!("MATCH p = {sel} (s:S) ((u)-[:R]->(v) WHERE u.ok = true AND v.ok = true AND u.v < v.v){{1,4}} (t:T) RETURN s.id, t.id, [n IN nodes(p) | n.id]"),
        ] {
            let _ = super::fan_drivers::take_batches();
            let counts = parity(&g, &q);
            assert!(counts.route_runs > 0, "must engage route: {q}");
            assert!(super::fan_drivers::take_batches() > 0, "must use batched fan: {q}");
        }
        // The length-only consumer rides the counted fan driver: the route
        // takes it and answers as GPM does.
        let q = format!("MATCH p = {sel} (s:S) ((u)-[:R]->(v) WHERE u.ok = true AND v.ok = true AND u.v < v.v){{1,4}} (t:T) RETURN s.id, t.id, length(p)");
        let counts = parity(&g, &q);
        assert!(counts.route_runs > 0, "must engage route: {q}");
    }
}

#[test]
fn filtered_partition_qpp_interior_and_absorbing_false_where_match_gpm() {
    let g = Graph::default();
    // 0 -> 1 (ok=false) -> 2 (ok=true) -> 3 (ok=true)
    // 0 -> 4 (ok=true) -> 5 (ok=true) -> 3 (ok=true)
    // With post-path WHERE (PartitionArm::Filtered), TrailWalk must enforce both
    // qpp_endpoints_admitted and admits_interior.
    exec_autocommit(
        &g,
        "CREATE (n0:N {id: 0, ok: true, v: 1}),
                (n1:N {id: 1, ok: false, v: 2}),
                (n2:N {id: 2, ok: true, v: 3}),
                (n3:N {id: 3, ok: true, v: 10}),
                (n4:N {id: 4, ok: true, v: 2}),
                (n5:N {id: 5, ok: true, v: 5}),
                (n6:N {id: 6, ok: false, v: 20}),
                (n0)-[:R {w: 1}]->(n1),
                (n1)-[:R {w: 2}]->(n3),
                (n0)-[:R {w: 1}]->(n4),
                (n4)-[:R {w: 2}]->(n5),
                (n5)-[:R {w: 3}]->(n3),
                (n0)-[:R {w: 1}]->(n6)",
    )
    .unwrap();

    for q in [
        // Post-path WHERE forces PartitionArm::Filtered (TrailWalk) on the pair anchor.
        "MATCH p = ALL SHORTEST (a:N {id: 0}) ((u:N WHERE u.ok = true)-[r:R]->(v:N WHERE v.ok = true)){1,4} (b:N {id: 3}) WHERE length(p) >= 2 RETURN a.id, b.id, [n IN nodes(p) | n.id]",
        "MATCH p = ALL SHORTEST (a:N {id: 0}) ((u:N WHERE u.ok = true)-[r:R]->(v:N WHERE v.ok = true)){1,4} (b:N {id: 3}) WHERE length(p) >= 1 AND b.id <> 99 RETURN a.id, b.id, [n IN nodes(p) | n.id]",
        "MATCH p = ALL SHORTEST (a:N {id: 0}) ((u:N)-[r:R]->(v:N) WHERE u.ok = true AND v.ok = true AND u.v < v.v){1,4} (b:N {id: 3}) WHERE length(p) >= 2 RETURN a.id, b.id, [n IN nodes(p) | n.id]",
        "MATCH p = ANY SHORTEST (a:N {id: 0}) ((u:N)-[r:R]->(v:N) WHERE u.ok = true AND v.ok = true){0,4} (b:N {id: 3}) WHERE length(p) >= 0 RETURN a.id, b.id, [n IN nodes(p) | n.id]",
    ] {
        let counts = parity(&g, q);
        assert!(counts.route_runs > 0, "must engage route: {q}");
    }
    // The fan anchor takes the same post-path WHERE through the trail walk.
    for q in [
        "MATCH p = ALL SHORTEST (a:N {id: 0}) ((u:N WHERE u.ok = true)-[r:R]->(v:N WHERE v.ok = true)){1,4} (b:N) WHERE length(p) >= 1 AND b.id <> 99 RETURN a.id, b.id, [n IN nodes(p) | n.id]",
        "MATCH p = ALL SHORTEST (a:N {id: 0}) ((u:N)-[r:R]->(v:N) WHERE u.ok = true AND v.ok = true AND u.v < v.v){1,4} (b:N) WHERE length(p) >= 2 RETURN a.id, b.id, [n IN nodes(p) | n.id]",
    ] {
        let counts = parity(&g, q);
        assert!(counts.route_runs > 0, "must engage route: {q}");
    }
    // A raising conjunct (here behind an absorbing `false`) keeps the walker,
    // which short-circuits it.
    for q in [
        "MATCH p = ALL SHORTEST (a:N {id: 0}) ((u:N)-[r:R]->(v:N) WHERE false AND (u.id / 0 = 1)){1,3} (b:N {id: 3}) RETURN a.id, b.id, length(p)",
        "MATCH p = ALL SHORTEST (a:N {id: 0}) ((u:N)-[r:R]->(v:N) WHERE (u.id / 0 = 1) AND false){1,3} (b:N {id: 3}) RETURN a.id, b.id, length(p)",
    ] {
        declines(&g, q);
    }
}

/// GPM raises on `q` over the graph `create` builds; the route declines to
/// GPM and so raises the same error variant — it never answers rows by
/// pruning a hop ahead of the raising predicate, nor raises on a hop GPM
/// drops first.
fn assert_raising_predicate_not_pruned(create: &str, q: &str) {
    let g = Graph::default();
    exec_autocommit(&g, create).unwrap();
    let oracle = super::with_forced_gpm(|| try_exec_cypher_params(&g, q, &BTreeMap::new()));
    // The query parses and fails for the reason under test, not for any
    // other.
    let Err(raised) = oracle else {
        panic!("GPM must raise: {q}");
    };
    let raised = raised.to_string();
    assert!(raised.contains("requires a boolean"), "{raised}: {q}");
    let counts = same_outcome(&g, q);
    assert_eq!(counts.route_runs, 0, "the route must decline {q}");
}

#[test]
fn a_qpp_where_never_prunes_a_hop_ahead_of_a_raising_predicate() {
    // a -> b with b.ok = false: the only hop.
    let hop = "CREATE (a:N {id: 0, x: 5}), (b:N {id: 1, ok: false}), (a)-[:R]->(b)";
    // a(ok = false) -> m(ok = 5) -> e: `NOT v.ok` raises at m.
    let inner = "CREATE (a:N {id: 0, ok: false}), (m:N {id: 1, ok: 5}), (e:N {id: 2}),
                 (a)-[:R {w: 999}]->(m), (m)-[:R {w: 1}]->(e)";
    let pair = "MATCH p = ALL SHORTEST (a:N {id: 0}) ((u:N)-[r:R]->(v:N";
    for (create, q) in [
        // The raising conjunct leads: promoting its sibling `v.ok = true`
        // into the tail filter would prune the hop first.
        (
            hop,
            format!("{pair}) WHERE (NOT u.x) = (v.ok = true) AND v.ok = true){{1,3}} (e:N {{id: 1}}) RETURN length(p)"),
        ),
        // A raising inner predicate: an edge conjunct (`r.w <> 999`) or a
        // promoted head conjunct (`u.ok = true`) that is false must not
        // prune the hop before `NOT v.ok` runs.
        (
            inner,
            format!("{pair} WHERE NOT v.ok) WHERE r.w <> 999 AND u.id <> v.id){{1,3}} (e:N {{id: 2}}) RETURN length(p)"),
        ),
        (
            inner,
            format!("{pair} WHERE NOT v.ok) WHERE u.ok = true){{1,3}} (e:N {{id: 2}}) RETURN length(p)"),
        ),
    ] {
        assert_raising_predicate_not_pruned(create, &q);
    }
}

#[test]
fn a_raising_qpp_where_is_not_evaluated_on_a_hop_gpm_drops_first() {
    let g = Graph::default();
    // The only hop a -> b ends on an :N node, so the group's `(v:M)` never
    // accepts it and GPM never evaluates the raising WHERE; routing it into
    // the hop scan would raise on that dropped hop.
    exec_autocommit(
        &g,
        "CREATE (a:N {id: 0, x: 5}), (b:N {id: 1}), (a)-[:R]->(b)",
    )
    .unwrap();
    let q = "MATCH p = ALL SHORTEST (a:N {id: 0}) ((u:N)-[r:R]->(v:M) WHERE (NOT u.x) = (v.ok = true)){1,3} (e:N {id: 1}) RETURN length(p)";
    let oracle = super::with_forced_gpm(|| try_exec_cypher_params(&g, q, &BTreeMap::new()));
    assert!(
        oracle.is_ok(),
        "GPM drops the hop before evaluating the WHERE"
    );
    let counts = same_outcome(&g, q);
    assert_eq!(counts.route_runs, 0, "the route must decline {q}");
}
