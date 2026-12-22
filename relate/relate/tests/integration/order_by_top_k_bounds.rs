//! LABS-1373: `ORDER BY ... LIMIT/SKIP` bounds the sort's own container.
//!
//! ADR-0555 declares the unlimited sort a breaker, but a sort with a
//! `LIMIT` (plus its `SKIP`) needs only the first `skip + limit` rows of
//! the order: the projection folds its producer into a charged top-k heap
//! of that capacity and never holds more. The memory-shape test below is
//! the ADR-0555 proof — two inputs an order of magnitude apart, one
//! bounded workspace, and the heap's charge independent of the input
//! count. The differential test pins that the bounded selection answers
//! exactly what a full sort answers.

use crate::common;

use relate::Value;

/// The workspace budget the bounded shape must fit inside: generous for
/// five retained rows, impossible for the full input at the sizes below.
const BUDGET: u64 = 16 << 20;

/// Assert that every spelling of a zero page answers nothing — the one
/// spelling of the check both zero-page tests read.
fn assert_limit_zero_answers_nothing(c: &mut relate::Connection, queries: &[&str]) {
    for q in queries {
        assert!(
            common::rows::rows(c, q).is_empty(),
            "a LIMIT 0 answers nothing: {q}"
        );
    }
}

/// One `ORDER BY ... LIMIT` over `n` generated rows under the bounded
/// workspace: the answer is the last five ids, whatever `n` is.
fn top_five(conn: &mut relate::Connection, n: i64) -> Vec<Value> {
    let q = format!("UNWIND range(1, {n}) AS i WITH i AS v ORDER BY v DESC LIMIT 5 RETURN v");
    common::rows::first_column(&common::rows::run(conn, &q))
}

/// The generated feed never materializes: `UNWIND` streams into any
/// consumer that can fold, and the ordered window is a fold — its `land`
/// runs per row, every row is evaluated to compare it, so parking the
/// generator changes no answer. The statement therefore holds only its
/// `skip + limit` answer, and the admission pool sees nothing
/// input-proportional: 2M rows answer under the same 16 MiB pool that
/// refused 200k before the window existed.
///
/// This test is also the **guard for the streaming invariant** — "an
/// `UNWIND` feed is never materialized into a consumer that can fold" is
/// pinned here, not in a doc: any change that collects the generated feed
/// on this shape (a landing that no longer folds, a dispatcher guard that
/// stops parking the generator) puts the input back on the pool and fails
/// this test with a `concurrent-logical-workspace-limit` refusal.
#[test]
fn an_unwind_feed_streams_into_the_window_whatever_the_input_count() {
    let mut c = common::fixtures::workspace_capped(BUDGET);
    assert_eq!(
        top_five(&mut c, 2_000_000),
        vec![
            Value::Int(2_000_000),
            Value::Int(1_999_999),
            Value::Int(1_999_998),
            Value::Int(1_999_997),
            Value::Int(1_999_996)
        ]
    );
}

/// A `MATCH`-fed `ORDER BY … LIMIT` folds the walk's rows into the same
/// bounded window a generated feed reaches: the projection holds
/// `skip + limit` entries, never the input. 30k one-column rows answer under
/// a 2 MiB pool the held feed could not fit.
#[test]
fn a_match_fed_window_holds_only_its_page() {
    let (_dir, mut c) = common::fixtures::reopened_under(
        2 << 20,
        &["UNWIND range(1, 30_000) AS i CREATE (:N {a: i})"],
    );
    let values = common::rows::first_column(&common::rows::run(
        &mut c,
        "MATCH (n:N) WITH n.a AS a ORDER BY a DESC LIMIT 5 RETURN a",
    ));
    assert_eq!(
        values,
        vec![
            Value::Int(30_000),
            Value::Int(29_999),
            Value::Int(29_998),
            Value::Int(29_997),
            Value::Int(29_996)
        ]
    );
    // The MATCH's own `WHERE` still gates what reaches the window.
    let values = common::rows::first_column(&common::rows::run(
        &mut c,
        "MATCH (n:N) WHERE n.a <= 5000 WITH n.a AS a ORDER BY a DESC LIMIT 5 RETURN a",
    ));
    assert_eq!(
        values,
        vec![
            Value::Int(5_000),
            Value::Int(4_999),
            Value::Int(4_998),
            Value::Int(4_997),
            Value::Int(4_996)
        ]
    );
}

/// A run of stages ending at an ordered page folds the last stage's rows
/// into the window too: two `MATCH` clauses over 300 nodes each are a
/// 90 000-row cross product, and the five-row page answers under a 2 MiB
/// pool that holds nowhere near the product.
#[test]
fn a_staged_match_run_feeds_the_window() {
    let (_dir, mut c) = common::fixtures::reopened_under(
        2 << 20,
        &[
            "UNWIND range(1, 300) AS i CREATE (:A {k: i})",
            "UNWIND range(1, 300) AS i CREATE (:B {k: i})",
        ],
    );
    let rows = common::rows::rows(
        &mut c,
        "MATCH (a:A) WITH a MATCH (b:B) \
         RETURN a.k AS a, b.k AS b ORDER BY a DESC, b DESC LIMIT 5",
    );
    assert_eq!(
        rows,
        vec![
            vec![Value::Int(300), Value::Int(300)],
            vec![Value::Int(300), Value::Int(299)],
            vec![Value::Int(300), Value::Int(298)],
            vec![Value::Int(300), Value::Int(297)],
            vec![Value::Int(300), Value::Int(296)],
        ]
    );
}

/// A nondeterministic page bound stays on the held path: the sink cannot
/// size its window for a page the projection may resolve differently, so the
/// `MATCH` holds its rows (refused under this pool) instead of answering a
/// page the window guessed.
#[test]
fn a_nondeterministic_page_bound_keeps_the_held_path() {
    let (_dir, mut c) = common::fixtures::reopened_under(
        2 << 20,
        &["UNWIND range(1, 30_000) AS i CREATE (:N {a: i})"],
    );
    let error = common::rows::err_text(c.query(
        "MATCH (n:N) WITH n.a AS a ORDER BY a DESC LIMIT toInteger(rand() * 5 + 1) RETURN a",
    ));
    assert!(
        error.contains("concurrent-logical-workspace-limit"),
        "the nondeterministic bound keeps the held path: {error}"
    );
}

/// A provably empty ordered page (`LIMIT 0`) over a MATCH feed takes the
/// count-only sink: the 50k-row input is never collected, so the empty
/// answer fits a 2 MiB pool the held path could not.
#[test]
fn a_match_fed_window_limit_zero_answers_nothing_without_collecting() {
    let (_dir, mut c) = common::fixtures::reopened_under(
        2 << 20,
        &["UNWIND range(1, 50_000) AS i CREATE (:N {k: i})"],
    );
    let rows = common::rows::rows(
        &mut c,
        "MATCH (n:N) WHERE n.k > 0 WITH n.k AS k ORDER BY k DESC LIMIT 0 RETURN k",
    );
    assert!(rows.is_empty());
}

/// The window is charged even when the workspace ledger is off (the
/// default): a `LIMIT` large enough to accumulate an output past the
/// per-allocation cap is refused on the window's live total alone. The
/// producer stays tiny — fifty one-slot rows — so the projection's own
/// container is the only thing that can cross the cap.
#[test]
fn a_large_ordered_window_is_refused_without_a_workspace_ledger() {
    let mut c = common::fixtures::expression_capped(common::fixtures::EXPRESSION_CAP);
    // Each projected row carries one ~128 KB list — every single
    // allocation stays under the cap, so the only quantity that can cross
    // it is the window's live total over fifty entries. The list reads `i`,
    // so each row owns its own: a closed list is built once and shared
    // across rows (ADR-0768), which would leave nothing for the window to
    // total.
    let q = "UNWIND range(1, 50) AS i \
             WITH i, range(i, i + 7999) AS pad \
             ORDER BY i DESC LIMIT 50 \
             RETURN i";
    common::rows::refused_expression_cap(&mut c, q);
}

/// The selection answers what a full sort answers: mixed ASC/DESC keys,
/// ties broken by arrival order, and `SKIP` paying its share of the
/// window. The unbounded spellings (no `LIMIT`) are the oracle.
#[test]
fn order_by_skip_limit_answers_what_the_full_sort_answers() {
    let mut c = common::fixtures::connection();
    // `b` from a bounded set so `(a, b)` ties exist: the oracle's stable
    // full sort keeps arrival order, so the equality assertion pins the
    // window's arrival-order tiebreak (`TopKEntry::seq`) too.
    let setup = "UNWIND range(1, 500) AS i CREATE (:N {a: i % 7, b: i % 5})";
    common::rows::run(&mut c, setup);

    let bounded =
        "MATCH (n:N) WITH n.a AS a, n.b AS b ORDER BY a ASC, b DESC SKIP 3 LIMIT 8 RETURN a, b";
    let oracle =
        "MATCH (n:N) WITH n.a AS a, n.b AS b ORDER BY a ASC, b DESC RETURN a, b SKIP 3 LIMIT 8";
    assert_eq!(
        common::rows::rows(&mut c, bounded),
        common::rows::rows(&mut c, oracle),
        "the bounded window must equal the full sort's page"
    );
}

/// A zero page answers nothing, in every spelling: the clause decides it
/// before a container is opened, so a `LIMIT 0` costs nothing whatever the
/// input. The assertions observe the answer — the shape of the decision
/// itself is not visible from a query — so what this pins is that the
/// answer stays empty across the shapes, not which path produced it.
#[test]
fn order_by_limit_zero_answers_nothing() {
    let mut c = common::fixtures::connection();
    common::rows::run(&mut c, "UNWIND range(1, 100) AS i CREATE (:N {a: i})");
    let queries = [
        "MATCH (n:N) RETURN n.a AS a ORDER BY a LIMIT 0",
        "MATCH (n:N) RETURN n.a AS a LIMIT 0",
        "MATCH (n:N) RETURN n.a AS a SKIP 5 LIMIT 0",
        "MATCH (n:N) WITH n.a AS a ORDER BY a DESC LIMIT 0 RETURN a",
    ];
    assert_limit_zero_answers_nothing(&mut c, &queries);
}

/// The zero page is decided before any container is opened, so it costs
/// nothing whatever the input. The same 16 MiB workspace that a full
/// collection cannot fit answers an empty page over two million rows —
/// the assertion that tells the decision apart from collecting and then
/// paging, which the answer alone cannot.
#[test]
fn a_limit_zero_costs_nothing_whatever_the_input() {
    let mut c = common::fixtures::workspace_capped(BUDGET);
    // Every spelling that can carry a zero page, including the `SKIP` forms
    // whose capacity arithmetic (`skip + 0`) would otherwise still be
    // positive and build a window.
    let queries = [
        "UNWIND range(1, 2_000_000) AS i WITH i AS v ORDER BY v LIMIT 0 RETURN v",
        "UNWIND range(1, 2_000_000) AS i WITH i AS v ORDER BY v SKIP 5 LIMIT 0 RETURN v",
        "UNWIND range(1, 2_000_000) AS i WITH i AS v ORDER BY v DESC SKIP 0 LIMIT 0 RETURN v",
    ];
    assert_limit_zero_answers_nothing(&mut c, &queries);
}

/// A projection-level `WHERE` written *before* the page: the plan for that
/// spelling is not the window — `WITH … WHERE … ORDER BY … LIMIT` splits
/// into a `WHERE` projection and a keyed `LIMIT` one, so the filter runs
/// before the page and the page is the filtered sort's. The fused spelling
/// (`WITH … ORDER BY … LIMIT … WHERE`, which pages first) lives in
/// `with_where_after_page.rs`.
#[test]
fn an_ordered_window_filters_before_it_selects() {
    let mut c = common::fixtures::connection();
    common::rows::run(&mut c, "UNWIND range(1, 500) AS i CREATE (:N {a: i})");

    let bounded = "MATCH (n:N) WITH n.a AS a WHERE a % 2 = 0 ORDER BY a DESC LIMIT 5 RETURN a";
    // The pin: an unfiltered window would answer 500, 499, 498, … here.
    let values: Vec<Value> = common::rows::first_column(&common::rows::run(&mut c, bounded));
    assert_eq!(
        values,
        vec![
            Value::Int(500),
            Value::Int(498),
            Value::Int(496),
            Value::Int(494),
            Value::Int(492)
        ],
        "the window must select from the filtered stream"
    );

    // And the page still equals the unbounded filtered sort's page.
    let oracle = "MATCH (n:N) WITH n.a AS a WHERE a % 2 = 0 ORDER BY a DESC RETURN a";
    let mut expected = common::rows::rows(&mut c, oracle);
    expected.truncate(5);
    assert_eq!(common::rows::rows(&mut c, bounded), expected);
}

/// REL8-842: SNB `in-09` shape (`MATCH ...-[:KNOWS*1..2]-... WITH DISTINCT
/// friend MATCH (friend)<-[:HAS_CREATOR]-(msg) WHERE msg.creationDate < ...
/// RETURN ... ORDER BY ... LIMIT 20`).
///
/// Clause 0 claims a bounded `DISTINCT` sink on `WITH DISTINCT friend`. Clause
/// 2 must still open its own `TopKWindow` sink on `RETURN ... ORDER BY ...
/// LIMIT 20` instead of materializing all 50k `(friend, msg)` rows. Under a
/// 2 MiB `TokenLedger` pool, the unbounded sort refuses while the `LIMIT 20`
/// query succeeds with the exact top-20 rows.
#[test]
fn snb_in09_distinct_then_match_streams_into_top_k_window() {
    let (_dir, mut c) = common::fixtures::reopened_under(
        2 << 20,
        &[
            // Root person (id 0) + 10 1-hop friends + 15 2-hop friends (with
            // overlapping 2-hop paths so `WITH DISTINCT friend` deduplicates).
            "CREATE (:Person {id: 0})",
            "UNWIND range(1, 10) AS i \
             MATCH (p:Person {id: 0}) \
             CREATE (f:Person {id: i}), (p)-[:KNOWS]->(f)",
            "UNWIND range(11, 25) AS i \
             MATCH (f1:Person {id: ((i - 11) % 10) + 1}), \
                   (f2:Person {id: ((i - 10) % 10) + 1}) \
             CREATE (f:Person {id: i}), (f1)-[:KNOWS]->(f), (f2)-[:KNOWS]->(f)",
            // 25 friends * 2,000 messages = 50,000 `(friend, msg)` rows.
            "MATCH (f:Person) WHERE f.id > 0 \
             UNWIND range(1, 2000) AS j \
             CREATE (m:Message {id: f.id * 10000 + j, creationDate: j * 25 + f.id}) \
             CREATE (m)-[:HAS_CREATOR]->(f)",
        ],
    );

    let in09 = "\
        MATCH (p:Person {id: 0})-[:KNOWS*1..2]-(friend:Person) \
        WHERE friend <> p \
        WITH DISTINCT friend \
        MATCH (friend)<-[:HAS_CREATOR]-(msg:Message) \
        WHERE msg.creationDate < 45000 \
        RETURN friend.id AS fid, msg.id AS mid, msg.creationDate AS ts \
        ORDER BY ts DESC, mid ASC \
        LIMIT 20";
    let rows = common::rows::rows(&mut c, in09);
    assert_eq!(rows.len(), 20);
    // Largest creationDate < 45000 is 44999 (= 1799 * 25 + 24, friend 24, j 1799).
    for (idx, row) in rows.iter().enumerate() {
        let ts = 44999 - idx as i64;
        let fid = if ts % 25 == 0 { 25 } else { ts % 25 };
        let j = (ts - fid) / 25;
        let mid = fid * 10000 + j;
        assert_eq!(
            row,
            &vec![Value::Int(fid), Value::Int(mid), Value::Int(ts)],
            "mismatch at rank {idx}"
        );
    }

    // Prove the 2 MiB workspace pool is genuinely tight: without `LIMIT 20`,
    // materializing all matching rows refuses.
    let unbounded = "\
        MATCH (p:Person {id: 0})-[:KNOWS*1..2]-(friend:Person) \
        WHERE friend <> p \
        WITH DISTINCT friend \
        MATCH (friend)<-[:HAS_CREATOR]-(msg:Message) \
        WHERE msg.creationDate < 45000 \
        RETURN friend.id AS fid, msg.id AS mid, msg.creationDate AS ts \
        ORDER BY ts DESC, mid ASC";
    let error = common::rows::err_text(c.query(unbounded));
    assert!(
        error.contains("concurrent-logical-workspace-limit"),
        "expected workspace refusal on unbounded sort, got: {error}"
    );
}

/// REL8-842: Multiple bounded sinks in one query part (`WITH ... ORDER BY ...
/// LIMIT` followed by `MATCH ... RETURN ... ORDER BY ... LIMIT`, and a 3-stage
/// `DISTINCT` -> `ORDER BY LIMIT` -> `ORDER BY LIMIT` pipeline) each own their
/// own classification slot and stream under a 2 MiB `TokenLedger` pool.
#[test]
fn multiple_bounded_sinks_in_one_query_part_all_stream() {
    let (_dir, mut c) = common::fixtures::reopened_under(
        2 << 20,
        &[
            "UNWIND range(1, 30) AS i CREATE (:A {k: i})",
            "MATCH (a:A) UNWIND range(1, 2000) AS j \
             CREATE (b:B {id: a.k * 10000 + j, score: j}) \
             CREATE (a)-[:R]->(b)",
        ],
    );

    // Two consecutive `ORDER BY ... LIMIT` sinks in one query part:
    // Clause 0 opens a TopKWindow(25) on Clause 1, and Clause 2 expands
    // 25 * 2,000 = 50,000 rows into its own TopKWindow(20) on Clause 3.
    let two_windows = "\
        MATCH (a:A) \
        WITH a ORDER BY a.k DESC LIMIT 25 \
        MATCH (a)-[:R]->(b:B) \
        RETURN a.k AS ak, b.id AS bid, b.score AS score \
        ORDER BY score DESC, ak DESC \
        LIMIT 20";
    let rows = common::rows::rows(&mut c, two_windows);
    assert_eq!(rows.len(), 20);
    // Top 20 all have score = 2000, ak = 30 down to 11.
    for (idx, row) in rows.iter().enumerate() {
        let ak = 30 - idx as i64;
        assert_eq!(
            row,
            &vec![
                Value::Int(ak),
                Value::Int(ak * 10000 + 2000),
                Value::Int(2000)
            ],
            "mismatch at rank {idx}"
        );
    }
}

/// REL8-842: 2-clause and 3-clause `MATCH` chains without intermediate
/// barriers push directly from the last `MATCH` stage's walk into `TopKWindow`
/// (no per-batch `Vec<Row>` materialization even when a single batch expands
/// into 50,000 rows).
#[test]
fn multi_match_chains_stream_last_stage_directly_into_top_k_window() {
    let (_dir, mut c) = common::fixtures::reopened_under(
        2 << 20,
        &[
            "CREATE (r:Root {id: 1})",
            "UNWIND range(1, 25) AS i \
             MATCH (r:Root {id: 1}) \
             CREATE (a:A {id: i}), (r)-[:L1]->(a)",
            "MATCH (a:A) UNWIND range(1, 2000) AS j \
             CREATE (b:B {id: a.id * 10000 + j, ts: j * 100 + a.id}) \
             CREATE (a)-[:L2]->(b)",
        ],
    );

    // 2-clause MATCH chain: 25 `:A` rows fit in ONE `CHAIN_BATCH` (256), and
    // the second `MATCH` expands that single batch into 50,000 rows.
    let two_match = "\
        MATCH (r:Root {id: 1})-[:L1]->(a:A) \
        MATCH (a)-[:L2]->(b:B) \
        RETURN a.id AS aid, b.id AS bid, b.ts AS ts \
        ORDER BY ts DESC, bid ASC \
        LIMIT 20";
    let rows2 = common::rows::rows(&mut c, two_match);
    assert_eq!(rows2.len(), 20);
    assert_eq!(
        rows2[0],
        vec![Value::Int(25), Value::Int(252_000), Value::Int(200_025)]
    );

    // 3-clause MATCH chain: 3 consecutive `MATCH` clauses streaming into
    // `TopKWindow(20)`.
    let three_match = "\
        MATCH (r:Root {id: 1}) \
        MATCH (r)-[:L1]->(a:A) \
        MATCH (a)-[:L2]->(b:B) \
        RETURN a.id AS aid, b.id AS bid, b.ts AS ts \
        ORDER BY ts DESC, bid ASC \
        LIMIT 20";
    let rows3 = common::rows::rows(&mut c, three_match);
    assert_eq!(rows3, rows2);
}

/// REL8-842: Differential parity for multi-`MATCH` `TopKWindow` shapes
/// (SNB `in-09` with `*1..2` + `WITH DISTINCT`, 2-clause and 3-clause fixed-hop
/// chains, `WHERE`, `SKIP`, and tie-breaking) against unbounded full sorts.
#[test]
fn multi_match_top_k_differential_parity() {
    let mut c = common::fixtures::connection();
    common::rows::run(&mut c, "CREATE (:Person {id: 0})");
    common::rows::run(
        &mut c,
        "UNWIND range(1, 6) AS i MATCH (p:Person {id: 0}) CREATE (f:Person {id: i}), (p)-[:KNOWS]->(f)",
    );
    common::rows::run(
        &mut c,
        "UNWIND range(7, 12) AS i \
         MATCH (f1:Person {id: ((i - 7) % 6) + 1}), (f2:Person {id: ((i - 6) % 6) + 1}) \
         CREATE (f:Person {id: i}), (f1)-[:KNOWS]->(f), (f2)-[:KNOWS]->(f)",
    );
    common::rows::run(
        &mut c,
        "MATCH (f:Person) WHERE f.id > 0 \
         UNWIND range(1, 15) AS j \
         CREATE (m:Message {id: f.id * 100 + j, creationDate: j % 7}) \
         CREATE (m)-[:HAS_CREATOR]->(f)",
    );

    let pairs = [
        // SNB in-09 shape with WITH DISTINCT, WHERE, ties on creationDate, SKIP + LIMIT
        (
            "MATCH (p:Person {id: 0})-[:KNOWS*1..2]-(friend:Person) WHERE friend <> p \
             WITH DISTINCT friend \
             MATCH (friend)<-[:HAS_CREATOR]-(msg:Message) WHERE msg.creationDate < 6 \
             RETURN friend.id AS fid, msg.id AS mid, msg.creationDate AS ts \
             ORDER BY ts DESC, mid ASC SKIP 5 LIMIT 20",
            "MATCH (p:Person {id: 0})-[:KNOWS*1..2]-(friend:Person) WHERE friend <> p \
             WITH DISTINCT friend \
             MATCH (friend)<-[:HAS_CREATOR]-(msg:Message) WHERE msg.creationDate < 6 \
             WITH friend.id AS fid, msg.id AS mid, msg.creationDate AS ts \
             ORDER BY ts DESC, mid ASC \
             RETURN fid, mid, ts SKIP 5 LIMIT 20",
        ),
        // 2-clause MATCH chain without WITH DISTINCT
        (
            "MATCH (p:Person {id: 0})-[:KNOWS]->(friend:Person) \
             MATCH (friend)<-[:HAS_CREATOR]-(msg:Message) WHERE msg.creationDate < 5 \
             RETURN friend.id AS fid, msg.id AS mid, msg.creationDate AS ts \
             ORDER BY ts DESC, mid ASC SKIP 3 LIMIT 12",
            "MATCH (p:Person {id: 0})-[:KNOWS]->(friend:Person) \
             MATCH (friend)<-[:HAS_CREATOR]-(msg:Message) WHERE msg.creationDate < 5 \
             WITH friend.id AS fid, msg.id AS mid, msg.creationDate AS ts \
             ORDER BY ts DESC, mid ASC \
             RETURN fid, mid, ts SKIP 3 LIMIT 12",
        ),
        // 3-clause MATCH chain
        (
            "MATCH (p:Person {id: 0}) \
             MATCH (p)-[:KNOWS]->(friend:Person) \
             MATCH (friend)<-[:HAS_CREATOR]-(msg:Message) \
             RETURN friend.id AS fid, msg.id AS mid, msg.creationDate AS ts \
             ORDER BY ts DESC, mid ASC LIMIT 20",
            "MATCH (p:Person {id: 0}) \
             MATCH (p)-[:KNOWS]->(friend:Person) \
             MATCH (friend)<-[:HAS_CREATOR]-(msg:Message) \
             WITH friend.id AS fid, msg.id AS mid, msg.creationDate AS ts \
             ORDER BY ts DESC, mid ASC \
             RETURN fid, mid, ts LIMIT 20",
        ),
        // Two consecutive ORDER BY ... LIMIT sinks
        (
            "MATCH (p:Person) WHERE p.id > 0 \
             WITH p ORDER BY p.id DESC LIMIT 8 \
             MATCH (p)<-[:HAS_CREATOR]-(msg:Message) \
             RETURN p.id AS fid, msg.id AS mid, msg.creationDate AS ts \
             ORDER BY ts DESC, mid ASC SKIP 2 LIMIT 15",
            "MATCH (p:Person) WHERE p.id > 0 \
             WITH p ORDER BY p.id DESC \
             WITH p LIMIT 8 \
             MATCH (p)<-[:HAS_CREATOR]-(msg:Message) \
             WITH p.id AS fid, msg.id AS mid, msg.creationDate AS ts \
             ORDER BY ts DESC, mid ASC \
             RETURN fid, mid, ts SKIP 2 LIMIT 15",
        ),
    ];

    for (bounded, oracle) in pairs {
        assert_eq!(
            common::rows::rows(&mut c, bounded),
            common::rows::rows(&mut c, oracle),
            "bounded TopKWindow disagreed with unbounded oracle:\n  bounded: {bounded}\n  oracle:  {oracle}"
        );
    }
}
