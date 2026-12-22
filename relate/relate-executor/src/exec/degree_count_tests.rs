//! Differential, mutation, perturbation, and PROFILE `db_hits` tests for
//! O(1) adjacency endpoint-label homogeneity and terminal-hop degree-count
//! (ADR-0739).

use std::collections::BTreeMap;

use relate_core::Value;

use super::test_support::{
    assert_agrees_with_held, commit_scratch, exec_autocommit, exec_cypher, exec_write, profiled,
    profiled_params, same_rows, try_exec_cypher_params, walk_only, write_scratch, written_and_held,
    Builder,
};
use crate::graph::Graph;

/// Rich fixture covering:
/// - isolated `:Person` node (degree 0)
/// - self-loop on `:Person`
/// - parallel `:FOLLOWS` edges between the same pair
/// - second rel type `:KNOWS`
/// - multi-hop chains for Q1, Q8, Q9
fn social_fixture() -> Graph {
    let b = Builder::new();
    let alice = b.prop_node(
        "alice",
        &["Person"],
        &[
            ("id", Value::Int(1)),
            ("name", Value::String("Alice".into())),
            ("age", Value::Int(30)),
            ("city", Value::String("Berlin".into())),
        ],
    );
    let bob = b.prop_node(
        "bob",
        &["Person"],
        &[
            ("id", Value::Int(2)),
            ("name", Value::String("Bob".into())),
            ("age", Value::Int(25)),
            ("city", Value::String("London".into())),
        ],
    );
    let carol = b.prop_node(
        "carol",
        &["Person"],
        &[
            ("id", Value::Int(3)),
            ("name", Value::String("Carol".into())),
            ("age", Value::Int(35)),
            ("city", Value::String("Berlin".into())),
        ],
    );
    let dave = b.prop_node(
        "dave",
        &["Person"],
        &[
            ("id", Value::Int(4)),
            ("name", Value::String("Dave".into())),
            ("age", Value::Int(19)),
            ("city", Value::String("Paris".into())),
        ],
    );
    // Isolated person with degree 0 (must be excluded by inner MATCH).
    let _eve = b.prop_node(
        "eve",
        &["Person"],
        &[
            ("id", Value::Int(5)),
            ("name", Value::String("Eve".into())),
            ("age", Value::Int(40)),
            ("city", Value::String("Berlin".into())),
        ],
    );

    // Parallel edges Alice -> Bob (x2)
    b.rel(alice, bob, "FOLLOWS", &[]);
    b.rel(alice, bob, "FOLLOWS", &[]);
    // Self-loop on Alice and on Bob
    b.rel(alice, alice, "FOLLOWS", &[]);
    b.rel(bob, bob, "FOLLOWS", &[]);
    // Chain edges
    b.rel(bob, carol, "FOLLOWS", &[]);
    b.rel(carol, dave, "FOLLOWS", &[]);
    b.rel(carol, alice, "FOLLOWS", &[]);
    b.rel(dave, bob, "FOLLOWS", &[]);
    // Second relationship type
    b.rel(alice, carol, "KNOWS", &[]);
    b.rel(carol, carol, "KNOWS", &[]);

    b.done()
}

/// Non-homogeneous fixture: `:Company` node connected via `:FOLLOWS` so
/// homogeneity proof MUST decline and fall back with exact walker parity.
fn mixed_label_fixture() -> Graph {
    let g = social_fixture();
    exec_autocommit(
        &g,
        "MATCH (a:Person {name: 'Alice'}), (b:Person {name: 'Bob'})
         CREATE (co:Company {id: 99, name: 'Acme'})
         CREATE (co)-[:FOLLOWS]->(a)
         CREATE (b)-[:FOLLOWS]->(co)",
    )
    .unwrap();
    g
}

fn assert_parity(fixture: impl Fn() -> Graph, matched: &str, rest: &str) {
    let (w, h) = written_and_held(matched, rest);
    assert_agrees_with_held(fixture, "degree_count", &w, &h);
}

#[test]
fn q1_one_hop_grouped_and_ungrouped_parity() {
    // Incoming grouped (canonical Q1)
    assert_parity(
        social_fixture,
        "MATCH (p:Person)<-[:FOLLOWS]-(f:Person)",
        "RETURN p.id, count(f) AS c",
    );
    // Outgoing grouped
    assert_parity(
        social_fixture,
        "MATCH (p:Person)-[:FOLLOWS]->(f:Person)",
        "RETURN p.id, count(f) AS c",
    );
    // Reversed direction perturbation: grouped on target slot 1
    assert_parity(
        social_fixture,
        "MATCH (f:Person)-[:FOLLOWS]->(p:Person)",
        "RETURN p.id, count(f) AS c",
    );
    // count(*) and count(r) perturbations
    assert_parity(
        social_fixture,
        "MATCH (p:Person)<-[r:FOLLOWS]-(f:Person)",
        "RETURN p.id, count(*) AS c1, count(r) AS c2, count(p) AS c3",
    );
    // count(DISTINCT f) must decline degree count (parallel edges Alice->Bob x2)
    assert_parity(
        social_fixture,
        "MATCH (p:Person)<-[:FOLLOWS]-(f:Person)",
        "RETURN p.id, count(DISTINCT f) AS c",
    );
    // Ungrouped 1-hop
    assert_parity(
        social_fixture,
        "MATCH (p:Person)-[:FOLLOWS]->(f:Person)",
        "RETURN count(f) AS c",
    );
    // Anchor predicate perturbation (OR / NOT / 2-property)
    assert_parity(
        social_fixture,
        "MATCH (p:Person)<-[:FOLLOWS]-(f:Person) WHERE p.age > 28 OR NOT p.city = 'Paris'",
        "RETURN p.id, count(f) AS c",
    );

    // Zero-degree isolated node (Eve, id="eve") must NOT appear in grouped inner MATCH.
    let g = social_fixture();
    let res = exec_cypher(
        &g,
        "MATCH (p:Person)<-[:FOLLOWS]-(f:Person) RETURN p.id, count(f) AS c",
    );
    assert!(
        res.rows
            .iter()
            .all(|row| row[0] != Value::String("eve".into())),
        "isolated zero-degree node Eve must be excluded from inner MATCH"
    );
}

#[test]
fn q8_two_hop_degree_product_parity_and_match_modes() {
    // Ungrouped same-direction (with self-loops & parallel edges)
    assert_parity(
        social_fixture,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person)",
        "RETURN count(*) AS c",
    );
    // Middle-grouped same-direction
    assert_parity(
        social_fixture,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person)",
        "RETURN b.id, count(*) AS c",
    );
    // Middle-grouped with filter on middle node
    assert_parity(
        social_fixture,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) WHERE b.city = 'Berlin' OR b.age < 26",
        "RETURN b.id, count(c) AS c",
    );
    // Opposite directions: -> <- and <- ->
    assert_parity(
        social_fixture,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)<-[:FOLLOWS]-(c:Person)",
        "RETURN count(*) AS c",
    );
    assert_parity(
        social_fixture,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)<-[:FOLLOWS]-(c:Person)",
        "RETURN b.id, count(*) AS c",
    );
    assert_parity(
        social_fixture,
        "MATCH (a:Person)<-[:FOLLOWS]-(b:Person)-[:FOLLOWS]->(c:Person)",
        "RETURN b.id, count(*) AS c",
    );
    // Disjoint and partially overlapping multi-type hops
    assert_parity(
        social_fixture,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:KNOWS]->(c:Person)",
        "RETURN count(*) AS c",
    );
    assert_parity(
        social_fixture,
        "MATCH (a:Person)-[:FOLLOWS|KNOWS]->(b:Person)-[:FOLLOWS]->(c:Person)",
        "RETURN b.id, count(*) AS c",
    );
    // Comma-separated 2-hop pattern
    assert_parity(
        social_fixture,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person), (b)-[:FOLLOWS]->(c:Person)",
        "RETURN b.id, count(*) AS c",
    );

    // Classic mode MUST subtract self-loops; REPEATABLE ELEMENTS MUST NOT.
    let g = social_fixture();
    let classic = exec_cypher(
        &g,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) RETURN count(*) AS c",
    );
    let repeatable = exec_cypher(
        &g,
        "MATCH REPEATABLE ELEMENTS (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) RETURN count(*) AS c",
    );
    let classic_n = match classic.rows[0][0] {
        Value::Int(n) => n,
        _ => panic!("expected Int"),
    };
    let repeatable_n = match repeatable.rows[0][0] {
        Value::Int(n) => n,
        _ => panic!("expected Int"),
    };
    // Alice and Bob each have 1 :FOLLOWS self-loop => difference is exactly 2.
    assert_eq!(
        repeatable_n - classic_n,
        2,
        "REPEATABLE ELEMENTS must include the 2 self-loop paths subtracted in Classic mode"
    );
}

#[test]
fn q9_filtered_start_terminal_hop_parity_and_perturbations() {
    // Inline property map vs WHERE vs $param
    assert_parity(
        social_fixture,
        "MATCH (a:Person {name: 'Alice'})-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person)",
        "RETURN b.id, count(c) AS cnt",
    );
    assert_parity(
        social_fixture,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) WHERE a.name = 'Alice'",
        "RETURN b.id, count(*) AS cnt",
    );
    // Ungrouped filtered-start (chain_tally terminal degree)
    assert_parity(
        social_fixture,
        "MATCH (a:Person {name: 'Alice'})-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person)",
        "RETURN count(c) AS cnt",
    );
    // Multi-key General storage grouping on (a.name, b.id)
    assert_parity(
        social_fixture,
        "MATCH (a:Person {name: 'Alice'})-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person)",
        "RETURN a.name, b.id, count(c) AS cnt",
    );
    // 3-hop ungrouped terminal-hop short-circuit (morsel_pipeline::morsel_count)
    assert_parity(
        social_fixture,
        "MATCH (a:Person {name: 'Alice'})-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person)-[:FOLLOWS]->(d:Person)",
        "RETURN count(*) AS cnt",
    );

    // $param perturbation matches literal
    let g = social_fixture();
    let literal = exec_cypher(
        &g,
        "MATCH (a:Person {name: 'Alice'})-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) RETURN b.id, count(c) AS cnt",
    );
    let mut params = BTreeMap::new();
    params.insert("who".to_string(), Value::String("Alice".into()));
    let parameterized = try_exec_cypher_params(
        &g,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) WHERE a.name = $who RETURN b.id, count(c) AS cnt",
        &params,
    )
    .unwrap();
    assert!(
        same_rows(&literal, &parameterized),
        "$param perturbation must match inline literal"
    );
}

#[test]
fn non_homogeneous_endpoints_decline_cleanly_with_walker_parity() {
    assert_parity(
        mixed_label_fixture,
        "MATCH (p:Person)<-[:FOLLOWS]-(f:Person)",
        "RETURN p.id, count(f) AS c",
    );
    assert_parity(
        mixed_label_fixture,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person)",
        "RETURN count(*) AS c",
    );
    assert_parity(
        mixed_label_fixture,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person)",
        "RETURN b.id, count(*) AS c",
    );
    assert_parity(
        mixed_label_fixture,
        "MATCH (a:Person {name: 'Alice'})-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person)",
        "RETURN b.id, count(c) AS c",
    );
}

#[test]
fn uncommitted_overlay_and_committed_mutations_never_serve_stale_stats() {
    let queries = [
        "MATCH (p:Person)<-[:FOLLOWS]-(f:Person) RETURN p.id, count(f) AS c",
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) RETURN count(*) AS c",
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) RETURN b.id, count(*) AS c",
        "MATCH (a:Person {name: 'Alice'})-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) RETURN b.id, count(c) AS c",
    ];

    let check_all_in_tx =
        |g: &Graph, scratch: &std::cell::RefCell<crate::overlay::WriteScratch>| {
            for q in queries {
                let held = q.replace(" RETURN ", " WITH * RETURN ");
                let got = exec_write(g, scratch, q).unwrap();
                let expected = exec_write(g, scratch, &held).unwrap();
                assert!(
                    same_rows(&got, &expected),
                    "open-tx mismatch for `{q}`:\ngot: {:?}\nexpected: {:?}",
                    got.rows,
                    expected.rows
                );
            }
        };

    let check_all_committed = |g: &Graph| {
        for q in queries {
            let held = q.replace(" RETURN ", " WITH * RETURN ");
            let got = exec_cypher(g, q);
            let expected = exec_cypher(g, &held);
            assert!(
                same_rows(&got, &expected),
                "committed mismatch for `{q}`:\ngot: {:?}\nexpected: {:?}",
                got.rows,
                expected.rows
            );
        }
    };

    let g = social_fixture();

    // 1. Open transaction: add non-homogeneous :Company edge + self-loop + remove label.
    let scratch = write_scratch(&g);
    exec_write(
        &g,
        &scratch,
        "MATCH (a:Person {name: 'Alice'}), (d:Person {name: 'Dave'})
         CREATE (co:Company {id: 100})
         CREATE (co)-[:FOLLOWS]->(a)
         CREATE (d)-[:FOLLOWS]->(d)",
    )
    .unwrap();
    check_all_in_tx(&g, &scratch);

    // Remove :Person label from Carol inside the same open tx.
    exec_write(
        &g,
        &scratch,
        "MATCH (c:Person {name: 'Carol'}) REMOVE c:Person",
    )
    .unwrap();
    check_all_in_tx(&g, &scratch);

    // Delete a :FOLLOWS edge inside the same open tx.
    exec_write(
        &g,
        &scratch,
        "MATCH (a:Person {name: 'Alice'})-[r:FOLLOWS]->(a) DELETE r",
    )
    .unwrap();
    check_all_in_tx(&g, &scratch);

    // 2. Commit those mutations and verify committed stats + dirty_adj_types.
    commit_scratch(&g, scratch);
    check_all_committed(&g);

    // 3. Restore homogeneity by labeling Company as Person and re-adding :Person to Carol,
    //    then simulate a checkpoint/WAL reload via wholesale rebuild_adj().
    exec_autocommit(&g, "MATCH (co:Company {id: 100}) SET co:Person").unwrap();
    exec_autocommit(&g, "MATCH (c {name: 'Carol'}) SET c:Person").unwrap();
    check_all_committed(&g);

    // Wholesale rebuild (triggered by an aborted write or checkpoint restore)
    // clears dirty_adj_types and recomputes homogeneity & self-loop flags.
    g.begin_write().unwrap();
    g.abort_write();
    check_all_committed(&g);

    // Verify walker parity after full mutation + rebuild lifecycle.
    let g_walk = walk_only(g);
    for q in queries {
        let held = q.replace(" RETURN ", " WITH * RETURN ");
        let got = exec_cypher(&g_walk, q);
        let expected = exec_cypher(&g_walk, &held);
        assert!(same_rows(&got, &expected), "post-rebuild walk parity: {q}");
    }
}

#[test]
fn profile_db_hits_are_o_of_v_on_dense_1000_node_20000_edge_graph() {
    let n: usize = 1_000;
    let deg: usize = 20;
    let b = Builder::new();
    let mut nodes = Vec::with_capacity(n);
    for i in 0..n {
        nodes.push(b.prop_node(
            &format!("p{i}"),
            &["Person"],
            &[("id", Value::Int(i as i64))],
        ));
    }
    // 1,000 nodes * 20 outgoing edges = 20,000 :FOLLOWS edges, no self-loops.
    for i in 0..n {
        for j in 1..=deg {
            b.rel(nodes[i], nodes[(i + j) % n], "FOLLOWS", &[]);
        }
    }
    let g = b.done();

    let total_walks = |records: &[crate::metrics::ClauseMetricsRecord]| -> u64 {
        records.iter().map(|r| r.reads.neighbor_walks).sum()
    };
    let total_db_hits = |records: &[crate::metrics::ClauseMetricsRecord]| -> u64 {
        records
            .iter()
            .map(|r| r.reads.hops + r.reads.neighbor_walks + r.reads.node_reads)
            .sum()
    };

    // Q1: 1-hop grouped degree count — O(V) = 1,000 degree reads, not O(E) = 20,000.
    let q1 = "MATCH (p:Person)<-[:FOLLOWS]-(f:Person) RETURN p.id, count(f) AS c";
    let q1_res = exec_cypher(&g, q1);
    assert_eq!(q1_res.rows.len(), n);
    assert!(q1_res.rows.iter().all(|r| r[1] == Value::Int(deg as i64)));
    let q1_prof = profiled(&g, q1);
    assert!(
        total_walks(&q1_prof) <= (n as u64) + 50,
        "Q1 neighbor_walks should be O(V) (~{n}), got {}",
        total_walks(&q1_prof)
    );
    assert!(
        total_db_hits(&q1_prof) < 5_000,
        "Q1 total db_hits should be O(V) (<< 20,000), got {}",
        total_db_hits(&q1_prof)
    );

    // Q1 reversed direction perturbation: same O(V) bound.
    let q1_rev = "MATCH (f:Person)-[:FOLLOWS]->(p:Person) RETURN p.id, count(f) AS c";
    let q1_rev_prof = profiled(&g, q1_rev);
    assert!(
        total_walks(&q1_rev_prof) <= (n as u64) + 50,
        "Q1 reversed neighbor_walks should be O(V) (~{n}), got {}",
        total_walks(&q1_rev_prof)
    );

    // Q8 ungrouped: 400,000 2-hop paths answered in O(V) = 2,000 degree reads.
    let q8 = "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) RETURN count(*) AS c";
    let q8_res = exec_cypher(&g, q8);
    assert_eq!(q8_res.rows, vec![vec![Value::Int((n * deg * deg) as i64)]]);
    let q8_prof = profiled(&g, q8);
    assert!(
        total_walks(&q8_prof) <= (2 * n as u64) + 50,
        "Q8 ungrouped neighbor_walks should be O(V) (~{}), got {}",
        2 * n,
        total_walks(&q8_prof)
    );
    assert!(
        total_db_hits(&q8_prof) < 5_000,
        "Q8 ungrouped total db_hits should be O(V) (<< 20,000), got {}",
        total_db_hits(&q8_prof)
    );

    // Q8 middle-grouped: 400,000 paths grouped across 1,000 middle nodes in O(V).
    let q8_grp =
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) RETURN b.id, count(*) AS c";
    let q8_grp_res = exec_cypher(&g, q8_grp);
    assert_eq!(q8_grp_res.rows.len(), n);
    assert!(q8_grp_res
        .rows
        .iter()
        .all(|r| r[1] == Value::Int((deg * deg) as i64)));
    let q8_grp_prof = profiled(&g, q8_grp);
    assert!(
        total_walks(&q8_grp_prof) <= (2 * n as u64) + 50,
        "Q8 grouped neighbor_walks should be O(V) (~{}), got {}",
        2 * n,
        total_walks(&q8_grp_prof)
    );

    // Q9 filtered-start: 20 first-hop neighbors, 400 2-hop paths answered in O(deg(a)) reads.
    let mut params = BTreeMap::new();
    params.insert("start_id".to_string(), Value::String("p0".into()));
    let q9 = "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) WHERE a.id = $start_id RETURN b.id, count(c) AS cnt";
    let q9_res = try_exec_cypher_params(&g, q9, &params).unwrap();
    assert_eq!(q9_res.rows.len(), deg);
    assert!(q9_res.rows.iter().all(|r| r[1] == Value::Int(deg as i64)));
    let q9_prof = profiled_params(&g, q9, &params);
    assert!(
        total_walks(&q9_prof) <= 100,
        "Q9 neighbor_walks should be O(deg(a)) (<= 100, << 400), got {}",
        total_walks(&q9_prof)
    );
}

#[test]
fn decline_gates_preserve_exact_parity_for_nullable_prop_cycles_and_undirected() {
    // (a) count(f.nickname) where nickname is NULL on some :Person nodes MUST
    //     decline O(1) degree count and count only non-null values.
    let nullable_fixture = || {
        let g = social_fixture();
        exec_autocommit(
            &g,
            "MATCH (p:Person) WHERE p.name IN ['Alice', 'Carol'] SET p.nickname = p.name",
        )
        .unwrap();
        g
    };
    assert_parity(
        nullable_fixture,
        "MATCH (p:Person)<-[:FOLLOWS]-(f:Person)",
        "RETURN p.id, count(f.nickname) AS c",
    );
    assert_parity(
        nullable_fixture,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person)",
        "RETURN b.id, count(c.nickname) AS c",
    );

    // (b) 2-cycle `(a)-[:FOLLOWS]->(b)-[:FOLLOWS]->(a)` (`expand_into`) MUST
    //     decline degree count and match walker parity on a fixture with a
    //     real mutual 2-cycle (Alice <-> Bob).
    let cycle_fixture = || {
        let g = social_fixture();
        exec_autocommit(
            &g,
            "MATCH (a:Person {name: 'Alice'}), (b:Person {name: 'Bob'})
             CREATE (b)-[:FOLLOWS]->(a)",
        )
        .unwrap();
        g
    };
    assert_parity(
        cycle_fixture,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(a)",
        "RETURN count(*) AS c",
    );
    assert_parity(
        cycle_fixture,
        "MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(a)",
        "RETURN b.id, count(*) AS c",
    );

    // (c) Undirected `(a:Person)-[:FOLLOWS]-(b:Person)` MUST decline degree
    //     count (Direction::Both) and match walker parity.
    assert_parity(
        social_fixture,
        "MATCH (a:Person)-[:FOLLOWS]-(b:Person)",
        "RETURN a.id, count(b) AS c",
    );
    assert_parity(
        social_fixture,
        "MATCH (a:Person)-[:FOLLOWS]-(b:Person)",
        "RETURN count(*) AS c",
    );
}
