//! ADR-0879: the exact vector scan fills its top-k on the canonical morsel
//! pool, one `limit`-sized window per worker merged under the same total
//! order — and the answer is the serial scan's answer, id for id and score
//! bit for score bit. The oracle is the serial scan itself: an unrelated
//! uncommitted write in the view makes the pool decline
//! (`SharedReadView` is absent), so the same statement runs the serial twin
//! over the same population. A `test-hooks` engagement count proves the pool
//! actually ran instead of both sides taking the serial loop, and `PROFILE`
//! proves every syntactic perturbation of one search stays on the exact
//! `Value` scan.

use relate::Value;
use relate_executor::take_vector_parallel_scans;

use crate::common;

/// The fixture's dimension and population: `N × (DIM + 8)` work units clears
/// the pool's 50,000-unit threshold with several morsels to share, so a
/// multi-core machine engages workers instead of declining.
const DIM: usize = 8;
const N: usize = 5_000;
const SMALL_POPULATION: usize = 20;
const LABEL: &str = "ParScanDoc";
const PERTURB_LABEL: &str = "ParScanPerturbDoc";
const SMALL_LABEL: &str = "ParScanSmallDoc";
const LIMIT: usize = 10;

/// The query coordinates, held once so the inline spelling and the `$param`
/// binding cannot drift.
const QUERY: [f64; DIM] = [1.0, 0.5, 0.0, 0.25, 0.75, 0.2, 0.6, 0.4];

/// The one store every test here searches: the shared `NONE`-quantized exact
/// index over `count` carriers of `label`, so no companion path can answer
/// instead. Each test passes its own label, which is also the engagement
/// seam's key, so concurrently running tests cannot read each other's counts.
fn store_at(label: &str, count: usize) -> relate::Connection {
    let mut c = common::fixtures::connection();
    c.query(&common::vector::index_ddl_for(label, DIM, Some("NONE")))
        .unwrap();
    common::vector::populate_dim(&mut c, label, DIM, count);
    c
}

fn query_params() -> std::collections::BTreeMap<String, Value> {
    common::values::params(&[("q", common::values::floats(&QUERY))])
}

/// Whether this machine can engage the pool at all: a single configured
/// thread is the documented serial fallback, so the engagement assertions
/// are vacuous there and the differential ones still run.
fn pool_available() -> bool {
    relate_core::resolve_query_threads() > 1
}

/// ADR-0879: the 5,000-candidate exact scan takes the morsel pool and returns
/// exactly the serial scan's `(id, score bits)` answer, in the same order.
/// The serial oracle is the same statement under an uncommitted unrelated
/// write, which makes the pool decline; that declined run is also asserted to
/// leave the engagement count at zero, so the two sides are genuinely
/// different paths.
#[test]
fn the_pool_answers_exactly_as_the_serial_scan() {
    let mut c = store_at(LABEL, N);
    let p = query_params();
    let statement = common::vector::search_with(LABEL, "$q", "", LIMIT);

    // The declined (serial) run first: engaged must stay zero.
    let _ = take_vector_parallel_scans(LABEL);
    let serial = common::vector::declined_answer(&mut c, &statement, &p);
    assert_eq!(
        take_vector_parallel_scans(LABEL),
        0,
        "an uncommitted write leaves no shared read view: the pool declines"
    );

    let _ = take_vector_parallel_scans(LABEL);
    let parallel = common::vector::answer(&mut c, &statement, &p);
    let engaged = take_vector_parallel_scans(LABEL);
    if pool_available() {
        assert!(
            engaged > 0,
            "a {N}-candidate exact scan must engage the morsel pool"
        );
    }

    assert_eq!(
        parallel, serial,
        "ids, f32-exact score bits and tie order must match the serial scan"
    );
    assert_eq!(parallel.len(), LIMIT, "LIMIT {LIMIT} answers {LIMIT} rows");
}

/// The plan-shape contract every PROFILE statement here reports: the exact
/// scan served it, the wire names it, and every spelling landed on the one
/// vector operator.
fn assert_exact_plan_shape(
    result: &relate::QueryResult,
    operator: &mut Option<String>,
    statement: &str,
) {
    assert_eq!(
        common::plan::vector_scans(result),
        common::vector::value_scan(),
        "the exact scan served it: {statement}"
    );
    assert!(
        common::plan::wire_arg(
            common::plan::vector_scanning_node(result),
            relate_model::wire::plan_keys::VECTOR_SCAN_VALUE
        ) == Some(Value::Int(1)),
        "the wire names the value scan: {statement}"
    );
    common::plan::assert_one_operator(operator, common::plan::vector_scanning_node(result));
}

/// ADR-0879: every perturbation of one search — inline vector, `$param`
/// binding, and the filtered form — runs the exact scan on the pool, reports
/// the same `PROFILE` `value_scan` count on the same operator, and returns
/// the serial answer. This is the executor gate's perturbation invariant for
/// the change (no new rung, same `VectorScan` plan).
#[test]
fn perturbations_engage_the_pool_and_report_the_value_scan() {
    let mut c = store_at(PERTURB_LABEL, N);
    let p = query_params();
    let inline = format!("{QUERY:?}");
    let spellings = [
        common::vector::profile_search_with(PERTURB_LABEL, &inline, "", LIMIT),
        common::vector::profile_search_with(PERTURB_LABEL, "$q", "", LIMIT),
        common::vector::profile_search_with(PERTURB_LABEL, &inline, " WHERE n.grp = 1", LIMIT),
    ];
    let mut operator: Option<String> = None;
    for statement in &spellings {
        let _ = take_vector_parallel_scans(PERTURB_LABEL);
        let result = c.query_with_params(statement, p.clone()).unwrap();
        assert_exact_plan_shape(&result, &mut operator, statement);
        if pool_available() {
            assert!(
                take_vector_parallel_scans(PERTURB_LABEL) > 0,
                "the pool must serve this perturbation: {statement}"
            );
            // ADR-0871: the pool-charged per-worker window shows up as this
            // operator's peak working set.
            let peak = common::plan::operator_peak_working_set(common::plan::vector_scanning_node(
                &result,
            ));
            assert!(
                peak > 0,
                "the worker window is charged to the operator: {statement} {peak}"
            );
        }

        let serial = common::vector::declined_answer(&mut c, statement, &p);
        let parallel = common::vector::answer(&mut c, statement, &p);
        assert_eq!(parallel, serial, "perturbation answer: {statement}");
    }
}

/// ADR-0879: the work gate is volume- and dimension-based. Twenty carriers
/// cost `20 × (DIM + 8) = 320` work units, far below the pool's 50,000-unit
/// threshold, so the scan stays serial, starts no workers, and charges no
/// per-worker window — while still being the exact scan and answering every
/// row the population holds.
#[test]
fn a_small_population_stays_serial_and_uncharged() {
    let mut c = store_at(SMALL_LABEL, SMALL_POPULATION);

    let statement = common::vector::profile_search_with(SMALL_LABEL, "$q", "", SMALL_POPULATION);
    let _ = take_vector_parallel_scans(SMALL_LABEL);
    let result = c.query_with_params(&statement, query_params()).unwrap();
    assert_eq!(
        take_vector_parallel_scans(SMALL_LABEL),
        0,
        "a small population must not start the pool"
    );
    assert_eq!(
        common::plan::vector_scans(&result),
        common::vector::value_scan(),
        "the serial exact scan still answers"
    );
    assert_eq!(
        result.rows.len(),
        SMALL_POPULATION,
        "LIMIT 50 keeps every carrier"
    );
    let peak = common::plan::operator_peak_working_set(common::plan::vector_scanning_node(&result));
    assert!(
        peak < relate_core::tokens::CHARGE_QUANTUM_BYTES,
        "a serial scan keeps its working set below one worker window's charge: {peak}"
    );
}
