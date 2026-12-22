//! Deterministic synthetic vector corpora for the workspace's vector tests
//! and the ignored companion measurement sweep. One kit, so a corpus shape
//! cannot drift between the engine's unit tests, the sweep and the client
//! integration tests. Every generator draws from the crate's one seeded PRNG
//! ([`Rng`]), so the rows are identical across runs and platforms.

use crate::rng::Rng;

/// A standard-normal sample from `rng` (Box-Muller).
pub fn gaussian(rng: &mut Rng) -> f64 {
    let u1 = rng.unit().max(1e-12);
    let u2 = rng.unit();
    (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
}

/// The coordinate-wise mean of `rows`; empty for an empty slice.
pub fn centroid(rows: &[Vec<f32>]) -> Vec<f32> {
    let Some(first) = rows.first() else {
        return Vec::new();
    };
    let dim = first.len();
    let mut sum = vec![0.0f64; dim];
    for row in rows {
        for (s, &v) in sum.iter_mut().zip(row) {
            *s += f64::from(v);
        }
    }
    sum.iter().map(|s| (s / rows.len() as f64) as f32).collect()
}

/// The exact cosine of one stored row with a query — the engine's sequential
/// kernel shape, shared by the tests' oracle and the measurement sweep.
pub fn cosine_exact(row: &[f32], query: &[f64]) -> f64 {
    let (mut dot, mut na, mut nq) = (0.0f64, 0.0f64, 0.0f64);
    for (&x, &y) in row.iter().zip(query) {
        dot += f64::from(x) * y;
        na += f64::from(x) * f64::from(x);
        nq += y * y;
    }
    dot / (na.sqrt() * nq.sqrt())
}

/// Isotropic Gaussian rows: no neighbour structure (the adversarial shape).
pub fn iso(n: usize, dim: usize, seed: u64) -> Vec<Vec<f32>> {
    let mut rng = Rng(seed);
    (0..n)
        .map(|_| (0..dim).map(|_| gaussian(&mut rng) as f32).collect())
        .collect()
}

/// Per-coordinate scale and offset, so the rows are anisotropic and the
/// centroid is not at the origin.
pub fn anisotropic(n: usize, dim: usize, seed: u64) -> Vec<Vec<f32>> {
    let mut rng = Rng(seed);
    let scales: Vec<f64> = (0..dim)
        .map(|i| 0.1 + 2.0 * ((i * 7919) % 97) as f64 / 97.0)
        .collect();
    let offsets: Vec<f64> = (0..dim).map(|i| ((i * 31) % 11) as f64 - 5.0).collect();
    (0..n)
        .map(|_| {
            (0..dim)
                .map(|i| (offsets[i] + scales[i] * gaussian(&mut rng)) as f32)
                .collect()
        })
        .collect()
}

/// `clusters` well-separated centres (`centre_scale` times a Gaussian), every
/// point its cluster's centre plus a rank-scaled Gaussian noise (`noise`
/// times the in-cluster rank), so a query at a centre has a tight
/// neighbourhood and the ranks are close together.
pub fn clustered(
    n: usize,
    dim: usize,
    clusters: usize,
    seed: u64,
    centre_scale: f64,
    noise: f64,
) -> Vec<Vec<f32>> {
    let mut rng = Rng(seed);
    let centers: Vec<Vec<f64>> = (0..clusters)
        .map(|_| {
            (0..dim)
                .map(|_| centre_scale * gaussian(&mut rng))
                .collect()
        })
        .collect();
    (0..n)
        .map(|i| {
            let center = &centers[i % clusters];
            let rank = (i / clusters) as f64;
            (0..dim)
                .map(|d| (center[d] + noise * rank * gaussian(&mut rng)) as f32)
                .collect()
        })
        .collect()
}
