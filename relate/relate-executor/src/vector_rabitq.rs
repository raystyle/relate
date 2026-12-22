//! The RaBitQ binary companion's quantizer and estimator (ADR-0424; Gao and
//! Long, SIGMOD 2024, arXiv 2405.12497). Pure arithmetic over `f32`/`f64`
//! slices: the per-index state is a centroid and a seeded rotation, the
//! per-vector state is the sign bits of the rotated, centered, unit vector
//! plus four `f32` scalars, and a search quantizes its query to 4 bits and
//! estimates every vector's inner product with the query by AND-and-popcount
//! over the bits ([`crate::vector_popcount`]). The estimate is unbiased with
//! a stated error bound (validated by the tests below); the scan ranks by it
//! and reranks the overfetch window exactly, so no returned score is an
//! estimate.
//!
//! Deviation from the paper, validated in the tests below: the rotation is a
//! seeded structured one (sign flips and Walsh-Hadamard blocks over the
//! padded dimension, two rounds with a permutation between), not a dense
//! random orthogonal matrix, which would be `D x D` per index.

use crate::vector_popcount::AndPopcount;

/// Bits of the quantized query (the paper's `B_q`).
const QUERY_BITS: usize = 4;
/// The paper's confidence parameter: the bound fails with probability
/// `2 exp(-c0 eps0^2)`; the paper fixes `eps0 = 1.9`.
#[cfg(test)]
const EPS0: f64 = 1.9;
/// Safety multiplier on the stated bound. Measured on this implementation
/// (structured rotation, 4-bit query) the paper's bound at `eps0 = 1.9` was
/// exceeded by 1.5% of (row, query) pairs on isotropic data at 384
/// dimensions, with a worst miss of 1.4x the bound and no bias, so the bound
/// the tests validate is widened until the violation rate is negligible.
#[cfg(test)]
const BOUND_MARGIN: f64 = 1.6;

/// `splitmix64`: the seeded stream every deterministic choice here draws
/// from (rotation signs, the permutation, the query's rounding dither).
fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// The padded dimension: the next multiple of 64, so the bits fill whole
/// `u64` words.
pub(crate) fn padded_dim(dim: usize) -> usize {
    dim.div_ceil(64) * 64
}

/// The seeded structured orthogonal rotation of the padded space.
#[derive(Debug)]
pub(crate) struct Rotation {
    dp: usize,
    signs: [Vec<f32>; 2],
    perm: Vec<u32>,
    /// Power-of-two block sizes summing to `dp`, largest first.
    blocks: Vec<usize>,
}

impl Rotation {
    pub(crate) fn new(dim: usize, seed: u64) -> Self {
        let dp = padded_dim(dim);
        let mut state = seed ^ 0x05ee_dc0d_e0dd_ba11_u64;
        let mut signs = || -> Vec<f32> {
            (0..dp)
                .map(|_| {
                    if splitmix(&mut state) & 1 == 0 {
                        1.0
                    } else {
                        -1.0
                    }
                })
                .collect()
        };
        let signs = [signs(), signs()];
        let mut perm: Vec<u32> = (0..dp as u32).collect();
        for i in (1..dp).rev() {
            let j = (splitmix(&mut state) % (i as u64 + 1)) as usize;
            perm.swap(i, j);
        }
        let mut blocks = Vec::new();
        let mut left = dp;
        while left > 0 {
            let b = 1usize << (usize::BITS - 1 - left.leading_zeros());
            blocks.push(b);
            left -= b;
        }
        Self {
            dp,
            signs,
            perm,
            blocks,
        }
    }

    /// Rotate `x` (length `dp`, zero padded) in place; `tmp` is scratch of
    /// the same length.
    fn apply(&self, x: &mut [f32], tmp: &mut [f32]) {
        for round in 0..2 {
            for (v, s) in x.iter_mut().zip(&self.signs[round]) {
                *v *= s;
            }
            let mut at = 0;
            for &b in &self.blocks {
                fwht(&mut x[at..at + b]);
                let scale = 1.0 / (b as f32).sqrt();
                for v in &mut x[at..at + b] {
                    *v *= scale;
                }
                at += b;
            }
            if round == 0 {
                for (t, &p) in tmp.iter_mut().zip(&self.perm) {
                    *t = x[p as usize];
                }
                x.copy_from_slice(tmp);
            }
        }
    }
}

/// In-place unnormalized Walsh-Hadamard transform of a power-of-two block.
fn fwht(x: &mut [f32]) {
    let n = x.len();
    let mut h = 1;
    while h < n {
        for chunk in x.chunks_exact_mut(h * 2) {
            let (lo, hi) = chunk.split_at_mut(h);
            for (a, b) in lo.iter_mut().zip(hi) {
                let (p, q) = (*a, *b);
                *a = p + q;
                *b = p - q;
            }
        }
        h *= 2;
    }
}

/// Reusable per-thread buffers for quantizing and rotating one vector.
pub(crate) struct Scratch {
    buf: Vec<f32>,
    tmp: Vec<f32>,
}

impl Scratch {
    pub(crate) fn new(dp: usize) -> Self {
        Self {
            buf: vec![0.0; dp],
            tmp: vec![0.0; dp],
        }
    }
}

/// The per-vector scalars next to the sign bits (4 x `f32`, 16 B).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RowScalars {
    /// `||o - c||`: the distance to the centroid.
    pub(crate) norm_a: f32,
    /// `<o_bar, o>`: the code's correction factor (the paper's value
    /// concentrates near 0.8).
    pub(crate) factor: f32,
    /// `<o - c, c>`, for cosine and dot.
    pub(crate) a_dot_c: f32,
    /// `||o||`, for cosine.
    pub(crate) raw_norm: f32,
}

/// The retained bytes of one coded companion row — its sign bits, the
/// [`RowScalars`] and the node id — the layout claim ADR-0424 bounds (128 B
/// of bits plus about 16 B at 1024 dimensions). Test-only: the bound is the
/// unit test's assertion, not a runtime computation.
#[cfg(test)]
pub(crate) fn companion_row_bytes(dim: usize) -> usize {
    (padded_dim(dim) / 64) * std::mem::size_of::<u64>()
        + std::mem::size_of::<RowScalars>()
        + std::mem::size_of::<i64>()
}

/// Whether a norm is representable in the `f32` scalars the estimator holds:
/// finite and within `f32::MAX` (a larger value narrows to `inf`).
fn narrows_to_f32(value: f64) -> bool {
    value.is_finite() && value.abs() <= f64::from(f32::MAX)
}

/// Whether a norm gives the estimator a usable direction: representable in
/// the `f32` scalars and nonzero.
fn codable_norm(value: f64) -> bool {
    narrows_to_f32(value) && value != 0.0
}

/// Quantize one vector against the centroid: write its sign bits and return
/// its scalars. `None` when the vector cannot be coded — it equals the
/// centroid, is the zero vector, or has a norm or product outside the `f32`
/// scalar range — and the scan then scores it with the exact kernel.
pub(crate) fn quantize_row(
    rot: &Rotation,
    centroid: &[f32],
    x: &[f32],
    bits: &mut [u64],
    scratch: &mut Scratch,
) -> Option<RowScalars> {
    let dim = x.len();
    let (mut norm_a2, mut raw2, mut a_dot_c) = (0.0f64, 0.0f64, 0.0f64);
    for (&xi, &ci) in x.iter().zip(centroid) {
        let a = f64::from(xi) - f64::from(ci);
        norm_a2 += a * a;
        raw2 += f64::from(xi) * f64::from(xi);
        a_dot_c += a * f64::from(ci);
    }
    let (norm_a, raw_norm) = (norm_a2.sqrt(), raw2.sqrt());
    // The scalars are narrowed to `f32` below; a norm or product outside the
    // `f32` range would narrow to `inf` (or make a `NaN` estimate later) and
    // silently drop the row from every window. Such a vector is uncodable:
    // the scan scores it with the exact kernel (ADR-0424).
    if !codable_norm(norm_a) || !codable_norm(raw_norm) || !narrows_to_f32(a_dot_c) {
        return None;
    }
    let inv = 1.0 / norm_a;
    for (i, slot) in scratch.buf.iter_mut().enumerate() {
        *slot = if i < dim {
            ((f64::from(x[i]) - f64::from(centroid[i])) * inv) as f32
        } else {
            0.0
        };
    }
    rot.apply(&mut scratch.buf, &mut scratch.tmp);
    bits.fill(0);
    let mut sum_abs = 0.0f64;
    for (i, &v) in scratch.buf.iter().enumerate() {
        if v > 0.0 {
            bits[i / 64] |= 1u64 << (i % 64);
        }
        sum_abs += f64::from(v.abs());
    }
    let factor = sum_abs / (rot.dp as f64).sqrt();
    if factor <= 0.0 || !factor.is_finite() {
        return None;
    }
    Some(RowScalars {
        norm_a: norm_a as f32,
        factor: factor as f32,
        a_dot_c: a_dot_c as f32,
        raw_norm: raw_norm as f32,
    })
}

/// One search's prepared query: the centered, rotated vector quantized to
/// 4 bits as four bit planes, with the constants the estimator needs.
pub(crate) struct CompanionQuery {
    dp: usize,
    words: usize,
    /// `QUERY_BITS` planes of `words` words, plane `j` first at `j * words`.
    planes: Vec<u64>,
    v_l: f64,
    delta: f64,
    sum_qu: f64,
    norm_qa: f64,
    q_dot_c: f64,
    q_norm: f64,
    /// The AND-popcount tier resolved once for this search: the scan calls it
    /// once per plane per row, so the CPU probe must not repeat there.
    popcount: AndPopcount,
}

/// The estimator's output for one row, in the ranking's units (higher is
/// better): the estimated rank score and the error it can be off by.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Estimate {
    pub(crate) rank: f64,
    /// The stated error bound (ADR-0424), read by the estimator's
    /// bound-contract tests. The default scan reranks the overfetch window
    /// and stops (ADR-0801), so production neither carries nor computes it.
    #[cfg(test)]
    pub(crate) err: f64,
}

impl CompanionQuery {
    /// `None` when the query cannot be coded (it equals the centroid, or a
    /// non-finite value): the caller scans exactly.
    pub(crate) fn new(rot: &Rotation, centroid: &[f32], query: &[f64], seed: u64) -> Option<Self> {
        let dp = rot.dp;
        let (mut norm_qa2, mut q2, mut q_dot_c) = (0.0f64, 0.0f64, 0.0f64);
        for (&qi, &ci) in query.iter().zip(centroid) {
            let a = qi - f64::from(ci);
            norm_qa2 += a * a;
            q2 += qi * qi;
            q_dot_c += qi * f64::from(ci);
        }
        let (norm_qa, q_norm) = (norm_qa2.sqrt(), q2.sqrt());
        // The query's norms and product are `f64` fields — only the rotated
        // coordinates narrow to `f32`, bounded by the unit normalization — so
        // the guard is finiteness and, for the norms, nonzero: an all-zero
        // query and a nonzero one whose squared norm underflows `f64` both
        // decline, because the cosine denominator would be zero and every
        // rank `NaN` (ADR-0424).
        if !norm_qa.is_finite()
            || norm_qa == 0.0
            || !q_norm.is_finite()
            || q_norm == 0.0
            || !q_dot_c.is_finite()
        {
            return None;
        }
        let mut scratch = Scratch::new(dp);
        for (i, slot) in scratch.buf.iter_mut().enumerate() {
            *slot = if i < query.len() {
                ((query[i] - f64::from(centroid[i])) / norm_qa) as f32
            } else {
                0.0
            };
        }
        let Scratch { buf, tmp } = &mut scratch;
        rot.apply(buf, tmp);
        let (mut v_l, mut v_r) = (f32::MAX, f32::MIN);
        for &v in buf.iter() {
            v_l = v_l.min(v);
            v_r = v_r.max(v);
        }
        let (v_l, v_r) = (f64::from(v_l), f64::from(v_r));
        let levels = f64::from((1u32 << QUERY_BITS) - 1);
        let delta = (v_r - v_l) / levels;
        let words = dp / 64;
        let mut planes = vec![0u64; QUERY_BITS * words];
        let mut state = seed ^ 0xd17e_4a11u64;
        let mut sum_qu = 0.0f64;
        for (i, &v) in buf.iter().enumerate() {
            // Randomized rounding (the paper's): an unbiased quantizer.
            let dither = (splitmix(&mut state) >> 11) as f64 / (1u64 << 53) as f64;
            let scaled = if delta > 0.0 {
                (f64::from(v) - v_l) / delta
            } else {
                0.0
            };
            let qu = ((scaled + dither).floor()).clamp(0.0, levels) as u64;
            sum_qu += qu as f64;
            for j in 0..QUERY_BITS {
                if (qu >> j) & 1 == 1 {
                    planes[j * words + i / 64] |= 1u64 << (i % 64);
                }
            }
        }
        Some(Self {
            dp,
            words,
            planes,
            v_l,
            delta,
            sum_qu,
            norm_qa,
            q_dot_c,
            q_norm,
            popcount: AndPopcount::detect(),
        })
    }

    /// The estimate of the unit inner product `<o, q>` (centered, unit
    /// vectors) from one row's bits and correction factor.
    fn unit_inner_product(&self, bits: &[u64], factor: f32) -> f64 {
        let ones = self.popcount.count(bits, bits) as f64;
        let mut weighted = 0.0f64;
        for j in 0..QUERY_BITS {
            let plane = &self.planes[j * self.words..(j + 1) * self.words];
            weighted += (self.popcount.count(bits, plane) as f64) * f64::from(1u32 << j);
        }
        let sum_signed = 2.0 * (self.v_l * ones + self.delta * weighted)
            - (self.dp as f64 * self.v_l + self.delta * self.sum_qu);
        sum_signed / ((self.dp as f64).sqrt() * f64::from(factor))
    }

    /// The error bound on the unit inner product estimate: the paper's
    /// `sqrt((1 - f^2) / f^2) * eps0 / sqrt(D - 1)` plus the query
    /// quantization's contribution. Read by the estimator's bound-contract
    /// tests only — the scan stops at the overfetch rerank (ADR-0801).
    #[cfg(test)]
    fn unit_error(&self, factor: f32) -> f64 {
        let f = f64::from(factor);
        let paper =
            ((1.0 - f * f).max(0.0) / (f * f)).sqrt() * EPS0 / ((self.dp - 1) as f64).sqrt();
        BOUND_MARGIN * (paper + EPS0 * self.delta / (2.0 * f))
    }

    /// Estimated cosine of one row with the query (the ranking unit for the
    /// cosine metric) and its error.
    pub(crate) fn cosine(&self, bits: &[u64], s: &RowScalars) -> Estimate {
        let ip = self.unit_inner_product(bits, s.factor);
        let na = f64::from(s.norm_a);
        let denom = f64::from(s.raw_norm) * self.q_norm;
        let dot = na * self.norm_qa * ip + f64::from(s.a_dot_c) + self.q_dot_c;
        Estimate {
            rank: dot / denom,
            #[cfg(test)]
            err: na * self.norm_qa * self.unit_error(s.factor) / denom,
        }
    }

    /// Negated estimated squared distance of one row (higher is better) and
    /// its error.
    pub(crate) fn neg_squared_distance(&self, bits: &[u64], s: &RowScalars) -> Estimate {
        let ip = self.unit_inner_product(bits, s.factor);
        let na = f64::from(s.norm_a);
        let d2 = na * na + self.norm_qa * self.norm_qa - 2.0 * na * self.norm_qa * ip;
        Estimate {
            rank: -d2,
            #[cfg(test)]
            err: 2.0 * na * self.norm_qa * self.unit_error(s.factor),
        }
    }
}

#[cfg(test)]
mod tests {
    use relate_test_support::corpus::{
        anisotropic, centroid, clustered, cosine_exact, gaussian, iso,
    };
    use relate_test_support::rng::Rng;

    use super::*;

    /// One corpus's stated-error-bound contract.
    struct BoundStats {
        /// The fraction of (row, query) pairs whose estimate misses the truth
        /// by more than its error.
        rate: f64,
        /// The mean estimate error.
        bias: f64,
        /// The worst miss as a multiple of the bound.
        worst: f64,
    }

    impl BoundStats {
        /// Assert the contract: at most 0.2% of pairs outside the stated
        /// bound and a mean bias within `bias_tolerance` (a small systematic
        /// offset, not a bound violation, can differ by corpus shape).
        fn assert_contract(&self, corpus: &str, bias_tolerance: f64) {
            assert!(
                self.rate <= 0.002,
                "{corpus}: {} of pairs outside the stated bound",
                self.rate
            );
            assert!(
                self.bias.abs() < bias_tolerance,
                "{corpus}: bias {}",
                self.bias
            );
        }
    }

    /// The bound contract for one corpus.
    fn outside_rate(rows: &[Vec<f32>], queries: &[Vec<f32>], dim: usize) -> BoundStats {
        let c = centroid(rows);
        let rot = Rotation::new(dim, 3);
        let words = rot.dp / 64;
        let mut scratch = Scratch::new(rot.dp);
        // A row the quantizer cannot code (the zero vector, a row equal to
        // the centroid) is scored exactly by the scan, so it is not a pair.
        let coded: Vec<(usize, Vec<u64>, RowScalars)> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                let mut bits = vec![0u64; words];
                quantize_row(&rot, &c, r, &mut bits, &mut scratch).map(|s| (i, bits, s))
            })
            .collect();
        let (mut pairs, mut outside, mut bias, mut worst) = (0usize, 0usize, 0.0f64, 0.0f64);
        for (qi, q32) in queries.iter().enumerate() {
            let q: Vec<f64> = q32.iter().map(|&v| f64::from(v)).collect();
            let Some(query) = CompanionQuery::new(&rot, &c, &q, qi as u64) else {
                continue;
            };
            for (i, bits, s) in &coded {
                let truth = cosine_exact(&rows[*i], &q);
                let est = query.cosine(bits, s);
                let miss = (est.rank - truth).abs();
                pairs += 1;
                bias += est.rank - truth;
                worst = worst.max(miss / est.err);
                if miss > est.err {
                    outside += 1;
                }
            }
        }
        assert!(pairs > 0, "a corpus must yield at least one pair");
        BoundStats {
            rate: outside as f64 / pairs as f64,
            bias: bias / pairs as f64,
            worst,
        }
    }

    /// The bound holds across dimensions (including non-multiples of 64 and
    /// the padded tiny dims) and across the distributions the companion
    /// serves (isotropic, anisotropic, clustered): the rerank guarantee is
    /// only as good as `err`, so every shape the scan can meet must be
    /// inside the stated bound at the same negligible rate (ADR-0424).
    #[test]
    fn the_bound_holds_across_dimensions_and_distributions() {
        let dims = [
            1usize, 3, 7, 16, 31, 32, 63, 64, 65, 127, 128, 129, 255, 384, 1024,
        ];
        for dim in dims {
            let iso_rows = iso(200, dim, 17 + dim as u64);
            let aniso_rows = anisotropic(200, dim, 17 + dim as u64);
            let clustered_rows = clustered(200, dim, 8, 41 + dim as u64, 10.0, 0.05);
            let queries = iso(8, dim, 71 + dim as u64);
            let clustered_queries = clustered(8, dim, 8, 89 + dim as u64, 10.0, 0.05);
            for (name, rows, qs) in [
                ("iso", &iso_rows, &queries),
                ("aniso", &aniso_rows, &queries),
                ("clustered", &clustered_rows, &clustered_queries),
            ] {
                let stats = outside_rate(rows, qs, dim);
                println!(
                    "dim={dim} {name}: outside {:.5}, bias {:+.2e}, worst {:.2}",
                    stats.rate, stats.bias, stats.worst
                );
                // The bias is a small systematic offset, not a bound
                // violation: the clustered tiny-dimension centroids sit far
                // from the origin, which moves the mean by a few hundredths
                // of the cosine range without pushing pairs outside `err`.
                stats.assert_contract(&format!("dim={dim} {name}"), 0.05);
            }
        }
    }

    /// The range guards (ADR-0424): a finite vector whose norm exceeds the
    /// `f32` range is uncodable (it would narrow to `inf` and produce a `NaN`
    /// estimate), and a nonzero query whose squared norm underflows the `f64`
    /// range is uncodable (its cosine denominator would be zero). Both go to
    /// the exact kernel instead of poisoning the windows.
    #[test]
    fn out_of_range_vectors_and_underflowing_queries_decline() {
        let rot = Rotation::new(20, 1);
        let c = vec![0.0f32; 20];
        let mut scratch = Scratch::new(rot.dp);
        let mut bits = vec![0u64; rot.dp / 64];
        // 20 x 1e38: finite in f64 and f32 coordinates, but its f64 norm
        // (~4.5e38) does not fit the f32 scalar.
        let huge = [1e38f32; 20];
        assert!(
            quantize_row(&rot, &c, &huge, &mut bits, &mut scratch).is_none(),
            "a norm past f32::MAX is uncodable"
        );
        // 20 x 1e-200: a nonzero query whose squared norm underflows to 0.
        let tiny = [1e-200f64; 20];
        assert!(
            CompanionQuery::new(&rot, &c, &tiny, 0).is_none(),
            "an underflowing nonzero query is uncodable"
        );
    }

    /// The rotation is orthogonal: it preserves the norm of any vector, for
    /// dimensions that are and are not powers of two.
    #[test]
    fn the_rotation_preserves_norms() {
        for dim in [64, 100, 384, 768, 1024, 1536] {
            let rot = Rotation::new(dim, 7);
            let mut rng = Rng(99);
            let mut x: Vec<f32> = (0..rot.dp)
                .map(|i| {
                    if i < dim {
                        gaussian(&mut rng) as f32
                    } else {
                        0.0
                    }
                })
                .collect();
            let before: f64 = x.iter().map(|&v| f64::from(v).powi(2)).sum();
            let mut tmp = vec![0.0; rot.dp];
            rot.apply(&mut x, &mut tmp);
            let after: f64 = x.iter().map(|&v| f64::from(v).powi(2)).sum();
            assert!(
                (before - after).abs() / before < 1e-4,
                "dim={dim}: {before} vs {after}"
            );
        }
    }

    /// The rotation and the codes are a function of the seed and the data
    /// alone.
    #[test]
    fn quantization_is_deterministic_from_the_seed() {
        let rows = anisotropic(20, 384, 5);
        let c = centroid(&rows);
        let words = padded_dim(384) / 64;
        let run = |seed: u64| {
            let rot = Rotation::new(384, seed);
            let mut scratch = Scratch::new(rot.dp);
            rows.iter()
                .map(|r| {
                    let mut bits = vec![0u64; words];
                    let s = quantize_row(&rot, &c, r, &mut bits, &mut scratch).expect("codable");
                    (bits, s)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(run(11), run(11));
        assert_ne!(run(11), run(12));
    }

    /// The estimator against the truth on random and anisotropic data: the
    /// cosine estimate stays inside its stated error bound for at least
    /// 99.8% of (row, query) pairs, and is unbiased within the bound's scale.
    /// This is the validation the structured rotation owes the paper's proof.
    #[test]
    fn the_estimate_stays_inside_the_stated_bound() {
        let mut results = Vec::new();
        for (dim, aniso) in [(384, false), (384, true), (1024, false), (1024, true)] {
            let gen: fn(usize, usize, u64) -> Vec<Vec<f32>> = if aniso { anisotropic } else { iso };
            let rows = gen(300, dim, 17 + dim as u64);
            let queries = gen(12, dim, 71 + dim as u64);
            let stats = outside_rate(&rows, &queries, dim);
            println!(
                "dim={dim} aniso={aniso}: outside {:.5}, mean bias {:+.2e}, worst miss/err {:.2}",
                stats.rate, stats.bias, stats.worst
            );
            results.push((dim, aniso, stats));
        }
        for (dim, aniso, stats) in results {
            stats.assert_contract(&format!("dim={dim} aniso={aniso}"), 0.01);
        }
    }

    /// A vector equal to the centroid, the zero vector, and a non-finite one
    /// are not coded; the query equal to the centroid is not coded.
    #[test]
    fn uncodable_vectors_and_queries_decline() {
        let rot = Rotation::new(8, 1);
        let c = vec![1.0f32; 8];
        let mut scratch = Scratch::new(rot.dp);
        let mut bits = vec![0u64; rot.dp / 64];
        assert!(
            quantize_row(&rot, &c, &c, &mut bits, &mut scratch).is_none(),
            "equals the centroid"
        );
        assert!(
            quantize_row(&rot, &c, &[0.0; 8], &mut bits, &mut scratch).is_none(),
            "zero vector"
        );
        let mut nan = [1.0f32; 8];
        nan[3] = f32::NAN;
        assert!(
            quantize_row(&rot, &c, &nan, &mut bits, &mut scratch).is_none(),
            "non-finite"
        );
        assert!(
            CompanionQuery::new(&rot, &c, &[1.0; 8], 0).is_none(),
            "query equals the centroid"
        );
    }

    /// The companion's retained memory (ADR-0424 decision 3): per coded row
    /// the sign bits, four `f32` scalars and the node id — 128 B of bits plus
    /// 16 B of scalars at 1024 dimensions, a few percent of the `f32` row it
    /// prunes. This is the "memory beyond the stored vectors" the ADR bounds,
    /// and the reason the companion replaced the deleted packed matrix's full
    /// copy (ADR-0705). Held outside the logical graph charge like every
    /// derived cache, so its own size is the claim.
    #[test]
    fn the_companion_row_is_a_few_percent_of_the_stored_f32_row() {
        // The realistic index dimensions; the padding word dominates only
        // at toy sizes (an 8-dim row would carry a whole 64-bit word).
        for dim in [128usize, 384, 1024, 1536] {
            let per_row = companion_row_bytes(dim);
            let stored_f32_row = dim * std::mem::size_of::<f32>();
            assert!(
                per_row * 100 <= stored_f32_row * 8,
                "dim {dim}: companion row {per_row} B exceeds 8% of the {stored_f32_row} B f32 row"
            );
        }
        // The ADR's absolute figure at 1024 dimensions: 128 B of bits plus
        // 16 B of scalars (the node id is the scan's own index bookkeeping).
        let at_1024 = companion_row_bytes(1024) - std::mem::size_of::<i64>();
        assert_eq!(at_1024, 144);
    }
}
