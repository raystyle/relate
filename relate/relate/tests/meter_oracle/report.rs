//! The measurement record and its renderings: stdout tables, and a JSON
//! report written to the path in `RELATE_METER_REPORT` when it is set.
//!
//! Real bytes come in three columns per statement run: `real_plain` (the
//! allocator peak of a plain run, no `PROFILE` bookkeeping), `real_profile`
//! (the same under `PROFILE`, the only run the meter is readable from) and
//! `baseline` (the peak of `RETURN 1`, run just before the case on the same
//! store). `net` is `real_plain - baseline`; a run that allocated less than
//! the empty statement is reported as [`Net::BelowBaseline`], never as a
//! silent zero. Every ratio and flatness verdict reads the net peak.

use std::collections::BTreeSet;

use serde_json::{json, Map, Value};

use crate::classify::{classify, Classification};
use crate::corpus::{CaseId, Owner, BASE, EIGHT_X};
use crate::vocabulary::{ClauseKind, Role};

/// What one statement run measured.
pub struct Measurement {
    pub case: CaseId,
    pub owner: Owner,
    pub role: Role,
    pub scale: usize,
    pub statement: String,
    /// Allocator live-byte high-water of a plain run, above the window start.
    pub real_plain_bytes: u64,
    /// Allocations the plain run made, and the bytes it requested in all.
    pub alloc_count: u64,
    pub alloc_bytes: u64,
    /// The same under `PROFILE`.
    pub real_profile_bytes: u64,
    /// `RETURN 1` on the same store just before the case.
    pub baseline_bytes: u64,
    /// The statement ledger's exact peak (from the `PROFILE` run), logical bytes.
    pub meter_peak_bytes: u64,
}

/// A plain run's peak above the baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Net {
    Bytes(u64),
    /// The statement allocated less than the empty statement does (a count
    /// answered from statistics, say): there is no retention to measure.
    BelowBaseline,
}

impl Net {
    /// The bytes growth is computed on: nothing for a below-baseline run.
    pub fn bytes(self) -> u64 {
        match self {
            Net::Bytes(bytes) => bytes,
            Net::BelowBaseline => 0,
        }
    }
}

/// `observed` is within `factor` of `base`, allowing [`FLAT_SLACK_BYTES`]:
/// the one "do two byte counts materially differ" rule, so that
/// flatness and plain-vs-PROFILE agreement share their slack.
///
/// The constant matters because a flat operator's net peak can be a few
/// hundred bytes: the 64 KiB term then dominates, so only growth beyond
/// 64 KiB (plus the factor) counts. 8n - n is 14,000 rows, so growth of up
/// to (0.5 * base + 65,536) / 14,000 bytes per row (4.68 from a zero base)
/// is invisible by design.
fn within(base: u64, observed: u64, factor: f64) -> bool {
    observed as f64 <= base as f64 * factor + FLAT_SLACK_BYTES as f64
}

/// The flatness predicate over a net pair: `n`'s and `8n`'s net real peak.
pub fn flat_net(net_base: u64, net_8x: u64) -> bool {
    within(net_base, net_8x, FLAT_SLACK_FACTOR)
}

pub const FLAT_SLACK_FACTOR: f64 = 1.5;
pub const FLAT_SLACK_BYTES: u64 = 64 << 10;
/// Plain and `PROFILE` runs agree when the larger is within this of the smaller.
const PROFILE_AGREE_FACTOR: f64 = 1.25;

impl Measurement {
    pub fn net(&self) -> Net {
        match self.real_plain_bytes.checked_sub(self.baseline_bytes) {
            Some(bytes) => Net::Bytes(bytes),
            None => Net::BelowBaseline,
        }
    }

    /// `meter / net real`; `None` when there is no net peak.
    pub fn ratio(&self) -> Option<f64> {
        ratio(self.meter_peak_bytes, self.net().bytes())
    }

    /// Whether plain and `PROFILE` allocator peaks disagree materially.
    pub fn profile_disagrees(&self) -> bool {
        let lo = self.real_plain_bytes.min(self.real_profile_bytes);
        let hi = self.real_plain_bytes.max(self.real_profile_bytes);
        !within(lo, hi, PROFILE_AGREE_FACTOR)
    }
}

fn ratio(num: u64, den: u64) -> Option<f64> {
    (den > 0).then(|| num as f64 / den as f64)
}

fn fmt(value: Option<f64>) -> String {
    value.map_or("-".to_string(), |v| format!("{v:.2}"))
}

/// One table row: the first two cells left-aligned, the rest right-aligned,
/// every cell at its column's width. Header and rows both go through here,
/// so the layout is spelled once per table, in its width list.
fn line(widths: &[usize], cells: &[String]) -> String {
    cells
        .iter()
        .zip(widths)
        .enumerate()
        .map(|(i, (cell, w))| {
            if i < 2 {
                format!("{cell:<w$}")
            } else {
                format!("{cell:>w$}")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn strings<const N: usize>(cells: [&str; N]) -> Vec<String> {
    cells.iter().map(|c| c.to_string()).collect()
}

const RUN_WIDTHS: [usize; 9] = [22, 10, 7, 12, 12, 9, 12, 8, 5];

pub fn print_table(rows: &[Measurement]) {
    let header = strings([
        "case",
        "role",
        "scale",
        "real_plain",
        "real_profile",
        "baseline",
        "meter",
        "m/net",
        "diff",
    ]);
    println!("{}", line(&RUN_WIDTHS, &header));
    for m in rows {
        let cells = vec![
            format!("{:?}", m.case),
            format!("{:?}", m.role),
            m.scale.to_string(),
            m.real_plain_bytes.to_string(),
            m.real_profile_bytes.to_string(),
            m.baseline_bytes.to_string(),
            m.meter_peak_bytes.to_string(),
            fmt(m.ratio()),
            if m.profile_disagrees() { "yes" } else { "" }.to_string(),
        ];
        println!("{}", line(&RUN_WIDTHS, &cells));
    }
}

fn classification_json(kind: ClauseKind) -> Value {
    match classify(kind) {
        Classification::Cases(cases) => json!({
            "kind": format!("{kind:?}"),
            "class": "cases",
            "cases": cases
                .iter()
                .map(|(id, role)| json!({"case": format!("{id:?}"), "role": format!("{role:?}")}))
                .collect::<Vec<_>>(),
        }),
        Classification::NotRetaining(reason) => {
            json!({"kind": format!("{kind:?}"), "class": "not_retaining", "reason": reason})
        }
        Classification::NoCase(reason) => {
            json!({"kind": format!("{kind:?}"), "class": "no_case", "reason": reason})
        }
    }
}

/// The meter over net real at `n` and at `8n`.
pub struct MeterRatios {
    pub at_base: Option<f64>,
    pub at_8x: Option<f64>,
}

/// One case's growth between `n` and `8n`, on net real bytes.
pub struct Growth {
    pub case: CaseId,
    pub role: Role,
    pub net_base: u64,
    pub net_8x: u64,
    pub meter_base: u64,
    pub meter_8x: u64,
    /// The plain run's allocation count and total requested bytes.
    pub count_base: u64,
    pub count_8x: u64,
    pub bytes_base: u64,
    pub bytes_8x: u64,
}

impl Growth {
    pub fn growth_real(&self) -> Option<f64> {
        ratio(self.net_8x, self.net_base)
    }

    pub fn growth_meter(&self) -> Option<f64> {
        ratio(self.meter_8x, self.meter_base)
    }

    /// Whether the net peak stayed flat from `n` to `8n`; meaningful only
    /// for a NonBreaker (`None` for a Breaker, which may grow). Asserted for
    /// NonBreakers by `flatness::violations`.
    pub fn flat(&self) -> Option<bool> {
        match self.role {
            Role::NonBreaker => Some(flat_net(self.net_base, self.net_8x)),
            Role::Breaker => None,
        }
    }

    pub fn meter_ratios(&self) -> MeterRatios {
        MeterRatios {
            at_base: ratio(self.meter_base, self.net_base),
            at_8x: ratio(self.meter_8x, self.net_8x),
        }
    }
}

/// The growth of every case, in corpus order.
pub fn growths(rows: &[Measurement]) -> Vec<Growth> {
    rows.iter()
        .filter(|base| base.scale == BASE)
        .map(|base| {
            let big = rows
                .iter()
                .find(|m| m.case == base.case && m.scale == EIGHT_X)
                .expect("every case runs at 8n");
            Growth {
                case: base.case,
                role: base.role,
                net_base: base.net().bytes(),
                net_8x: big.net().bytes(),
                meter_base: base.meter_peak_bytes,
                meter_8x: big.meter_peak_bytes,
                count_base: base.alloc_count,
                count_8x: big.alloc_count,
                bytes_base: base.alloc_bytes,
                bytes_8x: big.alloc_bytes,
            }
        })
        .collect()
}

const GROWTH_WIDTHS: [usize; 9] = [22, 10, 12, 12, 9, 9, 6, 9, 9];

pub fn print_growth(rows: &[Measurement]) {
    let header = strings([
        "case", "role", "net@n", "net@8n", "g_real", "g_meter", "flat?", "m/r@n", "m/r@8n",
    ]);
    println!("\n{}", line(&GROWTH_WIDTHS, &header));
    for g in growths(rows) {
        let ratios = g.meter_ratios();
        let cells = vec![
            format!("{:?}", g.case),
            format!("{:?}", g.role),
            g.net_base.to_string(),
            g.net_8x.to_string(),
            fmt(g.growth_real()),
            fmt(g.growth_meter()),
            g.flat().map_or("-".to_string(), |flat| flat.to_string()),
            fmt(ratios.at_base),
            fmt(ratios.at_8x),
        ];
        println!("{}", line(&GROWTH_WIDTHS, &cells));
    }
}

fn growth_json(rows: &[Measurement]) -> Vec<Value> {
    growths(rows)
        .iter()
        .map(|g| {
            let ratios = g.meter_ratios();
            json!({
                "case": format!("{:?}", g.case),
                "role": format!("{:?}", g.role),
                "net_real_at_n": g.net_base,
                "net_real_at_8n": g.net_8x,
                "growth_real": g.growth_real(),
                "growth_meter": g.growth_meter(),
                "flat": g.flat(),
                "meter_over_net_at_n": ratios.at_base,
                "meter_over_net_at_8n": ratios.at_8x,
            })
        })
        .collect()
}

/// Declares the per-run report fields once: the key, its unit text, and
/// (below) its value, so `units` and the rows can never use different words.
macro_rules! fields {
    ($($name:ident => ($key:literal, $doc:literal)),+ $(,)?) => {
        #[derive(Clone, Copy)]
        enum Field {
            $($name),+
        }

        impl Field {
            const ALL: &'static [Field] = &[$(Field::$name),+];

            fn key(self) -> &'static str {
                match self {
                    $(Field::$name => $key),+
                }
            }

            fn doc(self) -> &'static str {
                match self {
                    $(Field::$name => $doc),+
                }
            }
        }
    };
}

fields! {
    Case => ("case", "corpus case id"),
    Operator => ("operator", "the plan operator that retains"),
    Role => ("role", "Breaker may retain input-proportional state; NonBreaker must stream"),
    Statement => ("statement", "the synthetic Cypher at this scale"),
    Scale => ("scale", "fixture rows"),
    RealPlain => ("real_plain", "allocator live bytes (requested sizes), high-water of a plain run above the window start"),
    AllocCount => ("alloc_count", "allocations the plain run made"),
    AllocBytes => ("alloc_bytes", "bytes the plain run requested in all, freed or not"),
    RealProfile => ("real_profile", "the same for the PROFILE run of the same statement"),
    Baseline => ("baseline", "the same for `RETURN 1` on the same store just before the case"),
    Net => ("net_real", "real_plain - baseline; null when real_plain is below the baseline; every ratio reads it"),
    BelowBaseline => ("below_baseline", "real_plain allocated less than the baseline"),
    Meter => ("meter_peak", "statement ledger logical bytes, exact unrounded peak (StatementPeakWorkingSetBytes) from the PROFILE run"),
    Ratio => ("ratio", "meter_peak / net_real"),
    ProfileDisagrees => ("profile_disagrees", "plain and PROFILE allocator peaks differ materially"),
}

impl Field {
    fn value(self, m: &Measurement) -> Value {
        match self {
            Field::Case => json!(format!("{:?}", m.case)),
            Field::Operator => json!(m.owner.to_string()),
            Field::Role => json!(format!("{:?}", m.role)),
            Field::Statement => json!(m.statement),
            Field::Scale => json!(m.scale),
            Field::RealPlain => json!(m.real_plain_bytes),
            Field::AllocCount => json!(m.alloc_count),
            Field::AllocBytes => json!(m.alloc_bytes),
            Field::RealProfile => json!(m.real_profile_bytes),
            Field::Baseline => json!(m.baseline_bytes),
            Field::Net => match m.net() {
                Net::Bytes(bytes) => json!(bytes),
                Net::BelowBaseline => Value::Null,
            },
            Field::BelowBaseline => json!(m.net() == Net::BelowBaseline),
            Field::Meter => json!(m.meter_peak_bytes),
            Field::Ratio => json!(m.ratio()),
            Field::ProfileDisagrees => json!(m.profile_disagrees()),
        }
    }
}

pub fn to_json(rows: &[Measurement]) -> Value {
    let scales: BTreeSet<usize> = rows.iter().map(|m| m.scale).collect();
    let units: Map<String, Value> = Field::ALL
        .iter()
        .map(|f| (f.key().to_string(), json!(f.doc())))
        .collect();
    let cases: Vec<Value> = rows
        .iter()
        .map(|m| {
            Value::Object(
                Field::ALL
                    .iter()
                    .map(|f| (f.key().to_string(), f.value(m)))
                    .collect(),
            )
        })
        .collect();
    json!({
        "scales": scales,
        "units": units,
        "flat_rule": {"factor": FLAT_SLACK_FACTOR, "bytes": FLAT_SLACK_BYTES},
        "classification": ClauseKind::ALL.iter().map(|k| classification_json(*k)).collect::<Vec<_>>(),
        "growth": growth_json(rows),
        "cases": cases,
    })
}
