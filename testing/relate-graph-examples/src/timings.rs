//! Engine-side query timing statistics for the differential run: the
//! per-dataset p50/p95/max table, the slowest statements, and the outlier
//! itemization over [`crate::record::QueryResult`] records.

use crate::record::QueryResult;

#[derive(Clone, Copy)]
struct TimedStatement<'a> {
    engine_ms: f64,
    record: &'a QueryResult,
    statement: &'a str,
}

pub(crate) fn render_timings(results: &[QueryResult]) -> String {
    let timed = timed_records(results);
    let rows = timing_summary_rows(&timed);
    if rows.is_empty() {
        return String::new();
    }
    let mut text = String::from("\nENGINE QUERY TIMINGS (ms)\n");
    text.push_str(&crate::table::render_text(&TIMING_COLUMNS, &rows));
    let mut slowest = timed;
    slowest.sort_by(|a, b| b.engine_ms.total_cmp(&a.engine_ms));
    text.push_str(&format!("\nSLOWEST QUERIES (top {SLOWEST_SHOWN})\n"));
    for item in slowest.iter().take(SLOWEST_SHOWN) {
        text.push_str(&timing_line(*item));
    }
    let flagged: Vec<TimedStatement<'_>> = slowest
        .iter()
        .filter(|item| item.engine_ms > OUTLIER_MS)
        .copied()
        .collect();
    if !flagged.is_empty() {
        text.push_str(&format!("\nTIMED QUERIES OVER {OUTLIER_MS:.0} ms\n"));
        for item in flagged {
            text.push_str(&timing_line(item));
        }
    }
    text
}

/// The outlier threshold (ms) — the one definition the outlier section's
/// filter and its header share, so the number and the text cannot drift.
const OUTLIER_MS: f64 = 100.0;

/// How many slowest statements the top list shows — the one definition the
/// header and the `take` share.
const SLOWEST_SHOWN: usize = 10;

fn timing_line(item: TimedStatement<'_>) -> String {
    format!(
        "{:9.1}  {}  {}\n",
        item.engine_ms,
        item.record.id(),
        item.statement
    )
}

fn timed_records(results: &[QueryResult]) -> Vec<TimedStatement<'_>> {
    results
        .iter()
        .filter_map(|record| {
            let (engine_ms, statement) = record.timed_statement()?;
            Some(TimedStatement {
                engine_ms,
                record,
                statement,
            })
        })
        .collect()
}

fn timing_rows<'a>(timed: &[TimedStatement<'a>]) -> Vec<(&'a str, Vec<f64>)> {
    let mut groups = crate::group_first_seen(
        timed
            .iter()
            .map(|t| (t.record.dataset.as_str(), t.engine_ms)),
    );
    for (_, times) in &mut groups {
        times.sort_by(|a, b| a.total_cmp(b));
    }
    groups
}

/// One dataset's timing stats, named (never a positional tuple of three
/// same-typed f64s).
struct DatasetStats {
    n: usize,
    p50: f64,
    p95: f64,
    max: f64,
}

/// The per-dataset stats over one dataset's ascending timings — the
/// single derivation both renderers consume, so a new stat lands in both
/// with one edit.
fn dataset_timing_stats(ascending: &[f64]) -> DatasetStats {
    DatasetStats {
        n: ascending.len(),
        p50: rank_of(ascending, 0.50),
        p95: rank_of(ascending, 0.95),
        max: ascending[ascending.len() - 1],
    }
}

/// Nearest-rank value over a non-empty **already-ascending** slice —
/// no sort, no copy, just the index — via the workspace's one
/// nearest-rank definition (relate-test-support; the sorting
/// `percentile` beside it is the general form).
fn rank_of(ascending: &[f64], p: f64) -> f64 {
    ascending[relate_test_support::nearest_rank(ascending.len(), p)]
}

struct TimingRow {
    dataset: String,
    stats: DatasetStats,
}

const TIMING_COLUMNS: [crate::table::Column<TimingRow>; 5] = [
    crate::table::Column {
        header: "dataset",
        markdown_separator: "---",
        cell: |r| r.dataset.clone(),
    },
    crate::table::Column {
        header: "queries",
        markdown_separator: "---:",
        cell: |r| r.stats.n.to_string(),
    },
    crate::table::Column {
        header: "p50",
        markdown_separator: "---:",
        cell: |r| format!("{:.1}", r.stats.p50),
    },
    crate::table::Column {
        header: "p95",
        markdown_separator: "---:",
        cell: |r| format!("{:.1}", r.stats.p95),
    },
    crate::table::Column {
        header: "max",
        markdown_separator: "---:",
        cell: |r| format!("{:.1}", r.stats.max),
    },
];

fn timing_summary_rows(timed: &[TimedStatement<'_>]) -> Vec<TimingRow> {
    timing_rows(timed)
        .into_iter()
        .map(|(dataset, ms)| TimingRow {
            dataset: dataset.to_string(),
            stats: dataset_timing_stats(&ms),
        })
        .collect()
}

pub(crate) fn summary_markdown_section(results: &[QueryResult]) -> String {
    let rows = timing_summary_rows(&timed_records(results));
    if rows.is_empty() {
        return String::new();
    }
    format!(
        "\n## Engine query timings (ms)\n\n{}",
        crate::table::render_markdown(&TIMING_COLUMNS, &rows)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::fixtures::{dataset_setup_failed, executed_record, statement_record};
    use crate::record::{ExecutedOutcome, SkipReason, StatementOutcome, StatementSource};

    #[test]
    fn timing_renders_per_dataset_stats_and_slowest_queries() {
        let results = vec![
            executed_record(ExecutedOutcome::Pass, 1.0),
            executed_record(ExecutedOutcome::Pass, 5.0),
            executed_record(
                ExecutedOutcome::PassWithOrderNote("list order".into()),
                10.0,
            ),
            statement_record(StatementOutcome::Skipped(SkipReason::Gds)),
            QueryResult::statement(
                "other",
                StatementSource::PullVerification,
                "pull verification: MATCH (n) RETURN count(n) AS c".to_string(),
                false,
                StatementOutcome::executed(2.0, ExecutedOutcome::Pass),
            ),
        ];
        let text = render_timings(&results);
        assert!(text.contains(
            "ENGINE QUERY TIMINGS (ms)\n\
             dataset  queries  p50  p95   max\n\
             ds       3        5.0  10.0  10.0\n\
             other    1        2.0  2.0   2.0\n"
        ));
        let slowest_marker = format!("\nSLOWEST QUERIES (top {SLOWEST_SHOWN})\n");
        let slowest = text.split(slowest_marker.as_str()).nth(1).unwrap();
        assert!(slowest.starts_with("     10.0  ds:7:"));
        assert!(!slowest.contains("SKIP"));
        let outlier_marker = format!("TIMED QUERIES OVER {OUTLIER_MS:.0} ms\n");
        assert!(!text.contains(&outlier_marker));
        let flagged = render_timings(&[
            executed_record(ExecutedOutcome::Pass, 250.0),
            executed_record(ExecutedOutcome::Pass, 5.0),
            executed_record(ExecutedOutcome::Fail("relate error".into()), 300.0),
        ]);
        let over = flagged.split(outlier_marker.as_str()).nth(1).unwrap();
        assert!(over.starts_with("    300.0  ds:7:"));
        assert!(!over.contains("    5.0  "));
        let untimed = [
            statement_record(StatementOutcome::Skipped(SkipReason::Gds)),
            statement_record(StatementOutcome::InconclusiveTimebox("20s".into())),
            statement_record(StatementOutcome::ReferenceFailed("db missing".into())),
            dataset_setup_failed("pull failed"),
        ];
        assert_eq!(render_timings(&untimed), "");
    }

    #[test]
    fn summary_markdown_section_matches_the_text_stats() {
        let results = vec![
            executed_record(ExecutedOutcome::Pass, 4.0),
            executed_record(ExecutedOutcome::Pass, 2.0),
        ];
        let md = summary_markdown_section(&results);
        assert!(md.contains("## Engine query timings (ms)"));
        assert!(md.contains("| ds | 2 | 2.0 | 4.0 | 4.0 |"));
        assert_eq!(
            summary_markdown_section(&[
                statement_record(StatementOutcome::Skipped(SkipReason::Gds)),
                dataset_setup_failed("pull failed"),
            ]),
            ""
        );
    }
}
