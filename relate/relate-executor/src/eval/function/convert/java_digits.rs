//! Java's digit tests: the Unicode decimal digits `Character.digit`
//! accepts, and the ASCII-only test `Double.parseDouble` applies — the
//! two policies the string→number pipeline in the `string` submodule
//! reads them from.
//!
//! Neo4j's `toInteger()` parses a trimmed string with
//! `Long.parseLong`-equivalent code
//! (`CypherRuntimeParser.parseLongWithoutThrowing`) and then
//! `new BigDecimal(…)`, and both read every character with
//! `Character.digit(char, 10)` — which accepts any Unicode decimal digit
//! (general category `Nd`, decimal value 0–9), not just ASCII. That is
//! why `toInteger('１２３')` is 123 in Neo4j while an ASCII-only scan
//! answers null, and why a mixed-script digit run parses: the digit test
//! is per character, never per script. `Double.parseDouble` —
//! `toFloat()`'s first step — is the other policy: `FloatingDecimal`'s
//! digit test is ASCII-only, so a Unicode digit is not a digit to its
//! hex-float exponent (see [`ascii_decimal_digit`]).
//!
//! The table below is the BMP slice of Unicode 16.0.0's `Nd` set: every
//! range is ten consecutive code points carrying the values 0–9 — the
//! invariant the test pins and the lookup's value derivation rests on —
//! and the set is stable across the Unicode versions the reference JDKs
//! ship, every `Nd` addition since Unicode 14.0 sitting above the BMP.
//! Supplementary-plane digits are excluded on purpose: the JDK's parsers
//! walk UTF-16 code units, so a supplementary digit reaches them as a
//! surrogate pair and is not a digit.

/// The BMP Unicode decimal-digit (`Nd`) ranges, sorted and disjoint:
/// `(lo, hi)` covers one script's ten digits, `lo` carrying the value 0
/// and each following code point the next value.
const ND_RANGES: &[(u16, u16)] = &[
    (0x0030, 0x0039), // DIGIT
    (0x0660, 0x0669), // ARABIC-INDIC
    (0x06F0, 0x06F9), // EXTENDED ARABIC-INDIC
    (0x07C0, 0x07C9), // NKO
    (0x0966, 0x096F), // DEVANAGARI
    (0x09E6, 0x09EF), // BENGALI
    (0x0A66, 0x0A6F), // GURMUKHI
    (0x0AE6, 0x0AEF), // GUJARATI
    (0x0B66, 0x0B6F), // ORIYA
    (0x0BE6, 0x0BEF), // TAMIL
    (0x0C66, 0x0C6F), // TELUGU
    (0x0CE6, 0x0CEF), // KANNADA
    (0x0D66, 0x0D6F), // MALAYALAM
    (0x0DE6, 0x0DEF), // SINHALA LITH
    (0x0E50, 0x0E59), // THAI
    (0x0ED0, 0x0ED9), // LAO
    (0x0F20, 0x0F29), // TIBETAN
    (0x1040, 0x1049), // MYANMAR
    (0x1090, 0x1099), // MYANMAR SHAN
    (0x17E0, 0x17E9), // KHMER
    (0x1810, 0x1819), // MONGOLIAN
    (0x1946, 0x194F), // LIMBU
    (0x19D0, 0x19D9), // NEW TAI LUE
    (0x1A80, 0x1A89), // TAI THAM HORA
    (0x1A90, 0x1A99), // TAI THAM THAM
    (0x1B50, 0x1B59), // BALINESE
    (0x1BB0, 0x1BB9), // SUNDANESE
    (0x1C40, 0x1C49), // LEPCHA
    (0x1C50, 0x1C59), // OL CHIKI
    (0xA620, 0xA629), // VAI
    (0xA8D0, 0xA8D9), // SAURASHTRA
    (0xA900, 0xA909), // KAYAH LI
    (0xA9D0, 0xA9D9), // JAVANESE
    (0xA9F0, 0xA9F9), // MYANMAR TAI LAING
    (0xAA50, 0xAA59), // CHAM
    (0xABF0, 0xABF9), // MEETEI MAYEK
    (0xFF10, 0xFF19), // FULLWIDTH
];

/// Java's `Character.digit(c, 10)` for one character: the decimal value
/// 0–9 of a Unicode decimal digit (general category `Nd`, BMP only — see
/// the module doc for why non-BMP digits are excluded), `None` for every
/// other character.
pub(super) fn java_decimal_digit(c: char) -> Option<u8> {
    // The JDK's parsers work on UTF-16 code units, so a supplementary-
    // plane digit — a surrogate pair there — is never a digit: the
    // fallible narrowing to the BMP is the whole exclusion.
    let cp = u16::try_from(c).ok()?;
    // The last range starting at or below `cp`, if any: `partition_point`
    // counts those ranges, so the candidate sits just before the count.
    let idx = ND_RANGES
        .partition_point(|&(lo, _)| lo <= cp)
        .checked_sub(1)?;
    let &(lo, hi) = ND_RANGES.get(idx)?;
    // The range invariant (ten digits from 0) keeps the subtraction a
    // value in 0–9.
    (cp <= hi).then_some((cp - lo) as u8)
}

/// `Double.parseDouble`'s digit test (`FloatingDecimal.isDigit` in its
/// decimal mode): ASCII `0`–`9` only. The hex-float parser's `p`-exponent
/// reads its digits this way — unlike `Character.digit`
/// ([`java_decimal_digit`]), a Unicode decimal digit of another script is
/// not a digit to it.
pub(super) fn ascii_decimal_digit(c: char) -> Option<u8> {
    c.to_digit(10).map(|d| d as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table invariant the lookup derives values from: every range is
    /// a full ten-digit run starting at value 0, the ranges are sorted and
    /// disjoint, and every code point of every run looks up its own value.
    #[test]
    fn nd_ranges_are_full_ten_digit_runs() {
        for window in ND_RANGES.windows(2) {
            assert!(window[0].1 < window[1].0, "ranges overlap or are unsorted");
        }
        for &(lo, hi) in ND_RANGES {
            assert_eq!(hi - lo, 9, "0x{lo:04X} is not a ten-digit run");
            for d in 0..=9u32 {
                let c = char::from_u32(u32::from(lo) + d).expect("a table code point");
                assert_eq!(java_decimal_digit(c), Some(d as u8), "{c:?}");
            }
        }
    }

    /// Digits of several scripts convert with their decimal values; every
    /// other character — other numeric categories
    /// (fractions, Roman and ideographic numerals), signs of either
    /// width, letters, whitespace, and every supplementary-plane digit,
    /// which is a surrogate pair to the JDK's parsers — is not a digit.
    #[test]
    fn java_decimal_digit_takes_nd_and_only_nd() {
        for (c, want) in [
            ('0', Some(0)),
            ('9', Some(9)),
            ('１', Some(1)), // fullwidth one
            ('２', Some(2)),
            ('３', Some(3)),
            ('\u{FF10}', Some(0)), // fullwidth zero
            ('١', Some(1)),        // Arabic-Indic one
            ('٩', Some(9)),        // Arabic-Indic nine
            ('٥', Some(5)),        // Arabic-Indic five
            ('५', Some(5)),        // Devanagari five
            ('\u{06F1}', Some(1)), // Extended Arabic-Indic one
            ('½', None),           // No: a fraction, not a decimal digit
            ('Ⅻ', None),           // Nl: a Roman numeral
            ('〇', None),          // Nl: an ideographic zero
            ('一', None),          // Lo: a CJK ideograph
            ('+', None),
            ('－', None), // fullwidth minus is not an ASCII sign
            ('e', None),
            (' ', None),
            ('\u{1D7CE}', None), // MATHEMATICAL BOLD DIGIT ZERO, non-BMP
            ('\u{1FBF0}', None), // SEGMENTED DIGIT ZERO, non-BMP
        ] {
            assert_eq!(java_decimal_digit(c), want, "{c:?}");
        }
    }
}
