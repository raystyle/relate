//! The binary companion's bit kernel (ADR-0424): the number of set bits of
//! `a AND b` over two equal-length `u64` word slices, the inner step of the
//! 1-bit vector estimator. One scalar oracle defines the answer — compiled
//! everywhere except an aarch64 release build, where NEON is part of the
//! baseline and is the dispatch — and wider tiers are selected at run time:
//! hardware `POPCNT` on x86-64 (it is not in the x86-64 baseline the release
//! build is pinned to, so a plain `count_ones` would compile to bit arithmetic
//! there) and NEON on aarch64 — each of which must equal the oracle on every
//! input. No tier changes the build's target CPU: a `target_feature` function
//! compiles wider code only inside itself. A wider tier (AVX2, AVX-512
//! `VPOPCNTDQ`) joins only when a measurement on hardware that has it shows
//! it pays: at the companion's row size the scan is bound by memory, not by
//! `POPCNT` throughput.

/// One resolved AND-popcount tier: the host capability is probed once and the
/// value reused for every slice of a search, instead of a fresh feature test
/// per call.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AndPopcount {
    tier: Tier,
}

#[derive(Clone, Copy, Debug)]
enum Tier {
    /// The oracle. Absent on aarch64: NEON is baseline there and is the only
    /// tier.
    #[cfg(not(target_arch = "aarch64"))]
    Scalar,
    #[cfg(target_arch = "x86_64")]
    Popcnt,
    #[cfg(target_arch = "aarch64")]
    Neon,
}

impl AndPopcount {
    /// Probe the host CPU once. On x86-64 this reads the cached CPUID result;
    /// a hot path resolves it once and reuses the value.
    pub(crate) fn detect() -> Self {
        #[cfg(target_arch = "x86_64")]
        let tier = if std::arch::is_x86_feature_detected!("popcnt") {
            Tier::Popcnt
        } else {
            Tier::Scalar
        };
        #[cfg(target_arch = "aarch64")]
        let tier = Tier::Neon;
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        let tier = Tier::Scalar;
        Self { tier }
    }

    /// `popcount(a AND b)` over two slices of the same length, with the
    /// resolved tier. A length mismatch is a caller bug and panics rather
    /// than counting a plausible wrong answer. The result is at most
    /// `64 * a.len()` bits; a `u64` accumulator covers every input an index
    /// can describe (2^58 words would already be 2 EiB per side), so no
    /// width bound is needed.
    pub(crate) fn count(self, a: &[u64], b: &[u64]) -> u64 {
        assert_eq!(a.len(), b.len(), "and_popcount needs equal-length slices");
        match self.tier {
            #[cfg(not(target_arch = "aarch64"))]
            Tier::Scalar => and_popcount_scalar(a, b),
            #[cfg(target_arch = "x86_64")]
            Tier::Popcnt => {
                // SAFETY: `Tier::Popcnt` exists only when the probe above
                // reported the feature.
                unsafe { x86::and_popcount_popcnt(a, b) }
            }
            #[cfg(target_arch = "aarch64")]
            Tier::Neon => neon::and_popcount(a, b),
        }
    }
}

/// The oracle: every tier is tested against it. aarch64 dispatches to NEON
/// unconditionally, so there it is test-only.
#[cfg(any(test, not(target_arch = "aarch64")))]
pub(crate) fn and_popcount_scalar(a: &[u64], b: &[u64]) -> u64 {
    assert_eq!(a.len(), b.len(), "and_popcount needs equal-length slices");
    a.iter()
        .zip(b)
        .map(|(x, y)| u64::from((x & y).count_ones()))
        .sum()
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    /// Hardware `POPCNT` over the words.
    ///
    /// # Safety
    /// The CPU must support `popcnt`.
    #[target_feature(enable = "popcnt")]
    pub(super) unsafe fn and_popcount_popcnt(a: &[u64], b: &[u64]) -> u64 {
        a.iter()
            .zip(b)
            .map(|(x, y)| u64::from((x & y).count_ones()))
            .sum()
    }
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use std::arch::aarch64::*;

    /// NEON: `cnt` per byte over two words per step, widened and summed.
    #[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
    pub(super) fn and_popcount(a: &[u64], b: &[u64]) -> u64 {
        let (a_blocks, a_tail) = a.as_chunks::<2>();
        let (b_blocks, b_tail) = b.as_chunks::<2>();
        let mut total = 0u64;
        for (x, y) in a_blocks.iter().zip(b_blocks) {
            // SAFETY: NEON is baseline on aarch64; the loads read two in-bounds words.
            total += unsafe {
                let v = vandq_u64(vld1q_u64(x.as_ptr()), vld1q_u64(y.as_ptr()));
                u64::from(vaddvq_u8(vcntq_u8(vreinterpretq_u8_u64(v))))
            };
        }
        total
            + a_tail
                .iter()
                .zip(b_tail)
                .map(|(x, y)| u64::from((x & y).count_ones()))
                .sum::<u64>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use relate_test_support::rng::Rng;

    fn words(len: usize, rng: &mut Rng) -> Vec<u64> {
        (0..len).map(|_| rng.next_u64()).collect()
    }

    /// Every tier the host supports equals the scalar oracle on random words
    /// of every length around the block boundaries, and on all-zero and
    /// all-one words. The tier is resolved once, exactly as a search does.
    #[test]
    fn every_tier_equals_the_scalar_oracle() {
        let mut rng = Rng(0x0005_eed0_fb17_c0de_u64);
        let tier = AndPopcount::detect();
        for len in (0..70).chain([127, 128, 129, 255, 256, 257, 1000]) {
            let a = words(len, &mut rng);
            let b = words(len, &mut rng);
            let want = and_popcount_scalar(&a, &b);
            assert_eq!(tier.count(&a, &b), want, "dispatch len={len}");
            let ones = vec![u64::MAX; len];
            assert_eq!(
                tier.count(&ones, &ones),
                64 * len as u64,
                "all ones len={len}"
            );
            let zero = vec![0u64; len];
            assert_eq!(tier.count(&a, &zero), 0, "zero len={len}");
        }
    }

    /// A length mismatch is refused, not silently clamped.
    #[test]
    #[should_panic(expected = "equal-length")]
    fn unequal_lengths_are_refused() {
        AndPopcount::detect().count(&[u64::MAX; 5], &[u64::MAX; 3]);
    }

    /// The oracle carries the same guard, so a direct call cannot truncate to
    /// the shorter slice.
    #[test]
    #[should_panic(expected = "equal-length")]
    fn unequal_lengths_are_refused_by_the_oracle() {
        and_popcount_scalar(&[u64::MAX; 5], &[u64::MAX; 3]);
    }
}
