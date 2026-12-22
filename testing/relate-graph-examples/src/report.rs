//! All outcome-to-text rendering (ADR-0144): per-record lines, the run-level
//! report document, and the apoc capture over [`crate::record`].
//!
//! Per ADR-0176 the nightly is report-only: only setup failures fail the run;
//! diffs, order-only notes, skips and inconclusive reference timeboxes are
//! reported, never gated on.

use crate::record::{
    group_by_dataset, OutcomeClass, OutcomeView, QueryResult, RecordKind, StatementSource, Summary,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ReportSection {
    NotTested,
    Findings,
}

impl ReportSection {
    fn heading(self) -> &'static str {
        match self {
            Self::NotTested => "\nNOT TESTED (setup failed)\n",
            Self::Findings => "\nFINDINGS\n",
        }
    }
}

fn setup_failed_line(dataset: &str, why: &str) -> String {
    format!("SETUP-FAILED {dataset} — {why}\n")
}

impl QueryResult {
    pub(crate) fn report_line(&self) -> Option<(ReportSection, String)> {
        match &self.kind {
            RecordKind::DatasetSetupFailed(why) => Some((
                ReportSection::NotTested,
                setup_failed_line(&self.dataset, why),
            )),
            RecordKind::Statement {
                statement,
                execution,
                ..
            } => {
                let (tag, payload) = match execution.view() {
                    OutcomeView::Pass => return None,
                    OutcomeView::SetupFailed(why) => {
                        return Some((
                            ReportSection::NotTested,
                            setup_failed_line(&self.dataset, why),
                        ));
                    }
                    OutcomeView::PassWithOrderNote(note) => ("ORDER-ONLY", note),
                    OutcomeView::Fail(why) => ("DIFF", why),
                    OutcomeView::Skipped(reason) => ("SKIP", reason.text()),
                    OutcomeView::InconclusiveTimebox(why) => ("INCONCLUSIVE", why),
                };
                Some((
                    ReportSection::Findings,
                    entry(tag, &self.id(), statement, payload),
                ))
            }
        }
    }

    pub(crate) fn outcome_line(&self) -> String {
        match self.kind.view() {
            OutcomeView::Pass => "pass".to_string(),
            OutcomeView::PassWithOrderNote(note) => format!("pass (order-only: {note})"),
            OutcomeView::Fail(why) => format!("fail: {why}"),
            OutcomeView::Skipped(reason) => format!("skipped: {reason}"),
            OutcomeView::SetupFailed(why) => format!("setup failed: {why}"),
            OutcomeView::InconclusiveTimebox(why) => format!("inconclusive: {why}"),
        }
    }
}

/// One stable run-to-run diff line (`OUT <id> <kind>[ <payload>]`), with
/// newlines in the payload collapsed to spaces so each record stays on one line.
pub fn diff_line(result: &QueryResult) -> String {
    let suffix = result
        .outcome_payload()
        .map(|p| format!(" {}", p.replace('\n', " ")))
        .unwrap_or_default();
    format!("OUT {} {}{suffix}", result.id(), result.outcome_kind())
}

fn entry(tag: &str, id: &str, statement: &str, payload: impl std::fmt::Display) -> String {
    format!("{tag} {id} — {payload}\n{}", indent_statement(statement))
}

/// Indent every statement line two spaces (trailing newline included), so
/// a multi-line statement reads as one block under its entry header.
fn indent_statement(statement: &str) -> String {
    let mut out = String::new();
    for line in statement.lines() {
        out.push_str("  ");
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// One row of the per-dataset rollup: the dataset's aggregate counts.
struct DatasetRow {
    name: String,
    summary: Summary,
}

impl DatasetRow {
    /// All skip reasons folded into one column.
    fn skipped(&self) -> usize {
        self.summary.skipped()
    }

    /// `FAILED` when the dataset's setup failed (it went untested), else
    /// `ok`.
    fn setup_status(&self) -> &'static str {
        if self.summary.has_setup_failures() {
            "FAILED"
        } else {
            "ok"
        }
    }
}

const DATASET_COLUMNS: [crate::table::Column<DatasetRow>; 7] = [
    crate::table::Column {
        header: "dataset",
        markdown_separator: "---",
        cell: |r| r.name.clone(),
    },
    crate::table::Column {
        header: "passed",
        markdown_separator: "---:",
        cell: |r| r.summary.count(OutcomeClass::Pass).to_string(),
    },
    crate::table::Column {
        header: "order-only",
        markdown_separator: "---:",
        cell: |r| r.summary.count(OutcomeClass::PassOrderNote).to_string(),
    },
    crate::table::Column {
        header: "failed",
        markdown_separator: "---:",
        cell: |r| r.summary.count(OutcomeClass::Fail).to_string(),
    },
    crate::table::Column {
        header: "inconclusive",
        markdown_separator: "---:",
        cell: |r| {
            r.summary
                .count(OutcomeClass::InconclusiveTimebox)
                .to_string()
        },
    },
    crate::table::Column {
        header: "skipped",
        markdown_separator: "---:",
        cell: |r| r.skipped().to_string(),
    },
    crate::table::Column {
        header: "setup",
        markdown_separator: "---",
        cell: |r| r.setup_status().to_string(),
    },
];

/// Group a run's records by dataset into rollup rows, in first-seen (run)
/// order — one derivation ([`group_by_dataset`]), one aggregate.
fn dataset_rows(results: &[QueryResult]) -> Vec<DatasetRow> {
    group_by_dataset(results)
        .into_iter()
        .map(|(name, rows)| DatasetRow {
            name: name.to_string(),
            summary: Summary::of(rows),
        })
        .collect()
}

/// Render the run-level report document, triage-first.
pub fn render_run(results: &[QueryResult], summary: &Summary) -> String {
    let mut text = format!("{}\n\n", summary.line());
    text.push_str(&crate::table::render_text(
        &DATASET_COLUMNS,
        &dataset_rows(results),
    ));
    let mut sections: std::collections::BTreeMap<ReportSection, String> =
        std::collections::BTreeMap::new();
    for (section, line) in results.iter().filter_map(QueryResult::report_line) {
        sections.entry(section).or_default().push_str(&line);
    }
    for (section, body) in sections {
        text.push_str(section.heading());
        text.push_str(&body);
    }
    text.push_str(&crate::timings::render_timings(results));
    text
}

/// Markdown rendering of the run summary and per-dataset rollup.
pub fn render_summary_markdown(results: &[QueryResult], summary: &Summary) -> String {
    let mut md = format!("## Graph-examples differential\n\n{}\n\n", summary.line());
    md.push_str(&crate::table::render_markdown(
        &DATASET_COLUMNS,
        &dataset_rows(results),
    ));
    md.push_str(&crate::timings::summary_markdown_section(results));
    md
}

/// Render the apoc capture (ADR-0144), or `None` when no record is apoc-classified.
pub fn render_apoc_capture(results: &[QueryResult], apoc_enabled: bool) -> Option<String> {
    let apoc_results: Vec<(&QueryResult, StatementSource, &str)> = results
        .iter()
        .filter_map(|r| match &r.kind {
            RecordKind::Statement {
                source,
                statement,
                apoc: true,
                ..
            } => Some((r, *source, statement.as_str())),
            _ => None,
        })
        .collect();
    if apoc_results.is_empty() {
        return None;
    }
    let mut text = format!(
        "# apoc capture ({} statements, flag {})\n",
        apoc_results.len(),
        if apoc_enabled { "on" } else { "off" }
    );
    for (r, source, statement) in &apoc_results {
        text.push_str(&format!(
            "{} {}:{source} — {statement}\n",
            r.outcome_line(),
            r.dataset,
        ));
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::fixtures::{
        apoc_record, dataset_setup_failed, executed_record, statement_record,
    };
    use crate::record::{ExecutedOutcome, SkipReason, StatementOutcome};

    #[test]
    fn summary_counts_by_skip_reason() {
        let mut s = Summary::default();
        s.record(&executed_record(ExecutedOutcome::Pass, 1.0).kind);
        s.record(&executed_record(ExecutedOutcome::Fail("x".into()), 1.0).kind);
        s.record(&statement_record(StatementOutcome::Skipped(SkipReason::Gds)).kind);
        s.record(&statement_record(StatementOutcome::Skipped(SkipReason::Apoc)).kind);
        s.record(&statement_record(StatementOutcome::Skipped(SkipReason::Dialect("why"))).kind);
        s.record(
            &executed_record(ExecutedOutcome::PassWithOrderNote("list order".into()), 1.0).kind,
        );
        s.record(&dataset_setup_failed("pull failed").kind);
        s.record(&statement_record(StatementOutcome::InconclusiveTimebox("20s".into())).kind);
        assert_eq!(
            s.line(),
            "1 passed (1 with an order-only note), 1 failed; skipped: 1 gds, 1 apoc, 1 dialect; \
             1 inconclusive (reference timebox); 1 setup failures"
        );
    }

    #[test]
    fn summary_of_aggregates_in_one_pass() {
        let results = vec![
            executed_record(ExecutedOutcome::Pass, 1.0),
            executed_record(ExecutedOutcome::PassWithOrderNote("list order".into()), 2.0),
            executed_record(ExecutedOutcome::Fail("x".into()), 3.0),
            apoc_record(StatementOutcome::Skipped(SkipReason::Apoc)),
            statement_record(StatementOutcome::InconclusiveTimebox("20s".into())),
        ];
        let s = Summary::of(&results);
        assert_eq!(
            s.line(),
            "1 passed (1 with an order-only note), 1 failed; skipped: 0 gds, 1 apoc, 0 dialect; \
             1 inconclusive (reference timebox); 0 setup failures"
        );
    }

    #[test]
    fn report_line_covers_each_variant() {
        assert_eq!(
            executed_record(ExecutedOutcome::Pass, 1.0).report_line(),
            None
        );
        assert_eq!(
            executed_record(ExecutedOutcome::PassWithOrderNote("list order".into()), 1.0)
                .report_line(),
            Some((
                ReportSection::Findings,
                "ORDER-ONLY ds:7:a6f6d0e8 — list order\n  MATCH (n) RETURN n\n".to_string()
            ))
        );
        assert_eq!(
            executed_record(ExecutedOutcome::Fail("row 2 differs".into()), 1.0).report_line(),
            Some((
                ReportSection::Findings,
                "DIFF ds:7:a6f6d0e8 — row 2 differs\n  MATCH (n) RETURN n\n".to_string()
            ))
        );
        assert_eq!(
            statement_record(StatementOutcome::ReferenceFailed("db missing".into())).report_line(),
            Some((
                ReportSection::Findings,
                "DIFF ds:7:a6f6d0e8 — db missing\n  MATCH (n) RETURN n\n".to_string()
            ))
        );
        assert_eq!(
            statement_record(StatementOutcome::Skipped(SkipReason::Gds)).report_line(),
            Some((
                ReportSection::Findings,
                "SKIP ds:7:a6f6d0e8 — Gds\n  MATCH (n) RETURN n\n".to_string()
            ))
        );
        assert_eq!(
            statement_record(StatementOutcome::Skipped(SkipReason::Dialect(
                "browser command"
            )))
            .report_line(),
            Some((
                ReportSection::Findings,
                "SKIP ds:7:a6f6d0e8 — browser command\n  MATCH (n) RETURN n\n".to_string()
            ))
        );
        assert_eq!(
            executed_record(ExecutedOutcome::SetupFailed("pull failed".into()), 1.0).report_line(),
            Some((
                ReportSection::NotTested,
                "SETUP-FAILED ds — pull failed\n".to_string()
            ))
        );
        assert_eq!(
            statement_record(StatementOutcome::InconclusiveTimebox("20s".into())).report_line(),
            Some((
                ReportSection::Findings,
                "INCONCLUSIVE ds:7:a6f6d0e8 — 20s\n  MATCH (n) RETURN n\n".to_string()
            ))
        );
    }

    #[test]
    fn diff_line_formats_outcomes_and_collapses_newlines() {
        assert_eq!(
            diff_line(&executed_record(ExecutedOutcome::Pass, 1.0)),
            "OUT ds:7:a6f6d0e8 Pass"
        );
        assert_eq!(
            diff_line(&executed_record(
                ExecutedOutcome::Fail("line 1\nline 2".into()),
                1.0
            )),
            "OUT ds:7:a6f6d0e8 Fail line 1 line 2"
        );
        assert_eq!(
            diff_line(&dataset_setup_failed("pull\nfailed")),
            "OUT ds:-:- SetupFailed pull failed"
        );
    }

    #[test]
    fn diff_entry_prints_the_id_and_the_full_statement() {
        let r = QueryResult::statement(
            "ds",
            StatementSource::AdocLine(7),
            "// find the cast\nMATCH (p:Person)\nRETURN p.name".to_string(),
            false,
            StatementOutcome::executed(1.0, ExecutedOutcome::Fail("row 0 differs".into())),
        );
        assert_eq!(
            r.report_line(),
            Some((
                ReportSection::Findings,
                format!(
                    "DIFF {} — row 0 differs\n  // find the cast\n  MATCH (p:Person)\n  \
                     RETURN p.name\n",
                    r.id()
                )
            ))
        );
    }

    #[test]
    fn dataset_setup_failed_report_line_carries_no_fake_fields() {
        assert_eq!(
            dataset_setup_failed("pull failed").report_line(),
            Some((
                ReportSection::NotTested,
                "SETUP-FAILED ds — pull failed\n".to_string()
            ))
        );
    }

    #[test]
    fn render_run_starts_with_summary_rollup_then_not_tested() {
        let untested = QueryResult::dataset_setup_failed("pole", "pull failed".to_string());
        let results = vec![
            executed_record(ExecutedOutcome::Pass, 1.0),
            executed_record(ExecutedOutcome::Fail("row 2 differs".into()), 2.0),
            apoc_record(StatementOutcome::Skipped(SkipReason::Apoc)),
            untested,
        ];
        let summary = Summary::of(&results);
        assert_eq!(
            render_run(&results, &summary),
            concat!(
                "1 passed (0 with an order-only note), 1 failed; skipped: 0 gds, 1 apoc, 0 dialect; ",
                "0 inconclusive (reference timebox); 1 setup failures\n",
                "\n",
                "dataset  passed  order-only  failed  inconclusive  skipped  setup\n",
                "ds       1       0           1       0             1        ok\n",
                "pole     0       0           0       0             0        FAILED\n",
                "\n",
                "NOT TESTED (setup failed)\n",
                "SETUP-FAILED pole — pull failed\n",
                "\n",
                "FINDINGS\n",
                "DIFF ds:7:a6f6d0e8 — row 2 differs\n  MATCH (n) RETURN n\n",
                "SKIP ds:7:a6f6d0e8 — Apoc\n  MATCH (n) RETURN n\n",
                "\n",
                "ENGINE QUERY TIMINGS (ms)\n",
                "dataset  queries  p50  p95  max\n",
                "ds       2        1.0  2.0  2.0\n",
                "\n",
                "SLOWEST QUERIES (top 10)\n",
                "      2.0  ds:7:a6f6d0e8  MATCH (n) RETURN n\n",
                "      1.0  ds:7:a6f6d0e8  MATCH (n) RETURN n\n",
            )
        );
    }

    #[test]
    fn render_run_omits_not_tested_when_every_dataset_ran() {
        let results = vec![
            executed_record(ExecutedOutcome::Pass, 1.0),
            executed_record(ExecutedOutcome::Fail("row 2 differs".into()), 2.0),
        ];
        let summary = Summary::of(&results);
        let text = render_run(&results, &summary);
        assert!(!text.contains("NOT TESTED"), "{text}");
        assert!(text.starts_with(&summary.line()), "{text}");
    }

    #[test]
    fn render_run_includes_pull_verification_setup_failure_in_not_tested_and_timings() {
        let mismatch = QueryResult::statement(
            "movies",
            StatementSource::PullVerification,
            "pull verification: MATCH (n) RETURN count(n) AS c".to_string(),
            false,
            StatementOutcome::executed(
                3.5,
                ExecutedOutcome::SetupFailed("pull-verification count mismatch".into()),
            ),
        );
        let results = vec![mismatch];
        let summary = Summary::of(&results);
        let text = render_run(&results, &summary);
        assert!(text.contains(
            "NOT TESTED (setup failed)\nSETUP-FAILED movies — pull-verification count mismatch\n"
        ));
        assert!(text.contains("dataset  queries  p50  p95  max\nmovies   1        3.5  3.5  3.5\n"));
        assert!(text.contains("      3.5  movies:-:"));
    }

    #[test]
    fn render_summary_markdown_renders_summary_and_rollup_table() {
        let untested = QueryResult::dataset_setup_failed("pole", "pull failed".to_string());
        let results = vec![
            executed_record(ExecutedOutcome::Pass, 1.0),
            executed_record(ExecutedOutcome::Fail("row 2 differs".into()), 2.0),
            untested,
        ];
        let summary = Summary::of(&results);
        assert_eq!(
            render_summary_markdown(&results, &summary),
            "## Graph-examples differential\n\
             \n\
             1 passed (0 with an order-only note), 1 failed; skipped: 0 gds, 0 apoc, 0 dialect; \
             0 inconclusive (reference timebox); 1 setup failures\n\
             \n\
             | dataset | passed | order-only | failed | inconclusive | skipped | setup |\n\
             | --- | ---: | ---: | ---: | ---: | ---: | --- |\n\
             | ds | 1 | 0 | 1 | 0 | 0 | ok |\n\
             | pole | 0 | 0 | 0 | 0 | 0 | FAILED |\n\
             \n\
             ## Engine query timings (ms)\n\
             \n\
             | dataset | queries | p50 | p95 | max |\n\
             | --- | ---: | ---: | ---: | ---: |\n\
             | ds | 2 | 1.0 | 2.0 | 2.0 |\n"
        );
    }

    #[test]
    fn render_apoc_capture_lists_apoc_records_only() {
        let results = vec![
            executed_record(ExecutedOutcome::Pass, 1.0),
            apoc_record(StatementOutcome::executed(
                2.0,
                ExecutedOutcome::Fail("row 2 differs".into()),
            )),
            apoc_record(StatementOutcome::Skipped(SkipReason::Apoc)),
            dataset_setup_failed("pull failed"),
        ];
        assert_eq!(
            render_apoc_capture(&results, false),
            Some(
                "# apoc capture (2 statements, flag off)\n\
                 fail: row 2 differs ds:7 — MATCH (n) RETURN n\n\
                 skipped: Apoc ds:7 — MATCH (n) RETURN n\n"
                    .to_string()
            )
        );
        assert!(render_apoc_capture(&results, true)
            .expect("apoc-classified records exist")
            .starts_with("# apoc capture (2 statements, flag on)\n"));
    }

    #[test]
    fn render_apoc_capture_is_none_without_apoc_records() {
        let results = vec![
            executed_record(ExecutedOutcome::Pass, 1.0),
            executed_record(ExecutedOutcome::Fail("row 2 differs".into()), 2.0),
            dataset_setup_failed("pull failed"),
        ];
        assert_eq!(render_apoc_capture(&results, false), None);
        assert_eq!(render_apoc_capture(&results, true), None);
        assert_eq!(render_apoc_capture(&[], false), None);
    }
}
