//! Timing and memory execution of the shape matrix.
//!
//! Each graph group builds its store once; the cells of the group then run
//! in `rounds` interleaved rounds (round-major, so machine drift lands on
//! every cell alike).

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::time::Instant;

use relate::{Connection, Value};
use relate_test_support::counting_alloc as alloc;
use relate_test_support::sampling::process_peak_rss_bytes;

use super::graph::{self, GraphKey};
use super::report::{CellOutcome, CellResult, MeasuredCell, Report, RoundSample, RoundSamples};
use super::Cell;

/// A run's knobs.
pub struct Options {
    pub persons: usize,
    pub rounds: NonZeroUsize,
    /// The path visits one statement may cost: a cell's driver rows are
    /// cut to `budget / visits per start` (the starts follow), and a cell
    /// that cannot keep [`MIN_ROWS`] rows is reported `skipped`.
    pub budget: f64,
    pub label: String,
}

/// The fewest driver rows a cell keeps when the budget cuts them.
pub const MIN_ROWS: usize = 4;

fn run_once(conn: &mut Connection, cell: &Cell) -> (RoundSample, i64) {
    let statement = cell.query();
    alloc::reset_peak();
    let base = alloc::live();
    let start = Instant::now();
    let result = conn
        .query_with_params(&statement, BTreeMap::new())
        .unwrap_or_else(|e| panic!("cell {}: `{statement}`: {e}", cell.id()));
    let time_ms = start.elapsed().as_secs_f64() * 1e3;
    let heap_peak_bytes = (alloc::peak_live() - base).max(0) as u64;
    let answer = match cell.consumer {
        super::Consumer::Count => match result.rows.first().and_then(|r| r.first()) {
            Some(Value::Int(n)) => *n,
            other => panic!("cell {}: count answered {other:?}", cell.id()),
        },
        super::Consumer::Full | super::Consumer::Limit => result.rows.len() as i64,
    };
    std::hint::black_box(&result);
    (
        RoundSample {
            time_ms,
            heap_peak_bytes,
        },
        answer,
    )
}

fn warm_up(conn: &mut Connection, cell: &Cell) -> i64 {
    let (_, answer) = run_once(conn, cell);
    assert!(answer > 0, "cell {} answered nothing", cell.id());
    answer
}

fn run_round(conn: &mut Connection, cell: &Cell, expected: i64) -> RoundSample {
    let (sample, answer) = run_once(conn, cell);
    assert_eq!(
        answer,
        expected,
        "cell {} answered differently between runs",
        cell.id()
    );
    sample
}

fn plan_groups(
    cells: &[Cell],
    options: &Options,
) -> (BTreeMap<GraphKey, Vec<Cell>>, Vec<CellResult>) {
    let mut groups: BTreeMap<GraphKey, Vec<Cell>> = BTreeMap::new();
    let mut skipped = Vec::new();
    for cell in cells {
        let visits_per_start = cell.visits_per_start();
        let rows = ((options.budget / visits_per_start) as usize).min(options.persons);
        if rows >= MIN_ROWS {
            groups
                .entry(GraphKey::of(cell, rows))
                .or_default()
                .push(*cell);
        } else {
            skipped.push(CellResult {
                cell: *cell,
                outcome: CellOutcome::Skipped {
                    visits_per_start,
                    reason: format!(
                        "{visits_per_start:.0} path visits per start leave under {MIN_ROWS} rows in the budget {:.0}",
                        options.budget
                    ),
                },
            });
        }
    }
    (groups, skipped)
}

fn measure_group(
    key: GraphKey,
    members: Vec<Cell>,
    rounds: NonZeroUsize,
) -> (Vec<CellResult>, Option<u64>) {
    eprintln!("group {}: building, {} cell(s)", key.name(), members.len());
    let db = graph::build(key);
    let mut conn = db.connect().expect("connect measuring session");
    let extra_rounds = rounds.get() - 1;
    let warmed: Vec<(Cell, i64)> = members
        .into_iter()
        .map(|cell| {
            let answer = warm_up(&mut conn, &cell);
            (cell, answer)
        })
        .collect();
    let mut measured: Vec<(Cell, MeasuredCell)> = warmed
        .into_iter()
        .map(|(cell, answer)| {
            let first = run_round(&mut conn, &cell, answer);
            (
                cell,
                MeasuredCell {
                    persons: key.persons,
                    starts_distinct: cell.starts.distinct(key.persons),
                    est_visits: cell.visits_per_start() * key.persons as f64,
                    answer,
                    rounds: RoundSamples::new(first, Vec::with_capacity(extra_rounds)),
                },
            )
        })
        .collect();
    for _ in 0..extra_rounds {
        for (cell, m) in &mut measured {
            m.rounds.push(run_round(&mut conn, cell, m.answer));
        }
    }
    let rss = process_peak_rss_bytes();
    let results = measured
        .into_iter()
        .map(|(cell, m)| CellResult {
            cell,
            outcome: CellOutcome::Measured(m),
        })
        .collect();
    (results, rss)
}

/// Run `cells` under `options`, grouped by the graph they share.
pub fn run(cells: &[Cell], options: &Options) -> Report {
    let (groups, mut results) = plan_groups(cells, options);
    let mut group_rss = Vec::with_capacity(groups.len());
    for (key, members) in groups {
        let group_name = key.name();
        let (measured, rss) = measure_group(key, members, options.rounds);
        group_rss.push((group_name, rss));
        results.extend(measured);
    }
    results.sort_by_key(|r| r.cell.id());
    Report {
        label: options.label.clone(),
        requested_persons: options.persons,
        rounds: options.rounds.get(),
        results,
        group_rss,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_produces_measured_and_skipped_outcomes_end_to_end() {
        let cell = Cell::BASELINE;
        let two = NonZeroUsize::new(2).unwrap();
        let measured = run(
            &[cell],
            &Options {
                persons: MIN_ROWS,
                rounds: two,
                budget: 600_000.0,
                label: "measured".into(),
            },
        );
        assert_eq!(measured.results.len(), 1);
        match &measured.results[0].outcome {
            CellOutcome::Measured(m) => {
                assert_eq!(m.persons, MIN_ROWS);
                assert_eq!(m.starts_distinct, MIN_ROWS);
                assert_eq!(m.est_visits, cell.visits_per_start() * MIN_ROWS as f64);
                assert!(m.answer > 0);
                assert_eq!(m.rounds.times_ms().len(), 2);
            }
            CellOutcome::Skipped { reason, .. } => {
                panic!("expected measured cell, got skipped: {reason}")
            }
        }
        let json = measured.to_json();
        assert!(json["cells"][0].get("skipped").is_none());
        assert_eq!(json["requested_persons"], MIN_ROWS);
        assert_eq!(json["cells"][0]["driver_rows"], MIN_ROWS);
        assert_eq!(json["cells"][0]["times_ms"].as_array().unwrap().len(), 2);
        assert!(!measured.to_markdown().contains("skipped:"));

        let budget_skipped = run(
            &[cell],
            &Options {
                persons: MIN_ROWS,
                rounds: two,
                budget: 1.0,
                label: "budget".into(),
            },
        );
        assert!(matches!(
            budget_skipped.results[0].outcome,
            CellOutcome::Skipped { .. }
        ));
        let budget_json = budget_skipped.to_json();
        assert!(budget_json["cells"][0].get("driver_rows").is_none());
        assert!(budget_json["cells"][0].get("starts_distinct").is_none());
        assert!(budget_json["cells"][0].get("est_visits").is_none());
        assert_eq!(
            budget_json["cells"][0]["visits_per_start"],
            cell.visits_per_start()
        );
        assert!(budget_json["cells"][0]["skipped"].is_string());
        assert!(budget_json["cells"][0].get("times_ms").is_none());
        assert!(budget_skipped.to_markdown().contains("skipped:"));
    }
}
