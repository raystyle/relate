//! Time each query (ADR-0243): one untimed warmup whose rows are checked
//! against the expected answer, then timed rounds until both `min_rounds`
//! and `min_time` are reached. Every execution runs under a per-query
//! timeout enforced with a [`CancelToken`], so a runaway query is a
//! recorded `timeout`, not a hung run.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use relate::{CancelToken, Connection, QueryResult};
use serde::Serialize;

use crate::answers::{self, Expected};
use crate::watchdog::Watchdog;
use crate::workload::Query;

/// How each query is timed.
#[derive(Debug, Clone)]
pub struct RunConfig {
    /// Timed rounds at least (upstream's `--benchmark-min-rounds=5`).
    pub min_rounds: usize,
    /// Keep timing until this much round time has passed
    /// (upstream's `--benchmark-max-time=1.0` budget).
    pub min_time: Duration,
    /// Per-execution timeout.
    pub timeout: Duration,
    /// Hard cap on timed rounds, so a microsecond query stays bounded.
    pub max_rounds: usize,
}

impl RunConfig {
    pub fn new(timeout: Duration) -> Self {
        Self {
            min_rounds: 5,
            min_time: Duration::from_secs(1),
            timeout,
            max_rounds: 100_000,
        }
    }
}

/// How a query ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Answered as expected.
    Ok,
    /// Answered, but not as expected (still timed).
    Wrong,
    /// The engine returned an error.
    Error,
    /// Cancelled at the timeout.
    Timeout,
}

impl Status {
    pub const ALL: [Status; 4] = [Self::Ok, Self::Wrong, Self::Error, Self::Timeout];

    /// The status's one text form: the report's JSON value (the serde
    /// rename above), the console table and the progress line.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Wrong => "wrong",
            Self::Error => "error",
            Self::Timeout => "timeout",
        }
    }
}

impl std::fmt::Display for Status {
    /// Honours width and alignment (`{:<8}`), so tables can pad it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(self.as_str())
    }
}

/// Summary statistics of a set of durations, in nanoseconds.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Stats {
    pub min_ns: u64,
    pub p50_ns: u64,
    pub mean_ns: u64,
    pub p99_ns: u64,
    pub max_ns: u64,
}

impl Stats {
    /// Nearest-rank percentiles over `samples` (empty gives zeros).
    pub fn of(samples: &[Duration]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let mut ns: Vec<u64> = samples.iter().map(|d| d.as_nanos() as u64).collect();
        ns.sort_unstable();
        let rank = |p: f64| ns[relate_test_support::nearest_rank(ns.len(), p)];
        Self {
            min_ns: ns[0],
            p50_ns: rank(0.50),
            mean_ns: (ns.iter().map(|&x| x as u128).sum::<u128>() / ns.len() as u128) as u64,
            p99_ns: rank(0.99),
            max_ns: ns[ns.len() - 1],
        }
    }
}

/// One query's result.
#[derive(Debug, Clone, Serialize)]
pub struct QueryOutcome {
    pub qid: u32,
    pub query_sha256: String,
    pub status: Status,
    /// Rows of the checked (warmup) execution.
    pub rows: usize,
    pub rounds: usize,
    /// Store reads of the checked (PROFILE) execution, the plan tree's
    /// `db_hits` summed: deterministic for a fixed graph and plan, so the
    /// gate compares it in every environment class. Zero when the query
    /// failed before its checked execution returned; such a query is not
    /// `ok`, which the gate fails on first.
    pub db_hits: u64,
    /// Engine-reported statement elapsed (ADR-0221) per round.
    pub engine: Stats,
    /// Wall time around `query_with_params_cancellable` per round.
    pub wall: Stats,
    /// The answer difference (`wrong`) or the error (`error`, `timeout`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl QueryOutcome {
    fn failed(q: &Query, status: Status, detail: String) -> Self {
        Self {
            qid: q.qid,
            query_sha256: q.sha256.clone(),
            status,
            rows: 0,
            rounds: 0,
            db_hits: 0,
            engine: Stats::default(),
            wall: Stats::default(),
            detail: Some(detail),
        }
    }
}

/// Run one query: the checked warmup (a `PROFILE` execution, so the answer
/// check and the store-read count come from the one run), then the timed
/// plain rounds.
pub fn run_query(
    conn: &mut Connection,
    q: &Query,
    expected: Option<&Expected>,
    cfg: &RunConfig,
    watchdog: &Watchdog,
) -> QueryOutcome {
    let first = match execute(conn, &q.profile_text(), cfg.timeout, watchdog) {
        Ok((r, _)) => r,
        Err(err) => return QueryOutcome::failed(q, err.status(), err.into_message()),
    };
    let db_hits = match profile_db_hits(&first) {
        Ok(hits) => hits,
        Err(msg) => return QueryOutcome::failed(q, Status::Error, msg),
    };
    let rows = first.rows.len();
    let (mut status, mut detail) = match expected.and_then(|exp| answers::diff(&first, exp)) {
        Some(diff) => (Status::Wrong, Some(diff)),
        None => (Status::Ok, None),
    };
    drop(first);
    let (mut engine, mut wall) = (Vec::new(), Vec::new());
    let mut spent = Duration::ZERO;
    while engine.len() < cfg.max_rounds && (engine.len() < cfg.min_rounds || spent < cfg.min_time) {
        match execute(conn, &q.text, cfg.timeout, watchdog) {
            Ok((r, w)) => {
                engine.push(r.header.elapsed);
                wall.push(w);
                spent += w;
            }
            Err(err) => {
                status = err.status();
                detail = Some(format!("round {}: {}", engine.len() + 1, err.message()));
                break;
            }
        }
    }
    QueryOutcome {
        qid: q.qid,
        query_sha256: q.sha256.clone(),
        status,
        rows,
        rounds: engine.len(),
        db_hits,
        engine: Stats::of(&engine),
        wall: Stats::of(&wall),
        detail,
    }
}

/// The store reads of one PROFILE result: every executed plan node's
/// `db_hits`, summed (the plan's one executed-children walk skips the arms
/// that never ran). A result with no plan is a PROFILE the engine did not
/// stamp: an error naming that, never a zero.
pub(crate) fn profile_db_hits(result: &QueryResult) -> Result<u64, String> {
    fn sum(node: &relate::PlanNode) -> u64 {
        node.metrics.as_ref().map_or(0, |m| m.db_hits)
            + node.executed_children().map(sum).sum::<u64>()
    }
    result
        .plan_root()
        .map(sum)
        .ok_or_else(|| "PROFILE returned no plan".to_string())
}

/// Why a single execution failed to produce a result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecuteFailure {
    TimedOut(String),
    Failed(String),
}

impl ExecuteFailure {
    pub fn status(&self) -> Status {
        match self {
            Self::TimedOut(_) => Status::Timeout,
            Self::Failed(_) => Status::Error,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::TimedOut(msg) | Self::Failed(msg) => msg.as_str(),
        }
    }

    pub fn into_message(self) -> String {
        match self {
            Self::TimedOut(msg) | Self::Failed(msg) => msg,
        }
    }
}

impl std::fmt::Display for ExecuteFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.status(), self.message())
    }
}

/// Execute `text` once under the timeout: the result and its wall time, or
/// the typed execution failure.
pub fn execute(
    conn: &mut Connection,
    text: &str,
    timeout: Duration,
    watchdog: &Watchdog,
) -> Result<(QueryResult, Duration), ExecuteFailure> {
    execute_with_params(conn, text, &BTreeMap::new(), timeout, watchdog)
}

/// [`execute`] with query parameters — the corpus lane's statements are
/// natively parameterized (`$seed`), unlike the graph-benchmark-ldbc lane's substituted
/// literals (ADR-0247).
pub fn execute_with_params(
    conn: &mut Connection,
    text: &str,
    params: &BTreeMap<String, relate::Value>,
    timeout: Duration,
    watchdog: &Watchdog,
) -> Result<(QueryResult, Duration), ExecuteFailure> {
    let token = CancelToken::new();
    watchdog.arm(token.clone(), timeout);
    let t = Instant::now();
    let r = conn.query_with_params_cancellable(text, params.clone(), token.clone());
    let wall = t.elapsed();
    watchdog.disarm();
    match r {
        Ok(r) => Ok((r, wall)),
        Err(_) if token.is_cancelled() => Err(ExecuteFailure::TimedOut(format!(
            "cancelled after {:.1} s",
            timeout.as_secs_f64()
        ))),
        Err(e) => Err(ExecuteFailure::Failed(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: &[u64]) -> Vec<Duration> {
        v.iter().map(|&x| Duration::from_millis(x)).collect()
    }

    #[test]
    fn status_text_is_its_json_value() {
        for st in Status::ALL {
            assert_eq!(serde_json::to_value(st).unwrap(), st.as_str());
            assert_eq!(st.to_string(), st.as_str());
        }
        assert_eq!(format!("[{:<7}]", Status::Ok), "[ok     ]");
    }

    #[test]
    fn stats_use_nearest_rank_percentiles() {
        let s = Stats::of(&ms(&[5, 1, 3, 2, 4]));
        assert_eq!(s.min_ns, 1_000_000);
        assert_eq!(s.p50_ns, 3_000_000);
        assert_eq!(s.mean_ns, 3_000_000);
        assert_eq!(s.p99_ns, 5_000_000);
        assert_eq!(s.max_ns, 5_000_000);
        let hundred: Vec<u64> = (1..=100).collect();
        assert_eq!(Stats::of(&ms(&hundred)).p99_ns, 99_000_000);
        assert_eq!(Stats::of(&[]).p50_ns, 0);
    }

    fn graph() -> (relate::Database, Connection) {
        let db = relate::Database::open(":memory:").unwrap();
        let mut conn = db.connect().unwrap();
        conn.execute("UNWIND range(1, 3) AS i CREATE (:N {i: i})")
            .unwrap();
        (db, conn)
    }

    fn query(text: &str) -> Query {
        Query {
            qid: 1,
            header: String::new(),
            text: text.into(),
            sha256: String::new(),
        }
    }

    fn quick() -> RunConfig {
        RunConfig {
            min_rounds: 3,
            min_time: Duration::ZERO,
            timeout: Duration::from_secs(30),
            max_rounds: 10,
        }
    }

    #[test]
    fn a_right_answer_is_ok_and_timed() {
        let (_db, mut conn) = graph();
        let exp = crate::workload::parse_expected(
            r#"{"q1": {"rows": [{"c": 3}], "order_sensitive": true}}"#,
        )
        .unwrap()
        .remove(&1);
        let o = run_query(
            &mut conn,
            &query("MATCH (n:N) RETURN count(n) AS c"),
            exp.as_ref(),
            &quick(),
            &Watchdog::new(),
        );
        assert_eq!(o.status, Status::Ok, "{:?}", o.detail);
        assert_eq!((o.rows, o.rounds), (1, 3));
        assert!(o.wall.max_ns >= o.wall.min_ns);
    }

    #[test]
    fn a_label_count_reads_the_store_deterministically() {
        let (_db, mut conn) = graph();
        let run = |conn: &mut Connection| {
            run_query(
                conn,
                &query("MATCH (n:N) RETURN count(n) AS c"),
                None,
                &quick(),
                &Watchdog::new(),
            )
        };
        let first = run(&mut conn);
        assert_eq!(first.status, Status::Ok, "{:?}", first.detail);
        assert!(first.db_hits > 0, "{first:?}");
        assert_eq!(first.db_hits, run(&mut conn).db_hits);
    }

    #[test]
    fn a_wrong_answer_is_reported_and_still_timed() {
        let (_db, mut conn) = graph();
        let exp = crate::workload::parse_expected(
            r#"{"q1": {"rows": [{"c": 4}], "order_sensitive": true}}"#,
        )
        .unwrap()
        .remove(&1);
        let o = run_query(
            &mut conn,
            &query("MATCH (n:N) RETURN count(n) AS c"),
            exp.as_ref(),
            &quick(),
            &Watchdog::new(),
        );
        assert_eq!(o.status, Status::Wrong);
        assert_eq!(o.rounds, 3);
        assert!(o.detail.unwrap().contains("expected"));
    }

    #[test]
    fn an_engine_error_stops_the_query() {
        let (_db, mut conn) = graph();
        let o = run_query(
            &mut conn,
            &query("RETURN 1 +"),
            None,
            &quick(),
            &Watchdog::new(),
        );
        assert_eq!(o.status, Status::Error);
        assert_eq!(o.rounds, 0);
    }

    #[test]
    fn a_query_past_its_timeout_is_cancelled() {
        let (_db, mut conn) = graph();
        let cfg = RunConfig {
            timeout: Duration::from_millis(50),
            ..quick()
        };
        // A cross product is slow per row without building one large value
        // — a `range(1, 100000000)` list is refused by the expression budget
        // (ADR-0463) before the timeout can fire (the list is one value).
        let slow = "UNWIND range(1, 1000) AS a UNWIND range(1, 1000) AS b \
                    UNWIND range(1, 100) AS c RETURN count(c) AS c";
        let o = run_query(&mut conn, &query(slow), None, &cfg, &Watchdog::new());
        assert_eq!(o.status, Status::Timeout, "{:?}", o.detail);
        // The connection stays usable after a cancel.
        let r = conn.query("MATCH (n:N) RETURN count(n) AS c").unwrap();
        assert_eq!(r.rows.len(), 1);
    }
}
