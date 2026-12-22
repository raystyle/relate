//! Filter-first binary companion (ADR-0893): an eligible filtered `SEARCH`
//! served by the companion builds the filter's exact survivor set as a
//! one-bit-per-id mask from the funnel-served id list, and stage 1 gates
//! each coded row's popcount on it. The answer is the score-first
//! companion's answer, id for id and score bit for score bit — the oracle
//! is the same statement under the `test-hooks` filter-first deny-list,
//! which pins the label to the score-first companion arm. The exact
//! filtered answer (the uncommitted-write decline) is the recall oracle:
//! the companion's ids are approximate by design (ADR-0801), so recall is
//! measured, while every returned score must be the exact score within
//! ADR-0842's bound. A `test-hooks` engagement count
//! (`take_vector_filter_first_companion_scans`) proves which arm served;
//! every test keys its counter reads on its own label so concurrently
//! running tests cannot read each other's scans.

use std::collections::{BTreeMap, BTreeSet};

use relate::{Connection, Database, Value};
use relate_executor::{take_vector_companion_serves, take_vector_filter_first_companion_scans};
use relate_test_support::corpus::gaussian;
use relate_test_support::rng::Rng;

use crate::common;

/// 128 dimensions: the companion's engagement bound engages (a two-word
/// code) and the 1%/0.1% filters sit under it while 50% sits above.
const DIM: usize = 128;

/// The clustered corpus' label and the uniform corpus' label, both
/// registered in [`common::companion::LABELS`].
const CLUSTERED: &str = "FfCompClusterDoc";
const UNIFORM: &str = "FfCompUniformDoc";
const PERTURB: &str = "FfCompPerturbDoc";
/// The PROFILE test's own label. The filter-first deny-list is one
/// process-wide list, and `spelling_perturbations_engage_and_agree` pins
/// [`PERTURB`] to score-first through it for each oracle run, so a test
/// that asserts engagement must never share that label: the deny window
/// would read as a decline under parallel load.
const PROFILE: &str = "FfCompProfileDoc";
const DECLINE: &str = "FfCompDeclineDoc";
const RECALL_CLUSTERED: &str = "FfCompRecallClusterDoc";
const RECALL_UNIFORM: &str = "FfCompRecallUniformDoc";
const MEASURE: &str = "FfCompMeasureDoc";

/// The one selectivity table the recall test and the measurement share:
/// (filter, name, value, engages) — `u1 = id % 100` (1%), `u01 = id % 1000`
/// (0.1%), `u50 = id % 2` (50%). `engages` is the case's expected
/// mask engagement under the companion's bound (ADR-0893 §3): at
/// DIM = 128, `f*_comp = 1/36 ≈ 2.8%`, so 1% and 0.1% engage and 50%
/// declines.
const SELECTIVITY_CASES: [(&str, &str, i64, bool); 3] = [
    ("n.u1 = $u", "1%", 7, true),
    ("n.u01 = $u", "0.1%", 7, true),
    ("n.u50 = $u", "50%", 1, false),
];

/// The one index DDL every store here uses: a BINARY-companion-eligible
/// cosine index (the DDL default quantization) over `emb`, filtering on the
/// three selectivity properties.
fn index(label: &str) -> String {
    format!(
        "CREATE VECTOR INDEX idx_{label} FOR (n:{label}) ON (n.emb) \
         WITH [n.u1, n.u01, n.u50] \
         OPTIONS {{indexConfig: {{`vector.dimensions`: {DIM}, \
         `vector.similarity_function`: 'cosine'}}}}"
    )
}

/// One corpus row: clustered = one of 16 anisotropic centers plus tight
/// gaussian noise; uniform = uniform coordinates. Both carry the three
/// selectivity properties: `u1 = id % 100` (1%), `u01 = id % 1000` (0.1%),
/// `u50 = id % 2` (50%).
fn row(rng: &mut Rng, centers: &[Vec<f32>], id: i64, clustered: bool) -> Value {
    let coords: Vec<Value> = (0..DIM)
        .map(|k| {
            let c = if clustered {
                let center = centers[(id as usize) % centers.len()][k];
                center + 0.02 * gaussian(rng) as f32
            } else {
                (rng.below(1 << 30) as f32) / ((1u64 << 30) as f32)
            };
            Value::Float(f64::from(c))
        })
        .collect();
    Value::List(coords.into())
}

/// One store over `n` carriers of `label`.
fn store(label: &str, n: i64, clustered: bool, seed: u64) -> Connection {
    common::companion::enable();
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.query(&index(label)).unwrap();
    let mut rng = Rng(seed);
    let centers: Vec<Vec<f32>> = (0..16)
        .map(|_| {
            (0..DIM)
                .map(|k| {
                    let offset = ((k * 31) % 11) as f32 - 5.0;
                    let scale = 0.3 + ((k * 7919) % 97) as f32 / 97.0;
                    offset + scale * gaussian(&mut rng) as f32
                })
                .collect()
        })
        .collect();
    for id in 0..n {
        let p = common::values::params(&[
            ("id", Value::Int(id)),
            ("v", row(&mut rng, &centers, id, clustered)),
        ]);
        c.query_with_params(
            &format!(
                "CREATE (:{label} {{id: $id, u1: $id % 100, u01: $id % 1000, u50: $id % 2, \
                 emb: vector($v, {DIM}, FLOAT32)}})"
            ),
            p,
        )
        .unwrap();
    }
    c
}

/// The one filtered SEARCH statement skeleton over a test's own label.
fn search(label: &str, filter: &str) -> String {
    format!(
        "MATCH (n:{label}) SEARCH n IN (VECTOR INDEX idx_{label} \
         FOR $q WHERE {filter} LIMIT $k) SCORE AS s RETURN n.id AS id, s"
    )
}

fn query(rng: &mut Rng) -> Value {
    query_dim(rng, DIM)
}

fn query_dim(rng: &mut Rng, dim: usize) -> Value {
    let phase = rng.below(1 << 20) as f32 / (1u64 << 20) as f32;
    Value::List(
        (0..dim)
            .map(|k| {
                Value::Float(f64::from(
                    ((((k * 37) % 13) as f32 - 6.0) / 6.0) * (0.5 + phase)
                        + 0.01 * gaussian(rng) as f32,
                ))
            })
            .collect::<Vec<_>>()
            .into(),
    )
}

fn params(q: &Value, filter_value: i64) -> BTreeMap<String, Value> {
    common::values::params(&[
        ("q", q.clone()),
        ("k", Value::Int(10)),
        ("u", Value::Int(filter_value)),
    ])
}

/// The score-first companion oracle: the label pinned to the score-first
/// arm by the filter-first deny-list for one run, then restored. Asserts
/// the companion (not the exact scan) answered.
fn score_first_answer(
    c: &mut Connection,
    label: &str,
    statement: &str,
    p: &BTreeMap<String, Value>,
) -> Vec<(i64, u64)> {
    // The counter is read while the guard is still held: the post-condition
    // is checked inside the exclusive denied window.
    let _denied = common::deny_list::DeniedLabels::new(&[label]);
    let _ = take_vector_companion_serves(label);
    let rows = common::vector::answer(c, statement, p);
    assert!(
        take_vector_companion_serves(label) > 0,
        "the oracle is the score-first COMPANION: {statement}"
    );
    rows
}

/// One differential step: the filter-first companion must engage the mask
/// and answer exactly what the score-first companion answers — ids, score
/// bits and answer order.
fn assert_mask_engages_and_matches(
    c: &mut Connection,
    label: &str,
    statement: &str,
    p: &BTreeMap<String, Value>,
) -> Vec<(i64, u64)> {
    let want = score_first_answer(c, label, statement, p);
    let _ = take_vector_filter_first_companion_scans(label);
    let _ = take_vector_companion_serves(label);
    let got = common::vector::answer(c, statement, p);
    assert!(
        take_vector_companion_serves(label) > 0,
        "the companion answered: {statement}"
    );
    assert!(
        take_vector_filter_first_companion_scans(label) > 0,
        "the survivor mask must engage: {statement}"
    );
    assert_eq!(
        got, want,
        "ids, score bits and tie order must match the score-first companion: {statement}"
    );
    got
}

/// The masked companion answers the score-first companion bit-for-bit at
/// 1% and 0.1% selectivity, on the clustered and the uniform corpus.
#[test]
fn the_masked_companion_matches_score_first_bit_for_bit() {
    let mut rng = Rng(0xff02_c0de_0001);
    for (label, clustered) in [(CLUSTERED, true), (UNIFORM, false)] {
        let mut c = store(label, 4_000, clustered, 0x5eed ^ (clustered as u64));
        let q = query(&mut rng);
        for filter in ["n.u1 = $u", "n.u01 = $u"] {
            assert_mask_engages_and_matches(&mut c, label, &search(label, filter), &params(&q, 7));
        }
    }
}

/// The spelling perturbations of one filtered companion search — literal
/// right-hand side, `$param` binding, reversed operand order, and an AND
/// of two properties — all engage the mask and answer identically.
#[test]
fn spelling_perturbations_engage_and_agree() {
    let mut rng = Rng(0xff02_c0de_0002);
    let mut c = store(PERTURB, 4_000, true, 0x5eed);
    let q = query(&mut rng);
    let spellings = [
        "n.u1 = 7",
        "n.u1 = $u",
        "$u = n.u1",
        "n.u1 = $u AND n.u01 = 7",
    ];
    let mut reference: Option<Vec<(i64, u64)>> = None;
    for filter in spellings {
        let got = assert_mask_engages_and_matches(
            &mut c,
            PERTURB,
            &search(PERTURB, filter),
            &params(&q, 7),
        );
        // The two-property spelling narrows the window; only the
        // single-predicate spellings share one answer.
        if filter != "n.u1 = $u AND n.u01 = 7" {
            match &reference {
                None => reference = Some(got),
                Some(want) => assert_eq!(&got, want, "perturbation: {filter}"),
            }
        }
    }
}

/// The declines: an unselective served list (50%, over the companion's
/// bound) and an index-less range (the label stream — its mask build would
/// cost a full label filter pass against a cheap popcount sweep) both stay
/// on the score-first companion and answer what it answers.
#[test]
fn the_unselective_and_label_stream_filters_decline_to_score_first() {
    let mut rng = Rng(0xff02_c0de_0003);
    let mut c = store(DECLINE, 4_000, true, 0x5eed);
    let q = query(&mut rng);
    for filter in ["n.u50 = 0", "n.u1 >= 50"] {
        let statement = search(DECLINE, filter);
        let want = score_first_answer(&mut c, DECLINE, &statement, &params(&q, 7));
        let _ = take_vector_filter_first_companion_scans(DECLINE);
        let _ = take_vector_companion_serves(DECLINE);
        let got = common::vector::answer(&mut c, &statement, &params(&q, 7));
        assert!(
            take_vector_companion_serves(DECLINE) > 0,
            "the companion still answered: {statement}"
        );
        assert_eq!(
            take_vector_filter_first_companion_scans(DECLINE),
            0,
            "the mask must decline: {statement}"
        );
        assert_eq!(got, want, "the declined answer is score-first: {statement}");
    }
}

/// PROFILE's `VectorScanFilterFirst` counter covers the companion's
/// survivor-mask arm (ADR-0893, ADR-0894): an engaged masked companion
/// reports `companion: 1, filter_first: 1`; a mask that declines (the 50%
/// served list, over the companion's bound) reports `filter_first: 0`
/// beside the score-first companion's `companion: 1`. The third case — a
/// mask built for a companion that then declines the read — is the
/// executor unit test
/// `exec::vector::tests::a_mask_built_for_a_refused_companion_claims_no_engagement`
/// (a reader pinned older than the build), which no facade statement can
/// stage.
#[test]
fn profile_reports_the_masked_companion_engagement() {
    let mut rng = Rng(0xff02_c0de_0006);
    let mut c = store(PROFILE, 4_000, true, 0x5eed);
    let q = query(&mut rng);

    // Engaged: the 1% equality.
    let engaged = c
        .query_with_params(
            &format!("PROFILE {}", search(PROFILE, "n.u1 = $u")),
            params(&q, 7),
        )
        .unwrap();
    assert_eq!(
        common::plan::vector_scans(&engaged),
        relate::VectorScanCounters {
            companion: 1,
            filter_first: 1,
            ..Default::default()
        },
        "the masked companion reports its engagement"
    );

    // Declined: the 50% equality stays score-first.
    let declined = c
        .query_with_params(
            &format!("PROFILE {}", search(PROFILE, "n.u50 = $u")),
            params(&q, 1),
        )
        .unwrap();
    assert_eq!(
        common::plan::vector_scans(&declined),
        relate::VectorScanCounters {
            companion: 1,
            ..Default::default()
        },
        "the declined mask reports filter_first: 0 beside the score-first companion"
    );
}

/// The recall contract (ADR-0801) under the filter: the masked companion's
/// recall@10 against the exact filtered answer equals the score-first
/// companion's (the answers are bit-identical, so the recalls are one
/// number), every returned id passes the filter, and every returned score
/// is the exact score within ADR-0842's bound. Measured at 1%, 0.1% and
/// 50% selectivity on the clustered and the uniform corpus at the ef24
/// floor; the measured values are printed, not floored — synthetic corpora
/// carry no neighbor-structure guarantee (ADR-0801 §3).
#[test]
fn the_filtered_companion_recall_matches_score_first_at_every_selectivity() {
    let mut rng = Rng(0xff02_c0de_0004);
    for (label, clustered) in [(RECALL_CLUSTERED, true), (RECALL_UNIFORM, false)] {
        let mut c = store(label, 4_000, clustered, 0x5eed ^ (clustered as u64));
        for (filter, selectivity, value, engages) in SELECTIVITY_CASES {
            let statement = search(label, filter);
            let mut recalls = Vec::new();
            for _ in 0..5 {
                let q = query(&mut rng);
                let p = params(&q, value);
                let got = common::vector::answer(&mut c, &statement, &p);
                let want = score_first_answer(&mut c, label, &statement, &p);
                assert_eq!(got, want, "bit-identical at {selectivity}: {statement}");
                // The exact filtered answer (the companion declines under
                // an uncommitted write; the exact arm is exact either way):
                // the top-10 for recall, and the full-survivor sweep for the
                // per-id exact scores (an approximate id outside the exact
                // top-10 is legal — ADR-0801).
                let exact = common::vector::declined_answer(&mut c, &statement, &p);
                let mut all = p.clone();
                all.insert("k".into(), Value::Int(4_000));
                let exact_all: BTreeMap<i64, u64> =
                    common::vector::declined_answer(&mut c, &statement, &all)
                        .into_iter()
                        .collect();
                let top: BTreeSet<i64> = exact.iter().take(10).map(|(id, _)| *id).collect();
                let hits = got.iter().filter(|(id, _)| top.contains(id)).count();
                recalls.push(hits as f64 / top.len() as f64);
                for (id, bits) in &got {
                    let want_bits = exact_all
                        .get(id)
                        .copied()
                        .unwrap_or_else(|| panic!("{label}: id {id} fails the filter"));
                    assert!(
                        common::vector::score_within_bound(*bits, want_bits),
                        "{label}: id {id} score {bits:#x} vs exact {want_bits:#x}"
                    );
                }
            }
            let mean = recalls.iter().sum::<f64>() / recalls.len() as f64;
            // The engagement counter pins which arm served: the mask must
            // engage under the bound (1%, 0.1%) and decline over it (50%) —
            // a silent decline would pass the bit-identity assert
            // vacuously (F-1-16).
            let engaged = take_vector_filter_first_companion_scans(label);
            assert_eq!(
                engaged > 0,
                engages,
                "the mask's engagement is the case's declared expectation at {selectivity}"
            );
            println!("filtered companion recall@10 on {label} at {selectivity}: {mean:.3}");
        }
    }
}

/// Measurement only — never in CI: the filtered companion's latency and
/// recall at 100,000 x 1024, filter-first against score-first, at 1% /
/// 0.1% / 50% selectivity. Run:
///
/// ```text
/// cargo test --release -p relate --test integration \
///   vector_filter_first_companion::measure -- --ignored --nocapture
/// ```
#[test]
#[ignore = "measurement: builds a 100,000 x 1024 store"]
fn measure_filtered_companion_latency_and_recall() {
    const N: i64 = 100_000;
    const BIG_DIM: usize = 1024;
    common::companion::enable();
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.query(&format!(
        "CREATE VECTOR INDEX idx_{MEASURE} FOR (n:{MEASURE}) ON (n.emb) \
         WITH [n.u1, n.u01, n.u50] \
         OPTIONS {{indexConfig: {{`vector.dimensions`: {BIG_DIM}, \
         `vector.similarity_function`: 'cosine'}}}}"
    ))
    .unwrap();
    let mut rng = Rng(0xff02_c0de_0005);
    let centers: Vec<Vec<f32>> = (0..16)
        .map(|_| (0..BIG_DIM).map(|_| gaussian(&mut rng) as f32).collect())
        .collect();
    let build = std::time::Instant::now();
    for id in 0..N {
        let coords: Vec<Value> = (0..BIG_DIM)
            .map(|k| {
                Value::Float(f64::from(
                    centers[(id as usize) % 16][k] + 0.02 * gaussian(&mut rng) as f32,
                ))
            })
            .collect();
        c.query_with_params(
            &format!(
                "CREATE (:{MEASURE} {{id: $id, u1: $id % 100, u01: $id % 1000, u50: $id % 2, \
                 emb: vector($v, {BIG_DIM}, FLOAT32)}})"
            ),
            common::values::params(&[("id", Value::Int(id)), ("v", Value::List(coords.into()))]),
        )
        .unwrap();
    }
    println!("build {N} x {BIG_DIM}: {:?}", build.elapsed());

    for (filter, selectivity, value, _) in SELECTIVITY_CASES {
        let statement = search(MEASURE, filter);
        // Warm the companion build out of the measurement.
        let q0 = query_dim(&mut rng, BIG_DIM);
        let _ = common::vector::answer(&mut c, &statement, &params(&q0, value));
        let (mut ff_ms, mut sf_ms, mut recalls) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..20 {
            let q = query_dim(&mut rng, BIG_DIM);
            let p = params(&q, value);
            let _ = take_vector_filter_first_companion_scans(MEASURE);
            let _ = take_vector_companion_serves(MEASURE);
            let t = std::time::Instant::now();
            let got = common::vector::answer(&mut c, &statement, &p);
            ff_ms.push(t.elapsed().as_secs_f64() * 1e3);
            let ff_mask = take_vector_filter_first_companion_scans(MEASURE);
            let ff_comp = take_vector_companion_serves(MEASURE);
            let denied = common::deny_list::DeniedLabels::new(&[MEASURE]);
            let _ = take_vector_companion_serves(MEASURE);
            let t = std::time::Instant::now();
            let want = common::vector::answer(&mut c, &statement, &p);
            sf_ms.push(t.elapsed().as_secs_f64() * 1e3);
            let sf_comp = take_vector_companion_serves(MEASURE);
            drop(denied);
            assert_eq!(got, want, "bit-identical at {selectivity}");
            println!(
                "  {selectivity} arm paths: ff mask={ff_mask} companion={ff_comp}; sf companion={sf_comp}"
            );
            let exact = common::vector::declined_answer(&mut c, &statement, &p);
            let top: BTreeSet<i64> = exact.iter().take(10).map(|(id, _)| *id).collect();
            recalls.push(
                got.iter().filter(|(id, _)| top.contains(id)).count() as f64 / top.len() as f64,
            );
        }
        ff_ms.sort_by(f64::total_cmp);
        sf_ms.sort_by(f64::total_cmp);
        // The third arm: the exact filter-first scan (ADR-0892), the
        // companion allow-listed away for this label — the dispatch-order
        // question's exact branch.
        let mut exact_ms = Vec::new();
        relate_executor::set_vector_companion_labels_for_tests(&[]);
        for _ in 0..20 {
            let q = query_dim(&mut rng, BIG_DIM);
            let p = params(&q, value);
            let t = std::time::Instant::now();
            let _ = common::vector::answer(&mut c, &statement, &p);
            exact_ms.push(t.elapsed().as_secs_f64() * 1e3);
        }
        common::companion::enable();
        exact_ms.sort_by(f64::total_cmp);
        let recall = recalls.iter().sum::<f64>() / recalls.len() as f64;
        println!(
            "{selectivity}: filter-first p50 {:.3} ms, score-first p50 {:.3} ms, exact-filter-first p50 {:.3} ms, recall@10 {recall:.3}",
            ff_ms[ff_ms.len() / 2],
            sf_ms[sf_ms.len() / 2],
            exact_ms[exact_ms.len() / 2]
        );
    }
}
