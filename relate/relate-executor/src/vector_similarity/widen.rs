//! The FLOAT16 hardware block widening the packed score kernel optionally runs
//! (ADR-0706's packed kernel). Eight binary16 patterns become eight `f32`
//! values per step through the host's conversion — ARM NEON `fcvtl` on
//! aarch64, x86-64 F16C `vcvtph2ps` — instead of the scalar model decode
//! (`relate_model`'s `f16_bits_to_f32`), whose subnormal normalisation is a
//! data-dependent loop the vectoriser cannot lift.
//!
//! This module is compiled only where a block conversion exists (`x86_64`,
//! `aarch64`); every other target keeps the scalar decode and never sees it.
//! [`capability`] resolves the host's support once for the process and hands
//! back a [`F16Widen`] whose safe `block` method carries the `unsafe` — so a
//! caller never pairs a probe result with its own `unsafe` block, the
//! `vector_popcount::AndPopcount` shape.
//!
//! Every finite binary16 — subnormals included — converts exactly, so a
//! hardware score is bit-identical to the scalar decode's. A NaN or infinity
//! pattern (which `relate_model::VectorCoords` construction refuses to store)
//! widens to the same special, and the score's NaN-ness agrees. No target CPU
//! is raised: an x86 `target_feature` function compiles wider code only inside
//! itself, and its caller enters it only through a resolved [`F16Widen`], so
//! the x86-64 baseline build — and its qemu ISA gate — never executes an
//! above-baseline instruction.

use std::sync::OnceLock;

use crate::vector_config::StorableMetric;

use super::{
    cosine_from_parts, f16_bits_to_f32, score_packed, similarity_packed, PackedLanes, PreparedQuery,
};

/// The resolved FLOAT16 block-widen capability. `Copy`, so a caller holds it
/// by value; its safe `block` method keeps the `unsafe` inside this module.
#[derive(Clone, Copy, Debug)]
pub(super) struct F16Widen(());

impl F16Widen {
    fn detect() -> Option<Self> {
        #[cfg(target_arch = "x86_64")]
        {
            // The kernel is compiled for `avx,f16c`, and F16C is an AVX
            // extension: a VM can expose F16C without usable YMM state, so
            // both features must be present. The `avx` probe already checks
            // the OS's XSAVE/YMM support.
            (std::arch::is_x86_feature_detected!("avx")
                && std::arch::is_x86_feature_detected!("f16c"))
            .then_some(Self(()))
        }
        #[cfg(target_arch = "aarch64")]
        {
            // NEON, which carries `fcvtl`, is part of the aarch64 baseline.
            Some(Self(()))
        }
    }

    /// Eight patterns to eight `f32` values — one block of the hardware
    /// kernel's hot loop.
    #[inline(always)]
    pub(super) fn block(self, raw: &[u16; 8]) -> [f32; 8] {
        #[cfg(target_arch = "x86_64")]
        {
            // SAFETY: `detect` required AVX and F16C.
            unsafe { f16_block_x86(raw) }
        }
        #[cfg(target_arch = "aarch64")]
        {
            f16_block_neon(raw)
        }
    }
}

/// The process's resolved capability, probed once (a CPU capability is not
/// per-query) and cached. `None` on an x86-64 host without AVX/F16C.
pub(super) fn capability() -> Option<F16Widen> {
    static CAPABILITY: OnceLock<Option<F16Widen>> = OnceLock::new();
    *CAPABILITY.get_or_init(F16Widen::detect)
}

/// Eight patterns to eight `f32` through the resolved `widen` capability (or
/// the exact scalar decode when absent). Safe; the bulk kernels resolve the
/// capability once per row and thread it here, so no per-block probe.
pub(super) fn block8_with(widen: Option<F16Widen>, raw: &[u16; 8]) -> [f32; 8] {
    match widen {
        Some(widen) => widen.block(raw),
        None => {
            let mut out = [0.0f32; 8];
            for (slot, &pattern) in out.iter_mut().zip(raw) {
                *slot = super::f16_bits_to_f32(pattern);
            }
            out
        }
    }
}

/// A FLOAT16 row scored through the hardware block widen `widen`.
struct BlockRow<'a> {
    row: &'a [u16],
    widen: F16Widen,
}

impl PackedLanes for BlockRow<'_> {
    fn len(&self) -> usize {
        self.row.len()
    }

    fn cosine_raw(&self, query: &PreparedQuery<'_>) -> Option<f64> {
        let (dot, norm_sq) = cosine_lanes_block(query.coords, self.row, self.widen);
        cosine_from_parts(dot, norm_sq, query.norm)
    }

    fn euclidean_raw(&self, query: &PreparedQuery<'_>) -> Option<f64> {
        Some(euclidean_squared_lanes_block(
            query.coords,
            self.row,
            self.widen,
        ))
    }
}

/// The scan score of one FLOAT16 row: the hardware block kernel when the host
/// has the conversion ([`capability`]), the exact model decode otherwise. One
/// named home for the family's tier decision, so the `similarity_coords` arm is
/// a single delegation.
pub(super) fn similarity_f16(
    metric: StorableMetric,
    query: &PreparedQuery<'_>,
    bits: &[u16],
) -> Option<f64> {
    match capability() {
        Some(widen) => similarity_f16_block(metric, query, bits, widen),
        None => similarity_packed(metric, query, bits, f16_bits_to_f32),
    }
}

/// [`similarity_f16`] through the hardware block widen the caller resolved.
/// The block kernel sits beside the fused per-element one because the block
/// interface (a materialized `[f32; 8]`) costs the scalar families ~10% by
/// breaking the decode/accumulate fusion, while the hardware conversion needs
/// it. `pub(super)` so the timing harness can measure the two tiers.
pub(super) fn similarity_f16_block(
    metric: StorableMetric,
    query: &PreparedQuery<'_>,
    bits: &[u16],
    widen: F16Widen,
) -> Option<f64> {
    score_packed(metric, query, &BlockRow { row: bits, widen })
}

/// [`cosine_lanes_packed`](super::cosine_lanes_packed) over a FLOAT16 row
/// widened eight coordinates at a time by the hardware conversion, in the same
/// eight-lane order. The caller guarantees `query.len() == row.len()`.
fn cosine_lanes_block(query: &[f64], row: &[u16], widen: F16Widen) -> (f64, f64) {
    let mut dot = [0.0f64; 8];
    let mut norm = [0.0f64; 8];
    let (q_blocks, q_tail) = query.as_chunks::<8>();
    let (r_blocks, r_tail) = row.as_chunks::<8>();
    for (qc, rc) in q_blocks.iter().zip(r_blocks) {
        let cs = widen.block(rc);
        for lane in 0..8 {
            let c = f64::from(cs[lane]);
            dot[lane] += qc[lane] * c;
            norm[lane] += c * c;
        }
    }
    let mut dot_sum: f64 = dot.iter().sum();
    let mut norm_sum: f64 = norm.iter().sum();
    for (&qv, &c) in q_tail.iter().zip(r_tail) {
        let c = f64::from(f16_bits_to_f32(c));
        dot_sum += qv * c;
        norm_sum += c * c;
    }
    (dot_sum, norm_sum)
}

/// [`cosine_lanes_block`]'s squared-euclidean twin (the same lanes and order).
fn euclidean_squared_lanes_block(query: &[f64], row: &[u16], widen: F16Widen) -> f64 {
    let mut dist = [0.0f64; 8];
    let (q_blocks, q_tail) = query.as_chunks::<8>();
    let (r_blocks, r_tail) = row.as_chunks::<8>();
    for (qc, rc) in q_blocks.iter().zip(r_blocks) {
        let cs = widen.block(rc);
        for lane in 0..8 {
            let d = qc[lane] - f64::from(cs[lane]);
            dist[lane] += d * d;
        }
    }
    let mut sum: f64 = dist.iter().sum();
    for (&qv, &c) in q_tail.iter().zip(r_tail) {
        let d = qv - f64::from(f16_bits_to_f32(c));
        sum += d * d;
    }
    sum
}

/// x86-64 AVX+F16C: eight patterns to eight `f32` in one `vcvtph2ps`.
///
/// # Safety
/// The host must support AVX and F16C ([`F16Widen::detect`] verified both).
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx,f16c")]
#[expect(
    clippy::multiple_unsafe_ops_per_block,
    reason = "SIMD intrinsics, one contract"
)]
unsafe fn f16_block_x86(raw: &[u16; 8]) -> [f32; 8] {
    use std::arch::x86_64::*;
    let mut out = [0.0f32; 8];
    // SAFETY: AVX and F16C are enabled for this fn (its contract); `raw` is
    // sixteen readable bytes and `out` eight writable `f32`, matching the
    // unaligned 128-bit load and 256-bit store.
    unsafe {
        let patterns = _mm_loadu_si128(raw.as_ptr().cast::<__m128i>());
        let widened = _mm256_cvtph_ps(patterns);
        _mm256_storeu_ps(out.as_mut_ptr(), widened);
    }
    out
}

/// aarch64 NEON: eight patterns to two `f32x4` vectors (`fcvtl` carries
/// binary16 → binary32, subnormals included).
#[cfg(target_arch = "aarch64")]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn f16_block_neon(raw: &[u16; 8]) -> [f32; 8] {
    use std::arch::aarch64::*;
    let mut out = [0.0f32; 8];
    // SAFETY: NEON is baseline on aarch64; the load reads eight in-bounds `u16`
    // and the two stores write eight `f32`.
    unsafe {
        let patterns = vld1q_u16(raw.as_ptr());
        let halves = vreinterpretq_f16_u16(patterns);
        vst1q_f32(out.as_mut_ptr(), vcvt_f32_f16(vget_low_f16(halves)));
        vst1q_f32(out.as_mut_ptr().add(4), vcvt_f32_f16(vget_high_f16(halves)));
    }
    out
}

/// The scan kernels' flush cadence, shared by the f32 accumulation and the
/// FMLAL path so one edit moves both.
pub(super) const FLUSH_COORDS: usize = 64;

#[cfg(target_arch = "aarch64")]
const FMLAL_BLOCKS: usize = FLUSH_COORDS / 8;

/// The resolved aarch64 `FEAT_FHM` capability: present only on a host with
/// the widening half-precision multiply-accumulate. `Copy`; its safe
/// `cosine` method keeps the `unsafe` here, the [`F16Widen`] shape.
#[cfg(target_arch = "aarch64")]
#[derive(Clone, Copy, Debug)]
pub(super) struct Fhm(());

#[cfg(target_arch = "aarch64")]
impl Fhm {
    fn detect() -> Option<Self> {
        std::arch::is_aarch64_feature_detected!("fhm").then_some(Self(()))
    }

    /// The raw cosine of an f16 query against an f16 row: dot and candidate
    /// norm accumulated with `FMLAL`/`FMLAL2`. Safe; the feature check is the
    /// capability's own existence.
    pub(super) fn cosine(self, query: &[u16], row: &[u16]) -> (f64, f64) {
        // The width fact is enforced here, not trusted from the caller: the
        // FMLAL loop reads `query` up to `row.len()`.
        assert_eq!(query.len(), row.len(), "FMLAL needs equal dimensions");
        // SAFETY: `Fhm` exists only when `detect` saw FEAT_FHM, and the
        // lengths are equal.
        unsafe { cosine_fmlal(query, row) }
    }
}

/// The process's resolved FHM capability, probed once.
#[cfg(target_arch = "aarch64")]
pub(super) fn fhm_capability() -> Option<Fhm> {
    static CAPABILITY: OnceLock<Option<Fhm>> = OnceLock::new();
    *CAPABILITY.get_or_init(Fhm::detect)
}

/// FEAT_FHM `fmlal`: `acc += a_low * b_low` (four f16 lanes widened to f32).
///
/// # Safety
/// The CPU must support FEAT_FHM, and the vectors must be the same width.
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "fhm")]
unsafe fn fmlal(
    acc: std::arch::aarch64::uint64x2_t,
    a: std::arch::aarch64::uint64x2_t,
    b: std::arch::aarch64::uint64x2_t,
) -> std::arch::aarch64::uint64x2_t {
    use std::arch::asm;
    let mut out = acc;
    // SAFETY: the caller guarantees FEAT_FHM (this fn's contract); the asm
    // touches only the three vector registers named here and no memory.
    unsafe {
        asm!(
            "fmlal {out:v}.4s, {a:v}.4h, {b:v}.4h",
            out = inout(vreg) out,
            a = in(vreg) a,
            b = in(vreg) b,
            options(pure, nomem, nostack),
        );
    }
    out
}

/// FEAT_FHM `fmlal2`: `acc += a_high * b_high`.
///
/// # Safety
/// The CPU must support FEAT_FHM, and the vectors must be the same width.
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "fhm")]
unsafe fn fmlal2(
    acc: std::arch::aarch64::uint64x2_t,
    a: std::arch::aarch64::uint64x2_t,
    b: std::arch::aarch64::uint64x2_t,
) -> std::arch::aarch64::uint64x2_t {
    use std::arch::asm;
    let mut out = acc;
    // SAFETY: the caller guarantees FEAT_FHM (this fn's contract); the asm
    // touches only the three vector registers named here and no memory.
    unsafe {
        asm!(
            "fmlal2 {out:v}.4s, {a:v}.4h, {b:v}.4h",
            out = inout(vreg) out,
            a = in(vreg) a,
            b = in(vreg) b,
            options(pure, nomem, nostack),
        );
    }
    out
}

/// The four f32 lanes of an accumulator, summed in f64.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn lanes(v: std::arch::aarch64::uint64x2_t) -> f64 {
    use std::arch::aarch64::*;
    let mut bits = [0u32; 4];
    // SAFETY: NEON is baseline on aarch64 and the store writes four lanes into
    // a four-element array.
    unsafe { vst1q_u32(bits.as_mut_ptr(), vreinterpretq_u32_u64(v)) };
    bits.iter().map(|&u| f64::from(f32::from_bits(u))).sum()
}

/// Cosine over u16 rows with an f16 query, dot and candidate norm in f32
/// accumulators (FEAT_FHM). The tail decodes exactly.
///
/// # Safety
/// FEAT_FHM must be enabled and `q.len() == row.len()`.
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "fhm")]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
unsafe fn cosine_fmlal(q: &[u16], row: &[u16]) -> (f64, f64) {
    use std::arch::aarch64::*;
    let zero = vdupq_n_u64(0);
    let (mut dl, mut dh, mut nl, mut nh) = (zero, zero, zero, zero);
    let mut dot64 = 0.0f64;
    let mut norm64 = 0.0f64;
    let mut blocks = 0;
    let n = row.len() / 8;
    for i in 0..n {
        // SAFETY: `i < row.len() / 8` and `q.len() == row.len()` (this fn's
        // contract), so each 8-lane (16-byte) load stays inside its slice;
        // FEAT_FHM is enabled for this fn, which the `fmlal` calls require.
        let (a, b) = unsafe {
            (
                vld1q_u64(q.as_ptr().add(i * 8) as *const u64),
                vld1q_u64(row.as_ptr().add(i * 8) as *const u64),
            )
        };
        // SAFETY: FEAT_FHM is enabled for this fn; the vectors are the same width.
        unsafe {
            dl = fmlal(dl, a, b);
            dh = fmlal2(dh, a, b);
            nl = fmlal(nl, b, b);
            nh = fmlal2(nh, b, b);
        }
        blocks += 1;
        if blocks == FMLAL_BLOCKS {
            dot64 += lanes(dl) + lanes(dh);
            norm64 += lanes(nl) + lanes(nh);
            dl = zero;
            dh = zero;
            nl = zero;
            nh = zero;
            blocks = 0;
        }
    }
    dot64 += lanes(dl) + lanes(dh);
    norm64 += lanes(nl) + lanes(nh);
    for i in (n * 8)..row.len() {
        let c = f64::from(super::f16_bits_to_f32(row[i]));
        let qv = f64::from(super::f16_bits_to_f32(q[i]));
        dot64 += qv * c;
        norm64 += c * c;
    }
    (dot64, norm64)
}
