//! The result record model (ADR-0144): one statement's differential outcome
//! ([`StatementOutcome`], [`ExecutedOutcome`]), its record ([`QueryResult`]
//! carrying [`RecordKind`]), and the run aggregate ([`Summary`]). Rendering
//! lives one layer up in [`crate::report`] and `crate::timings`.
//!
//! Per ADR-0176 the nightly is report-only: only setup failures
//! ([`RecordKind::DatasetSetupFailed`] and [`ExecutedOutcome::SetupFailed`])
//! fail the run; diffs, order-only notes, skips and inconclusive reference
//! timeboxes are reported, never gated on.

/// Why a statement does not run differentially — the payload of
/// [`StatementOutcome::Skipped`], classified by [`crate::adoc`] and produced
/// by [`crate::suite`]'s run-time dialect skips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// `gds.*` — graph data science queries, excluded per ADR-0144.
    Gds,
    /// `apoc.*`/apocf — deferred behind the on-demand apoc flag.
    Apoc,
    /// Dialect the engine does not carry.
    Dialect(&'static str),
}

impl std::fmt::Display for SkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text())
    }
}

impl SkipReason {
    pub(crate) fn text(&self) -> &'static str {
        match self {
            SkipReason::Gds => "Gds",
            SkipReason::Apoc => "Apoc",
            SkipReason::Dialect(reason) => reason,
        }
    }
}

/// Origin of a statement-bearing record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementSource {
    /// 1-based line in the dataset's `.adoc` walkthrough (or rewritten extra).
    AdocLine(usize),
    /// Pull-verification count query with no adoc source.
    PullVerification,
}

impl std::fmt::Display for StatementSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AdocLine(line) => write!(f, "{line}"),
            Self::PullVerification => f.write_str("-"),
        }
    }
}

/// Outcome of a statement that executed on the relate engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutedOutcome {
    Pass,
    /// Rows match up to unspecified list order or LIMIT/SKIP selection.
    PassWithOrderNote(String),
    /// Differential mismatch or engine-side error (reported, non-fatal).
    Fail(String),
    /// Pull-verification count mismatch (ADR-0176 kind 3); fails the run.
    SetupFailed(String),
}

impl ExecutedOutcome {
    pub(crate) fn view(&self) -> OutcomeView<'_> {
        match self {
            Self::Pass => OutcomeView::Pass,
            Self::PassWithOrderNote(why) => OutcomeView::PassWithOrderNote(why),
            Self::Fail(why) => OutcomeView::Fail(why),
            Self::SetupFailed(why) => OutcomeView::SetupFailed(why),
        }
    }
}

/// Execution state of a statement record.
#[derive(Debug, Clone)]
pub enum StatementOutcome {
    /// Skipped before or during reference syntax check; engine did not run.
    Skipped(SkipReason),
    /// Reference query exceeded its timebox; engine did not produce a diff.
    InconclusiveTimebox(String),
    /// Non-syntax, non-timeout reference query error; engine did not run.
    ReferenceFailed(String),
    /// Engine executed the statement and produced a measured wall time (ms).
    Executed {
        engine_ms: f64,
        outcome: ExecutedOutcome,
    },
}

impl StatementOutcome {
    pub fn executed(engine_ms: f64, outcome: ExecutedOutcome) -> Self {
        Self::Executed { engine_ms, outcome }
    }

    pub fn into_record(
        self,
        dataset: &str,
        source: StatementSource,
        statement: String,
        apoc: bool,
    ) -> QueryResult {
        QueryResult::statement(dataset, source, statement, apoc, self)
    }

    pub(crate) fn view(&self) -> OutcomeView<'_> {
        match self {
            Self::Skipped(reason) => OutcomeView::Skipped(reason),
            Self::InconclusiveTimebox(why) => OutcomeView::InconclusiveTimebox(why),
            Self::ReferenceFailed(why) => OutcomeView::Fail(why),
            Self::Executed { outcome, .. } => outcome.view(),
        }
    }

    /// Measured engine wall time in milliseconds when the engine executed.
    pub fn engine_ms(&self) -> Option<f64> {
        match self {
            Self::Executed { engine_ms, .. } => Some(*engine_ms),
            Self::Skipped(_) | Self::InconclusiveTimebox(_) | Self::ReferenceFailed(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum OutcomeClass {
    Pass,
    PassOrderNote,
    Fail,
    SkippedGds,
    SkippedApoc,
    SkippedDialect,
    SetupFailed,
    InconclusiveTimebox,
}

impl OutcomeClass {
    fn is_skip(self) -> bool {
        match self {
            Self::SkippedGds | Self::SkippedApoc | Self::SkippedDialect => true,
            Self::Pass
            | Self::PassOrderNote
            | Self::Fail
            | Self::SetupFailed
            | Self::InconclusiveTimebox => false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum OutcomeView<'a> {
    Pass,
    PassWithOrderNote(&'a str),
    Fail(&'a str),
    Skipped(&'a SkipReason),
    SetupFailed(&'a str),
    InconclusiveTimebox(&'a str),
}

impl<'a> OutcomeView<'a> {
    pub(crate) fn kind(self) -> &'static str {
        match self {
            Self::Pass => "Pass",
            Self::PassWithOrderNote(_) => "OrderNote",
            Self::Fail(_) => "Fail",
            Self::Skipped(_) => "Skip",
            Self::SetupFailed(_) => "SetupFailed",
            Self::InconclusiveTimebox(_) => "Inconclusive",
        }
    }

    pub(crate) fn payload(self) -> Option<&'a str> {
        match self {
            Self::Pass => None,
            Self::PassWithOrderNote(why)
            | Self::Fail(why)
            | Self::SetupFailed(why)
            | Self::InconclusiveTimebox(why) => Some(why),
            Self::Skipped(reason) => Some(reason.text()),
        }
    }

    pub(crate) fn setup_failure(self) -> Option<&'a str> {
        match self {
            Self::SetupFailed(why) => Some(why),
            Self::Pass
            | Self::PassWithOrderNote(_)
            | Self::Fail(_)
            | Self::Skipped(_)
            | Self::InconclusiveTimebox(_) => None,
        }
    }

    pub(crate) fn class(self) -> OutcomeClass {
        match self {
            Self::Pass => OutcomeClass::Pass,
            Self::PassWithOrderNote(_) => OutcomeClass::PassOrderNote,
            Self::Fail(_) => OutcomeClass::Fail,
            Self::Skipped(SkipReason::Gds) => OutcomeClass::SkippedGds,
            Self::Skipped(SkipReason::Apoc) => OutcomeClass::SkippedApoc,
            Self::Skipped(SkipReason::Dialect(_)) => OutcomeClass::SkippedDialect,
            Self::SetupFailed(_) => OutcomeClass::SetupFailed,
            Self::InconclusiveTimebox(_) => OutcomeClass::InconclusiveTimebox,
        }
    }
}

/// Discriminated payload of a [`QueryResult`].
#[derive(Debug, Clone)]
pub enum RecordKind {
    /// Dataset-level infrastructure failure (ADR-0176 kinds 1 and 4).
    DatasetSetupFailed(String),
    /// A statement-bearing record with its source, text, apoc tag, and outcome.
    Statement {
        source: StatementSource,
        statement: String,
        apoc: bool,
        execution: StatementOutcome,
    },
}

impl RecordKind {
    pub(crate) fn view(&self) -> OutcomeView<'_> {
        match self {
            Self::DatasetSetupFailed(why) => OutcomeView::SetupFailed(why),
            Self::Statement { execution, .. } => execution.view(),
        }
    }
}

/// One differential result record.
#[derive(Debug, Clone)]
pub struct QueryResult {
    pub dataset: String,
    pub kind: RecordKind,
}

impl QueryResult {
    /// Construct a dataset-level setup failure record.
    pub fn dataset_setup_failed(dataset: &str, why: String) -> Self {
        Self {
            dataset: dataset.to_string(),
            kind: RecordKind::DatasetSetupFailed(why),
        }
    }

    /// Construct a statement-bearing result record.
    pub fn statement(
        dataset: &str,
        source: StatementSource,
        statement: String,
        apoc: bool,
        execution: StatementOutcome,
    ) -> Self {
        Self {
            dataset: dataset.to_string(),
            kind: RecordKind::Statement {
                source,
                statement,
                apoc,
                execution,
            },
        }
    }

    /// Stable record id (`dataset:adoc-line:sha256-prefix`, with `-` for absent parts).
    pub fn id(&self) -> String {
        match &self.kind {
            RecordKind::DatasetSetupFailed(_) => format!("{}:-:-", self.dataset),
            RecordKind::Statement {
                source, statement, ..
            } => format!("{}:{source}:{}", self.dataset, stmt_hash(statement)),
        }
    }

    /// One-word outcome discriminator for run-to-run diff lines.
    pub fn outcome_kind(&self) -> &'static str {
        self.kind.view().kind()
    }

    /// Outcome explanation, or `None` for a plain pass.
    pub fn outcome_payload(&self) -> Option<&str> {
        self.kind.view().payload()
    }

    /// Infrastructure failure reason when this record fails the run (ADR-0176).
    pub fn setup_failure(&self) -> Option<&str> {
        self.kind.view().setup_failure()
    }

    /// Measured engine wall time in milliseconds when the engine executed.
    pub fn engine_ms(&self) -> Option<f64> {
        self.timed_statement().map(|(ms, _)| ms)
    }

    /// Engine wall time (ms) and statement text when the engine executed this record.
    pub(crate) fn timed_statement(&self) -> Option<(f64, &str)> {
        match &self.kind {
            RecordKind::DatasetSetupFailed(_) => None,
            RecordKind::Statement {
                statement,
                execution,
                ..
            } => execution.engine_ms().map(|ms| (ms, statement.as_str())),
        }
    }
}

pub(crate) fn stmt_hash(statement: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(statement.as_bytes());
    format!(
        "{:08x}",
        u32::from_be_bytes(
            digest[..4]
                .try_into()
                .expect("a SHA-256 digest is 32 bytes, so [..4] is always 4 bytes"),
        )
    )
}

/// Aggregate of one suite run.
#[derive(Debug, Default)]
pub struct Summary {
    counts: std::collections::BTreeMap<OutcomeClass, usize>,
}

impl Summary {
    /// Aggregate a run's records in one pass.
    pub fn of<'a>(results: impl IntoIterator<Item = &'a QueryResult>) -> Self {
        let mut summary = Self::default();
        for r in results {
            summary.record(&r.kind);
        }
        summary
    }

    pub(crate) fn record(&mut self, kind: &RecordKind) {
        *self.counts.entry(kind.view().class()).or_insert(0) += 1;
    }

    pub(crate) fn count(&self, class: OutcomeClass) -> usize {
        self.counts.get(&class).copied().unwrap_or(0)
    }

    pub(crate) fn skipped(&self) -> usize {
        self.counts
            .iter()
            .filter(|(class, _)| class.is_skip())
            .map(|(_, &n)| n)
            .sum()
    }

    /// Whether any record carried an infrastructure setup failure (ADR-0176).
    pub fn has_setup_failures(&self) -> bool {
        self.count(OutcomeClass::SetupFailed) > 0
    }

    /// One human-readable line.
    pub fn line(&self) -> String {
        format!(
            "{} passed ({} with an order-only note), {} failed; skipped: {} gds, {} apoc, \
             {} dialect; {} inconclusive (reference timebox); {} setup failures",
            self.count(OutcomeClass::Pass),
            self.count(OutcomeClass::PassOrderNote),
            self.count(OutcomeClass::Fail),
            self.count(OutcomeClass::SkippedGds),
            self.count(OutcomeClass::SkippedApoc),
            self.count(OutcomeClass::SkippedDialect),
            self.count(OutcomeClass::InconclusiveTimebox),
            self.count(OutcomeClass::SetupFailed),
        )
    }
}

pub(crate) fn group_by_dataset(results: &[QueryResult]) -> Vec<(&str, Vec<&QueryResult>)> {
    crate::group_first_seen(results.iter().map(|r| (r.dataset.as_str(), r)))
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::{ExecutedOutcome, QueryResult, StatementOutcome, StatementSource};

    pub(crate) fn statement_record_with(apoc: bool, execution: StatementOutcome) -> QueryResult {
        QueryResult::statement(
            "ds",
            StatementSource::AdocLine(7),
            "MATCH (n) RETURN n".to_string(),
            apoc,
            execution,
        )
    }

    pub(crate) fn statement_record(execution: StatementOutcome) -> QueryResult {
        statement_record_with(false, execution)
    }

    pub(crate) fn apoc_record(execution: StatementOutcome) -> QueryResult {
        statement_record_with(true, execution)
    }

    pub(crate) fn executed_record(outcome: ExecutedOutcome, engine_ms: f64) -> QueryResult {
        statement_record(StatementOutcome::executed(engine_ms, outcome))
    }

    pub(crate) fn dataset_setup_failed(why: &str) -> QueryResult {
        QueryResult::dataset_setup_failed("ds", why.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::{dataset_setup_failed, executed_record, statement_record};
    use super::*;

    #[test]
    fn stmt_hash_is_sha256_derived() {
        assert_eq!(stmt_hash("MATCH (n) RETURN n"), "a6f6d0e8");
    }

    #[test]
    fn record_id_combines_dataset_line_and_statement_hash() {
        assert_eq!(
            executed_record(ExecutedOutcome::Pass, 1.0).id(),
            "ds:7:a6f6d0e8"
        );
    }

    #[test]
    fn pull_verification_record_id_renders_dash_line_and_stmt_hash() {
        let r = QueryResult::statement(
            "ds",
            StatementSource::PullVerification,
            "MATCH (n) RETURN n".to_string(),
            false,
            StatementOutcome::executed(2.5, ExecutedOutcome::Pass),
        );
        assert_eq!(r.id(), "ds:-:a6f6d0e8");
    }

    #[test]
    fn dataset_setup_failed_record_id_carries_no_fake_fields() {
        let r = dataset_setup_failed("pull failed");
        assert_eq!(r.id(), "ds:-:-");
        assert_eq!(r.outcome_kind(), "SetupFailed");
        assert_eq!(r.outcome_payload(), Some("pull failed"));
        assert_eq!(r.setup_failure(), Some("pull failed"));
        assert_eq!(r.engine_ms(), None);
    }

    #[test]
    fn outcome_kind_payload_timing_and_setup_failure_cover_every_variant() {
        let pass = executed_record(ExecutedOutcome::Pass, 1.5);
        assert_eq!(pass.outcome_kind(), "Pass");
        assert_eq!(pass.outcome_payload(), None);
        assert_eq!(pass.setup_failure(), None);
        assert_eq!(pass.engine_ms(), Some(1.5));

        let cases = [
            (
                executed_record(
                    ExecutedOutcome::PassWithOrderNote("list order differs".into()),
                    2.0,
                ),
                "OrderNote",
                "list order differs",
                Some(2.0),
                None,
            ),
            (
                executed_record(ExecutedOutcome::Fail("row 2 differs".into()), 3.0),
                "Fail",
                "row 2 differs",
                Some(3.0),
                None,
            ),
            (
                executed_record(ExecutedOutcome::SetupFailed("count mismatch".into()), 4.0),
                "SetupFailed",
                "count mismatch",
                Some(4.0),
                Some("count mismatch"),
            ),
            (
                statement_record(StatementOutcome::ReferenceFailed("db missing".into())),
                "Fail",
                "db missing",
                None,
                None,
            ),
            (
                statement_record(StatementOutcome::InconclusiveTimebox(
                    "reference timeout".into(),
                )),
                "Inconclusive",
                "reference timeout",
                None,
                None,
            ),
            (
                statement_record(StatementOutcome::Skipped(SkipReason::Dialect(
                    "no USE in CE",
                ))),
                "Skip",
                "no USE in CE",
                None,
                None,
            ),
            (
                statement_record(StatementOutcome::Skipped(SkipReason::Gds)),
                "Skip",
                "Gds",
                None,
                None,
            ),
            (
                statement_record(StatementOutcome::Skipped(SkipReason::Apoc)),
                "Skip",
                "Apoc",
                None,
                None,
            ),
            (
                dataset_setup_failed("pull failed"),
                "SetupFailed",
                "pull failed",
                None,
                Some("pull failed"),
            ),
        ];

        for (record, kind, payload, expected_ms, expected_setup_failure) in cases {
            assert_eq!(record.outcome_kind(), kind);
            assert_eq!(record.outcome_payload(), Some(payload));
            assert_eq!(record.setup_failure(), expected_setup_failure);
            assert_eq!(record.engine_ms(), expected_ms);
        }
    }

    #[test]
    fn summary_counts_every_record_kind_and_outcome_variant() {
        let results = vec![
            executed_record(ExecutedOutcome::Pass, 1.0),
            executed_record(ExecutedOutcome::PassWithOrderNote("list order".into()), 2.0),
            executed_record(ExecutedOutcome::Fail("diff".into()), 3.0),
            executed_record(ExecutedOutcome::SetupFailed("count mismatch".into()), 4.0),
            statement_record(StatementOutcome::ReferenceFailed("ref err".into())),
            statement_record(StatementOutcome::InconclusiveTimebox("20s".into())),
            statement_record(StatementOutcome::Skipped(SkipReason::Gds)),
            statement_record(StatementOutcome::Skipped(SkipReason::Apoc)),
            statement_record(StatementOutcome::Skipped(SkipReason::Dialect("why"))),
            dataset_setup_failed("pull failed"),
        ];
        let s = Summary::of(&results);
        assert_eq!(s.count(OutcomeClass::Pass), 1);
        assert_eq!(s.count(OutcomeClass::PassOrderNote), 1);
        assert_eq!(s.count(OutcomeClass::Fail), 2);
        assert_eq!(s.count(OutcomeClass::SkippedGds), 1);
        assert_eq!(s.count(OutcomeClass::SkippedApoc), 1);
        assert_eq!(s.count(OutcomeClass::SkippedDialect), 1);
        assert_eq!(s.skipped(), 3);
        assert_eq!(s.count(OutcomeClass::InconclusiveTimebox), 1);
        assert_eq!(s.count(OutcomeClass::SetupFailed), 2);
        assert!(s.has_setup_failures());
    }

    #[test]
    fn group_by_dataset_keeps_first_seen_order() {
        let mut other = executed_record(ExecutedOutcome::Pass, 1.0);
        other.dataset = "other".to_string();
        let results = vec![
            executed_record(ExecutedOutcome::Pass, 1.0),
            other,
            executed_record(ExecutedOutcome::Fail("row 2 differs".into()), 2.0),
        ];
        let groups = group_by_dataset(&results);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0, "ds");
        assert_eq!(groups[0].1.len(), 2);
        assert_eq!(groups[1].0, "other");
        assert_eq!(groups[1].1.len(), 1);
    }
}
