//! Helpers the shared similarity tests and the bulk-scan tests
//! ([`super::scan`]) both use: the fixed LCG, the half-width pattern
//! generator, and the aarch64 FMLAL score bound.

/// ADR-0842's score bound for the aarch64 f16-query FMLAL cosine path,
/// measured at 1.38e-5.
pub(in crate::vector_similarity) const FMLAL_BOUND: f64 = 1e-4;

/// Deterministic LCG so the equivalence corpus is fixed across runs and
/// platforms. The float mapping over [`lcg_bits`]'s step, so the generator
/// constants live once.
pub(in crate::vector_similarity) fn lcg(state: &mut u64) -> f64 {
    ((lcg_bits(state) >> 11) as f64 / (1u64 << 53) as f64) - 0.5
}

/// The two packed half-width families the kernels serve, so the test helpers
/// take the real two-variant domain instead of `VectorCoordKind` plus
/// `unreachable!` arms.
#[derive(Clone, Copy, Debug)]
pub(in crate::vector_similarity) enum Half {
    F16,
    Bf16,
}

/// A finite random pattern of `half` (an exponent field other than the
/// all-ones one), so the corpus exercises normals and subnormals but never
/// infinity or NaN — those take the edge test below.
pub(in crate::vector_similarity) fn finite_pattern(half: Half, state: &mut u64) -> u16 {
    loop {
        let pattern = (lcg_bits(state) >> 32) as u16;
        let exponent_all_ones = match half {
            Half::F16 => (pattern >> 10) & 0x1f == 0x1f,
            Half::Bf16 => (pattern >> 7) & 0xff == 0xff,
        };
        if !exponent_all_ones {
            return pattern;
        }
    }
}

/// One LCG step as raw bits (the same generator as [`lcg`] without the
/// float mapping), so a pattern can be any 16-bit field.
pub(in crate::vector_similarity) fn lcg_bits(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state
}
