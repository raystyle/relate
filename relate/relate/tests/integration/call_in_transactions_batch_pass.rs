//! ADR-0669's batch pass (one clause-engine pass per batch instead of one
//! nested invocation per row), end to end: a 100 001-row bulk create past
//! the old 100 000-pass budget, the pass's results matching the per-row
//! path's, ADR-0748's parity pins — subquery executions observing the
//! previous executions' writes within a batch, and the two
//! batch-as-a-unit pins flipped to the per-row answers — the strategy
//! the plan details carry per body shape, per-batch rollback with
//! `REPORT STATUS` on the pass, and the plan details carrying the
//! strategy (`batch pass` / `per-row`). Split from
//! `call_in_transactions.rs` (the clause forms, batch boundaries, ON
//! ERROR and the modifier-argument coverage stay there) while that file
//! approached the 1000-line bar.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::plan::{find_node, plan};
use common::rows::scalar;

/// The batch pass end-to-end (ADR-0669): the exact bulk-create shape
/// the WAL payload cap's remedy names — 100 001 rows through
/// `CALL (id) { CREATE (…) } IN TRANSACTIONS OF 25000 ROWS` — completes
/// with every node landed. (The budget-crossing regression itself is
/// pinned at the unit level: `the_counting_rule_ticks_each_event_once`
/// asserts the per-batch tick count, and the bombs in
/// `nested_eval_tests` cross the raised 1 000 000-pass budget,
/// ADR-0670.)
#[test]
fn bulk_create_batches_end_to_end() {
    const ROWS: i64 = 100_001;
    let mut c = connection();
    c.query(&format!(
        "UNWIND range(1, {ROWS}) AS id \
         CALL (id) {{ CREATE (:Person {{name: 'Hakan ' + id, id: id, age: id % 100}}) }} \
         IN TRANSACTIONS OF 25000 ROWS"
    ))
    .unwrap();
    assert_eq!(
        scalar(&mut c, "MATCH (n:Person) RETURN count(n)"),
        Value::Int(ROWS)
    );
    assert_eq!(
        scalar(
            &mut c,
            &format!("MATCH (n:Person {{id: {ROWS}}}) RETURN n.age")
        ),
        Value::Int(ROWS % 100)
    );
}

/// The batch pass produces the per-row path's results: every row's
/// writes land with its own bindings, in input order, for both the
/// scope-clause and the naked form.
#[test]
fn batch_pass_matches_per_row_results() {
    let mut c = connection();
    c.query(
        "UNWIND [1, 2, 3] AS id \
         CALL (id) { CREATE (:B {i: id, doubled: id * 2}) } \
         IN TRANSACTIONS OF 2 ROWS",
    )
    .unwrap();
    assert_eq!(
        scalar(&mut c, "MATCH (n:B) RETURN count(DISTINCT n.doubled)"),
        Value::Int(3)
    );
    assert_eq!(
        c.query("MATCH (n:B) RETURN n.i AS i ORDER BY i")
            .unwrap()
            .rows,
        vec![
            vec![Value::Int(1)],
            vec![Value::Int(2)],
            vec![Value::Int(3)]
        ]
    );
    // The naked form: a unit body runs per outer row (its seed is the
    // whole outer row), batched the same — two more creates.
    c.query("UNWIND [4, 5] AS x CALL { CREATE (:B {i: 99}) } IN TRANSACTIONS OF 1 ROW")
        .unwrap();
    assert_eq!(scalar(&mut c, "MATCH (n:B) RETURN count(n)"), Value::Int(5));
    assert_eq!(
        scalar(&mut c, "MATCH (n:B {i: 99}) RETURN count(n)"),
        Value::Int(2)
    );
}

/// A read-after-write body runs per row (ADR-0748): the batch pass
/// would let row 1's `MATCH` see row 2's `CREATE` — pipeline order over
/// the batch — where Neo4j's nested loop gives each execution only the
/// earlier executions' writes. With `OF 2 ROWS` both creates land (the
/// positive anchor) and no `hi` is set: row 1's `MATCH (v: 2)` finds
/// nothing, because row 2 has not run yet. The batch-as-a-unit answer
/// this test pinned before ADR-0748 (`hi` set) was the recorded
/// divergence this change removes.
#[test]
fn read_after_write_body_interleaves_per_row() {
    let mut c = connection();
    c.query(
        "UNWIND [1, 2] AS id \
         CALL (id) { CREATE (:R {v: id}) MATCH (x:R {v: id + 1}) SET x.hi = true } \
         IN TRANSACTIONS OF 2 ROWS",
    )
    .unwrap();
    assert_eq!(
        scalar(&mut c, "MATCH (n:R) RETURN count(n)"),
        Value::Int(2),
        "both rows' creates land"
    );
    assert_eq!(
        scalar(&mut c, "MATCH (n:R) WHERE n.hi IS NOT NULL RETURN count(n)"),
        Value::Int(0),
        "row 1's MATCH never sees row 2's create: per-row, earlier writes only"
    );
}

/// Subquery executions observe the writes of the previous executions
/// of their batch (ADR-0748, Neo4j parity): each execution's `MATCH`
/// sees every node the earlier executions created — over a one-node
/// graph, 1 then 2 then 4 B nodes — where the batch pass's pipeline
/// order let every `MATCH` see only the pre-batch graph (3 B nodes, the
/// pre-ADR-0748 answer). The `IN CONCURRENT TRANSACTIONS` spelling is
/// validated and adapted to sequential batching, and answers the same.
#[test]
fn executions_observe_previous_executions_writes() {
    let spellings: &[(&str, &str)] = &[
        ("IN TRANSACTIONS", "the default spelling"),
        (
            "IN CONCURRENT TRANSACTIONS",
            "the CONCURRENT spelling, adapted to sequential batching",
        ),
    ];
    for (spelling, note) in spellings {
        let mut c = connection();
        c.query("CREATE (:A)").unwrap();
        c.query(&format!(
            "UNWIND [1, 2, 3] AS i \
             CALL () {{ MATCH (n) CREATE (:B) }} \
             {spelling}"
        ))
        .unwrap();
        assert_eq!(
            scalar(&mut c, "MATCH (n:B) RETURN count(n)"),
            Value::Int(7),
            "execution j matches every node the earlier executions created: \
             1 + 2 + 4 ({note})"
        );
    }
}

/// The followed-by-match variant (ADR-0748, Neo4j parity): reads after
/// the call observe the writes of all executions — every driving row's
/// trailing `MATCH` counts the one `A` plus the seven `B` nodes — while
/// the executions themselves observe only the earlier ones' writes.
#[test]
fn executions_observe_previous_executions_writes_followed_by_match() {
    let mut c = connection();
    c.query("CREATE (:A)").unwrap();
    let rows = c
        .query(
            "UNWIND [1, 2, 3] AS i \
             CALL () { MATCH (n) CREATE (:B) } \
             IN TRANSACTIONS \
             MATCH (n) \
             RETURN i, count(n) AS nc",
        )
        .unwrap()
        .rows;
    assert_eq!(
        rows,
        vec![
            vec![Value::Int(1), Value::Int(8)],
            vec![Value::Int(2), Value::Int(8)],
            vec![Value::Int(3), Value::Int(8)],
        ],
        "each row's trailing MATCH sees all 8 nodes: 1 A + 7 B"
    );
}

/// A `MERGE` whose pattern observes an earlier write clause runs per
/// row (ADR-0748's position rule): over two rows in one batch, row 1's
/// `MERGE (v: 2)` must NOT see row 2's `CREATE` — Neo4j's nested loop
/// has row 2 not run yet — so it creates its own `v: 2` and the answer
/// is four nodes, where the batch pass's pipeline order (every CREATE
/// before any MERGE) matched row 1's MERGE against row 2's CREATE and
/// answered three.
#[test]
fn a_merge_after_an_earlier_write_clause_interleaves_per_row() {
    let mut c = connection();
    c.query(
        "UNWIND [1, 2] AS id \
         CALL (id) { CREATE (:Y {v: id}) MERGE (m:Y {v: id + 1}) } \
         IN TRANSACTIONS OF 2 ROWS",
    )
    .unwrap();
    assert_eq!(
        c.query("MATCH (n:Y) RETURN n.v AS v ORDER BY v")
            .unwrap()
            .rows,
        vec![
            vec![Value::Int(1)],
            vec![Value::Int(2)],
            vec![Value::Int(2)],
            vec![Value::Int(3)],
        ],
        "row 1's MERGE creates its own v: 2 before row 2 runs"
    );
}

/// A `WITH`-carrying body keeps the per-row path (the importing-scope
/// re-attach is per-row by construction, ADR-0669), and with it the
/// per-row interleaving: row `j`'s `MATCH` sees only rows `< j`'s
/// writes — no `hi` anywhere. The creates land first (the positive
/// anchor, the twin of
/// `read_after_write_body_evaluates_the_batch_as_a_unit`), so the
/// missing `hi` reads as per-row semantics held, not as the body doing
/// nothing.
#[test]
fn with_body_keeps_per_row_semantics() {
    let mut c = connection();
    c.query(
        "UNWIND [1, 2] AS id \
         CALL (id) { WITH id CREATE (:R2 {v: id}) MATCH (x:R2 {v: id + 1}) SET x.hi = true } \
         IN TRANSACTIONS OF 2 ROWS",
    )
    .unwrap();
    assert_eq!(
        scalar(&mut c, "MATCH (n:R2) RETURN count(n)"),
        Value::Int(2),
        "both rows' creates land"
    );
    assert_eq!(
        scalar(
            &mut c,
            "MATCH (n:R2) WHERE n.hi IS NOT NULL RETURN count(n)"
        ),
        Value::Int(0),
        "the per-row path never lets a row's MATCH see a later row's create"
    );
}

/// Per-batch rollback and `REPORT STATUS` work on the batch pass: a
/// uniqueness violation inside one multi-row batch rolls the whole batch
/// back and reports it, the next batch still commits.
#[test]
fn batch_pass_rolls_back_a_failed_batch_and_reports_status() {
    let mut c = connection();
    c.query("CREATE CONSTRAINT s_i FOR (n:S) REQUIRE n.i IS UNIQUE")
        .unwrap();
    let rows = c
        .query(
            "UNWIND [1, 1, 3] AS id \
             CALL (id) { CREATE (:S {i: id}) } \
             IN TRANSACTIONS OF 2 ROWS ON ERROR CONTINUE REPORT STATUS AS s \
             RETURN id, s.committed AS committed",
        )
        .unwrap()
        .rows;
    assert_eq!(
        rows,
        vec![
            vec![Value::Int(1), Value::Bool(false)],
            vec![Value::Int(1), Value::Bool(false)],
            vec![Value::Int(3), Value::Bool(true)],
        ],
        "the duplicate pair fails as one batch, the singleton commits"
    );
    assert_eq!(
        scalar(&mut c, "MATCH (n:S) RETURN count(n)"),
        Value::Int(1),
        "the failed batch's first create is rolled back with it"
    );
}

/// A graph-reading expression inside a write clause runs per row
/// (ADR-0748): the pattern comprehension in row 1's `SET` counts only
/// the self-loops the earlier executions created — 1, then 2 — where
/// the batch pass let both rows see the whole batch (the pre-ADR-0748
/// pin answered `[2, 2]`, the recorded divergence this change removes).
/// The creates land first (the positive anchor), so `[1, 2]` reads as
/// per-row semantics held, not as the body doing nothing.
#[test]
fn scope_bearing_expression_body_interleaves_per_row() {
    let mut c = connection();
    c.query(
        "UNWIND [1, 2] AS id \
         CALL (id) { CREATE (n:PE {v: id})-[:SELF]->(n) SET n.peers = size([(x:PE)-[:SELF]->(y:PE) | y]) } \
         IN TRANSACTIONS OF 2 ROWS",
    )
    .unwrap();
    assert_eq!(
        c.query("MATCH (n:PE) RETURN n.peers AS p ORDER BY p")
            .unwrap()
            .rows,
        vec![vec![Value::Int(1)], vec![Value::Int(2)]]
    );
}

/// The strategy-detail assertion both admission tests share: each
/// case's `EXPLAIN` carries `marker` on its `CallSubquery` node, so a
/// body shape's strategy is pinned by a table row, never a copied loop.
fn assert_call_strategy(cases: &[(&str, &str)], marker: &str) {
    let mut c = connection();
    for (query, note) in cases {
        let result = c
            .query(&format!("EXPLAIN {query} IN TRANSACTIONS OF 3 ROWS"))
            .unwrap();
        let node = find_node(plan(&result), "CallSubquery").expect("the batched call");
        assert!(node.details.contains(marker), "{note}: {node:?}");
    }
}

/// ADR-0748's admission as the plan-time strategy the `CallSubquery`
/// detail names: write-only bodies — the bulk create, the lone
/// `MERGE` upsert (its pattern read and its create write share one
/// clause slot: coincident, the operator matching per row), the
/// scope-clause bulk delete (whose `MATCH` is the outer statement's,
/// outside the body) — keep the batch pass and its one-pass-per-batch
/// cost.
#[test]
fn same_slot_bodies_keep_the_batch_pass() {
    assert_call_strategy(
        &[
            (
                "UNWIND range(1, 10) AS id CALL (id) { CREATE (:E {i: id}) }",
                "the bulk create",
            ),
            (
                "UNWIND range(1, 10) AS id \
                 CALL (id) { MERGE (n:U {id: id}) ON CREATE SET n.c = true }",
                "the MERGE upsert",
            ),
            (
                "MATCH (n:X) CALL (n) { DETACH DELETE n }",
                "the scope-clause bulk delete",
            ),
        ],
        "batch pass",
    );
}

/// ADR-0748's narrowing as the strategy detail names it: a body whose
/// graph reads and writes sit at different clause slots — a read
/// before or after a write, a `MERGE` whose pattern observes an
/// earlier write clause — any body pairing a graph-reading expression
/// with a write (never coincident: the batch evaluates a clause's
/// expressions for every row before its writes land, even in the
/// expression's own clause), and any body carrying a procedure call,
/// opaque to the IR-level read classifier, runs per row.
#[test]
fn mixed_and_procedure_bodies_run_per_row() {
    assert_call_strategy(
        &[
            (
                "UNWIND range(1, 10) AS id CALL () { MATCH (n) CREATE (:B) }",
                "a read before the write",
            ),
            (
                "UNWIND range(1, 10) AS id \
                 CALL (id) { CREATE (:R {v: id}) MATCH (x:R {v: id + 1}) SET x.hi = true }",
                "a read after the write",
            ),
            (
                "UNWIND range(1, 10) AS id \
                 CALL (id) { CREATE (:Y {v: id}) MERGE (m:Y {v: id + 1}) }",
                "a MERGE whose pattern observes an earlier write clause",
            ),
            (
                "UNWIND range(1, 10) AS id \
                 CALL (id) { CREATE (n:PE {v: id})-[:SELF]->(n) SET n.peers = size([(x:PE)-[:SELF]->(y:PE) | y]) }",
                "a graph-reading expression in a write clause beside another write",
            ),
            (
                "MATCH (n:PE) CALL (n) { SET n.peers = size([(x:PE)-[:SELF]->(y:PE) | y]) }",
                "a graph-reading expression in its own write clause",
            ),
            (
                "UNWIND range(1, 10) AS id \
                 CALL (id) { MATCH (u:U {id: id}) MERGE (m:M)-[:R]->(u) }",
                "a read clause before a MERGE",
            ),
            (
                "UNWIND range(1, 10) AS id CALL (id) { CALL db.awaitIndexes() }",
                "a procedure call, alone",
            ),
        ],
        "per-row",
    );
}

/// A graph-reading expression inside a write clause is never
/// coincident with it (ADR-0748): the batch crossing evaluates the
/// clause's expressions for every row of the batch before its writes
/// land, so on the pass both rows' comprehensions see an empty graph
/// and answer `[0, 0]`, where Neo4j's nested loop gives row 2 row 1's
/// self-loop — `[0, 1]` (the measured record of the same-slot
/// expression case, found by review).
#[test]
fn an_expression_read_in_its_own_write_clause_interleaves_per_row() {
    let mut c = connection();
    c.query(
        "UNWIND [1, 2] AS id \
         CALL (id) { CREATE (n:PE {v: id, peers: size([(x:PE)-[:SELF]->(y:PE) | y])})-[:SELF]->(n) } \
         IN TRANSACTIONS OF 2 ROWS",
    )
    .unwrap();
    assert_eq!(
        c.query("MATCH (n:PE) RETURN n.peers AS p ORDER BY p")
            .unwrap()
            .rows,
        vec![vec![Value::Int(0)], vec![Value::Int(1)]],
        "row 2's comprehension sees row 1's self-loop"
    );
}

/// ADR-0669 + the Neo4j-aligned details (probed against a local Neo4j
/// 2026.10.1): EXPLAIN carries the batch fact, the failure policy and
/// the execution strategy on the `CallSubquery` operator — all
/// plan-time, so they show before any row runs, and the strategy names
/// which path the executor will take.
#[test]
fn explain_carries_the_batch_facts_and_the_strategy() {
    let mut c = connection();
    let result = c
        .query(
            "EXPLAIN UNWIND range(1, 10) AS id \
             CALL (id) { CREATE (:E {i: id}) } \
             IN TRANSACTIONS OF 3 ROWS",
        )
        .unwrap();
    let node = find_node(plan(&result), "CallSubquery").expect("the batched call");
    assert!(
        node.details.contains("IN TRANSACTIONS OF 3 ROWS"),
        "{node:?}"
    );
    assert!(node.details.contains("ON ERROR FAIL"), "{node:?}");
    assert!(node.details.contains("batch pass"), "{node:?}");

    let result = c
        .query(
            "EXPLAIN UNWIND range(1, 10) AS id \
             CALL (id) { WITH id CREATE (:E {i: id}) } \
             IN TRANSACTIONS OF 3 ROWS ON ERROR CONTINUE",
        )
        .unwrap();
    let node = find_node(plan(&result), "CallSubquery").expect("the batched call");
    assert!(node.details.contains("ON ERROR CONTINUE"), "{node:?}");
    assert!(node.details.contains("per-row"), "{node:?}");
}
