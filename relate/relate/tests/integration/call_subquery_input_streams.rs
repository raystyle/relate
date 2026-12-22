//! REL8-1374 (ADR-0555): a parked `CALL { … }` pulls its outer rows from
//! the upstream stream instead of draining them first, so a long upstream
//! expansion is never held. The 900k-row answers below fit a 16 MiB
//! workspace only when the outer input is never collected; the same
//! statements refused under it before the feed took the stream.

use crate::common;

use relate::Value;

/// Impossible for the 900k-row input (~200 B/row held), generous for the
/// folded answer.
const BUDGET: u64 = 16 << 20;

fn sum_of_doubles(n: i64) -> i64 {
    n * (n + 1)
}

/// The scoped form `CALL (i) { … }`: the shared-execution fast path runs
/// the body once over the first outer row; every later row only merges.
#[test]
fn a_scoped_call_streams_its_outer_input_whatever_the_count() {
    let mut c = common::fixtures::workspace_capped(BUDGET);
    let n = 900_000;
    let rows = common::rows::run(
        &mut c,
        &format!("UNWIND range(1, {n}) AS i CALL (i) {{ RETURN i * 2 AS x }} RETURN sum(x) AS s"),
    );
    assert_eq!(
        common::rows::first_column(&rows),
        vec![Value::Int(sum_of_doubles(n))]
    );
}

/// The naked form `CALL { WITH i … }`: the per-row path, same bound.
#[test]
fn a_naked_call_streams_its_outer_input_whatever_the_count() {
    let mut c = common::fixtures::workspace_capped(BUDGET);
    let n = 900_000;
    let rows = common::rows::run(
        &mut c,
        &format!(
            "UNWIND range(1, {n}) AS i CALL {{ WITH i RETURN i * 2 AS x }} RETURN sum(x) AS s"
        ),
    );
    assert_eq!(
        common::rows::first_column(&rows),
        vec![Value::Int(sum_of_doubles(n))]
    );
}

/// A writing body never parks: it keeps the drained input, so its writes
/// cannot interleave with a still-running upstream read.
#[test]
fn a_writing_body_still_drains_its_input_before_running() {
    let mut c = common::fixtures::connection();
    common::rows::run(&mut c, "UNWIND range(1, 5) AS i CREATE (:S {v: i})");
    let rows = common::rows::run(
        &mut c,
        "MATCH (s:S) CALL (s) { CREATE (:T {v: s.v}) } RETURN count(*) AS c",
    );
    assert_eq!(common::rows::first_column(&rows), vec![Value::Int(5)]);
    let rows = common::rows::run(&mut c, "MATCH (t:T) RETURN count(t) AS c");
    assert_eq!(common::rows::first_column(&rows), vec![Value::Int(5)]);
}

/// An empty outer input and an `OPTIONAL CALL` over a streamed input keep
/// their answers: no rows, and one null-padded row per empty body.
#[test]
fn empty_and_optional_calls_keep_their_answers_over_a_streamed_input() {
    let mut c = common::fixtures::connection();
    let rows = common::rows::run(
        &mut c,
        "UNWIND [] AS i CALL (i) { RETURN i AS x } RETURN count(x) AS c",
    );
    assert_eq!(common::rows::first_column(&rows), vec![Value::Int(0)]);
    let res = common::rows::run(
        &mut c,
        "UNWIND range(1, 4) AS i OPTIONAL CALL (i) { MATCH (n:Nope) RETURN n } \
         RETURN count(*) AS c, count(n) AS n",
    );
    let row = &res.rows[0];
    assert_eq!(row[0], Value::Int(4), "one null-padded row per outer row");
    assert_eq!(row[1], Value::Int(0), "the pad carries no `n`");
}

/// PROFILE names the same facts over a streamed input: the `CALL` clause
/// reports the 15 rows its body produced for 5 outer rows, and the
/// generator upstream reports the 5 it generated, even though the `CALL`
/// pulled them one at a time instead of draining them.
#[test]
fn profile_reports_both_clauses_over_a_streamed_input() {
    let mut c = common::fixtures::connection();
    let res = common::rows::run(
        &mut c,
        "PROFILE UNWIND range(1, 5) AS i \
         CALL (i) { UNWIND range(1, 3) AS j RETURN j AS v } \
         RETURN count(v) AS c",
    );
    assert_eq!(common::rows::first_column(&res), vec![Value::Int(15)]);
    let tree = common::plan::plan(&res);
    let rows_of = |operator: &str| {
        let node = common::plan::find_executed_node(tree, operator)
            .unwrap_or_else(|| panic!("a {operator} node in {tree:?}"));
        common::plan::metrics(node)
            .unwrap_or_else(|| panic!("{operator} carries metrics"))
            .rows
    };
    assert_eq!(rows_of("CallSubquery"), Some(15));
    assert_eq!(rows_of("Unwind"), Some(5));
}

/// ADR-0859: pending upstream work that does not conflict with the `CALL`
/// (the body reads `:B`, the lazy `CREATE` writes `:A`) keeps running as
/// the product is pulled, and the product's stream carries it: the later
/// `MATCH (:A)` conflicts with it, so the stream is drained first and the
/// read sees every created node, not the ones pulled so far. (The answer
/// guards the contract; the handoff itself is the dispatcher's.)
#[test]
fn the_product_inherits_the_upstream_pending_writes() {
    let mut c = common::fixtures::connection();
    let rows = common::rows::run(
        &mut c,
        "UNWIND range(1, 300) AS i CREATE (:A {v: i}) WITH i \
         CALL (i) { MATCH (b:B) RETURN count(b) AS nb } \
         WITH i, nb MATCH (a:A) RETURN count(a) AS c",
    );
    // Every one of the 300 rows matches all 300 created nodes.
    assert_eq!(common::rows::first_column(&rows), vec![Value::Int(90_000)]);
}

/// A consumer that stops early stops the upstream too: the generator below
/// reports the rows it produced (one batch of the 100k), never an
/// unreported clause or the whole expansion.
#[test]
fn an_early_stop_reaches_the_upstream_generator() {
    let mut c = common::fixtures::connection();
    let res = common::rows::run(
        &mut c,
        "PROFILE UNWIND range(1, 100000) AS i CALL (i) { RETURN i AS x } \
         WITH x LIMIT 3 RETURN count(x) AS c",
    );
    assert_eq!(common::rows::first_column(&res), vec![Value::Int(3)]);
    let tree = common::plan::plan(&res);
    let unwind = common::plan::find_executed_node(tree, "Unwind").expect("an Unwind node");
    let rows = common::plan::metrics(unwind).expect("metrics").rows;
    assert!(
        rows.is_some_and(|rows| (3..5_000).contains(&rows)),
        "the upstream reports only what it generated before the stop: {rows:?}"
    );
}
