//! REL8-1374 slice 2 (ADR-0555): a parked or expanding generator clause
//! (`UNWIND`, `LOAD CSV`, a row-producing procedure `CALL`) pulls its outer
//! rows from the upstream stream instead of draining them into a vector
//! first, so a long upstream expansion is never held. The `LOAD CSV` and
//! procedure statements below fit a small workspace only when the outer
//! input is never collected (each was refused while the clause drained it);
//! the `UNWIND` statements use the 1 MiB pool the nested-expansion test
//! uses, and the executor's counting-upstream unit tests pin the laziness
//! row for row.

use crate::common;
use common::load_csv::options;

use relate::Value;

/// Impossible for the input sizes below (~200 B per held row), generous for
/// the folded answers.
const BUDGET: u64 = 8 << 20;

/// The `UNWIND` chains' rows are tiny (one or two integers, ~50 B charged),
/// so the pool that refuses a held copy is smaller.
const TINY_ROW_BUDGET: u64 = 1 << 20;

/// `UNWIND … UNWIND …`: the second clause (parked for the `RETURN`) pulls
/// from the first (expanding), never drains it.
#[test]
fn an_unwind_streams_its_outer_input_whatever_the_count() {
    let mut c = common::fixtures::workspace_capped(TINY_ROW_BUDGET);
    assert_eq!(
        common::rows::scalar(
            &mut c,
            "UNWIND range(1, 200_000) AS i UNWIND [i, i] AS j RETURN count(*) AS c"
        ),
        Value::Int(400_000)
    );
}

/// Three generators: the middle `UNWIND` is itself an expanding stream
/// between two others.
#[test]
fn a_chain_of_unwinds_streams_end_to_end() {
    let mut c = common::fixtures::workspace_capped(TINY_ROW_BUDGET);
    assert_eq!(
        common::rows::scalar(
            &mut c,
            "UNWIND range(1, 200_000) AS i UNWIND [i] AS j UNWIND [j] AS k \
             RETURN count(*) AS c"
        ),
        Value::Int(200_000)
    );
}

/// `LOAD CSV` over a generated outer input: one row per outer row.
#[test]
fn a_load_csv_streams_its_outer_input_whatever_the_count() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("one.csv"), b"a\n").unwrap();
    let db = common::env_seam::open(
        ":memory:",
        relate::OpenOptions {
            concurrent_logical_workspace_limit: Some(BUDGET),
            ..options(dir.path(), None)
        },
    );
    let mut c = db.connect().unwrap();
    assert_eq!(
        common::rows::scalar(
            &mut c,
            "UNWIND range(1, 150_000) AS i LOAD CSV FROM 'one.csv' AS r RETURN count(*) AS c"
        ),
        Value::Int(150_000)
    );
}

/// A row-producing procedure `CALL` over a generated outer input.
#[test]
fn a_procedure_call_streams_its_outer_input_whatever_the_count() {
    let mut c = common::fixtures::workspace_capped(BUDGET);
    common::rows::run(&mut c, "CREATE (:Only)");
    assert_eq!(
        common::rows::scalar(
            &mut c,
            "UNWIND range(1, 300_000) AS i CALL db.labels() YIELD label RETURN count(*) AS c"
        ),
        Value::Int(300_000)
    );
}

/// The remaining writes of a lazy upstream still land when a downstream
/// `LIMIT` stops the pull early: the stop reaches the write barrier, which
/// runs out its remaining batches (the consumer stops the rows, not the
/// writes).
#[test]
fn an_early_stop_reaches_a_lazy_upstream_write() {
    let mut c = common::fixtures::connection();
    let rows = common::rows::run(
        &mut c,
        "UNWIND range(1, 5000) AS i CREATE (:W {v: i}) WITH i \
         UNWIND [1, 2] AS j RETURN i, j LIMIT 3",
    );
    assert_eq!(rows.rows.len(), 3);
    assert_eq!(
        common::rows::scalar(&mut c, "MATCH (w:W) RETURN count(w) AS c"),
        Value::Int(5000)
    );
}

/// PROFILE reports both generators over a streamed input: the outer
/// `UNWIND` its 4 rows, the inner its 8.
#[test]
fn profile_reports_both_unwinds_over_a_streamed_input() {
    let mut c = common::fixtures::connection();
    let res = common::rows::run(
        &mut c,
        "PROFILE UNWIND range(1, 4) AS i UNWIND [1, 2] AS j RETURN count(*) AS c",
    );
    assert_eq!(common::rows::first_column(&res), vec![Value::Int(8)]);
    let tree = common::plan::plan(&res);
    let mut seen = Vec::new();
    common::plan::find_executed_nodes_where(tree, |n| n.operator == "Unwind")
        .iter()
        .for_each(|n| seen.push(common::plan::metrics(n).and_then(|m| m.rows)));
    seen.sort();
    assert_eq!(seen, vec![Some(4), Some(8)], "{tree:?}");
}
