//! Report model, rendering, and comparison for the shape matrix.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use relate_datasets::report::mib;
use relate_test_support::percentile;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use super::Cell;

/// One timed round of a cell: elapsed milliseconds and heap high water.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundSample {
    pub time_ms: f64,
    pub heap_peak_bytes: u64,
}

/// Non-empty sequence of measured rounds for a cell.
#[derive(Debug, Clone, PartialEq)]
pub struct RoundSamples {
    first: RoundSample,
    rest: Vec<RoundSample>,
}

impl RoundSamples {
    pub fn new(first: RoundSample, rest: Vec<RoundSample>) -> Self {
        Self { first, rest }
    }

    pub fn push(&mut self, sample: RoundSample) {
        self.rest.push(sample);
    }

    pub fn iter(&self) -> impl Iterator<Item = &RoundSample> {
        std::iter::once(&self.first).chain(self.rest.iter())
    }

    pub fn times_ms(&self) -> Vec<f64> {
        self.iter().map(|s| s.time_ms).collect()
    }

    pub fn summary(&self) -> Summary {
        let times = self.times_ms();
        let heap: Vec<f64> = self.iter().map(|s| s.heap_peak_bytes as f64).collect();
        let median = percentile(&times, 0.5);
        let (p10, p90) = (percentile(&times, 0.1), percentile(&times, 0.9));
        Summary {
            median_ms: median,
            p10_ms: p10,
            p90_ms: p90,
            min_ms: percentile(&times, 0.0),
            spread_pct: if median > 0.0 {
                (p90 - p10) / median * 100.0
            } else {
                0.0
            },
            heap_peak_mb: mib(percentile(&heap, 0.5).round() as u64),
        }
    }
}

/// Measured data of one matrix cell that passed the budget gate.
#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredCell {
    /// The driver rows the cell ran with (cut by the budget).
    pub persons: usize,
    pub starts_distinct: usize,
    /// Total estimated path visits (`visits_per_start * persons`).
    pub est_visits: f64,
    /// The answer: `count(*)` for a count cell, the row count otherwise.
    pub answer: i64,
    pub rounds: RoundSamples,
}

/// Measured or skipped outcome of one matrix cell.
#[derive(Debug, Clone, PartialEq)]
pub enum CellOutcome {
    Skipped {
        visits_per_start: f64,
        reason: String,
    },
    Measured(MeasuredCell),
}

/// One measured (or skipped) cell.
#[derive(Debug, Clone, PartialEq)]
pub struct CellResult {
    pub cell: Cell,
    pub outcome: CellOutcome,
}

/// Percentile summary of one cell's rounds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summary {
    pub median_ms: f64,
    pub p10_ms: f64,
    pub p90_ms: f64,
    pub min_ms: f64,
    /// `(p90 - p10) / median` in percent: the noise estimate.
    pub spread_pct: f64,
    pub heap_peak_mb: f64,
}

/// The measured report.
pub struct Report {
    pub label: String,
    pub requested_persons: usize,
    pub rounds: usize,
    pub results: Vec<CellResult>,
    /// `(group name, process peak RSS bytes after the group)`.
    pub group_rss: Vec<(String, Option<u64>)>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ReportWire {
    label: String,
    requested_persons: usize,
    rounds: usize,
    cells: Vec<CellWire>,
    groups: Vec<GroupRssWire>,
}

#[derive(Debug, Serialize, Deserialize)]
struct GroupRssWire {
    group: String,
    process_peak_rss_bytes: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct CellWire {
    id: String,
    topology: String,
    fanout: u32,
    starts: String,
    hops: String,
    typing: String,
    direction: String,
    consumer: String,
    query: String,
    #[serde(flatten)]
    outcome: CellOutcomeWire,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum CellOutcomeWire {
    Measured {
        driver_rows: usize,
        starts_distinct: usize,
        est_visits: f64,
        answer: i64,
        median_ms: f64,
        p10_ms: f64,
        p90_ms: f64,
        min_ms: f64,
        spread_pct: f64,
        heap_peak_mb: f64,
        times_ms: Vec<f64>,
    },
    Skipped {
        visits_per_start: f64,
        skipped: String,
    },
}

impl From<&Report> for ReportWire {
    fn from(report: &Report) -> Self {
        let cells = report
            .results
            .iter()
            .map(|r| {
                let c = &r.cell;
                let outcome = match &r.outcome {
                    CellOutcome::Skipped {
                        visits_per_start,
                        reason,
                    } => CellOutcomeWire::Skipped {
                        visits_per_start: *visits_per_start,
                        skipped: reason.clone(),
                    },
                    CellOutcome::Measured(m) => {
                        let s = m.rounds.summary();
                        CellOutcomeWire::Measured {
                            driver_rows: m.persons,
                            starts_distinct: m.starts_distinct,
                            est_visits: m.est_visits,
                            answer: m.answer,
                            median_ms: s.median_ms,
                            p10_ms: s.p10_ms,
                            p90_ms: s.p90_ms,
                            min_ms: s.min_ms,
                            spread_pct: s.spread_pct,
                            heap_peak_mb: s.heap_peak_mb,
                            times_ms: m.rounds.times_ms(),
                        }
                    }
                };
                CellWire {
                    id: c.id(),
                    topology: c.topology.name().to_string(),
                    fanout: c.fanout,
                    starts: c.starts.name().to_string(),
                    hops: c.hops.name().to_string(),
                    typing: c.typing.name().to_string(),
                    direction: c.direction.name().to_string(),
                    consumer: c.consumer.name().to_string(),
                    query: c.query(),
                    outcome,
                }
            })
            .collect();
        let groups = report
            .group_rss
            .iter()
            .map(|(group, rss)| GroupRssWire {
                group: group.clone(),
                process_peak_rss_bytes: *rss,
            })
            .collect();
        Self {
            label: report.label.clone(),
            requested_persons: report.requested_persons,
            rounds: report.rounds,
            cells,
            groups,
        }
    }
}

impl Report {
    pub fn to_json(&self) -> Json {
        serde_json::to_value(ReportWire::from(self)).expect("report serializes to JSON")
    }

    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "# Shape matrix: {}\n\n{} driver rows, {} interleaved rounds per cell; \
             spread = (p90 - p10) / median; heap = the statement's allocator high water.\n\n\
             | cell | rows | starts | median ms | spread % | min ms | heap MiB | answer |\n\
             | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n",
            self.label, self.requested_persons, self.rounds
        );
        for r in &self.results {
            match &r.outcome {
                CellOutcome::Skipped { reason, .. } => out.push_str(&format!(
                    "| {} | | | skipped: {reason} | | | | |\n",
                    r.cell.id()
                )),
                CellOutcome::Measured(m) => {
                    let s = m.rounds.summary();
                    out.push_str(&format!(
                        "| {} | {} | {} | {:.3} | {:.1} | {:.3} | {:.2} | {} |\n",
                        r.cell.id(),
                        m.persons,
                        m.starts_distinct,
                        s.median_ms,
                        s.spread_pct,
                        s.min_ms,
                        s.heap_peak_mb,
                        m.answer,
                    ));
                }
            }
        }
        out.push_str("\nProcess peak RSS after each graph group:\n\n");
        for (group, rss) in &self.group_rss {
            match rss {
                Some(bytes) => out.push_str(&format!("- {group}: {:.0} MiB\n", mib(*bytes))),
                None => out.push_str(&format!("- {group}: unavailable\n")),
            }
        }
        out
    }
}

/// The relative change under which two medians are one result, on top of
/// each side's own measured noise: the memo's acceptance bar (about 5%).
pub const NOISE_FLOOR_PCT: f64 = 5.0;

enum MeasuredVerdict {
    AnswerDiffers,
    Slower { band: f64 },
    Faster { band: f64 },
    Same,
}

impl MeasuredVerdict {
    fn is_regression(&self) -> bool {
        matches!(self, Self::AnswerDiffers | Self::Slower { .. })
    }

    fn label(&self) -> String {
        match self {
            Self::AnswerDiffers => "ANSWER DIFFERS".to_string(),
            Self::Slower { band } => format!("SLOWER (> {band:.1}%)"),
            Self::Faster { band } => format!("faster (> {band:.1}%)"),
            Self::Same => "same".to_string(),
        }
    }
}

enum CellComparison {
    Missing,
    Unmeasured,
    Measured {
        before_ms: f64,
        after_ms: f64,
        heap_ratio: Option<f64>,
        verdict: MeasuredVerdict,
    },
}

impl CellComparison {
    fn is_regression(&self) -> bool {
        match self {
            Self::Missing | Self::Unmeasured => true,
            Self::Measured { verdict, .. } => verdict.is_regression(),
        }
    }

    fn format_row(&self, id: &str) -> String {
        match self {
            Self::Missing => format!("| {id} | | | | | MISSING on one side |\n"),
            Self::Unmeasured => {
                format!("| {id} | | | | | SKIPPED or unmeasured on one side |\n")
            }
            Self::Measured {
                before_ms,
                after_ms,
                heap_ratio,
                verdict,
            } => {
                let heap = heap_ratio.map_or_else(|| "-".to_string(), |r| format!("{r:.2}"));
                format!(
                    "| {id} | {before_ms:.3} | {after_ms:.3} | {:.2} | {heap} | {} |\n",
                    after_ms / before_ms,
                    verdict.label()
                )
            }
        }
    }
}

fn compare_cell(before: Option<&CellWire>, after: Option<&CellWire>) -> CellComparison {
    let (Some(x), Some(y)) = (before, after) else {
        return CellComparison::Missing;
    };
    let (
        CellOutcomeWire::Measured {
            answer: a0,
            median_ms: t0,
            spread_pct: s0,
            heap_peak_mb: h0,
            ..
        },
        CellOutcomeWire::Measured {
            answer: a1,
            median_ms: t1,
            spread_pct: s1,
            heap_peak_mb: h1,
            ..
        },
    ) = (&x.outcome, &y.outcome)
    else {
        return CellComparison::Unmeasured;
    };
    let band = (s0.max(*s1) / 2.0).max(NOISE_FLOOR_PCT);
    let change = (t1 / t0 - 1.0) * 100.0;
    let verdict = if a0 != a1 {
        MeasuredVerdict::AnswerDiffers
    } else if change > band {
        MeasuredVerdict::Slower { band }
    } else if -change > band {
        MeasuredVerdict::Faster { band }
    } else {
        MeasuredVerdict::Same
    };
    CellComparison::Measured {
        before_ms: *t0,
        after_ms: *t1,
        heap_ratio: (*h0 > 0.0).then_some(h1 / h0),
        verdict,
    }
}

/// Compare two report JSONs cell by cell: `after` against `before`.
pub fn compare(before: &Path, after: &Path) -> Result<String, String> {
    let load = |path: &Path| -> Result<BTreeMap<String, CellWire>, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let report: ReportWire =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(report
            .cells
            .into_iter()
            .map(|cell| (cell.id.clone(), cell))
            .collect())
    };
    let (a, b) = (load(before)?, load(after)?);
    let ids: BTreeSet<&str> = a.keys().chain(b.keys()).map(String::as_str).collect();
    let rows: Vec<(&str, CellComparison)> = ids
        .into_iter()
        .map(|id| (id, compare_cell(a.get(id), b.get(id))))
        .collect();
    let mut out = String::from(
        "| cell | before ms | after ms | ratio | heap ratio | verdict |\n\
         | --- | ---: | ---: | ---: | ---: | --- |\n",
    );
    for (id, row) in &rows {
        out.push_str(&row.format_row(id));
    }
    let regressions = rows.iter().filter(|(_, r)| r.is_regression()).count();
    out.push_str(&format!(
        "\n{regressions} regression(s), answer change(s) or unmatched cell(s).\n"
    ));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_reports_the_median_and_the_spread() {
        let sample = |time_ms: f64| RoundSample {
            time_ms,
            heap_peak_bytes: 1_048_576,
        };
        let mut rounds = RoundSamples::new(sample(10.0), Vec::new());
        for t in [11.0, 12.0, 13.0, 14.0] {
            rounds.push(sample(t));
        }
        let s = rounds.summary();
        assert_eq!(s.median_ms, 12.0);
        assert_eq!(s.min_ms, 10.0);
        assert!(s.spread_pct > 0.0);
        assert_eq!(s.heap_peak_mb, 1.0);
    }

    #[test]
    fn compare_flags_a_slowdown_beyond_noise_and_an_answer_change() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, median: f64, answer: i64| {
            let path = dir.path().join(name);
            let sample = RoundSample {
                time_ms: median,
                heap_peak_bytes: 1_048_576,
            };
            let report = Report {
                label: name.into(),
                requested_persons: 100,
                rounds: 1,
                results: vec![CellResult {
                    cell: Cell::BASELINE,
                    outcome: CellOutcome::Measured(MeasuredCell {
                        persons: 100,
                        starts_distinct: 10,
                        est_visits: 100.0,
                        answer,
                        rounds: RoundSamples::new(sample, Vec::new()),
                    }),
                }],
                group_rss: vec![],
            };
            std::fs::write(&path, report.to_json().to_string()).unwrap();
            path
        };
        let base = write("a.json", 10.0, 5);
        let slow = compare(&base, &write("b.json", 11.0, 5)).unwrap();
        assert!(slow.contains("SLOWER"), "{slow}");
        let same = compare(&base, &write("c.json", 10.2, 5)).unwrap();
        assert!(same.contains("same"), "{same}");
        let wrong = compare(&base, &write("d.json", 10.0, 6)).unwrap();
        assert!(wrong.contains("ANSWER DIFFERS"), "{wrong}");
    }
}
