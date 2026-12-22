//! Measurement-only recall/latency sweep for the binary companion (ADR-0424,
//! ADR-0801): **never runs in CI** — every test here is `#[ignore]`d, because
//! it builds large corpora and, for the real-embedding arm, reads a data file
//! outside the repository.
//!
//! Run the synthetic sweep:
//!
//! ```text
//! CARGO_TARGET_DIR=target-subst cargo test --release -p relate-executor \
//!   vector_rabitq_sweep -- --ignored --nocapture
//! ```
//!
//! The real-embedding arm reads a row-major `f32` file named
//! `embeddings.f32` from `RELATE_COMPANION_SWEEP_DATA` (the private vector
//! benchmark cache: Cohere Embed v3 English, 1024 dims). `_ROWS` (default
//! 100000), `_DIM` (1024) and `_QUERIES` (200, taken after the indexed rows)
//! override its shape.
//!
//! The arm is the production default (ADR-0801): stage 1 keeps the best
//! `expansion x limit` rows by estimate, stage 2 reranks those exactly, and
//! nothing follows. The quantizer, estimator, `TopWindow`, rerank width and
//! cosine score are the production ones, so the measured recall is the scan's
//! own recall contract, which the width sets.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use relate_test_support::corpus::{anisotropic, centroid, clustered, cosine_exact, gaussian, iso};
use relate_test_support::rng::Rng;

use crate::exec::candidates::{ranked_better_cmp, TopWindow};
use crate::exec::vector::rerank::{companion_width, estimate_row, exact_fold, overfetch_fold};
use crate::vector_config::StorableMetric;
use crate::vector_rabitq::{
    padded_dim, quantize_row, CompanionQuery, Estimate, Rotation, RowScalars, Scratch,
};
use crate::vector_similarity::cosine_score;

const LIMIT: usize = 10;

/// One corpus row set plus its quantized form.
struct Built {
    dim: usize,
    rows: Vec<Vec<f32>>,
    centroid: Vec<f32>,
    rot: Rotation,
    codes: Vec<(Vec<u64>, RowScalars)>,
}

impl Built {
    fn build(rows: Vec<Vec<f32>>, seed: u64) -> Self {
        let dim = rows
            .first()
            .expect("a sweep corpus must hold at least one row")
            .len();
        let centroid = centroid(&rows);
        let rot = Rotation::new(dim, seed);
        let words = padded_dim(dim) / 64;
        let mut scratch = Scratch::new(padded_dim(dim));
        let codes = rows
            .iter()
            .map(|row| {
                let mut bits = vec![0u64; words];
                let scalars = quantize_row(&rot, &centroid, row, &mut bits, &mut scratch)
                    .expect("sweep corpora are codable");
                (bits, scalars)
            })
            .collect();
        Self {
            dim,
            rows,
            centroid,
            rot,
            codes,
        }
    }

    fn query(&self, q: &[f64], seed: u64) -> CompanionQuery {
        CompanionQuery::new(&self.rot, &self.centroid, q, seed).expect("codable query")
    }

    fn estimate(&self, query: &CompanionQuery, i: usize) -> Estimate {
        estimate_row(
            StorableMetric::Cosine,
            query,
            &self.codes[i].0,
            &self.codes[i].1,
        )
    }

    fn exact(&self, q: &[f64], i: usize) -> f64 {
        cosine_exact(&self.rows[i], q)
    }

    /// The exact top-`limit` ids by the engine's cosine score and ranking
    /// order (the rounded score, id ascending on ties), brute force.
    fn exact_top(&self, q: &[f64], limit: usize) -> Vec<usize> {
        let mut scored: Vec<(usize, f64)> = (0..self.rows.len())
            .map(|i| (i, cosine_score(self.exact(q, i))))
            .collect();
        scored.sort_by(|a, b| ranked_better_cmp(b.1, b.0 as i64, a.1, a.0 as i64));
        scored.into_iter().take(limit).map(|(i, _)| i).collect()
    }
}

/// One arm's accumulated metrics over a corpus and width.
struct ArmMetrics {
    recall_sum: f64,
    /// The worst single-query recall: the floor rule's minimum, not the mean.
    min_recall: f64,
    ms_sum: f64,
    queries: usize,
}

impl Default for ArmMetrics {
    fn default() -> Self {
        Self {
            recall_sum: 0.0,
            min_recall: f64::INFINITY,
            ms_sum: 0.0,
            queries: 0,
        }
    }
}

impl ArmMetrics {
    /// Fold one query's recall ratio and elapsed time into the arm.
    fn accumulate(&mut self, recall: f64, elapsed: Duration) {
        self.recall_sum += recall;
        self.min_recall = self.min_recall.min(recall);
        self.ms_sum += elapsed.as_secs_f64() * 1e3;
        self.queries += 1;
    }

    /// The per-query mean recall and elapsed time; a zero-query arm is a
    /// measurement bug, not a zero.
    fn mean_recall(&self) -> f64 {
        self.mean(self.recall_sum)
    }

    fn mean_ms(&self) -> f64 {
        self.mean(self.ms_sum)
    }

    fn mean(&self, sum: f64) -> f64 {
        assert!(self.queries > 0, "a measured arm has at least one query");
        sum / self.queries as f64
    }
}

struct Cell {
    corpus: String,
    dim: usize,
    n: usize,
    limit: usize,
    expansion: f64,
    metrics: ArmMetrics,
}

/// The production default over one query, through the scan's own two folds:
/// stage 1 keeps the best `width` by estimate, stage 2 reranks those
/// survivors exactly. The raw query codes into its [`CompanionQuery`] here,
/// so the estimate and the exact score cannot pair different queries.
/// Returns the result ids and the search's elapsed time.
fn default_run(
    built: &Built,
    q: &[f64],
    seed: u64,
    expansion: f64,
    limit: usize,
) -> (Vec<usize>, Duration) {
    let t0 = Instant::now();
    let query = built.query(q, seed);
    let width = companion_width(expansion, limit, built.rows.len());
    let survivors = overfetch_fold(
        (0..built.rows.len()).map(|i| (i as i64, built.estimate(&query, i))),
        width,
        |_| Ok(()),
        |_| Ok(true),
    )
    .expect("the sweep's folds are infallible: no filters, no cancellation");
    let mut top = TopWindow::vector_window(limit);
    exact_fold(
        survivors.into_sorted_rows().into_iter().map(|(id, _)| id),
        &mut top,
        |_| Ok(()),
        |id| Some(cosine_score(built.exact(q, id as usize))),
        |_| Ok(true),
    )
    .expect("the sweep's folds are infallible: no filters, no cancellation");
    let ids = top
        .into_sorted_rows()
        .into_iter()
        .map(|(id, _)| id as usize)
        .collect();
    (ids, t0.elapsed())
}

fn recall(got: &[usize], want: &[usize]) -> f64 {
    let want: HashSet<usize> = want.iter().copied().collect();
    got.iter().filter(|id| want.contains(id)).count() as f64 / want.len() as f64
}

/// A query near `row`: each coordinate plus a Gaussian jitter.
fn query_from(row: &[f32], jitter: f64, rng: &mut Rng) -> Vec<f64> {
    row.iter()
        .map(|&v| f64::from(v) + jitter * gaussian(rng))
        .collect()
}

/// The ground truth is computed once per query and reused across the width
/// sweep.
fn measure_all(
    corpus: &str,
    built: &Built,
    queries: &[Vec<f64>],
    expansions: &[f64],
    limit: usize,
) -> Vec<Cell> {
    let wants: Vec<Vec<usize>> = queries.iter().map(|q| built.exact_top(q, limit)).collect();
    let mut cells = Vec::new();
    for &expansion in expansions {
        let mut metrics = ArmMetrics::default();
        for (qi, q) in queries.iter().enumerate() {
            let (ids, elapsed) = default_run(built, q, qi as u64, expansion, limit);
            metrics.accumulate(recall(&ids, &wants[qi]), elapsed);
        }
        cells.push(Cell {
            corpus: corpus.into(),
            dim: built.dim,
            n: built.rows.len(),
            limit,
            expansion,
            metrics,
        });
    }
    cells
}

fn print_cells(cells: &[Cell]) {
    println!(
        "{:<10} {:>5} {:>7} {:>4} {:>4} | {:>8} {:>8} {:>8}",
        "corpus", "dim", "n", "k", "exp", "recall", "min", "ms"
    );
    for c in cells {
        println!(
            "{:<10} {:>5} {:>7} {:>4} {:>4} | {:>8.3} {:>8.3} {:>8.3}",
            c.corpus,
            c.dim,
            c.n,
            c.limit,
            c.expansion,
            c.metrics.mean_recall(),
            c.metrics.min_recall,
            c.metrics.mean_ms(),
        );
    }
}

fn synth_sweep(dims: &[usize], sizes: &[usize], expansions: &[f64], queries: usize) {
    let mut cells = Vec::new();
    for &dim in dims {
        for &n in sizes {
            let seed = 0x5eed ^ ((dim as u64) << 8) ^ n as u64;
            for (name, rows) in [
                ("iso", iso(n, dim, seed)),
                ("aniso", anisotropic(n, dim, seed)),
                ("clustered", clustered(n, dim, 20, seed, 20.0, 0.001)),
            ] {
                let built = Built::build(rows, 3);
                let mut rng = Rng(0x9e37);
                let queries: Vec<Vec<f64>> = (0..queries)
                    .map(|i| {
                        let base = &built.rows[(i * 7) % built.rows.len()];
                        query_from(base, 0.05, &mut rng)
                    })
                    .collect();
                cells.extend(measure_all(name, &built, &queries, expansions, LIMIT));
            }
        }
    }
    print_cells(&cells);
}

/// A numeric env knob: absent means `default`; a present-but-malformed value
/// aborts the measurement naming it (a measurement harness never silently
/// measures a different shape than the operator asked for).
fn env_usize(name: &str, default: usize) -> usize {
    match std::env::var(name) {
        Ok(raw) => raw
            .parse()
            .unwrap_or_else(|_| panic!("{name}={raw:?} is not a non-negative integer")),
        Err(std::env::VarError::NotPresent) => default,
        Err(std::env::VarError::NotUnicode(_)) => panic!("{name} is not valid UTF-8"),
    }
}

/// A real-data arm's corpus rows, held-out query rows and dimension.
type RealData = (Vec<Vec<f32>>, Vec<Vec<f64>>, usize);

fn read_real_data() -> Option<RealData> {
    // `NotPresent` is the one skip case; a non-UTF-8 value aborts naming the
    // variable, never masquerades as "not configured".
    let dir = match std::env::var("RELATE_COMPANION_SWEEP_DATA") {
        Ok(dir) => dir,
        Err(std::env::VarError::NotPresent) => return None,
        Err(std::env::VarError::NotUnicode(_)) => {
            panic!("RELATE_COMPANION_SWEEP_DATA is not valid UTF-8")
        }
    };
    let dim = env_usize("RELATE_COMPANION_SWEEP_DIM", 1024);
    let rows = env_usize("RELATE_COMPANION_SWEEP_ROWS", 100_000);
    let nq = env_usize("RELATE_COMPANION_SWEEP_QUERIES", 200);
    let path = std::path::Path::new(&dir).join("embeddings.f32");
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let (chunks, tail) = bytes.as_chunks::<4>();
    assert!(tail.is_empty(), "the f32 file length is a multiple of 4");
    let values: Vec<f32> = chunks.iter().map(|c| f32::from_le_bytes(*c)).collect();
    let need = (rows + nq) * dim;
    assert!(
        values.len() >= need,
        "{} holds {} f32, need {} for {} + {} rows at dim {}",
        dir,
        values.len(),
        need,
        rows,
        nq,
        dim
    );
    let corpus = (0..rows)
        .map(|i| values[i * dim..(i + 1) * dim].to_vec())
        .collect();
    let queries = (rows..(rows + nq))
        .map(|i| {
            values[i * dim..(i + 1) * dim]
                .iter()
                .map(|&v| f64::from(v))
                .collect()
        })
        .collect();
    Some((corpus, queries, dim))
}

#[test]
#[ignore = "measurement sweep: builds large corpora; run with --ignored --nocapture"]
fn vector_rabitq_sweep_synthetic() {
    synth_sweep(
        &[128, 384, 1024],
        &[1_000, 10_000],
        &[6.0, 12.0, 24.0, 48.0],
        8,
    );
}

#[test]
#[ignore = "measurement sweep: large corpora; run with --ignored --nocapture"]
fn vector_rabitq_sweep_synthetic_large() {
    synth_sweep(&[384, 1024], &[100_000], &[6.0, 12.0, 24.0, 48.0], 5);
}

/// The low-dimensional cells the integration corpus is calibrated from: the
/// estimate's error is large there, so recall needs a wider window.
#[test]
#[ignore = "measurement sweep: small corpora; run with --ignored --nocapture"]
fn vector_rabitq_sweep_small_dims() {
    synth_sweep(&[2, 4, 8, 16], &[300, 1_000], &[6.0], 8);
}

#[test]
#[ignore = "measurement sweep: needs RELATE_COMPANION_SWEEP_DATA; run with --ignored --nocapture"]
fn vector_rabitq_sweep_real() {
    let Some((rows, queries, dim)) = read_real_data() else {
        eprintln!("RELATE_COMPANION_SWEEP_DATA unset: real-data arm skipped");
        return;
    };
    println!(
        "real data: {} x {}, {} queries",
        rows.len(),
        dim,
        queries.len()
    );
    let built = Built::build(rows, 3);
    // The ADR-0801 floor sweep: the default scan at the factors the recall
    // rule checks, at both measured limits.
    let mut cells = Vec::new();
    for limit in [10, 20] {
        cells.extend(measure_all(
            "cohere",
            &built,
            &queries,
            &[6.0, 8.0, 10.0, 12.0, 16.0, 24.0],
            limit,
        ));
    }
    print_cells(&cells);
}
