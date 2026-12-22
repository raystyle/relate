//! The JDK parser mirrors: the `BigDecimal`-equivalent exact-decimal
//! parse that fronts `toInteger()`'s pipeline, and `Double.parseDouble`'s
//! float forms for `toFloat()`. The JDK reads digits with two different
//! tests, and the mirrors carry both: `Character.digit` — any Unicode
//! decimal digit, a mixed-script run included — for the decimal mantissa
//! and exponent, and `FloatingDecimal`'s ASCII-only test for the
//! hex-float exponent.

use super::super::java_digits::{ascii_decimal_digit, java_decimal_digit};
use super::{strip_sign, trim_java, DecimalInteger, Sign};

/// Parse `s` as an exact decimal — an optional sign, digits with an optional
/// fraction (`7`, `7.`, `.5`, `7.5`) and an optional exponent (`e`/`E`, an
/// optional sign, digits) — and judge its exact value against the `i64`
/// range before truncating toward zero, so no `f64` rounding is involved
/// (Neo4j's `BigDecimal` path). `None` means `s` is not a decimal number,
/// which includes every NaN and Infinity spelling. Every digit, in the
/// mantissa and the exponent alike, is read with Java's `Character.digit`
/// (the `BigDecimal` constructor's `Character.isDigit` slow path), so
/// digits of any script parse — the pure-digit forms included, which is
/// why this parse fronts the pipeline without a separate `parseLong`
/// mirror: same values, same `i64` bounds, same out-of-range answer.
///
/// ADR-0175: a well-formed decimal whose exponent exceeds the `i32` range
/// (`'1e3000000000'`) also yields `None`, mirroring the `BigDecimal`
/// constructor's `NumberFormatException`, which diverts the string to the
/// Cypher25-literal fallback.
pub(super) fn parse_decimal_integer(s: &str) -> Option<DecimalInteger> {
    let (sign, unsigned) = strip_sign(s)?;
    let negative = sign.is_some_and(Sign::is_negative);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => {
            // BigDecimal's parseExp: Character.digit per character.
            (mantissa, parse_exponent(exponent, java_decimal_digit)?)
        }
        None => (unsigned, 0),
    };
    // ADR-0175: `new BigDecimal(s)` parses the exponent as a Java `int`; an
    // exponent outside the i32 range throws NumberFormatException and the
    // string falls through to the Cypher25-literal fallback.
    i32::try_from(exponent).ok()?;
    let (int_digits, frac_digits) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    // The digit values of the whole mantissa, int half first; the digit
    // *counts* the range math below takes are of digit characters, not
    // bytes.
    let int_digit_count = int_digits.chars().count();
    let digits: Vec<u8> = int_digits
        .chars()
        .chain(frac_digits.chars())
        .map(java_decimal_digit)
        .collect::<Option<Vec<u8>>>()?;
    if digits.is_empty() {
        return None;
    }
    let leading_zeros = digits.iter().take_while(|&&d| d == 0).count();
    let significant = &digits[leading_zeros..];
    if significant.is_empty() {
        return Some(DecimalInteger::InRange(0));
    }
    // Number of integer digits once the exponent is applied, counted from
    // the first non-zero digit. `usize` has no lossless `From` into
    // `i128`, so the widening cast is the standard spelling for the two
    // counts.
    let int_len = int_digit_count as i128 + i128::from(exponent) - leading_zeros as i128;
    if int_len <= 0 {
        // 0 < |value| < 1 truncates to zero.
        return Some(DecimalInteger::InRange(0));
    }
    // A leading non-zero digit followed by 19 or more digits is >= 10^19,
    // beyond both i64 limits.
    let Some(int_len) = usize::try_from(int_len).ok().filter(|&n| n <= 19) else {
        return Some(DecimalInteger::OutOfRange);
    };
    let magnitude = significant
        .iter()
        .chain(std::iter::repeat(&0))
        .take(int_len)
        .fold(0u64, |acc, &d| acc * 10 + u64::from(d));
    let has_fraction = significant
        .get(int_len..)
        .is_some_and(|rest| rest.iter().any(|&d| d != 0));
    let truncated = if negative {
        0i64.checked_sub_unsigned(magnitude)
    } else {
        i64::try_from(magnitude).ok()
    };
    // The range check precedes truncation: a limit plus a fraction is out.
    Some(match truncated {
        Some(i) if !(has_fraction && (i == i64::MAX || i == i64::MIN)) => {
            DecimalInteger::InRange(i)
        }
        _ => DecimalInteger::OutOfRange,
    })
}

/// The exponent of a decimal string: an optional sign and at least one
/// digit, every digit read with `digit` — the one parameter that differs
/// between the JDK parsers being mirrored: `BigDecimal`'s `parseExp`
/// reads each with `Character.digit` (a Unicode decimal digit parses),
/// while `Double.parseDouble`'s hex-float exponent is
/// `FloatingDecimal.isDigit`, ASCII-only. The value saturates at the
/// `i64` limits, far beyond where the value leaves the `i64` range or
/// truncates to zero, and every saturated value fails the int32 gate or
/// clamps in the hex-float power, identically.
fn parse_exponent(s: &str, digit: fn(char) -> Option<u8>) -> Option<i64> {
    let (sign, digits) = strip_sign(s)?;
    let negative = sign.is_some_and(Sign::is_negative);
    let mut magnitude: u64 = 0;
    for c in digits.chars() {
        // A non-digit past saturation is still not a number
        // (`'1e99999999999999999999x'`), so every character converts.
        let d = u64::from(digit(c)?);
        magnitude = magnitude.saturating_mul(10).saturating_add(d);
    }
    let signed = if negative {
        -i128::from(magnitude)
    } else {
        i128::from(magnitude)
    };
    // Only the guarded narrowing stays a cast: the bounds widen with the
    // same lossless conversion as the value.
    Some(signed.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
}

/// `toFloat()`'s `Double.parseDouble` emulation (ADR-0168's spelling guard on
/// the ADR-0175 pipeline): leading/trailing characters ≤ U+0020 are ignored;
/// exactly one `+` or `-` leads the number (the shared [`strip_sign`] rule —
/// a second sign, `'--1'`/`'+-1'`, is not a number, though Rust's own `f64`
/// grammar would fold it into the value); the only non-finite spellings are
/// exactly `NaN` or `Infinity`, optionally after that one sign; Java's
/// hex-float forms (`0x1p3`, `0x1.8p1`, case-tolerant `0X1P3`) parse; one
/// trailing `f`/`F`/`d`/`D` suffix is accepted (`1.5f`, `2f`); numeric
/// strings that overflow `f64` parse to ±Infinity. The other spellings Rust
/// accepts (`nan`, `inf`, `infinity` in any case) are not numbers.
pub(super) fn parse_double_java(s: &str) -> Option<f64> {
    let s = trim_java(s);
    let (sign, body) = strip_sign(s)?;
    let negative = sign.is_some_and(Sign::is_negative);
    // Java's non-finite spellings, exact case (ADR-0168); the sign is
    // meaningless for NaN.
    if body == "NaN" {
        return Some(f64::NAN);
    }
    // One magnitude parse per number — `Infinity` included — and one
    // negation point at the return: a future exit between the two cannot
    // drop the sign.
    let value = if body == "Infinity" {
        f64::INFINITY
    } else {
        // In Rust's grammar only the non-finite spellings start with a
        // letter; reject every other such spelling before Rust's `f64`
        // parse sees them.
        if body.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
            parse_hex_float(hex)?
        } else {
            // One optional trailing float/double suffix (`1.5f`, `2f`);
            // `2L` is not a number.
            let core = body.strip_suffix(['f', 'F', 'd', 'D']).unwrap_or(body);
            core.parse::<f64>().ok()?
        }
    };
    Some(if negative { -value } else { value })
}

/// Java's hex-float significand and binary exponent (the text after
/// `0x`/`0X`): hex digits with an optional `.` (at least one digit overall),
/// a mandatory `p`/`P` exponent (optional sign, decimal digits) and an
/// optional `f`/`F`/`d`/`D` suffix. Without a `p`/`P` exponent the form is
/// not a hex float (`0x1F` is the literal fallback's hex *integer*). The
/// exponent's digits are `FloatingDecimal`'s ASCII-only test — a Unicode
/// digit is not a digit here, whatever `toInteger()`'s steps accept.
fn parse_hex_float(s: &str) -> Option<f64> {
    let (significand, rest) = s.split_once(['p', 'P'])?;
    let rest = rest.strip_suffix(['f', 'F', 'd', 'D']).unwrap_or(rest);
    let exponent = parse_exponent(rest, ascii_decimal_digit)?;
    let (int_part, frac_part) = significand.split_once('.').unwrap_or((significand, ""));
    let is_hex = |b: u8| b.is_ascii_hexdigit();
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(is_hex)
        || !frac_part.bytes().all(is_hex)
    {
        return None;
    }
    let mut value = 0.0f64;
    // Power-of-two correction applied to keep the accumulate step exact:
    // below 2^48, `value * 16 + digit` is exact in f64.
    let mut adjust = 0i64;
    for b in int_part.bytes().chain(frac_part.bytes()) {
        let digit = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            _ => b - b'A' + 10,
        };
        value = value * 16.0 + f64::from(digit);
        if value >= 281_474_976_710_656.0 {
            value *= 0.0625;
            adjust += 4;
        }
    }
    if value == 0.0 {
        return Some(0.0);
    }
    let exp = exponent
        .saturating_add(adjust)
        .saturating_sub(4 * frac_part.len() as i64)
        .clamp(-2200, 2200);
    Some(value * 2f64.powi(exp as i32))
}

#[cfg(test)]
mod tests {
    use super::*;

    // ADR-0168: the exact-decimal grammar `toInteger()` applies to a trimmed
    // string. The decimal string rows ('2.9' → 2, '1.7' → 1) and
    // every form Rust's f64 parser accepted keep converting; the
    // non-decimal forms stay non-numeric. ADR-0175: an exponent beyond the
    // i32 range makes the BigDecimal-equivalent path report `None` (the
    // string diverts to the Cypher25-literal fallback, whose float parse
    // still yields 0 for `0e…`/`5e-…` and saturates to i64::MAX for
    // `5e…` — pinned end-to-end by probes' '1e3000000000' rows).
    // Every digit is Java's `Character.digit`, so the Unicode-digit rows
    // parse with their decimal values, mantissa and exponent alike — the
    // pure-digit rows included, pinning the subsumption that lets this
    // parse front the pipeline without a separate parseLong mirror.
    #[test]
    fn decimal_integer_parse_is_exact_and_rejects_non_decimals() {
        use DecimalInteger::{InRange, OutOfRange};
        // One table: the accepted forms, every rejection class, and the
        // gate's boundary.
        for (input, want) in [
            ("2.9", Some(InRange(2))),
            ("1.7", Some(InRange(1))),
            ("-2.9", Some(InRange(-2))),
            ("+42", Some(InRange(42))),
            ("007", Some(InRange(7))),
            ("7.", Some(InRange(7))),
            (".5", Some(InRange(0))),
            ("-.5", Some(InRange(0))),
            ("1E3", Some(InRange(1000))),
            ("1e+3", Some(InRange(1000))),
            ("1234e-2", Some(InRange(12))),
            ("0.000123e7", Some(InRange(1230))),
            // Unicode decimal digits, the value their digits spell — the
            // pure-digit forms `Long.parseLong` reads, mixed-script runs
            // and the `i64` bounds included.
            ("１２３", Some(InRange(123))),
            ("١٢٣", Some(InRange(123))),
            ("1١２", Some(InRange(112))),
            ("００１", Some(InRange(1))),
            ("+١", Some(InRange(1))),
            ("-１", Some(InRange(-1))),
            ("९२२३३७२०३६८५४७७५८०७", Some(InRange(i64::MAX))),
            ("９２２３३७२０३६८५४७७५８０८", Some(OutOfRange)),
            ("１２.５", Some(InRange(12))),
            ("1.５", Some(InRange(1))),
            (".٥", Some(InRange(0))),
            ("1e１", Some(InRange(10))),
            ("１E2", Some(InRange(100))),
            ("1e-１", Some(InRange(0))),
            ("10000000000000000000", Some(OutOfRange)),
            ("-9223372036854775808e0", Some(InRange(i64::MIN))),
            ("922337203685477580.75e1", Some(OutOfRange)),
            ("922337203685477580.70e1", Some(InRange(i64::MAX))),
            // Malformed and non-decimal forms.
            ("", None),
            ("+", None),
            ("-", None),
            (".", None),
            ("e5", None),
            ("1e", None),
            ("1e+", None),
            ("1.2.3", None),
            ("1e5e3", None),
            ("--1", None),
            ("+-1", None),
            ("0x10", None),
            ("1_000", None),
            ("1.5d", None),
            (" 1", None),
            ("NaN", None),
            ("Infinity", None),
            ("inf", None),
            ("nan", None),
            // A non-digit in any script breaks the number.
            ("１x", None),
            ("x１", None),
            ("１ 2", None),
            ("－１", None),
            ("0x１F", None),
            ("１_000", None),
            ("e１", None),
            ("1e-１x", None),
            // An exponent's digits are checked even where its value overflows.
            ("1e99999999999999999999x", None),
            ("1e-99999999999999999999x", None),
            // ADR-0175's int32-exponent gate: beyond it, BigDecimal throws
            // and the string is the literal fallback's, not this function's.
            ("1e3000000000", None),
            ("-1e3000000000", None),
            ("1e-3000000000", None),
            ("1e2147483648", None),
            ("0e99999999999999999999999", None),
            ("5e-99999999999999999999999", None),
            ("5e99999999999999999999999", None),
            // The gate's boundary: i32::MAX stays on the exact-decimal path.
            ("1e2147483647", Some(OutOfRange)),
        ] {
            assert_eq!(parse_decimal_integer(input), want, "{input:?}");
        }
    }
}
