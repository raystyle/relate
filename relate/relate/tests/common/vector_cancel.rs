//! In-flight cancellation of an exact (`vector.quantization.type: 'none'`)
//! vector scan through the public embedded API (ADR-0111, GitHub issue 1961).
//!
//! The scan scores the whole population but yields a handful of rows, so a
//! cancel can only be noticed by the poll inside the scoring loop (the
//! chunked cancellation charge); the later operators see too few rows to
//! sample the token. Each scenario builds a population, escalates it until the
//! un-cancelled control outlasts the calibration target, then cancels
//! mid-flight and asserts the typed [`Error::Cancelled`], a prompt return
//! against the control, and a reusable connection.
//!
//! Cooperative cancellation has two known residuals (a cancel landing in the
//! final chunk or after the scan returns `Ok`), so nothing here asserts
//! `Cancelled` against an uncalibrated cancel: the control proves the cancel
//! lands with most of the scan still to run. The scenarios run once under the
//! default query threads (`integration/vector_cancellation.rs`) and once
//! pinned to one thread (`tests/vector_cancel_one_thread.rs`).

use std::collections::BTreeMap;
use std::time::Instant;

use relate::Value;

use super::cancel::{
    assert_cancels_promptly_with, assert_unbounded_outlasts_floor, calibrate_unbounded,
};
use super::rows::{run, run_with_params, scalar};
use super::values::params as param_map;
use super::vector::index_ddl_on;

/// The vector shape at `dims` coordinates, with `second` as the second one:
/// at 8 dimensions the reporter's `[1.0, second, 0.2, 0.3, .. 0.7]`, wider
/// vectors repeat the 0.2..0.7 tail. All nonzero, so cosine is defined.
fn coords(dims: usize, second: &str) -> String {
    let tail = (2..dims).map(|d| format!("{:.1}", 0.2 + 0.1 * ((d - 2) % 6) as f64));
    let all: Vec<String> = ["1.0".to_string(), second.to_string()]
        .into_iter()
        .chain(tail)
        .collect();
    format!("vector([{}], {dims}, FLOAT32)", all.join(", "))
}
/// Rows added per setup statement, far under the WAL payload cap.
const CHUNK: i64 = 100_000;
/// Population rungs: the issue's 50,000, then doubling until the control
/// outlasts the calibration target on this host and profile (the optimized
/// test profile's serial scan scores about 17 million 8-dimensional carriers
/// per second, so the serial scenarios widen the vectors instead of the
/// population).
const LADDER: [i64; 6] = [50_000, 100_000, 200_000, 400_000, 800_000, 1_600_000];

/// The issue's statement, verbatim: the index name and property are
/// parameters, 11 candidates are requested, the source is excluded and 10 rows
/// are returned.
const PROCEDURE_QUERY: &str = "MATCH (n) WHERE id(n) = $id WITH n LIMIT 1
CALL db.index.vector.queryNodes($index, $k, n[$property]) YIELD node, score
WITH node, score WHERE id(node) <> $id
RETURN node, score ORDER BY score DESC, id(node) LIMIT $limit";

fn search_query(pattern: &str, var: &str, index: &str, dims: usize) -> String {
    let query_vector = coords(dims, "50.0");
    format!(
        "CYPHER 25 MATCH {pattern} \
         SEARCH {var} IN (VECTOR INDEX {index} FOR {query_vector} LIMIT 10) \
         SCORE AS s RETURN {var}, s"
    )
}

/// One scenario: how its index is declared and grown, and the statement to
/// cancel.
struct Scenario {
    what: &'static str,
    ddl: String,
    /// Cypher that appends `$n` carriers, numbered from `$from`.
    grow: String,
    query: String,
    params: BTreeMap<String, Value>,
    /// Whether the run must also return well before the control.
    prompt: bool,
    /// Rows the un-cancelled control must return.
    expected_rows: usize,
}

fn run_scenario(scenario: Scenario) {
    let Scenario {
        what,
        ddl,
        grow,
        query,
        mut params,
        prompt,
        expected_rows,
    } = scenario;
    let mut conn = super::fixtures::connection();
    run(&mut conn, &ddl);
    let mut built = 0_i64;
    let ladder = LADDER.into_iter();
    let ((), control) = calibrate_unbounded(ladder, |population| {
        while built < population {
            let n = CHUNK.min(population - built);
            let grow_params = param_map(&[("from", Value::Int(built)), ("n", Value::Int(n))]);
            run_with_params(&mut conn, &grow, grow_params);
            built += n;
        }
        // A parameterised statement is the issue's, whose `$id` is the first
        // carrier's node id.
        if !params.is_empty() {
            params.insert(
                "id".into(),
                scalar(&mut conn, "MATCH (n) RETURN id(n) LIMIT 1"),
            );
        }
        // The first run after a growth step pays one-time cache builds the
        // cancelled runs below never see, so the control is the second run.
        run_with_params(&mut conn, &query, params.clone());
        let started = Instant::now();
        let control = run_with_params(&mut conn, &query, params.clone());
        let elapsed = started.elapsed();
        assert_eq!(control.rows.len(), expected_rows, "{what} control rows");
        ((), elapsed)
    });
    eprintln!("{what}: control {control:?} over {built} carriers");
    assert_unbounded_outlasts_floor(control, what);
    assert_cancels_promptly_with(
        &mut conn,
        &query,
        &params,
        prompt.then_some(control),
        what,
        "the exact scan's scoring loop is not polling the cancel token",
    );
}

/// Parameters of the issue's statement; `id` is bound once the first
/// carrier exists.
fn procedure_params(index: &str) -> BTreeMap<String, Value> {
    param_map(&[
        ("index", Value::String(index.into())),
        ("property", Value::String("embedding".into())),
        ("k", Value::Int(11)),
        ("limit", Value::Int(10)),
    ])
}

/// The exact (unquantized) cosine index over `on`.
fn exact_index_ddl(target: &str, name: &str, on: &str, dims: usize) -> String {
    index_ddl_on(target, name, on, dims, Some("none"))
}

fn node_scenario(
    what: &'static str,
    query: String,
    params: BTreeMap<String, Value>,
    dims: usize,
) -> Scenario {
    Scenario {
        what,
        ddl: exact_index_ddl("(n:Item)", "item_embedding", "(n.embedding)", dims),
        grow: format!(
            "UNWIND range($from + 1, $from + $n) AS i CREATE (:Item {{embedding: {}}})",
            coords(dims, "toFloat(i % 101)")
        ),
        query,
        params,
        prompt: true,
        expected_rows: 10,
    }
}

/// The issue's `db.index.vector.queryNodes` statement over a node index.
pub fn procedure_scan_cancels(dims: usize) {
    run_scenario(node_scenario(
        "exact db.index.vector.queryNodes scan",
        PROCEDURE_QUERY.to_string(),
        procedure_params("item_embedding"),
        dims,
    ));
}

/// The `SEARCH` clause over the same node index.
pub fn search_clause_scan_cancels(dims: usize) {
    run_scenario(node_scenario(
        "exact SEARCH clause scan",
        search_query("(n:Item)", "n", "item_embedding", dims),
        BTreeMap::new(),
        dims,
    ));
}

/// The `SEARCH` clause over a relationship vector index (a serial record
/// sweep, ADR-0879). The sweep first collects the whole relationship
/// population before its chunked poll starts, so a cancel waits for that
/// collection: the run still ends in `Cancelled`, but not within half of the
/// control, so the comparative bound is not asserted (`prompt: false`).
pub fn relationship_search_scan_cancels(dims: usize) {
    run_scenario(Scenario {
        what: "exact relationship SEARCH scan",
        ddl: exact_index_ddl("()-[r:SIM]-()", "rel_embedding", "(r.embedding)", dims),
        grow: format!(
            "UNWIND range($from + 1, $from + $n) AS i \
             CREATE (:A)-[:SIM {{embedding: {}}}]->(:B)",
            coords(dims, "toFloat(i % 101)")
        ),
        query: search_query("()-[r:SIM]->()", "r", "rel_embedding", dims),
        params: BTreeMap::new(),
        prompt: false,
        expected_rows: 10,
    });
}
