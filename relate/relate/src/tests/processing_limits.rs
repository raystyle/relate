//! Token admission through the public API.

use std::sync::Arc;
use std::time::Duration;

use relate_core::tokens::CHARGE_QUANTUM_BYTES;
use relate_model::wire::plan_keys;

use crate::{Database, Error, OpenOptions, ReadPause, Value};

const Q: u64 = CHARGE_QUANTUM_BYTES;

/// Smallest pool whose admission ceiling is at least `quanta` quanta.
fn pool_for_quanta(quanta: u64) -> u64 {
    let need = quanta * Q;
    let mut capacity = need;
    while capacity - capacity / 8 < need {
        capacity += 1;
    }
    capacity
}

/// Smallest pool that admits one quantum. A former 1-token pool had a zero
/// tail (`1 / 8 == 0`). One quantum of bytes leaves `capacity / 8` free, so
/// the charge does not fit until the ceiling is at least one quantum.
fn pool_for_one_quantum() -> u64 {
    pool_for_quanta(1)
}

fn open_tokens(capacity: u64) -> Database {
    Database::open_with(
        ":memory:",
        OpenOptions {
            checkpoint_interval: Some(Duration::ZERO),
            concurrent_logical_workspace_limit: Some(capacity),
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

fn resource(err: &Error) -> (&'static str, u64, bool) {
    match err {
        Error::ResourceLimit {
            name,
            limit,
            retryable,
            ..
        } => (*name, *limit, *retryable),
        other => panic!("expected a resource limit, got {other}"),
    }
}

#[test]
fn admission_off_runs_overlapping_queries_without_a_receipt() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("UNWIND range(1, 32) AS i CREATE (:N {i: i})")
        .unwrap();
    let rows = conn
        .query("MATCH (n:N) RETURN n.i AS i ORDER BY i")
        .unwrap();
    assert_eq!(rows.rows.len(), 32);
    assert!(rows.receipt.is_none());
    assert!(rows.plan.is_none());
}

#[test]
fn zero_workspace_limit_fails_open() {
    let err = match Database::open_with(
        ":memory:",
        OpenOptions {
            concurrent_logical_workspace_limit: Some(0),
            ..OpenOptions::default()
        },
    ) {
        Err(err) => err,
        Ok(_) => panic!("open should fail with a zero workspace limit"),
    };
    assert!(err.to_string().contains("must be positive"), "{err}");
}

#[test]
fn concurrent_logical_workspace_limit_rejects_the_overlap_and_keeps_the_session() {
    // Two quanta: the paused PROFILE reserves its statement plus its plan
    // and fills the ceiling. PROFILE does not enter the plan cache, so the
    // reservation is gone when the statement ends.
    let capacity = pool_for_quanta(2);
    let db = open_tokens(capacity);
    db.connect().unwrap().query("CREATE (:N {v: 1})").unwrap();
    let pause = Arc::new(ReadPause {
        entered: std::sync::Barrier::new(2),
        release: std::sync::Barrier::new(2),
    });
    *db.inner.read_pause.lock().unwrap() = Some(Arc::clone(&pause));

    let mut reader = db.connect().unwrap();
    let read = std::thread::spawn(move || reader.query("PROFILE MATCH (n:N) RETURN n.v AS v"));
    pause.entered.wait();

    let mut other = db.connect().unwrap();
    let err = other.query("RETURN 1").unwrap_err();
    assert_eq!(
        resource(&err),
        ("concurrent-logical-workspace-limit", capacity, true),
        "{err}"
    );
    assert!(err.receipt().is_some());
    pause.release.wait();
    let finished = read.join().unwrap().unwrap();
    assert_eq!(finished.rows, vec![vec![Value::Int(1)]]);
    assert!(finished.receipt.is_some());
    drop(finished);
    let retried = other.query("RETURN 1").unwrap();
    assert_eq!(retried.rows, vec![vec![Value::Int(1)]]);
    assert!(retried.receipt.is_some());
}

#[test]
fn concurrent_logical_workspace_limit_refusal_leaves_an_explicit_transaction_usable() {
    let capacity = pool_for_quanta(2);
    let db = open_tokens(capacity);
    db.connect().unwrap().query("CREATE (:N {v: 1})").unwrap();
    let pause = Arc::new(ReadPause {
        entered: std::sync::Barrier::new(2),
        release: std::sync::Barrier::new(2),
    });
    *db.inner.read_pause.lock().unwrap() = Some(Arc::clone(&pause));

    let mut reader = db.connect().unwrap();
    let read = std::thread::spawn(move || reader.query("PROFILE MATCH (n:N) RETURN n.v AS v"));
    pause.entered.wait();

    let mut txn = db.connect().unwrap();
    txn.begin().unwrap();
    let err = txn.query("RETURN 1").unwrap_err();
    assert_eq!(
        resource(&err),
        ("concurrent-logical-workspace-limit", capacity, true),
        "{err}"
    );
    let retry = txn.query("RETURN 1").unwrap_err();
    assert_eq!(
        resource(&retry),
        ("concurrent-logical-workspace-limit", capacity, true),
        "{retry}"
    );

    pause.release.wait();
    assert_eq!(
        read.join().unwrap().unwrap().rows,
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        txn.query("RETURN 1").unwrap().rows,
        vec![vec![Value::Int(1)]]
    );
    txn.rollback().unwrap();
}

#[test]
fn explain_does_not_take_a_reservation() {
    let db = open_tokens(pool_for_one_quantum());
    let mut conn = db.connect().unwrap();
    let explained = conn.query("EXPLAIN RETURN 1 AS n").unwrap();
    assert!(explained
        .plan
        .as_ref()
        .and_then(|plan| plan.root.token_estimate)
        .is_none());
    assert!(explained.receipt.is_none());
    let ran = conn.query("RETURN 1 AS n").unwrap();
    assert_eq!(ran.rows, vec![vec![Value::Int(1)]]);
    assert!(ran.receipt.is_some());
}

#[test]
fn profile_reports_the_peak_beside_the_plan_metrics() {
    let db = open_tokens(10 * Q);
    let mut conn = db.connect().unwrap();
    let profiled = conn.query("PROFILE RETURN 1 AS n").unwrap();
    let receipt = profiled.receipt.expect("profile carries a receipt");
    assert_eq!(receipt.outcome, crate::TokenOutcome::Success);
    let plan = profiled.plan.expect("profile carries a plan");
    let actual = plan
        .root
        .token_estimate
        .expect("profile carries the peak workspace");
    assert_eq!(actual.peak_logical_bytes, receipt.peak_logical_bytes);
    let Value::Map(root_map) = plan.root.to_neo4j_value("PROFILE RETURN 1") else {
        panic!("profile plan serializes to a map");
    };
    let Some(Value::Map(args)) = root_map.get(plan_keys::ARGS) else {
        panic!("profile plan carries args");
    };
    assert_eq!(
        args.get("PeakLogicalBytes"),
        Some(&Value::Int(receipt.peak_logical_bytes as i64))
    );
    assert!(args.get("TokenSchedule").is_none());
    assert!(plan.root.metrics.is_some());
}

#[test]
fn materialized_result_rows_are_inside_the_token_limit() {
    let db = open_tokens(4 * Q);
    let mut conn = db.connect().unwrap();
    let err = conn
        .query("UNWIND range(1, 1000) AS i RETURN toString(i) AS i")
        .unwrap_err();
    assert_eq!(
        resource(&err),
        ("concurrent-logical-workspace-limit", 4 * Q, true),
        "{err}"
    );
}

#[test]
fn write_result_token_refusal_happens_before_commit() {
    let db = open_tokens(4 * Q);
    let mut conn = db.connect().unwrap();
    let err = conn
        .query("CREATE (:N) RETURN range(1, 4096) AS rows")
        .unwrap_err();
    assert_eq!(
        resource(&err),
        ("concurrent-logical-workspace-limit", 4 * Q, true),
        "{err}"
    );
    let count = conn.query("MATCH (n:N) RETURN count(n)").unwrap();
    assert_eq!(count.rows, vec![vec![Value::Int(0)]]);
}

#[test]
fn wal_commit_workspace_refusal_happens_before_commit() {
    // The write overlay itself fits in one quantum. Materializing its final
    // redo vector and WAL payload requires a second quantum, which must be
    // reserved before this write is admitted to group commit.
    let capacity = pool_for_one_quantum();
    let db = open_tokens(capacity);
    let mut conn = db.connect().unwrap();
    let payload = "x".repeat(2_000);
    let err = conn
        .query(&format!("CREATE (:N {{payload: '{payload}'}})"))
        .unwrap_err();
    assert_eq!(
        resource(&err),
        ("concurrent-logical-workspace-limit", capacity, true),
        "{err}"
    );
    let count = conn.query("MATCH (n:N) RETURN count(n)").unwrap();
    assert_eq!(count.rows, vec![vec![Value::Int(0)]]);
}

#[test]
fn cached_peak_is_reserved_and_a_commit_misses() {
    // The sort's real peak sits above the admit ceiling and inside the
    // pool, so the first run finishes by spending the tail and the retry
    // is refused at the door. The sorted rows carry their parked `ORDER BY`
    // key beside the projected value (streaming `UNWIND` drops the separate
    // materialized-input charge) — the assertion below prints the peak the
    // calibration lands on. The 32-byte `Value` (ADR-0904) shrinks the
    // sort's row buffer, so the pool is 224 quanta (was 280) to keep the
    // peak between the ceiling and the pool.
    let capacity = 224 * Q;
    let ceiling = capacity - capacity / 8;
    let db = open_tokens(capacity);
    let mut conn = db.connect().unwrap();
    let query = "UNWIND range(1, 4000) AS i RETURN i AS i ORDER BY i";
    let first = conn.query(query).unwrap();
    let peak = first.receipt.expect("receipt").peak_logical_bytes;
    assert!(peak > ceiling, "peak {peak} ceiling {ceiling}");
    drop(first);

    let second = conn.query(query).unwrap_err();
    assert_eq!(
        resource(&second),
        ("concurrent-logical-workspace-limit", capacity, false),
        "{second}"
    );
    assert!(second.receipt().expect("receipt").peak_logical_bytes >= peak);
    let third = conn.query(query).unwrap_err();
    assert!(
        third.receipt().expect("receipt").peak_logical_bytes >= peak,
        "{third}"
    );

    let mut params = std::collections::BTreeMap::new();
    params.insert("n".into(), Value::Int(1));
    let other = conn
        .query_with_params("UNWIND range(1, $n) AS i RETURN i", params)
        .unwrap();
    assert_eq!(other.rows, vec![vec![Value::Int(1)]]);

    conn.query("CREATE ()").unwrap();
    let after_commit = conn.query(query).unwrap();
    assert!(after_commit.receipt.expect("receipt").peak_logical_bytes >= peak);
}

fn reserved(db: &Database) -> u64 {
    db.inner
        .resolved
        .budget
        .snapshot()
        .expect("admission on")
        .reserved
}

fn cache_len(db: &Database) -> usize {
    crate::plan_cache::lock(&db.inner).len()
}

/// A cacheable miss retains its plan on the workspace pool. A later hit
/// reserves the statement workspace and does not reserve the plan again.
#[test]
fn cached_plan_stays_reserved_and_a_hit_does_not_charge_it_again() {
    let db = open_tokens(1 << 20);
    let mut conn = db.connect().unwrap();
    let statement = "RETURN 1 AS n";
    conn.query(statement).unwrap();
    let after_miss = reserved(&db);
    assert!(after_miss >= Q, "cache hold {after_miss}");
    assert_eq!(cache_len(&db), 1);
    conn.query(statement).unwrap();
    assert_eq!(reserved(&db), after_miss);
    assert_eq!(cache_len(&db), 1);
}

/// The cache insert is skipped while the ceiling cannot hold the plan
/// beside the statement. A later miss inserts once that occupancy is gone.
#[test]
fn a_full_ceiling_skips_the_cache_until_the_pool_has_room() {
    let db = open_tokens(1 << 20);
    let mut conn = db.connect().unwrap();
    let statement = "RETURN 1 AS n";
    let occupy = db
        .inner
        .resolved
        .budget
        .occupy_leaving(Q)
        .expect("one quantum left under the ceiling");
    conn.query(statement).unwrap();
    assert_eq!(cache_len(&db), 0, "no room beside the statement");
    drop(occupy);
    conn.query(statement).unwrap();
    assert_eq!(cache_len(&db), 1);
    assert!(reserved(&db) >= Q);
}

/// Filling the ceiling after a plan is cached refuses the next hit and
/// leaves the entry and its charge in place.
#[test]
fn a_hit_is_refused_when_workspace_admission_fails_and_the_entry_stays() {
    let db = open_tokens(1 << 20);
    let mut conn = db.connect().unwrap();
    let statement = "RETURN 1 AS n";
    conn.query(statement).unwrap();
    let held = reserved(&db);
    assert!(held >= Q);
    let occupy = db
        .inner
        .resolved
        .budget
        .occupy_leaving(0)
        .expect("ceiling filled");
    let err = conn.query(statement).unwrap_err();
    assert_eq!(
        resource(&err),
        ("concurrent-logical-workspace-limit", 1 << 20, true),
        "{err}"
    );
    assert_eq!(cache_len(&db), 1);
    drop(occupy);
    assert_eq!(reserved(&db), held);
    assert_eq!(
        conn.query(statement).unwrap().rows,
        vec![vec![Value::Int(1)]]
    );
}

/// The sixteenth-plus-one template evicts the oldest entry and releases
/// that entry's pool reservation.
#[test]
fn count_eviction_releases_the_cache_reservation() {
    let db = open_tokens(1 << 20);
    let mut conn = db.connect().unwrap();
    let cap = crate::plan_cache::PLAN_CACHE_CAPACITY;
    for i in 0..cap {
        conn.query(&format!("RETURN {i} AS c{i}")).unwrap();
    }
    assert_eq!(cache_len(&db), cap);
    let after = reserved(&db);
    let one = after / cap as u64;
    assert!(one >= Q, "per-entry reservation {one}");
    conn.query(&format!("RETURN {cap} AS c{cap}")).unwrap();
    assert_eq!(cache_len(&db), cap);
    let evicted = reserved(&db);
    assert!(
        evicted < after + one,
        "eviction released a reservation: before {after} after {evicted} entry {one}"
    );
}

/// `CYPHER <version>` rewrites to a statement that does not parse. The
/// original statement runs, nothing is cached, and its plan charge is
/// released with the statement.
#[test]
fn a_rewritten_parse_failure_runs_the_original_and_stores_nothing() {
    let db = open_tokens(1 << 20);
    let mut conn = db.connect().unwrap();
    conn.query("CREATE ()").unwrap();
    assert_eq!(reserved(&db), 0);
    let ran = conn
        .query("CYPHER 25 MATCH (n) RETURN count(n) AS c")
        .unwrap();
    assert_eq!(ran.rows, vec![vec![Value::Int(1)]]);
    assert_eq!(cache_len(&db), 0);
    // The result keeps the statement workspace. The plan charge left
    // with the reservation, and nothing stayed on the cache ledger.
    drop(ran);
    assert_eq!(reserved(&db), 0);
}

/// A non-cacheable statement reserves its plan on the workspace pool for
/// the run, and refuses before execution when that reservation does not fit.
#[test]
fn an_original_plan_is_reserved_and_refused_when_it_does_not_fit() {
    let db = open_tokens(1 << 20);
    let pause = Arc::new(ReadPause {
        entered: std::sync::Barrier::new(2),
        release: std::sync::Barrier::new(2),
    });
    *db.inner.read_pause.lock().unwrap() = Some(Arc::clone(&pause));
    let mut reader = db.connect().unwrap();
    let profile = std::thread::spawn(move || reader.query("PROFILE RETURN 1 AS n"));
    pause.entered.wait();
    let held = reserved(&db);
    assert!(held >= 2 * Q, "statement workspace plus plan, held {held}");
    pause.release.wait();
    profile.join().unwrap().unwrap();
    assert_eq!(cache_len(&db), 0);
    assert_eq!(reserved(&db), 0);

    let capacity = pool_for_one_quantum();
    let tight = open_tokens(capacity);
    let err = tight
        .connect()
        .unwrap()
        .query("CREATE (:N {v: 1})")
        .unwrap_err();
    assert_eq!(
        resource(&err),
        ("concurrent-logical-workspace-limit", capacity, true),
        "{err}"
    );
    assert_eq!(cache_len(&tight), 0);
}

/// ADR-0642: a statement that cannot join the pipelined batch ends it and
/// runs as the auto-commit write it then is — so its result rows are charged
/// before its WAL boundary, and the result charge must not run a second time
/// on the state the connection had *before* the batch transition.
#[test]
fn a_statement_that_ends_a_pipelined_batch_is_charged_once() {
    let db = open_tokens(3 * Q);
    let mut conn = db.connect().unwrap();
    conn.begin_write_batch();
    conn.query("CREATE (:N)").unwrap();
    conn.query("CREATE (:M) RETURN range(1, 128) AS rows")
        .unwrap();
}
