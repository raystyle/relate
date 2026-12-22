//! Parity and decline-gate tests for the `O(1)` CSR degree fast path on
//! single-hop bound-anchor `COUNT { ... }` subqueries (`subquery_one_hop`).

use relate_core::{NodeId, Result, Value};

use super::test_support::{try_exec_cypher_on, write_scratch, Builder};
use crate::graph::Graph;
use crate::overlay::ExecGraph;

fn build_degree_fixture(extra: impl FnOnce(&Builder, NodeId, NodeId)) -> Graph {
    let b = Builder::new();
    let n0 = b.node("n0", &["N"]);
    let n1 = b.node("n1", &["N"]);
    let n2 = b.node("n2", &["N"]);
    let n3 = b.node("n3", &["N"]);
    b.rel(n0, n1, "E", &[]);
    b.rel(n0, n2, "E", &[]);
    b.rel(n1, n2, "E", &[]);
    b.rel(n0, n3, "F", &[]);
    extra(&b, n0, n1);
    b.done()
}

fn degree_fixture_base() -> Graph {
    build_degree_fixture(|_, _, _| {})
}

fn degree_fixture_with_self_loop() -> Graph {
    build_degree_fixture(|b, _, n1| {
        b.rel(n1, n1, "E", &[]);
    })
}

fn degree_fixture_with_hetero_target() -> Graph {
    build_degree_fixture(|b, n0, _| {
        let m = b.node("m", &["M"]);
        b.rel(n0, m, "E", &[]);
    })
}

fn run_cypher_on(view: &ExecGraph<'_>, cypher: &str) -> Result<Vec<Vec<Value>>> {
    Ok(try_exec_cypher_on(view, cypher)?.rows)
}

#[test]
fn one_hop_count_subquery_engages_o1_degree_and_matches_overlay_parity() {
    let g = degree_fixture_base();
    let read_view = ExecGraph::read(&g);

    // Every one-hop bound-anchor COUNT shape (including OPTIONAL MATCH rewrite)
    // must match the write-view fallback AND take zero nested clause passes.
    for cypher in [
        "MATCH (n:N) RETURN n.id AS id, COUNT { MATCH (n)-[r:E]->() } AS d ORDER BY id",
        "MATCH (n:N) RETURN n.id AS id, COUNT { MATCH (n)<-[r:E]-() } AS d ORDER BY id",
        "MATCH (n:N) RETURN n.id AS id, COUNT { MATCH ()-[r:E]->(n) } AS d ORDER BY id",
        "MATCH (n:N) RETURN n.id AS id, COUNT { MATCH (n)-[r:E]-() } AS d ORDER BY id",
        "MATCH (n:N) RETURN n.id AS id, COUNT { MATCH (n)-[r:E|F]->() } AS d ORDER BY id",
        "MATCH (n:N) RETURN n.id AS id, COUNT { MATCH (n)-[r:E]->(:N) } AS d ORDER BY id",
        "MATCH (n:N) RETURN n.id AS id, COUNT { MATCH (n)-[r:MISSING]->() } AS d ORDER BY id",
        "MATCH (n:N) RETURN n.id AS id, COUNT { MATCH (n)-[r:E]->() RETURN r } AS d ORDER BY id",
        "MATCH (n:N) OPTIONAL MATCH (n)-[r:E]->() WITH n, count(r) AS d RETURN d AS out_degree, count(*) AS nodes ORDER BY out_degree",
    ] {
        let fast = run_cypher_on(&read_view, cypher).expect(cypher);
        assert_eq!(
            read_view.nested_evals().count(),
            0,
            "expected O(1) CSR degree fast path to avoid nested clause passes for: {cypher}"
        );
        // Force fallback by executing with a non-empty scratch mutation on an unrelated node.
        let scratch_dirty = write_scratch(&g);
        let dirty_view = ExecGraph::write(&g, &scratch_dirty);
        let _ = run_cypher_on(&dirty_view, "CREATE (:Unrelated)").expect("CREATE (:Unrelated)");
        let fallback = run_cypher_on(&dirty_view, cypher).expect(cypher);
        assert_eq!(fast, fallback, "parity mismatch for: {cypher}");
    }
}

#[test]
fn one_hop_count_subquery_declines_undirected_self_loop() {
    let g = degree_fixture_with_self_loop();
    let view = ExecGraph::read(&g);
    let cypher = "MATCH (n:N {id: 'n1'}) RETURN COUNT { MATCH (n)-[r:E]-() } AS d";
    let undir = run_cypher_on(&view, cypher).expect(cypher);
    // n1 has: (n0)->(n1), (n1)->(n2), and self-loop (n1)->(n1) => 3 distinct relationships.
    assert_eq!(undir, vec![vec![Value::Int(3)]]);
    assert!(
        view.nested_evals().count() > 0,
        "undirected hop with self-loops must decline to general walk"
    );
}

#[test]
fn one_hop_count_subquery_declines_heterogeneous_target_labels() {
    let g = degree_fixture_with_hetero_target();
    let view = ExecGraph::read(&g);
    let cypher = "MATCH (n:N {id: 'n0'}) RETURN COUNT { MATCH (n)-[r:E]->(:N) } AS d";
    let hetero = run_cypher_on(&view, cypher).expect(cypher);
    assert_eq!(hetero, vec![vec![Value::Int(2)]]);
    assert!(
        view.nested_evals().count() > 0,
        "heterogeneous target labels must decline to general walk"
    );
}

#[test]
fn one_hop_count_subquery_returns_zero_for_null_anchor() {
    let g = degree_fixture_base();
    let view = ExecGraph::read(&g);
    let cypher = "OPTIONAL MATCH (n:NoSuchLabel) RETURN COUNT { MATCH (n)-[r:E]->() } AS d";
    let null_res = run_cypher_on(&view, cypher).expect(cypher);
    assert_eq!(null_res, vec![vec![Value::Int(0)]]);
    assert_eq!(
        view.nested_evals().count(),
        0,
        "null anchor should short-circuit without nested clause passes"
    );
}

#[test]
fn one_hop_count_subquery_declines_same_variable_self_loop() {
    let g = degree_fixture_with_self_loop();
    let view = ExecGraph::read(&g);
    let cypher = "MATCH (n:N {id: 'n1'}) RETURN COUNT { MATCH (n)-[r:E]->(n) } AS d";
    let self_pat = run_cypher_on(&view, cypher).expect(cypher);
    assert_eq!(self_pat, vec![vec![Value::Int(1)]]);
    assert!(
        view.nested_evals().count() > 0,
        "same-variable self-loop must decline to general walk"
    );
}

#[test]
fn one_hop_count_subquery_preserves_fallible_return_error() {
    let g = degree_fixture_base();
    let view = ExecGraph::read(&g);
    let cypher =
        "MATCH (n:N {id: 'n0'}) RETURN COUNT { MATCH (n)-[r:E]->() RETURN 1 / 0 AS x } AS d";
    let div_err = run_cypher_on(&view, cypher);
    assert!(
        div_err.is_err(),
        "fallible RETURN must still raise division-by-zero"
    );
}
