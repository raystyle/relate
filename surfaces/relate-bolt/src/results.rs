//! RUN results buffered by the session (ADR-0311): the store of open
//! results, the byte accounting the `--max-result-bytes` cap needs
//! (ADR-0110) and the execution-failure classification (ADR-0319). The
//! session owns the RUN/PULL/DISCARD handlers, drives this store downward
//! and owns the RECORD encoding (`Session::consume`); this module never
//! touches the wire.

use std::time::Duration;

use relate::{QueryResult, Value};

use crate::fields::NotificationConfig;

/// Where an open transaction result's rows stand.
pub(crate) enum Body {
    /// Buffered rows (ADR-0110); `cursor` is the next row to send.
    Rows {
        result: Box<QueryResult>,
        cursor: usize,
    },
    /// An execution failure, reported at the first PULL or DISCARD
    /// (ADR-0319).
    Failed(relate::Error),
}

/// Check whether `statement` plus `rows` fit inside `limit` with `used` bytes
/// already reserved (`limit == 0` disables the cap and returns `Ok(0)`).
pub(crate) fn check_result_cap(
    statement: &str,
    rows: &[Vec<Value>],
    used: u64,
    limit: u64,
) -> Result<u64, OverCap> {
    if limit == 0 {
        return Ok(0);
    }
    let budget = limit.saturating_sub(used);
    let statement_bytes = statement.len() as u64;
    let rows_budget = budget.checked_sub(statement_bytes).ok_or(OverCap)?;
    let held =
        relate_core::logical_bytes_within(rows.iter().flatten(), rows_budget).ok_or(OverCap)?;
    Ok(statement_bytes + held)
}

/// One RUN's result, open until its ending SUCCESS or its FAILURE is sent.
pub(crate) struct OpenResult {
    /// The qid the RUN SUCCESS reported (ADR-0311); PULL and DISCARD
    /// address it through [`OpenResults::find`].
    qid: i64,
    pub(crate) body: Body,
    /// Logical bytes held against `--max-result-bytes` (ADR-0311).
    bytes: u64,
    /// Time spent streaming or discarding so far, summed over the result's
    /// PULL and DISCARD messages: the ending `t_last` (ADR-0309).
    pub(crate) streamed: Duration,
    /// The notifications filter this statement's ending summary runs
    /// under (ADR-0484 decision 8): resolved at RUN from the RUN extra
    /// over the BEGIN or HELLO config; the default filters nothing, and a
    /// 4.4 connection never leaves it.
    pub(crate) notification_config: NotificationConfig,
}

/// A result that does not fit the connection's `--max-result-bytes` budget
/// (ADR-0110): the store is left untouched.
#[derive(Debug)]
pub(crate) struct OverCap;

/// The session's open results (ADR-0311): one per RUN in an explicit
/// transaction, at most one in auto-commit. Cleared by COMMIT, ROLLBACK,
/// RESET, BEGIN and every auto-commit RUN.
#[derive(Default)]
pub(crate) struct OpenResults {
    open: Vec<OpenResult>,
    /// The qid the next RUN gets: 0 for the first RUN after a clear.
    next_qid: i64,
}

/// Whether a PULL/DISCARD request targeting `requested` (`-1` = most recent)
/// addresses `candidate_qid` given the store's `latest_qid`.
pub(crate) fn matches_qid(requested: i64, candidate_qid: i64, latest_qid: Option<i64>) -> bool {
    let resolved = if requested == -1 {
        let Some(latest) = latest_qid else {
            return false;
        };
        latest
    } else {
        requested
    };
    candidate_qid == resolved
}

impl OpenResults {
    pub(crate) fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// Drop every open result and restart qids at 0.
    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The logical bytes all open results hold (ADR-0311).
    fn bytes(&self) -> u64 {
        self.open.iter().map(|open| open.bytes).sum()
    }

    /// Open a result under the next qid and return that qid (ADR-0311) —
    /// the one the RUN SUCCESS reports. The reservation covers everything
    /// the open result retains (ADR-0110/0311): the statement text kept
    /// for the ending summary's plan pair (ADR-0357) in both arms, plus
    /// the rows' logical bytes for a buffered result. Both are measured against the budget the open
    /// results leave under `limit` (`0` disables the cap, expressed as the
    /// budget `u64::MAX`); a result that does not fit fails with
    /// [`OverCap`] and is not stored. `notification_config` is the filter
    /// the statement's ending summary runs under (ADR-0484 decision 8).
    pub(crate) fn open(
        &mut self,
        body: Body,
        limit: u64,
        statement: String,
        notification_config: NotificationConfig,
    ) -> Result<i64, OverCap> {
        let rows: &[Vec<Value>] = match &body {
            Body::Rows { result, .. } => &result.rows,
            Body::Failed(_) => &[],
        };
        let bytes = check_result_cap(&statement, rows, self.bytes(), limit)?;
        let qid = self.next_qid;
        self.next_qid += 1;
        self.open.push(OpenResult {
            qid,
            body,
            bytes,
            streamed: Duration::ZERO,
            notification_config,
        });
        Ok(qid)
    }

    /// The index of the result `qid` addresses (`-1`: the most recent
    /// RUN's), if it is still open.
    fn find(&self, qid: i64) -> Option<usize> {
        let latest = self.next_qid.checked_sub(1);
        self.open
            .iter()
            .position(|open| matches_qid(qid, open.qid, latest))
    }

    /// Take the result `qid` addresses out of the store (`None` when it is
    /// not open), for the caller to stream or discard.
    pub(crate) fn take(&mut self, qid: i64) -> Option<OpenResult> {
        let index = self.find(qid)?;
        Some(self.open.remove(index))
    }

    /// Put a taken result back, still open.
    pub(crate) fn restore(&mut self, open: OpenResult) {
        self.open.push(open);
    }
}

/// Whether a failure raised while executing a planned statement still fails
/// the RUN (ADR-0319): exactly the compile-class engine errors, from the
/// engine's one classification (ADR-0502 §2). Every other variant is
/// reported at the first PULL or DISCARD.
pub(crate) fn fails_run(e: &relate::Error) -> bool {
    relate_error::error_info(e).stage == relate_error::ErrorStage::Compile
}

#[cfg(test)]
#[path = "results_tests.rs"]
mod tests;
