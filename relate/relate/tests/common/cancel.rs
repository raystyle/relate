//! The cooperative-cancellation harness (ADR-0111) shared by the in-loop
//! cancellation tests: the calibration ladder, the typed-error pin and the
//! cancel-mid-flight runner. `integration/cancellation.rs` and the
//! standalone one-thread vector binary both reach it as
//! `common::cancel`.

use std::collections::BTreeMap;
use std::time::Duration;

use relate::{CancelToken, CapacityKind, Connection, Error, Value};

/// Calibration for the in-loop cancellation tests below.
///
/// Each of those tests first runs its query *un-cancelled* to prove the
/// workload outlasts the 20 ms cancel latency, so the cancelled run must
/// have been stopped inside the loop under test and not at a clause
/// boundary. A fixed workload size cannot guarantee that across compilation
/// profiles: what takes hundreds of milliseconds in the dev profile
/// finishes in tens of milliseconds under an optimized engine (an
/// opt-level-raised `[profile.test]`, corpus, release — see the profile
/// matrix in docs/testing/runtime.md). So the tests escalate the workload
/// until the un-cancelled control reaches `CALIBRATION_TARGET`, and only
/// ever assert the looser `CALIBRATION_FLOOR`.
pub const CALIBRATION_FLOOR: Duration = Duration::from_millis(80);
pub const CALIBRATION_TARGET: Duration = Duration::from_millis(200);

/// Why a calibration ladder stopped escalating.
#[derive(PartialEq, Eq)]
pub enum LadderStop {
    /// A rung reached `CALIBRATION_TARGET`.
    Target,
    /// The ladder ran out of rungs, none reaching the target.
    Exhausted,
    /// The next rung's setup was refused by a store limit: a
    /// single-statement CREATE whose commit record would cross the WAL
    /// payload cap (ADR-0086) cannot be committed, on any host and at any
    /// compilation profile — the refusal is size-determined, not
    /// speed-determined. Every larger rung would be refused the same way,
    /// so the last rung that fits is the largest workload this host can
    /// build, and the test asserts on it.
    StoreLimit,
}

/// A setup statement refused because its one commit record would cross the
/// WAL payload cap (ADR-0086; `Error::WAL_PAYLOAD_CAP_BYTES` in
/// relate-core). The refusal is the capacity family's
/// `CapacityKind::WalPayload` kind (ADR-0494): the public API
/// discriminates it by variant and kind, not by parsing the rendered
/// message, and nothing else in the engine raises it (the WAL scanner's
/// over-cap length diagnostic stays `Error::Storage`).
pub fn refused_for_wal_payload_cap(err: &Error) -> bool {
    matches!(
        err,
        Error::Capacity {
            kind: CapacityKind::WalPayload,
            ..
        }
    )
}

/// Run one calibration rung's setup statement. `None` means the rung does
/// not fit this host: the statement's one commit record is over the WAL
/// payload cap, and — the refusal being size-determined — no larger rung
/// of a single-statement ladder will fit either, so the caller stops
/// escalating. Any other setup failure is a real bug and panics, with
/// `what` naming the rung.
pub fn rung_setup(conn: &mut Connection, stmt: &str, what: &str) -> Option<()> {
    match conn.query(stmt) {
        Ok(_) => Some(()),
        Err(err) if refused_for_wal_payload_cap(&err) => None,
        Err(err) => panic!("{what} failed: {err}"),
    }
}

/// Run `attempt` at each ladder size until one reaches
/// `CALIBRATION_TARGET`, returning that run's payload, its duration, and
/// why the ladder stopped.
///
/// `attempt` returns `None` when the rung cannot be built on this host at
/// all — its setup was refused for a store limit
/// ([`refused_for_wal_payload_cap`]). The ladder then stops escalating
/// ([`LadderStop::StoreLimit`]) and returns the last *built* rung's result.
///
/// If no run reaches the target (a fast profile, the ladder's cap, or the
/// store limit), the last built run's result is returned — the tests then
/// fail their `CALIBRATION_FLOOR` assertion (see
/// [`assert_uncancelled_outlasts_floor`]), so the workload is never
/// silently too small to discriminate.
pub fn calibrate<R>(
    mut ladder: impl Iterator<Item = i64>,
    attempt: impl FnMut(i64) -> Option<(R, Duration)>,
) -> (R, Duration, LadderStop) {
    let seed = ladder.next().expect("calibration ladder must not be empty");
    calibrate_stepping(seed, |_, _| ladder.next(), attempt)
}

/// The one climb loop behind [`calibrate`]: run `attempt` at `seed`, then at
/// each size `step` derives from the last size and its measured duration,
/// until a run reaches `CALIBRATION_TARGET` (`step` returning `None` ends
/// the climb as [`LadderStop::Exhausted`]). A fixed ladder ignores the
/// measurement; a measured one scales by it.
fn calibrate_stepping<R>(
    seed: i64,
    mut step: impl FnMut(i64, Duration) -> Option<i64>,
    mut attempt: impl FnMut(i64) -> Option<(R, Duration)>,
) -> (R, Duration, LadderStop) {
    let mut last = None;
    let mut size = seed;
    loop {
        let Some(run) = attempt(size) else {
            let (payload, duration) =
                last.expect("the first calibration rung was refused by a store limit");
            return (payload, duration, LadderStop::StoreLimit);
        };
        if run.1 >= CALIBRATION_TARGET {
            return (run.0, run.1, LadderStop::Target);
        }
        match step(size, run.1) {
            Some(next) => {
                last = Some(run);
                size = next;
            }
            None => return (run.0, run.1, LadderStop::Exhausted),
        }
    }
}

/// [`calibrate`] for a ladder whose rungs always build — the workload
/// escalates in per-run cost over one already-built store, so no rung can
/// be refused by a store limit. The result carries no [`LadderStop`]
/// (the store-limit outcome cannot occur); judge it with
/// [`assert_unbounded_outlasts_floor`].
pub fn calibrate_unbounded<R>(
    ladder: impl Iterator<Item = i64>,
    mut attempt: impl FnMut(i64) -> (R, Duration),
) -> (R, Duration) {
    let (payload, duration, _stop) = calibrate(ladder, |size| Some(attempt(size)));
    (payload, duration)
}

/// [`calibrate_unbounded`] for a workload whose cost is linear in its size:
/// the size is derived from the host's measured speed instead of a fixed
/// ladder. Each next size scales the last by how far its control fell short
/// of `CALIBRATION_TARGET` (at least doubling, at most 64x a step), and the
/// climb ends at the first run reaching the target. A fast host simply takes
/// a larger size; `cap` only bounds a runaway, and a run that stops there is
/// judged by [`assert_unbounded_outlasts_floor`] like any other.
pub fn calibrate_scaling<R>(
    seed: i64,
    cap: i64,
    mut attempt: impl FnMut(i64) -> (R, Duration),
) -> (R, Duration) {
    assert!(
        seed > 0 && cap >= seed,
        "a scaling ladder needs 0 < seed <= cap, got seed {seed}, cap {cap}"
    );
    let (payload, duration, _stop) = calibrate_stepping(
        seed,
        |size, elapsed| {
            // A zero-length run divides to infinity, which the clamp folds
            // into the 64x ceiling.
            let shortfall = CALIBRATION_TARGET.as_secs_f64() / elapsed.as_secs_f64();
            (size < cap)
                .then(|| ((size as f64 * shortfall.clamp(2.0, 64.0)).ceil() as i64).min(cap))
        },
        |size| Some(attempt(size)),
    );
    (payload, duration)
}

/// The un-cancelled control must outlast `CALIBRATION_FLOOR`, or the test
/// below cannot discriminate an in-loop cancellation check from a
/// clause-boundary one. When the ladder was stopped by the store's WAL
/// payload cap, the failure diagnostic names that constraint: this host
/// cannot build a larger single-statement workload, so a control under the
/// floor is an environmental dead end to surface loudly, never a silent
/// pass on a too-small rung.
pub fn assert_uncancelled_outlasts_floor(elapsed: Duration, stop: LadderStop, workload: &str) {
    let note = if stop == LadderStop::StoreLimit {
        " (escalation stopped at the largest rung the WAL payload cap, ADR-0086, \
         admits — no larger single-statement workload fits)"
    } else {
        ""
    };
    assert_outlasts_floor(elapsed, note, workload);
}

/// [`assert_uncancelled_outlasts_floor`] for a [`calibrate_unbounded`]
/// result, which has no store-limit outcome to name.
pub fn assert_unbounded_outlasts_floor(elapsed: Duration, workload: &str) {
    assert_outlasts_floor(elapsed, "", workload);
}

/// The one floor assertion; `note` is the caller's extra diagnostic.
fn assert_outlasts_floor(elapsed: Duration, note: &str, workload: &str) {
    assert!(
        elapsed > CALIBRATION_FLOOR,
        "un-cancelled {workload} finished in {elapsed:?}; too fast to prove that \
         the loop observes cancellation{note}"
    );
}

/// The typed pin: a cancelled run fails with the dedicated
/// [`Error::Cancelled`] variant, not an `Execution` error whose text happens
/// to read "query cancelled" (the Display text is a rendering of the
/// variant, never the contract).
pub fn assert_cancelled(error: &Error, workload: &str) {
    assert!(
        matches!(error, Error::Cancelled),
        "expected Error::Cancelled from the {workload}, got {error:?}"
    );
}

/// Run `query` on `conn` on a worker thread, cancel it 20 ms in, and return
/// the run's outcome with the wall-clock time from start to join. The one
/// harness every in-loop cancellation test shares; each test keeps its own
/// bound on the returned duration.
pub fn run_cancelled(
    conn: &mut Connection,
    query: &str,
) -> (relate::Result<relate::QueryResult>, Duration) {
    run_cancelled_with(conn, query, BTreeMap::new())
}

/// [`run_cancelled`] for a statement that carries parameters.
pub fn run_cancelled_with(
    conn: &mut Connection,
    query: &str,
    params: BTreeMap<String, Value>,
) -> (relate::Result<relate::QueryResult>, Duration) {
    let token = CancelToken::new();
    let canceller = token.clone();
    let started = std::time::Instant::now();
    let outcome = std::thread::scope(|scope| {
        let running = scope.spawn(|| conn.query_with_params_cancellable(query, params, canceller));
        std::thread::sleep(Duration::from_millis(20));
        token.cancel();
        running.join().unwrap()
    });
    (outcome, started.elapsed())
}

/// Run `query` on `conn`, cancel it 20 ms in, and assert the cancellation
/// is observed *inside* the workload's loop: the run fails with the
/// cancellation error, returns well before half of `uncancelled_elapsed`
/// (the same query's un-cancelled control), and leaves the connection
/// usable.
///
/// The comparative bound is what makes this discriminating: a
/// clause-boundary check alone only fires *after* the workload's loop
/// returns, so without in-loop checks the cancelled run would take about
/// as long as `uncancelled_elapsed`. Requiring less than half of it
/// leaves generous room for scheduling noise while still failing if the
/// in-loop checks regress; the best of up to five attempts is judged, so one
/// starved run on a loaded host cannot fail it. `workload` names the loop under test;
/// `diagnosis` names the regression a bound failure means for it.
pub fn assert_cancels_promptly(
    conn: &mut Connection,
    query: &str,
    uncancelled_elapsed: Duration,
    workload: &str,
    diagnosis: &str,
) {
    assert_cancels_promptly_with(
        conn,
        query,
        &BTreeMap::new(),
        Some(uncancelled_elapsed),
        workload,
        diagnosis,
    );
}

/// [`assert_cancels_promptly`] for a statement that carries parameters.
/// `uncancelled_elapsed` is the control the comparative bound is taken
/// against; `None` asserts only the typed cancellation and the reusable
/// connection, for a workload whose cancel is known to wait on a
/// non-polling phase (one attempt, no timing bound).
pub fn assert_cancels_promptly_with(
    conn: &mut Connection,
    query: &str,
    params: &BTreeMap<String, Value>,
    uncancelled_elapsed: Option<Duration>,
    workload: &str,
    diagnosis: &str,
) {
    // A cancelled run's wall clock includes the scheduler's latency for two
    // threads (the worker and the canceller's sleep), which a loaded runner
    // can stretch by well over 100 ms once. A real regression (no in-loop
    // check) makes *every* attempt take about the un-cancelled time, so the
    // best of a few attempts keeps the assertion's meaning while shedding
    // one-off starvation; each attempt must still fail with the cancellation
    // error.
    const ATTEMPTS: usize = 5;
    let bound = uncancelled_elapsed.map(|control| control / 2);
    let attempts_allowed = if bound.is_some() { ATTEMPTS } else { 1 };
    let mut attempts = Vec::with_capacity(attempts_allowed);
    for _ in 0..attempts_allowed {
        let (outcome, elapsed) = run_cancelled_with(conn, query, params.clone());
        let error = outcome.unwrap_err();
        assert_cancelled(&error, workload);
        attempts.push(elapsed);
        if bound.is_some_and(|bound| elapsed < bound) {
            break;
        }
    }
    if let (Some(bound), Some(control)) = (bound, uncancelled_elapsed) {
        let elapsed = *attempts.iter().min().expect("at least one attempt ran");
        assert!(
            elapsed < bound,
            "cancelled {workload} took {elapsed:?} at best over {attempts:?}, not clearly \
             faster than the {control:?} un-cancelled run (bound {bound:?}); \
             {diagnosis}"
        );
    }

    // The connection stays usable after the cancelled workload.
    let result = conn.query("RETURN 1 AS one").unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);
}
