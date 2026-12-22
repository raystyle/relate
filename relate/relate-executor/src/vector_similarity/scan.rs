//! The bulk vector-scan kernels (ADR-0842): the query narrowed to f32 (or f16
//! on the aarch64 FEAT_FHM cosine path), products accumulated in f32 with
//! independent accumulators, flushed to f64 every 64 coordinates, final
//! reduction in f64. The user-visible score still goes through the f32
//! rounding chain; the exact rerank keeps the f64 kernel (ADR-0801).
//!
//! The portable kernels accumulate into sixteen independent `f32` lanes. On
//! x86-64 that shape does not fit the register file: the release build pins
//! `target-cpu=x86-64` (SSE2), the architectural file has sixteen XMM
//! registers, and the release recipe's thin LTO leaves these loops scalar, so
//! thirty-two live lanes (dot and norm) put half the accumulators on the
//! stack and every lane update becomes a load/store round trip. The x86-64
//! build therefore runs the [`sse2`] twin: the same sixteen lanes in four
//! 128-bit accumulators per metric, the same per-lane order and the same
//! 64-coordinate flush, bit-identical scores, without the spill traffic.
//! SSE2 is part of the x86-64 baseline the build is pinned to, so the twin
//! runs on every x86-64 host without a runtime probe or a raised target CPU.
//!
//! The bulk path is one [`PackedLanes`] source per packed width feeding the
//! shared [`score_packed`] shell, so the length guard, the zero-query skip and
//! the metric dispatch stay in one place. Only the accumulation differs from
//! the exact path. A query or a candidate outside the narrowed form's range
//! declines to the exact `f64` computation instead of scoring `NaN` or
//! dropping a candidate: a query the canonical `f32`/`f16` narrowing cannot
//! represent (non-finite, out of range, or a nonzero query underflowing to
//! all-zero), and a candidate whose f32 lanes overflow or whose squared norm
//! underflows to zero.

use std::sync::Arc;

use relate_model::VectorCoordKind;

use super::widen;
use super::{
    cosine_from_parts, f16_bits_to_f32, score_packed, PackedLanes, PreparedQuery, VectorCoords,
};

/// One block of sixteen coordinates; the flush period is in
/// [`widen::FLUSH_COORDS`] so the f32 and FMLAL kernels share one fact.
const BLOCKS_16: usize = widen::FLUSH_COORDS / 16;

/// The norm of a narrowed query in f64: `sqrt(sum(widen(c)^2))`.
fn narrowed_norm<T>(coords: impl Iterator<Item = T>, widen: impl Fn(T) -> f32) -> f64 {
    coords
        .map(|c| {
            let v = f64::from(widen(c));
            v * v
        })
        .sum::<f64>()
        .sqrt()
}

/// The one narrowing policy both query forms use: the narrowed norm, declined
/// when a nonzero query underflows to an all-zero narrowed form (its cosine
/// would be undefined). The all-zero fact comes from the prepared query, not
/// a second spelling.
fn narrowed_norm_or_decline<T>(
    zero: bool,
    coords: impl Iterator<Item = T>,
    widen: impl Fn(T) -> f32,
) -> Option<f64> {
    let norm = narrowed_norm(coords, widen);
    if !zero && norm == 0.0 {
        None
    } else {
        Some(norm)
    }
}

/// The prepared query facts the narrowing reads: the f64 coordinates and the
/// all-zero fact, so no constructor re-derives either.
pub(super) struct QueryFacts<'a> {
    pub(super) coords: &'a [f64],
    pub(super) zero: bool,
}

/// The query narrowed to f32, with its norm in f64. `None` when the canonical
/// FLOAT32 coercion refuses a coordinate (non-finite or out of range) or when
/// a nonzero query underflows to all-zero in f32.
struct F32Query {
    coords: Arc<[f32]>,
    norm: f64,
}

impl F32Query {
    fn new(facts: &QueryFacts<'_>) -> Option<Self> {
        let coords =
            match VectorCoords::coerce_f64s(VectorCoordKind::Float32, facts.coords.iter().copied())
            {
                Ok(VectorCoords::F32(coords)) => coords,
                _ => return None,
            };
        let norm = narrowed_norm_or_decline(facts.zero, coords.iter().copied(), |x| x)?;
        Some(Self { coords, norm })
    }
}

/// The query narrowed to f16, with its norm in f64 — the aarch64 FEAT_FHM
/// cosine form. `None` when a coordinate cannot narrow or a nonzero query
/// underflows to all-zero in f16.
#[cfg(target_arch = "aarch64")]
struct F16Query {
    bits: Arc<[u16]>,
    norm: f64,
}

#[cfg(target_arch = "aarch64")]
impl F16Query {
    fn new(facts: &QueryFacts<'_>) -> Option<Self> {
        let bits =
            match VectorCoords::coerce_f64s(VectorCoordKind::Float16, facts.coords.iter().copied())
            {
                Ok(VectorCoords::F16(bits)) => bits,
                _ => return None,
            };
        let norm = narrowed_norm_or_decline(facts.zero, bits.iter().copied(), f16_bits_to_f32)?;
        Some(Self { bits, norm })
    }
}

/// The aarch64 FMLAL path: the resolved capability beside the f16 query it
/// scores, so availability and the narrowed bits cannot disagree.
#[cfg(target_arch = "aarch64")]
struct F16Path {
    fhm: widen::Fhm,
    query: F16Query,
}

/// The bulk scan's query representations, built once per search. `None` when
/// the f32 narrowing fails, which declines the whole bulk path to the exact
/// kernel.
pub(super) struct ScanQuery {
    f32: F32Query,
    #[cfg(target_arch = "aarch64")]
    f16: Option<F16Path>,
}

impl ScanQuery {
    pub(super) fn new(facts: &QueryFacts<'_>) -> Option<Self> {
        let f32 = F32Query::new(facts)?;
        #[cfg(target_arch = "aarch64")]
        let f16 = widen::fhm_capability()
            .and_then(|fhm| F16Query::new(facts).map(|query| F16Path { fhm, query }));
        Some(Self {
            f32,
            #[cfg(target_arch = "aarch64")]
            f16,
        })
    }

    /// The raw f32-row cosine (zero-candidate skip applied).
    fn cosine_f32(&self, query: &PreparedQuery<'_>, row: &[f32]) -> Option<f64> {
        #[cfg(target_arch = "x86_64")]
        let (dot, norm_sq) = sse2::cosine_f32(&self.f32.coords, row);
        #[cfg(not(target_arch = "x86_64"))]
        let (dot, norm_sq) = cosine_accum(&self.f32.coords, row, |b: &[f32; 16]| *b, |c| c);
        finish_cosine(dot, norm_sq, self.f32.norm, || {
            exact_cosine(query.coords(), query.norm, row, |c: f32| c)
        })
    }

    /// The raw f32-row squared euclidean distance.
    fn euclid_f32(&self, query: &PreparedQuery<'_>, row: &[f32]) -> f64 {
        #[cfg(target_arch = "x86_64")]
        let d = sse2::euclid_f32(&self.f32.coords, row);
        #[cfg(not(target_arch = "x86_64"))]
        let d = euclid_accum(&self.f32.coords, row, |b: &[f32; 16]| *b, |c| c);
        finish_euclid(d, || exact_euclid(query.coords(), row, |c: f32| c))
    }

    /// The raw FLOAT16-row cosine: the FMLAL f16-query path when the host has
    /// it, the f32-accumulation path otherwise. The tier decision has this one
    /// home.
    fn cosine_f16(
        &self,
        query: &PreparedQuery<'_>,
        row: &[u16],
        widen: Option<widen::F16Widen>,
    ) -> Option<f64> {
        #[cfg(target_arch = "aarch64")]
        if let Some(path) = &self.f16 {
            let (dot, norm_sq) = path.fhm.cosine(&path.query.bits, row);
            return finish_cosine(dot, norm_sq, path.query.norm, || {
                exact_cosine(query.coords(), query.norm, row, f16_bits_to_f32)
            });
        }
        #[cfg(target_arch = "x86_64")]
        let (dot, norm_sq) = sse2::cosine_f16(&self.f32.coords, row, widen);
        #[cfg(not(target_arch = "x86_64"))]
        let (dot, norm_sq) = cosine_accum(&self.f32.coords, row, f16_load(widen), f16_bits_to_f32);
        finish_cosine(dot, norm_sq, self.f32.norm, || {
            exact_cosine(query.coords(), query.norm, row, f16_bits_to_f32)
        })
    }

    /// The raw FLOAT16-row squared euclidean distance.
    fn euclid_f16(
        &self,
        query: &PreparedQuery<'_>,
        row: &[u16],
        widen: Option<widen::F16Widen>,
    ) -> f64 {
        #[cfg(target_arch = "x86_64")]
        let d = sse2::euclid_f16(&self.f32.coords, row, widen);
        #[cfg(not(target_arch = "x86_64"))]
        let d = euclid_accum(&self.f32.coords, row, f16_load(widen), f16_bits_to_f32);
        finish_euclid(d, || exact_euclid(query.coords(), row, f16_bits_to_f32))
    }
}

/// Whether an f32-accumulated result needs the exact f64 fallback: a lane
/// overflowed (`inf`) or the squared norm underflowed to zero, which for a
/// nonzero candidate would otherwise drop or corrupt it.
fn use_exact(dot: f64, norm_sq: f64) -> bool {
    !dot.is_finite() || !norm_sq.is_finite() || norm_sq == 0.0
}

// ---------------- the exact per-row fallback (rare extremes) ----------------
/// The exact raw cosine for a row, through the canonical eight-lane kernel
/// the rerank uses, so the fallback is bit-identical to the exact path.
fn exact_cosine<T: Copy>(
    query: &[f64],
    query_norm: f64,
    row: &[T],
    widen: impl Fn(T) -> f32,
) -> Option<f64> {
    let (dot, norm_sq) = super::cosine_lanes_packed(query, row, &widen);
    cosine_from_parts(dot, norm_sq, query_norm)
}

/// The exact squared euclidean distance, through the canonical kernel.
fn exact_euclid<T: Copy>(query: &[f64], row: &[T], widen: impl Fn(T) -> f32) -> f64 {
    super::euclidean_squared_lanes_packed(query, row, &widen)
}

/// The one cosine finish for both tiers and both query forms: the exact
/// fallback for an extreme result, otherwise the zero-candidate skip and the
/// raw cosine.
fn finish_cosine(
    dot: f64,
    norm_sq: f64,
    query_norm: f64,
    exact: impl FnOnce() -> Option<f64>,
) -> Option<f64> {
    if use_exact(dot, norm_sq) {
        return exact();
    }
    cosine_from_parts(dot, norm_sq, query_norm)
}

/// The one euclidean finish: the exact fallback for an extreme result.
fn finish_euclid(d: f64, exact: impl FnOnce() -> f64) -> f64 {
    if d.is_finite() {
        d
    } else {
        exact()
    }
}

/// The packed families the bulk path scores — one typed view, matched once.
pub(super) enum Bulk<'a> {
    F32(&'a [f32]),
    F16(&'a [u16]),
}

/// The bulk view of a packed candidate, or `None` for a family the exact
/// kernel keeps. The one statement of the bulk subset.
pub(super) fn bulk(coords: &VectorCoords) -> Option<Bulk<'_>> {
    match coords {
        VectorCoords::F32(row) => Some(Bulk::F32(row)),
        VectorCoords::F16(bits) => Some(Bulk::F16(bits)),
        _ => None,
    }
}

/// The bulk scan score for one bulk view.
pub(super) fn score(
    metric: super::StorableMetric,
    query: &PreparedQuery<'_>,
    bulk: Bulk<'_>,
) -> Option<f64> {
    match bulk {
        Bulk::F32(row) => score_packed(metric, query, &F32ScanRow { row }),
        Bulk::F16(row) => score_packed(
            metric,
            query,
            &F16ScanRow {
                row,
                // Resolved once per row, not once per 8-coordinate block.
                widen: widen::capability(),
            },
        ),
    }
}

// ---------------- the PackedLanes sources ----------------
struct F32ScanRow<'a> {
    row: &'a [f32],
}

impl PackedLanes for F32ScanRow<'_> {
    fn len(&self) -> usize {
        self.row.len()
    }

    fn cosine_raw(&self, query: &PreparedQuery<'_>) -> Option<f64> {
        query.narrowed().cosine_f32(query, self.row)
    }

    fn euclidean_raw(&self, query: &PreparedQuery<'_>) -> Option<f64> {
        Some(query.narrowed().euclid_f32(query, self.row))
    }
}

struct F16ScanRow<'a> {
    row: &'a [u16],
    widen: Option<widen::F16Widen>,
}

impl PackedLanes for F16ScanRow<'_> {
    fn len(&self) -> usize {
        self.row.len()
    }

    fn cosine_raw(&self, query: &PreparedQuery<'_>) -> Option<f64> {
        query.narrowed().cosine_f16(query, self.row, self.widen)
    }

    fn euclidean_raw(&self, query: &PreparedQuery<'_>) -> Option<f64> {
        Some(query.narrowed().euclid_f16(query, self.row, self.widen))
    }
}

/// A block loader: 16 raw coordinates to 16 `f32` values.
pub(in crate::vector_similarity) fn f16_load(
    widen: Option<widen::F16Widen>,
) -> impl Fn(&[u16; 16]) -> [f32; 16] {
    move |rc| {
        let lo = widen::block8_with(widen, rc[0..8].try_into().expect("16 splits into two 8s"));
        let hi = widen::block8_with(widen, rc[8..16].try_into().expect("16 splits into two 8s"));
        let mut out = [0.0f32; 16];
        out[..8].copy_from_slice(&lo);
        out[8..].copy_from_slice(&hi);
        out
    }
}

// ---------------- the portable f32-accumulation kernels ----------------
// Test-only on x86-64: the differential test scores the same rows through
// these and through the SSE2 twin and requires identical bits.
#[cfg(any(test, not(target_arch = "x86_64")))]
pub(super) fn cosine_accum<T: Copy>(
    q: &[f32],
    row: &[T],
    load16: impl Fn(&[T; 16]) -> [f32; 16],
    decode1: impl Fn(T) -> f32,
) -> (f64, f64) {
    // `query_fits` guards every caller, so the widths always agree; the
    // zip below would otherwise truncate silently.
    debug_assert_eq!(q.len(), row.len());
    let mut dot = [0.0f32; 16];
    let mut norm = [0.0f32; 16];
    let mut dot64 = 0.0f64;
    let mut norm64 = 0.0f64;
    let mut blocks = 0;
    let (qb, qt) = q.as_chunks::<16>();
    let (rb, rt) = row.as_chunks::<16>();
    for (qc, rc) in qb.iter().zip(rb) {
        let cs = load16(rc);
        for l in 0..16 {
            dot[l] += qc[l] * cs[l];
            norm[l] += cs[l] * cs[l];
        }
        blocks += 1;
        if blocks == BLOCKS_16 {
            dot64 += dot.iter().map(|&x| f64::from(x)).sum::<f64>();
            norm64 += norm.iter().map(|&x| f64::from(x)).sum::<f64>();
            dot = [0.0; 16];
            norm = [0.0; 16];
            blocks = 0;
        }
    }
    dot64 += dot.iter().map(|&x| f64::from(x)).sum::<f64>();
    norm64 += norm.iter().map(|&x| f64::from(x)).sum::<f64>();
    for (&qv, &c) in qt.iter().zip(rt) {
        let cv = f64::from(decode1(c));
        dot64 += f64::from(qv) * cv;
        norm64 += cv * cv;
    }
    (dot64, norm64)
}

#[cfg(any(test, not(target_arch = "x86_64")))]
pub(super) fn euclid_accum<T: Copy>(
    q: &[f32],
    row: &[T],
    load16: impl Fn(&[T; 16]) -> [f32; 16],
    decode1: impl Fn(T) -> f32,
) -> f64 {
    // `query_fits` guards every caller, so the widths always agree; the
    // zip below would otherwise truncate silently.
    debug_assert_eq!(q.len(), row.len());
    let mut dist = [0.0f32; 16];
    let mut sum64 = 0.0f64;
    let mut blocks = 0;
    let (qb, qt) = q.as_chunks::<16>();
    let (rb, rt) = row.as_chunks::<16>();
    for (qc, rc) in qb.iter().zip(rb) {
        let cs = load16(rc);
        for l in 0..16 {
            let d = qc[l] - cs[l];
            dist[l] += d * d;
        }
        blocks += 1;
        if blocks == BLOCKS_16 {
            sum64 += dist.iter().map(|&x| f64::from(x)).sum::<f64>();
            dist = [0.0; 16];
            blocks = 0;
        }
    }
    sum64 += dist.iter().map(|&x| f64::from(x)).sum::<f64>();
    for (&qv, &c) in qt.iter().zip(rt) {
        let d = f64::from(qv) - f64::from(decode1(c));
        sum64 += d * d;
    }
    sum64
}

/// The x86-64 SSE2 bulk twin of the portable kernels. SSE2 is part of the
/// x86-64 baseline (the release build pins `target-cpu=x86-64`), so these
/// kernels compile for every x86-64 host and need no runtime probe; no
/// above-baseline instruction is emitted (the CI ISA gate executes them
/// under `qemu64`).
///
/// The twin keeps the portable kernels' arithmetic exactly: sixteen lanes,
/// four 128-bit accumulators per metric, lane `4k + j` of the row's block `b`
/// added to accumulator `k`, component `j`, in block order — the same
/// per-lane sequence the portable source spells. The 64-coordinate flush
/// stores the lanes back to a `[f32; 16]` and runs the same
/// `iter().map(f64::from).sum()` reduction (the twin's local [`flush_f64`]),
/// so the closing f64 accumulation order matches. The coordinate tail after
/// the last full block is the same f64 per-coordinate path. Hence the scores are
/// bit-identical to the portable kernels; the differential test enforces it.
///
/// Register use is the point: eight XMM accumulators plus one block of the
/// query and one of the row fit the sixteen-register file, so the hot loop
/// holds no accumulator in memory. The portable f32 form needs thirty-two
/// live lanes and spills half of them (ADR-0842's shape assumed a wider
/// register file than baseline x86-64 has).
#[cfg(target_arch = "x86_64")]
pub(super) mod sse2 {
    use std::arch::x86_64::*;

    use super::super::widen;
    use super::{f16_bits_to_f32, f16_load, BLOCKS_16};

    /// The twin's own spelling of the portable kernel's closing reduction and
    /// coordinate tail. They are kept beside the twin (not shared) so the
    /// portable kernels stay byte-identical to their pre-twin source and keep
    /// their own codegen on aarch64; the differential test holds the twin's
    /// scores to the portable kernel's bit for bit, which is what makes the
    /// duplicate safe.
    #[inline(always)]
    fn flush_f64(lanes: &[f32; 16]) -> f64 {
        lanes.iter().map(|&x| f64::from(x)).sum::<f64>()
    }

    #[inline(always)]
    fn cosine_tail<T: Copy>(
        q: &[f32],
        row: &[T],
        start: usize,
        decode1: impl Fn(T) -> f32,
        dot64: &mut f64,
        norm64: &mut f64,
    ) {
        for (&qv, &c) in q[start..].iter().zip(&row[start..]) {
            let cv = f64::from(decode1(c));
            *dot64 += f64::from(qv) * cv;
            *norm64 += cv * cv;
        }
    }

    #[inline(always)]
    fn euclid_tail<T: Copy>(
        q: &[f32],
        row: &[T],
        start: usize,
        decode1: impl Fn(T) -> f32,
        sum64: &mut f64,
    ) {
        for (&qv, &c) in q[start..].iter().zip(&row[start..]) {
            let d = f64::from(qv) - f64::from(decode1(c));
            *sum64 += d * d;
        }
    }

    /// One block source: a pointer to sixteen initialized `f32` values in
    /// block `b`. The pointer must stay valid for the sixteen values to be
    /// read immediately after the call returns.
    ///
    /// # Safety
    /// Each returned pointer must point at sixteen readable `f32` values for
    /// the caller's use right after the call. The query holds the blocks:
    /// `nblocks * 16 <= q.len()`.
    #[expect(
        clippy::multiple_unsafe_ops_per_block,
        reason = "SIMD intrinsics, one contract"
    )]
    unsafe fn cosine_blocks(
        q: &[f32],
        nblocks: usize,
        mut block: impl FnMut(usize) -> *const f32,
    ) -> (f64, f64) {
        debug_assert!(nblocks * 16 <= q.len());
        // SAFETY: SSE2 is baseline on x86-64.
        let zero = unsafe { _mm_setzero_ps() };
        let (mut d0, mut d1, mut d2, mut d3) = (zero, zero, zero, zero);
        let (mut n0, mut n1, mut n2, mut n3) = (zero, zero, zero, zero);
        let (mut dot64, mut norm64) = (0.0f64, 0.0f64);
        let mut b = 0;
        while b < nblocks {
            // One flush period: accumulate its blocks, then flush.
            let end = (b + BLOCKS_16).min(nblocks);
            while b < end {
                // The block-source contract gives sixteen readable values;
                // `b < nblocks` keeps the query block in bounds.
                let c = block(b);
                // SAFETY: `b < nblocks` and `nblocks * 16 <= q.len()` (this fn's
                // contract), so the offset stays inside `q`.
                let qp = unsafe { q.as_ptr().add(b * 16) };
                // SAFETY: SSE2 is baseline on x86-64, and both blocks hold
                // sixteen `f32` (the loaders below derive them from slices).
                unsafe {
                    let c0 = _mm_loadu_ps(c);
                    let c1 = _mm_loadu_ps(c.add(4));
                    let c2 = _mm_loadu_ps(c.add(8));
                    let c3 = _mm_loadu_ps(c.add(12));
                    d0 = _mm_add_ps(d0, _mm_mul_ps(_mm_loadu_ps(qp), c0));
                    d1 = _mm_add_ps(d1, _mm_mul_ps(_mm_loadu_ps(qp.add(4)), c1));
                    d2 = _mm_add_ps(d2, _mm_mul_ps(_mm_loadu_ps(qp.add(8)), c2));
                    d3 = _mm_add_ps(d3, _mm_mul_ps(_mm_loadu_ps(qp.add(12)), c3));
                    n0 = _mm_add_ps(n0, _mm_mul_ps(c0, c0));
                    n1 = _mm_add_ps(n1, _mm_mul_ps(c1, c1));
                    n2 = _mm_add_ps(n2, _mm_mul_ps(c2, c2));
                    n3 = _mm_add_ps(n3, _mm_mul_ps(c3, c3));
                }
                b += 1;
            }
            // The portable kernels' flush spelling, reproduced here so the
            // twin's reduction order matches theirs exactly.
            let mut d = [0.0f32; 16];
            let mut n = [0.0f32; 16];
            // SAFETY: the stores write four in-bounds lanes each into the
            // sixteen-element arrays.
            unsafe {
                _mm_storeu_ps(d.as_mut_ptr(), d0);
                _mm_storeu_ps(d.as_mut_ptr().add(4), d1);
                _mm_storeu_ps(d.as_mut_ptr().add(8), d2);
                _mm_storeu_ps(d.as_mut_ptr().add(12), d3);
                _mm_storeu_ps(n.as_mut_ptr(), n0);
                _mm_storeu_ps(n.as_mut_ptr().add(4), n1);
                _mm_storeu_ps(n.as_mut_ptr().add(8), n2);
                _mm_storeu_ps(n.as_mut_ptr().add(12), n3);
            }
            dot64 += flush_f64(&d);
            norm64 += flush_f64(&n);
            d0 = zero;
            d1 = zero;
            d2 = zero;
            d3 = zero;
            n0 = zero;
            n1 = zero;
            n2 = zero;
            n3 = zero;
        }
        (dot64, norm64)
    }

    /// [`cosine_blocks`] over the squared euclidean distance.
    ///
    /// # Safety
    /// The same block-source contract as [`cosine_blocks`], and
    /// `nblocks * 16 <= q.len()`.
    #[expect(
        clippy::multiple_unsafe_ops_per_block,
        reason = "SIMD intrinsics, one contract"
    )]
    unsafe fn euclid_blocks(
        q: &[f32],
        nblocks: usize,
        mut block: impl FnMut(usize) -> *const f32,
    ) -> f64 {
        debug_assert!(nblocks * 16 <= q.len());
        // SAFETY: SSE2 is baseline on x86-64.
        let zero = unsafe { _mm_setzero_ps() };
        let (mut s0, mut s1, mut s2, mut s3) = (zero, zero, zero, zero);
        let mut sum64 = 0.0f64;
        let mut b = 0;
        while b < nblocks {
            let end = (b + BLOCKS_16).min(nblocks);
            while b < end {
                // The block-source contract gives sixteen readable values;
                // `b < nblocks` keeps the query block in bounds.
                let c = block(b);
                // SAFETY: `b < nblocks` and `nblocks * 16 <= q.len()` (this fn's
                // contract), so the offset stays inside `q`.
                let qp = unsafe { q.as_ptr().add(b * 16) };
                // SAFETY: SSE2 is baseline on x86-64, and both blocks hold
                // sixteen `f32` (the loaders below derive them from slices).
                unsafe {
                    let d0 = _mm_sub_ps(_mm_loadu_ps(qp), _mm_loadu_ps(c));
                    let d1 = _mm_sub_ps(_mm_loadu_ps(qp.add(4)), _mm_loadu_ps(c.add(4)));
                    let d2 = _mm_sub_ps(_mm_loadu_ps(qp.add(8)), _mm_loadu_ps(c.add(8)));
                    let d3 = _mm_sub_ps(_mm_loadu_ps(qp.add(12)), _mm_loadu_ps(c.add(12)));
                    s0 = _mm_add_ps(s0, _mm_mul_ps(d0, d0));
                    s1 = _mm_add_ps(s1, _mm_mul_ps(d1, d1));
                    s2 = _mm_add_ps(s2, _mm_mul_ps(d2, d2));
                    s3 = _mm_add_ps(s3, _mm_mul_ps(d3, d3));
                }
                b += 1;
            }
            let mut s = [0.0f32; 16];
            // SAFETY: the stores write four in-bounds lanes each into the
            // sixteen-element array.
            unsafe {
                _mm_storeu_ps(s.as_mut_ptr(), s0);
                _mm_storeu_ps(s.as_mut_ptr().add(4), s1);
                _mm_storeu_ps(s.as_mut_ptr().add(8), s2);
                _mm_storeu_ps(s.as_mut_ptr().add(12), s3);
            }
            sum64 += flush_f64(&s);
            s0 = zero;
            s1 = zero;
            s2 = zero;
            s3 = zero;
        }
        sum64
    }

    /// The full-block count both lengths support.
    fn nblocks(q: &[f32], len: usize) -> usize {
        (q.len() / 16).min(len / 16)
    }

    /// The f32-row cosine in f32 accumulation.
    #[expect(
        clippy::multiple_unsafe_ops_per_block,
        reason = "SIMD intrinsics, one contract"
    )]
    pub(in crate::vector_similarity) fn cosine_f32(q: &[f32], row: &[f32]) -> (f64, f64) {
        let blocks = nblocks(q, row.len());
        // SAFETY: each block pointer addresses `row[b*16..b*16 + 16]`, in
        // bounds because `b < blocks <= row.len() / 16`.
        let (mut dot64, mut norm64) =
            unsafe { cosine_blocks(q, blocks, |b| row.as_ptr().add(b * 16)) };
        cosine_tail(q, row, blocks * 16, |c| c, &mut dot64, &mut norm64);
        (dot64, norm64)
    }

    /// The FLOAT16-row cosine in f32 accumulation, widened through the same
    /// block loader the portable kernel uses.
    pub(in crate::vector_similarity) fn cosine_f16(
        q: &[f32],
        row: &[u16],
        widen: Option<widen::F16Widen>,
    ) -> (f64, f64) {
        let blocks = nblocks(q, row.len());
        let load = f16_load(widen);
        let mut buf = [0.0f32; 16];
        // SAFETY: each block pointer addresses `buf`, refilled with the
        // sixteen widened coordinates of `row[b*16..b*16 + 16]`; that block
        // is in bounds because `b < blocks <= row.len() / 16`, and `buf`
        // outlives the immediately following reads.
        let (mut dot64, mut norm64) = unsafe {
            cosine_blocks(q, blocks, |b| {
                let rc: &[u16; 16] = row[b * 16..b * 16 + 16]
                    .try_into()
                    .expect("block index is within the row");
                buf = load(rc);
                buf.as_ptr()
            })
        };
        cosine_tail(
            q,
            row,
            blocks * 16,
            f16_bits_to_f32,
            &mut dot64,
            &mut norm64,
        );
        (dot64, norm64)
    }

    /// The f32-row squared euclidean distance in f32 accumulation.
    #[expect(
        clippy::multiple_unsafe_ops_per_block,
        reason = "SIMD intrinsics, one contract"
    )]
    pub(in crate::vector_similarity) fn euclid_f32(q: &[f32], row: &[f32]) -> f64 {
        let blocks = nblocks(q, row.len());
        // SAFETY: each block pointer addresses `row[b*16..b*16 + 16]`, in
        // bounds because `b < blocks <= row.len() / 16`.
        let mut sum64 = unsafe { euclid_blocks(q, blocks, |b| row.as_ptr().add(b * 16)) };
        euclid_tail(q, row, blocks * 16, |c| c, &mut sum64);
        sum64
    }

    /// The FLOAT16-row squared euclidean distance in f32 accumulation.
    pub(in crate::vector_similarity) fn euclid_f16(
        q: &[f32],
        row: &[u16],
        widen: Option<widen::F16Widen>,
    ) -> f64 {
        let blocks = nblocks(q, row.len());
        let load = f16_load(widen);
        let mut buf = [0.0f32; 16];
        // SAFETY: each block pointer addresses `buf`, refilled with the
        // sixteen widened coordinates of `row[b*16..b*16 + 16]`; that block
        // is in bounds because `b < blocks <= row.len() / 16`, and `buf`
        // outlives the immediately following reads.
        let mut sum64 = unsafe {
            euclid_blocks(q, blocks, |b| {
                let rc: &[u16; 16] = row[b * 16..b * 16 + 16]
                    .try_into()
                    .expect("block index is within the row");
                buf = load(rc);
                buf.as_ptr()
            })
        };
        euclid_tail(q, row, blocks * 16, f16_bits_to_f32, &mut sum64);
        sum64
    }
}

#[cfg(test)]
mod tests;
