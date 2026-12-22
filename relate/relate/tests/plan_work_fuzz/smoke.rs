//! The two drivers over the generator and the oracle: the fixed-seed smoke
//! (a deterministic digest) and the time-boxed nightly run.

use crate::generator;
use crate::oracle::{fnv, measure, Measurement, FNV_BASIS};
use std::time::{Duration, Instant};

/// The smoke's fixed seeds.
pub const SEEDS: &[u64] = &[11, 22, 33, 44];

/// Inputs per seed unless `RELATE_PLAN_FUZZ_INPUTS` says otherwise.
pub const DEFAULT_INPUTS_PER_SEED: u64 = 5000;

/// A failing input: where it came from and its text.
pub struct Finding {
    pub seed: u64,
    pub index: u64,
    pub measurement: Measurement,
    pub text: String,
}

impl Finding {
    pub fn report(&self) -> String {
        format!(
            "plan-work-fuzz finding: seed={} index={} verdict={:?} outcome={:?} len={} allocs={}\n{}",
            self.seed,
            self.index,
            self.measurement.verdict(),
            self.measurement.outcome,
            self.measurement.len,
            self.measurement.allocs,
            self.text
        )
    }
}

impl Finding {
    /// The report, then the statement shrunk to a short one that fails the
    /// same way: paste it as `corpus/<name>.cypher` (a time-boxed search, so
    /// a verdict that sits on the bound can shrink to a longer statement
    /// than another run finds).
    pub fn report_minimised(&self, conn: &mut relate::Connection) -> String {
        let verdict = self.measurement.verdict();
        let small = crate::minimise::shrink(conn, &self.text, verdict);
        format!(
            "{}\nplan-work-fuzz minimised ({} of {} bytes, {verdict:?}):\n{small}",
            self.report(),
            small.len(),
            self.text.len()
        )
    }
}

/// The run's running totals, from which the digest line is printed.
pub struct Tally {
    pub inputs: u64,
    pub allocs: u64,
    pub verdicts: u64,
}

impl Tally {
    pub fn new() -> Self {
        Tally {
            inputs: 0,
            allocs: 0,
            verdicts: FNV_BASIS,
        }
    }

    pub fn add(&mut self, measurement: &Measurement) {
        self.inputs += 1;
        self.allocs += measurement.allocs;
        self.verdicts = fnv(self.verdicts, &measurement.digest_bytes());
    }

    /// The line a rerun compares.
    pub fn digest(&self) -> String {
        format!(
            "plan-work-fuzz digest: inputs={} allocs={} verdicts={:016x}",
            self.inputs, self.allocs, self.verdicts
        )
    }
}

/// Measure `text`, input `index` of `seed`: `Err` carries the finding.
fn one(
    conn: &mut relate::Connection,
    seed: u64,
    index: u64,
    text: String,
    tally: &mut Tally,
) -> Result<(), Finding> {
    let measurement = measure(conn, &text);
    tally.add(&measurement);
    if measurement.verdict().is_finding() {
        return Err(Finding {
            seed,
            index,
            measurement,
            text,
        });
    }
    Ok(())
}

/// Run `per_seed` inputs of every fixed seed; stop at the first finding.
pub fn smoke(conn: &mut relate::Connection, per_seed: u64, tally: &mut Tally) -> Option<Finding> {
    for &seed in SEEDS {
        for index in 0..per_seed {
            if let Err(finding) = one(conn, seed, index, generator::input(seed, index), tally) {
                return Some(finding);
            }
        }
    }
    None
}

/// Run `seed`'s generated stream until `deadline` or the first finding.
pub fn until(
    conn: &mut relate::Connection,
    seed: u64,
    deadline: Duration,
    tally: &mut Tally,
) -> Option<Finding> {
    until_inputs(conn, seed, deadline, tally, generator::input)
}

/// Run the stream `input(seed, index)` names until `deadline` or the first
/// finding: the one deadline loop both the generated and the seeded streams
/// ride.
pub fn until_inputs(
    conn: &mut relate::Connection,
    seed: u64,
    deadline: Duration,
    tally: &mut Tally,
    input: impl Fn(u64, u64) -> String,
) -> Option<Finding> {
    let start = Instant::now();
    let mut index = 0;
    while start.elapsed() < deadline {
        if let Err(finding) = one(conn, seed, index, input(seed, index), tally) {
            return Some(finding);
        }
        index += 1;
    }
    None
}
