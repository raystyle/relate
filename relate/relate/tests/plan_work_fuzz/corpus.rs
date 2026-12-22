//! The replay corpus: statements a past finding minimised to, each run under
//! the same allocation oracle as a generated input. A fixed defect's row
//! stays as its regression test.
//!
//! A row naming a defect that is not yet fixed on this branch is listed in
//! [`EXPECTED_FAILURES`]: the replay then asserts the row still exceeds the
//! bound, so whichever of the fix and this lane lands second only deletes
//! the entry. Whoever fixes the defect removes the row from the list.

use crate::oracle::{measure, Measurement, Verdict};

/// One replay row: its name (the file stem) and its statement.
pub struct Row {
    pub name: &'static str,
    pub statement: &'static str,
}

macro_rules! row {
    ($name:literal) => {
        Row {
            name: $name,
            statement: include_str!(concat!("corpus/", $name, ".cypher")),
        }
    };
}

/// Every replay row, in a fixed order.
pub const ROWS: &[Row] = &[
    row!("nested_exists_correlated_depth_20"),
    row!("nested_count_correlated_depth_20"),
    row!("nested_collect_correlated_depth_20"),
];

/// Rows whose defect is known and not fixed on this branch: (row name,
/// ticket). The replay asserts each listed row exceeds the bound.
pub const EXPECTED_FAILURES: &[(&str, &str)] = &[];

/// The expected-failure ticket of `row`, if listed.
fn expected_failure(row: &str) -> Option<&'static str> {
    EXPECTED_FAILURES
        .iter()
        .find(|(name, _)| *name == row)
        .map(|(_, ticket)| *ticket)
}

/// What the replay of the whole corpus reports.
pub struct Replay {
    /// Rows that failed the replay contract, one message each.
    pub failures: Vec<String>,
    /// Allocations and verdict bytes per row, in [`ROWS`] order, for the
    /// run's digest.
    pub measurements: Vec<Measurement>,
}

/// Replay every row under the oracle.
pub fn replay(conn: &mut relate::Connection) -> Replay {
    let mut failures = Vec::new();
    let mut measurements = Vec::new();
    for row in ROWS {
        let statement = row.statement.trim();
        let measurement = measure(conn, statement);
        let verdict = measurement.verdict();
        match (verdict, expected_failure(row.name)) {
            (Verdict::Within, None) => {}
            (Verdict::Within, Some(ticket)) => failures.push(format!(
                "defect no longer reproduces: remove {} ({ticket}) from EXPECTED_FAILURES in {}",
                row.name,
                file!()
            )),
            (_, Some(_)) => {}
            (_, None) => failures.push(format!(
                "replay row {} is {verdict:?}: {} allocations for {} bytes",
                row.name, measurement.allocs, measurement.len
            )),
        }
        measurements.push(measurement);
    }
    Replay {
        failures,
        measurements,
    }
}
