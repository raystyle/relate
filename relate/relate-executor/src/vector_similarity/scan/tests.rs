//! The ADR-0842 bulk-scan tests: the SSE2 twin against the portable kernel, the
//! f32-accumulation bound and ranking, and the decline-to-exact fallbacks. The
//! helpers shared with the common similarity tests live in
//! [`super::super::test_support`].

use relate_model::{Coord, VectorCoordKind};

#[cfg(target_arch = "x86_64")]
use super as scan;
#[cfg(target_arch = "x86_64")]
use super::super::test_support::{finite_pattern, Half};
use super::super::test_support::{lcg, FMLAL_BOUND};
use super::super::*;

/// The x86-64 build ships the SSE2 bulk twin (ADR-0842's shape is portable
/// source; SSE2 is in the x86-64 baseline the release build pins, so the twin
/// needs no runtime probe). The twin exists because the release recipe's thin
/// LTO leaves the portable loop scalar, and its thirty-two live `f32` lanes
/// (dot and norm) exceed x86-64's sixteen XMM registers, half of them spilling
/// to the stack on every lane update. It must score **bit-identically** to the
/// portable kernel — the same sixteen lanes, the same per-lane order, the same
/// 64-coordinate flush, the same f64 tail — not merely within the ADR-0842
/// bound, so the host's score cannot drift. The comparison covers the
/// differential tests' shapes: both packed families, both metrics, aligned and
/// tail-carrying lengths.
#[test]
#[cfg(target_arch = "x86_64")]
fn sse2_bulk_kernel_matches_the_portable_kernel_bit_for_bit() {
    let dims = [
        1, 2, 7, 15, 16, 17, 31, 32, 47, 63, 64, 65, 127, 128, 384, 1024, 1025,
    ];
    let mut state = 0x0842_5e24_0842_5e24_u64;
    let widen = widen::capability();
    for &d in &dims {
        for trial in 0..40 {
            let scale = [1e-3, 1.0, 1e3][trial % 3];
            let query: Vec<f64> = (0..d).map(|_| lcg(&mut state) * scale).collect();
            // The narrowed query the bulk path scores with.
            let q32: Vec<f32> = query.iter().map(|&x| x as f32).collect();
            let row: Vec<f32> = (0..d).map(|_| (lcg(&mut state) * scale) as f32).collect();
            let bits: Vec<u16> = (0..d)
                .map(|_| finite_pattern(Half::F16, &mut state))
                .collect();

            let (pd, pn) = scan::cosine_accum(&q32, &row, |b: &[f32; 16]| *b, |c| c);
            let (sd, sn) = scan::sse2::cosine_f32(&q32, &row);
            assert_eq!(
                (pd.to_bits(), pn.to_bits()),
                (sd.to_bits(), sn.to_bits()),
                "f32 cosine d={d} trial={trial}"
            );
            assert_eq!(
                scan::euclid_accum(&q32, &row, |b: &[f32; 16]| *b, |c| c).to_bits(),
                scan::sse2::euclid_f32(&q32, &row).to_bits(),
                "f32 euclid d={d} trial={trial}"
            );

            // Both FLOAT16 widen tiers: the host's block conversion (when it
            // has one) and the exact scalar decode.
            for tier in [widen, None] {
                let (pd, pn) =
                    scan::cosine_accum(&q32, &bits, scan::f16_load(tier), f16_bits_to_f32);
                let (sd, sn) = scan::sse2::cosine_f16(&q32, &bits, tier);
                assert_eq!(
                    (pd.to_bits(), pn.to_bits()),
                    (sd.to_bits(), sn.to_bits()),
                    "f16 cosine d={d} trial={trial}"
                );
                assert_eq!(
                    scan::euclid_accum(&q32, &bits, scan::f16_load(tier), f16_bits_to_f32)
                        .to_bits(),
                    scan::sse2::euclid_f16(&q32, &bits, tier).to_bits(),
                    "f16 euclid d={d} trial={trial}"
                );
            }
        }
    }
}

/// ADR-0842: the bulk scan's f32 accumulation (and the aarch64 FMLAL cosine
/// path) stays within the stated bound and preserves the top-k ranking, while
/// the exact rerank entry keeps the bit-identical f64 score. A clustered
/// corpus makes the ranking meaningful; near-duplicate queries exercise the
/// euclidean difference (the FMLAL algebraic identity is not used there).
#[test]
fn scan_accumulation_is_within_bound_and_keeps_ranking() {
    let dim = 256;
    let clusters = 16;
    let rows = 1500;
    let mut state = 0x0842_f16b_0842_f16bu64;
    let centers: Vec<Vec<f64>> = (0..clusters)
        .map(|_| (0..dim).map(|_| lcg(&mut state) * 5.0).collect())
        .collect();
    let data: Vec<Vec<f64>> = (0..rows)
        .map(|i| {
            let c = &centers[i % clusters];
            (0..dim).map(|j| c[j] + lcg(&mut state) * 0.2).collect()
        })
        .collect();
    let f16rows: Vec<VectorCoords> = data
        .iter()
        .map(|r| {
            let coords: Vec<Coord> = r
                .iter()
                .map(|&x| VectorCoordKind::Float16.coerce(x).expect("finite"))
                .collect();
            VectorCoords::from_coords(VectorCoordKind::Float16, coords.into_iter()).expect("packed")
        })
        .collect();
    let mut total_overlap = 0usize;
    let mut checked = 0usize;
    for k in 0..16 {
        let qi = (k * 97) % rows;
        let query: Vec<f64> = data[qi]
            .iter()
            .enumerate()
            .map(|(j, &x)| x + if j % 5 == 0 { 1e-3 } else { 0.0 })
            .collect();
        let prepared = PreparedQuery::prepare(&query);
        for metric in [StorableMetric::Cosine, StorableMetric::Euclidean] {
            let mut exact_ranked: Vec<(f64, usize)> = Vec::with_capacity(rows);
            let mut scan_ranked: Vec<(f64, usize)> = Vec::with_capacity(rows);
            for (i, coords) in f16rows.iter().enumerate() {
                let exact =
                    similarity_coords_exact(metric, &prepared, coords).expect("finite row scores");
                let scan = similarity_coords(metric, &prepared, coords).expect("finite row scores");
                assert!(
                    (scan - exact).abs() <= FMLAL_BOUND,
                    "{metric:?} row {i}: scan {scan} vs exact {exact}"
                );
                exact_ranked.push((exact, i));
                scan_ranked.push((scan, i));
            }
            let top = |mut v: Vec<(f64, usize)>| {
                v.sort_by(|a, b| b.0.total_cmp(&a.0));
                v.into_iter().take(10).map(|x| x.1).collect::<Vec<_>>()
            };
            let exact_top = top(exact_ranked);
            let scan_top = top(scan_ranked);
            total_overlap += exact_top.iter().filter(|x| scan_top.contains(x)).count();
            checked += 1;
        }
    }
    // Measured 994/1000 for the f16-query cosine path; the bound here allows
    // a tie to swap one position per query on average.
    assert!(
        total_overlap * 100 >= checked * 10 * 99,
        "top-10 overlap {} of {}",
        total_overlap,
        checked * 10
    );
}

/// ADR-0842: a query the canonical f32 narrowing cannot represent declines
/// the bulk path and scores identically to the exact f64 kernel. A query
/// that underflows to all-zero in f32 (1e-50) must decline — never score
/// `NaN` or a fabricated zero direction. An out-of-range coordinate never
/// reaches the scan: `prepare_for_metric` rejects it.
#[test]
fn unrepresentable_queries_decline_to_the_exact_kernel() {
    let dim = 8;
    let half = VectorCoords::from_f16_bits(vec![
        0x3c00u16, 0x4000, 0x4200, 0x4400, 0x4500, 0x4600, 0x4700, 0x4800,
    ]);
    let single = VectorCoords::from_f32(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
    let queries: [(&str, Vec<f64>); 1] = [("underflows to all-zero", vec![1e-50; dim])];
    for (label, q) in queries {
        let prepared = PreparedQuery::prepare(&q);
        for metric in [StorableMetric::Cosine, StorableMetric::Euclidean] {
            for row in [&half, &single] {
                let exact = similarity_coords_exact(metric, &prepared, row);
                let scan = similarity_coords(metric, &prepared, row);
                assert!(
                    !scan.is_some_and(f64::is_nan),
                    "{label} {metric:?}: bulk scan scored NaN"
                );
                assert_eq!(
                    scan.map(f64::to_bits),
                    exact.map(f64::to_bits),
                    "{label} {metric:?} did not decline to the exact kernel"
                );
            }
        }
    }
}

/// ADR-0842: a FLOAT16 query whose coordinates all underflow to zero in f16
/// (1e-8 is fine in f32 but flushes to binary16 zero) declines the FMLAL
/// path — it must never produce a NaN cosine. The f32-query path answers,
/// within the f32-accumulation bound.
#[test]
fn f16_query_underflow_does_not_score_nan() {
    let dim = 8;
    let half = VectorCoords::from_f16_bits(vec![
        0x3c00u16, 0x4000, 0x4200, 0x4400, 0x4500, 0x4600, 0x4700, 0x4800,
    ]);
    let query = vec![1e-8; dim];
    let prepared = PreparedQuery::prepare(&query);
    for metric in [StorableMetric::Cosine, StorableMetric::Euclidean] {
        let exact = similarity_coords_exact(metric, &prepared, &half).expect("finite");
        let scan = similarity_coords(metric, &prepared, &half).expect("finite");
        assert!(
            !scan.is_nan(),
            "{metric:?}: NaN from an f16-underflow query"
        );
        assert!(
            (scan - exact).abs() <= FMLAL_BOUND,
            "{metric:?}: {scan} vs {exact}"
        );
    }
}

/// ADR-0842: a candidate whose f32 lanes overflow (a FLOAT32 coordinate of
/// 1e20) or whose squared norm underflows (all coordinates 1e-30) falls back
/// to the exact f64 computation for that row — it is neither corrupted nor
/// dropped.
#[test]
fn extreme_magnitude_candidates_fall_back_to_exact() {
    let dim = 8;
    let query: Vec<f64> = (1..=8).map(|i| i as f64 / 8.0).collect();
    let prepared = PreparedQuery::prepare(&query);
    let overflow = VectorCoords::from_f32(vec![1e20, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    let underflow = VectorCoords::from_f32(vec![1e-30; dim]);
    for row in [&overflow, &underflow] {
        for metric in [StorableMetric::Cosine, StorableMetric::Euclidean] {
            let exact = similarity_coords_exact(metric, &prepared, row);
            let scan = similarity_coords(metric, &prepared, row);
            assert_eq!(
                scan.map(f64::to_bits),
                exact.map(f64::to_bits),
                "{metric:?} extreme candidate did not fall back to the exact kernel"
            );
        }
    }
}
