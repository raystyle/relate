//! The one UUID spelling and RFC 9562 bit-layout policy (ADR-0747): the
//! canonical lowercase hyphenated rendering, the strict RFC 9562 parse, and
//! the typed version/variant bit-field composer and accessors, in the lowest
//! shared crate so the model value, the persistence codec, the executor, and
//! every surface share one source of truth. The engine crate re-exports the
//! spelling helpers for its public path's stability.

const RFC9562_VARIANT: u128 = 0b10;
const VERSION_SHIFT: u32 = 76;
const VARIANT_SHIFT: u32 = 62;
const VERSION_NIBBLE_MASK: u128 = 0xf;
const VARIANT_MASK: u128 = 0b11;
const HI_VERSION_MASK: u64 = 0xf000;
const LO_PAYLOAD_MASK: u64 = 0x3fff_ffff_ffff_ffff;
const V7_TS_MASK: u64 = 0xffff_ffff_ffff;
const V7_TS_SHIFT: u32 = 16;
const V7_RAND_A_MASK: u64 = 0x0fff;

/// The UUID versions Relate generates (RFC 9562 §5.4 and §5.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum UuidVersion {
    /// Random UUID (RFC 9562 §5.4).
    V4 = 4,
    /// Unix-timestamp-ordered UUID (RFC 9562 §5.7).
    V7 = 7,
}

const fn compose(version: UuidVersion, hi: u64, lo: u64) -> u128 {
    let hi = (hi & !HI_VERSION_MASK) as u128;
    let lo = (lo & LO_PAYLOAD_MASK) as u128;
    (hi << 64) | ((version as u128) << VERSION_SHIFT) | (RFC9562_VARIANT << VARIANT_SHIFT) | lo
}

/// Compose a 128-bit RFC 9562 §5.4 version-4 UUID from two 64-bit random
/// halves, overwriting bits 79..76 with [`UuidVersion::V4`] and bits 63..62
/// with the RFC 9562 §4.1 variant (`10`).
pub const fn compose_v4(rand_hi: u64, rand_lo: u64) -> u128 {
    compose(UuidVersion::V4, rand_hi, rand_lo)
}

/// Compose a 128-bit RFC 9562 §5.7 version-7 UUID from a 48-bit
/// unix-milliseconds timestamp and two entropy halves (`rand_a`'s low 12
/// bits and `rand_b`'s low 62 bits), setting [`UuidVersion::V7`] and the
/// RFC 9562 §4.1 variant (`10`).
pub const fn compose_v7(unix_ts_ms: u64, rand_a: u64, rand_b: u64) -> u128 {
    let hi = ((unix_ts_ms & V7_TS_MASK) << V7_TS_SHIFT) | (rand_a & V7_RAND_A_MASK);
    compose(UuidVersion::V7, hi, rand_b)
}

/// Extract the RFC 9562 version field (bits 79..76) if it is one of the
/// [`UuidVersion`] values Relate generates.
pub const fn version(u: u128) -> Option<UuidVersion> {
    const V4: u128 = UuidVersion::V4 as u128;
    const V7: u128 = UuidVersion::V7 as u128;
    match (u >> VERSION_SHIFT) & VERSION_NIBBLE_MASK {
        V4 => Some(UuidVersion::V4),
        V7 => Some(UuidVersion::V7),
        _ => None,
    }
}

/// Whether `u` carries the RFC 9562 §4.1 variant bits (`10` in bits 63..62).
pub const fn is_rfc9562_variant(u: u128) -> bool {
    ((u >> VARIANT_SHIFT) & VARIANT_MASK) == RFC9562_VARIANT
}

/// Render a 128-bit UUID value as the canonical lowercase hyphenated
/// string (8-4-4-4-12, RFC 9562).
pub fn uuid_hyphenated(u: u128) -> String {
    let hex = format!("{u:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Parse an RFC-9562-shaped UUID string (case-insensitive, hyphens
/// required, 8-4-4-4-12 groups) into its 128-bit value. `None` on any
/// non-conforming input, mirroring Java's `UUID.fromString` strictness.
pub fn uuid_parse(s: &str) -> Option<u128> {
    // Allocation-free single pass over the original string: `to_digit(16)`
    // accepts both hex cases, so no lowercasing or concatenation is needed.
    // Strictness is unchanged -- exactly five groups of 8-4-4-4-12 hex digits
    // separated by four hyphens, with nothing before or after.
    const GROUP_LEN: [usize; 5] = [8, 4, 4, 4, 12];
    let mut chars = s.chars();
    let mut u: u128 = 0;
    for (i, &len) in GROUP_LEN.iter().enumerate() {
        if i > 0 && chars.next()? != '-' {
            return None;
        }
        for _ in 0..len {
            u = (u << 4) | chars.next()?.to_digit(16)? as u128;
        }
    }
    if chars.next().is_some() {
        return None;
    }
    Some(u)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyphenated_round_trips_through_the_strict_parse() {
        let u: u128 = 0x550e8400_e29b_41d4_a716_446655440000;
        assert_eq!(uuid_hyphenated(u), "550e8400-e29b-41d4-a716-446655440000");
        assert_eq!(uuid_parse("550e8400-e29b-41d4-a716-446655440000"), Some(u));
        // Both hex cases parse; only lowercase renders.
        assert_eq!(uuid_parse("550E8400-E29B-41D4-A716-446655440000"), Some(u));
    }

    #[test]
    fn malformed_uuid_strings_parse_to_none() {
        for bad in [
            "",
            "550e8400e29b41d4a716446655440000",      // no hyphens
            "550e8400-e29b-41d4-a716-44665544000",   // short last group
            "550e8400-e29b-41d4-a716-4466554400000", // long last group
            "550e8400-e29b-41d4-a716-446655440000 ", // trailing space
            "g50e8400-e29b-41d4-a716-446655440000",  // non-hex digit
            "550e8400_e29b_41d4_a716_446655440000",  // wrong separators
        ] {
            assert_eq!(uuid_parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn compose_v4_and_v7_set_version_variant_and_payload_fields() {
        for (hi, lo) in [(0, 0), (u64::MAX, u64::MAX)] {
            let u = compose_v4(hi, lo);
            assert_eq!(version(u), Some(UuidVersion::V4));
            assert!(is_rfc9562_variant(u));
            assert_eq!((u >> 64) as u64 & !HI_VERSION_MASK, hi & !HI_VERSION_MASK);
            assert_eq!(u as u64 & LO_PAYLOAD_MASK, lo & LO_PAYLOAD_MASK);
        }

        for (ts, rand_a, rand_b) in [
            (0, 0, 0),
            (0x1234_5678_9abc, 0x0def, 0x2345_6789_abcd_ef01),
            (u64::MAX, u64::MAX, u64::MAX),
        ] {
            let u = compose_v7(ts, rand_a, rand_b);
            assert_eq!(version(u), Some(UuidVersion::V7));
            assert!(is_rfc9562_variant(u));
            assert_eq!((u >> 80) as u64, ts & V7_TS_MASK);
            assert_eq!(((u >> 64) as u64) & V7_RAND_A_MASK, rand_a & V7_RAND_A_MASK);
            assert_eq!(u as u64 & LO_PAYLOAD_MASK, rand_b & LO_PAYLOAD_MASK);
        }

        for nibble in [0u128, 1, 3, 5, 8, 15] {
            assert_eq!(version(nibble << VERSION_SHIFT), None);
        }
        for bits in [0b00u128, 0b01, 0b11] {
            assert!(!is_rfc9562_variant(bits << VARIANT_SHIFT));
        }
    }
}
