//! The IEEE-754 binary16 and bfloat16 bit encodings the FLOAT16/BFLOAT16
//! vector coordinate kinds narrow to (CIP-280, ADR-0464).

/// IEEE-754 binary16 encoding of an f32 with round-to-nearest-even. Only
/// used by [`crate::value::VectorCoordKind::narrow_float`]; infinity and
/// NaN keep their canonical half encodings, and a finite overflow encodes
/// as infinity so the caller's finiteness check reports it.
pub(crate) fn f32_to_f16_bits(f: f32) -> u16 {
    let bits = f.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let man = bits & 0x007f_ffff;
    let mut exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    if exp >= 0x1f {
        // Infinity, NaN, and finite overflow to infinity.
        let nan = (bits & 0x7fff_ffff) > 0x7f80_0000;
        return sign | 0x7c00 | (u16::from(nan) * 0x0200);
    }
    if exp <= 0 {
        if exp < -10 {
            return sign; // underflows to zero
        }
        // Subnormal: the implicit bit joins the mantissa, then the run is
        // right-shifted into the 10-bit subnormal field with RNE.
        let shift = (14 - exp) as u32;
        let full = man | 0x0080_0000;
        let mut out = (full >> shift) as u16;
        let rem = full & ((1 << shift) - 1);
        let half = 1u32 << (shift - 1);
        if rem > half || (rem == half && out & 1 == 1) {
            out += 1;
        }
        return sign | out;
    }
    let mut half_man = (man >> 13) as u16;
    let rem = man & 0x1fff;
    if rem > 0x1000 || (rem == 0x1000 && half_man & 1 == 1) {
        half_man += 1;
        if half_man == 0x0400 {
            // The mantissa carry rounds into the next exponent.
            half_man = 0;
            exp += 1;
            if exp >= 0x1f {
                return sign | 0x7c00;
            }
        }
    }
    sign | ((exp as u16) << 10) | half_man
}

/// Widening of an IEEE-754 binary16 bit pattern back to f32, subnormals
/// included.
///
/// The one binary16 widen, shared by the model's coordinate reads and the
/// executor's packed half-width score kernel (which decodes every coordinate
/// in place instead of copying the row). `#[inline]` so the cross-crate
/// kernel monomorphizes to a direct decode rather than a per-coordinate
/// call.
#[inline]
pub fn f16_bits_to_f32(h: u16) -> f32 {
    let sign = u32::from(h & 0x8000) << 16;
    let man = u32::from(h & 0x03ff);
    let exp = u32::from((h >> 10) & 0x1f);
    if exp == 0 {
        // Normalise a subnormal without a data-dependent loop: `k` is the
        // index of the highest set mantissa bit, so the value is
        // `(1.m) * 2^(k - 24)` and the binary32 exponent field is `103 + k`.
        // `saturating_sub` keeps a zero mantissa from underflowing; that case
        // selects the plain signed zero. The straight-line form (no `while`)
        // is what lets the score kernel's dot/L2 loops vectorise.
        let k = 31u32.saturating_sub(man.leading_zeros());
        let subnormal = sign | ((103 + k) << 23) | ((man << (23 - k)) & 0x007f_ffff);
        let subnormal = if man == 0 { sign } else { subnormal };
        f32::from_bits(subnormal)
    } else if exp == 0x1f {
        f32::from_bits(sign | 0x7f80_0000 | (man << 13))
    } else {
        f32::from_bits(sign | ((exp + 112) << 23) | (man << 13))
    }
}

/// The half-width widenings' one home (ADR-0736): a 16-bit pattern read as
/// `f64`. `VectorCoords`' three coordinate reads and the kinds' narrowing
/// (`VectorCoordKind::narrow_float`) all widen through these, so a pattern
/// cannot widen two ways.
pub(crate) fn f16_to_f64(bits: u16) -> f64 {
    f64::from(f16_bits_to_f32(bits))
}

/// [`f16_to_f64`]'s bfloat16 twin.
pub(crate) fn bf16_to_f64(bits: u16) -> f64 {
    f64::from(bf16_bits_to_f32(bits))
}

/// bfloat16 encoding of an f32 with round-to-nearest-even: the top 16 bits
/// of the binary32 pattern. NaN payloads stay NaN.
pub(crate) fn bfloat16_bits(f: f32) -> u32 {
    let bits = f.to_bits();
    if (bits & 0x7fff_ffff) > 0x7f80_0000 {
        return bits | 0x0000_ffff;
    }
    let lsb = (bits >> 16) & 1;
    bits.wrapping_add(0x7fff + lsb) & 0xffff_0000
}

/// The bfloat16 bit pattern of an f32 as a stored `u16` (ADR-0736): the
/// top half of [`bfloat16_bits`]' rounded binary32 pattern.
pub(crate) fn f32_to_bf16_bits(f: f32) -> u16 {
    (bfloat16_bits(f) >> 16) as u16
}

/// Widening of a stored bfloat16 bit pattern back to f32 — exact: the
/// pattern is the top half of a binary32. The bfloat16 twin of
/// [`f16_bits_to_f32`], `#[inline]` for the same cross-crate kernel.
#[inline]
pub fn bf16_bits_to_f32(b: u16) -> f32 {
    f32::from_bits(u32::from(b) << 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bf16_bits_round_trip_through_the_widening() {
        // Stored patterns survive widen-then-narrow unchanged: zeros, the
        // smallest subnormal, 1.0, -2.0, 256.0 and the largest finite.
        for bits in [0x0000u16, 0x8000, 0x0001, 0x3f80, 0xc000, 0x4380, 0x7f7f] {
            assert_eq!(f32_to_bf16_bits(bf16_bits_to_f32(bits)), bits);
        }
        assert_eq!(bf16_bits_to_f32(0xc000), -2.0);
    }

    #[test]
    fn the_u16_bf16_encoder_is_the_top_half_of_the_u32_one() {
        // `3.0e38` and `2^-133` are rounding and subnormal cases, not stored
        // patterns: this is the encoder-equivalence check.
        for value in [
            0.0f32,
            -0.0,
            1.0,
            -2.0,
            256.0,
            257.0,
            3.0e38,
            2f32.powi(-133),
        ] {
            assert_eq!(
                u32::from(f32_to_bf16_bits(value)) << 16,
                bfloat16_bits(value)
            );
        }
        assert_eq!(f32_to_bf16_bits(1.0), 0x3f80);
    }

    #[test]
    fn f32_to_f16_bits_encodes_the_common_values() {
        assert_eq!(f32_to_f16_bits(0.0), 0x0000);
        assert_eq!(f32_to_f16_bits(-0.0), 0x8000);
        assert_eq!(f32_to_f16_bits(1.0), 0x3c00);
        assert_eq!(f32_to_f16_bits(-2.0), 0xc000);
        assert_eq!(f32_to_f16_bits(0.1), 0x2e66);
        assert_eq!(f32_to_f16_bits(65504.0), 0x7bff);
    }

    #[test]
    fn f32_to_f16_bits_encodes_infinities_nan_and_overflow() {
        assert_eq!(f32_to_f16_bits(f32::INFINITY), 0x7c00);
        assert_eq!(f32_to_f16_bits(f32::NEG_INFINITY), 0xfc00);
        // A finite overflow encodes as infinity so the caller's finiteness
        // check reports it.
        assert_eq!(f32_to_f16_bits(65520.0), 0x7c00);
        assert_eq!(f32_to_f16_bits(-65520.0), 0xfc00);
        // NaN keeps the quiet-bit encoding; the sign survives.
        assert_eq!(f32_to_f16_bits(f32::NAN), 0x7e00);
        assert_eq!(f32_to_f16_bits(-f32::NAN), 0xfe00);
    }

    #[test]
    fn f32_to_f16_bits_rounds_subnormals_and_ties_to_even() {
        // The smallest half subnormal is 2^-24; the next one down is the
        // tie that RNE sends to zero.
        assert_eq!(f32_to_f16_bits(2f32.powi(-24)), 0x0001);
        assert_eq!(f32_to_f16_bits(2f32.powi(-25)), 0x0000);
        // 1 + 2^-11 sits exactly between 1.0 and 1 + 2^-10; RNE keeps the
        // even mantissa. 1 + 3*2^-11 rounds up to the even one above.
        assert_eq!(f32_to_f16_bits(1.0 + 2f32.powi(-11)), 0x3c00);
        assert_eq!(f32_to_f16_bits(1.0 + 3.0 * 2f32.powi(-11)), 0x3c02);
        // 2 - 2^-11 sits exactly between 0x3fff and 2.0; rounding up
        // carries the top mantissa into the next exponent.
        assert_eq!(f32_to_f16_bits(2.0 - 2f32.powi(-11)), 0x4000);
    }

    #[test]
    fn f16_bits_to_f32_widens_normals_subnormals_and_specials() {
        assert_eq!(f16_bits_to_f32(0x0000), 0.0);
        assert_eq!(f16_bits_to_f32(0x8000).to_bits(), (-0.0f32).to_bits());
        assert_eq!(f16_bits_to_f32(0x3c00), 1.0);
        assert_eq!(f16_bits_to_f32(0xc000), -2.0);
        assert_eq!(f16_bits_to_f32(0x0001), 2f32.powi(-24));
        assert_eq!(f16_bits_to_f32(0x03ff), 1023.0 * 2f32.powi(-24));
        assert_eq!(f16_bits_to_f32(0x7bff), 65504.0);
        assert_eq!(f16_bits_to_f32(0x7c00), f32::INFINITY);
        assert_eq!(f16_bits_to_f32(0xfc00), f32::NEG_INFINITY);
        assert!(f16_bits_to_f32(0x7e00).is_nan());
    }

    /// The branchless subnormal normalisation is exactly the earlier
    /// data-dependent-loop form, over every binary16 pattern (zeros,
    /// subnormals, normals, both infinities, and NaN payloads).
    #[test]
    fn f16_widen_matches_the_normalising_reference_for_every_pattern() {
        fn reference(h: u16) -> f32 {
            let sign = u32::from(h & 0x8000) << 16;
            let man = u32::from(h & 0x03ff);
            let exp = u32::from((h >> 10) & 0x1f);
            let bits = if exp == 0 {
                if man == 0 {
                    sign
                } else {
                    let mut m = man;
                    let mut e = 113;
                    while m & 0x0400 == 0 {
                        m <<= 1;
                        e -= 1;
                    }
                    sign | (e << 23) | ((m & 0x03ff) << 13)
                }
            } else if exp == 0x1f {
                sign | 0x7f80_0000 | (man << 13)
            } else {
                sign | ((exp + 112) << 23) | (man << 13)
            };
            f32::from_bits(bits)
        }
        for h in 0..=u16::MAX {
            assert_eq!(
                f16_bits_to_f32(h).to_bits(),
                reference(h).to_bits(),
                "pattern {h:#06x}"
            );
        }
    }

    #[test]
    fn f16_bits_round_trip_through_the_widening() {
        for half in [0x0000_u16, 0x0001, 0x03ff, 0x0400, 0x3c00, 0x7bff, 0xbc00] {
            assert_eq!(f32_to_f16_bits(f16_bits_to_f32(half)), half);
        }
    }

    #[test]
    fn bfloat16_bits_round_to_nearest_even() {
        assert_eq!(bfloat16_bits(1.0), 0x3f80_0000);
        assert_eq!(bfloat16_bits(-2.0), 0xc000_0000);
        // 257.0 sits exactly halfway between 256.0 and 258.0; RNE picks
        // the even mantissa.
        assert_eq!(bfloat16_bits(257.0), 0x4380_0000);
        // Halfway with an odd mantissa rounds up instead.
        assert_eq!(bfloat16_bits(1.0 + 3.0 * 2f32.powi(-8)), 0x3f82_0000);
    }

    #[test]
    fn bfloat16_bits_preserve_nan_and_encode_subnormals() {
        let nan = bfloat16_bits(f32::NAN);
        assert_eq!(nan & 0x7f80_0000, 0x7f80_0000);
        assert_ne!(nan & 0x007f_ffff, 0);
        assert_eq!(bfloat16_bits(f32::INFINITY), 0x7f80_0000);
        assert_eq!(bfloat16_bits(f32::NEG_INFINITY), 0xff80_0000);
        // 2^-133 is a bfloat16 subnormal: the top half of the f32 pattern.
        assert_eq!(bfloat16_bits(2f32.powi(-133)), 0x0001_0000);
    }
}
