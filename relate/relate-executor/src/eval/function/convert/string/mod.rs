//! String → number parsing for `toInteger()`/`toFloat()` and their `OrNull`
//! and list variants (ADR-0175, LABS-178).
//!
//! Both pipelines mirror Neo4j's `CypherRuntimeParser`
//! (`parseAsLongOrElseNoValue` / `parseAsDoubleOrElseNoValue`):
//!
//! - `toInteger()`: trim chars ≤ U+0020 (Java `String.trim`); the
//!   ADR-0168 exact-decimal parse (`BigDecimal` equivalent), now with the
//!   int32-exponent gate that diverts giant exponents (`'1e3000000000'`)
//!   to the literal fallback exactly like the `BigDecimal` constructor's
//!   `NumberFormatException`; then the shared Cypher25 number-literal
//!   fallback, whose value converts with Java `(long)`-cast semantics.
//!   The exact-decimal step fronts the pipeline alone: its grammar
//!   answers the pure-digit forms with the same values and the same
//!   out-of-range answer as Neo4j's `parseLong`-then-`BigDecimal` pair —
//!   the two JDK parses differ only in speed, which a conversion path
//!   does not need — and it reads every character with Java's
//!   `Character.digit`: any Unicode decimal digit parses, a mixed-script
//!   run included, while the Cypher25 literal tokens stay ASCII-digit.
//! - `toFloat()`: a `Double.parseDouble` emulation ahead of the same
//!   literal fallback; ADR-0168's non-finite-spelling guard applies to
//!   the `parseDouble` path only. `FloatingDecimal`'s digit test is
//!   ASCII-only — hex-float significand and `p`-exponent alike — so a
//!   Unicode decimal digit is not a digit to `toFloat()`.
//!
//! The module is a directory: this file keeps the two entry pipelines
//! and the sign/trim rules both grammar families share, `jdk` holds the
//! JDK parser mirrors, and `cypher25` the literal-fallback tokens. The
//! fallback implements the Cypher25 literal tokens (`Cypher25Lexer.g4`
//! L59, `LiteralBuilder.exitNumberLiteral` and the `*Literal.value()`
//! classes): it trims Unicode whitespace, takes an optional `-` (not
//! `+`), and accepts lowercase `0x` hex integers, `0o` octal integers,
//! decimal integers with underscores, and decimal doubles with
//! underscores and one trailing `f`/`F`/`d`/`D` suffix. It never yields
//! a non-finite *spelling*: `NaN`/`Infinity` are recognized only on the
//! ≤ U+0020-trimmed `parseDouble` path.

use crate::eval::numeric::float_to_i64;

use cypher25::{cypher25_number_literal, NumberLiteral};
use jdk::{parse_decimal_integer, parse_double_java};

mod cypher25;
mod jdk;

/// A well-formed decimal string's INTEGER value (ADR-0168) — the
/// pipeline's parse outcome: `None` is not a number in any accepted form.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum DecimalInteger {
    /// The exact value lies in the `i64` range; truncated toward zero.
    InRange(i64),
    /// A well-formed decimal whose exact value lies outside the `i64`
    /// range. The consumer owns the answer: `toInteger()` raises its
    /// out-of-range type error (22003, ADR-0565), and the `OrNull` and
    /// list-element paths yield null.
    OutOfRange,
}

/// `toInteger()`'s string pipeline (ADR-0175): Neo4j's
/// `parseAsLongOrElseNoValue` — ≤ U+0020 trim, the exact decimal with the
/// int32-exponent gate, Cypher25-literal fallback. The exact-decimal step
/// fronts the pipeline alone: its grammar answers every pure-digit form
/// (any script, leading zeros, the `i64` bounds) with the same value and
/// the same out-of-range answer as Neo4j's `parseLong`-then-`BigDecimal`
/// pair, so the JDK's separate fast parse needs no mirror here. The
/// fallback receives the *trimmed* text, as Neo4j's does
/// (`parseAsLongOrElseNoValue` hands its parser `expressionTrimmed`) —
/// the asymmetry with `float_from_string`'s raw text is the mirror, not
/// an accident.
pub(super) fn integer_from_string(s: &str) -> Option<DecimalInteger> {
    let trimmed = trim_java(s);
    parse_decimal_integer(trimmed).or_else(|| {
        cypher25_number_literal(trimmed).map(|lit| match lit {
            NumberLiteral::Int(i) => DecimalInteger::InRange(i),
            NumberLiteral::Double(d) => DecimalInteger::InRange(float_to_i64(d)),
        })
    })
}

/// `toFloat()`'s string pipeline (ADR-0175): Neo4j's
/// `parseAsDoubleOrElseNoValue` — `Double.parseDouble` first, then the
/// Cypher25-literal fallback whose value widens to DOUBLE. The fallback
/// receives the *raw* string, as Neo4j's does (its parser call passes
/// `expression` untrimmed; the integer pipeline's passes the trimmed
/// text) — the asymmetry is the mirror, not an accident.
pub(super) fn float_from_string(s: &str) -> Option<f64> {
    parse_double_java(s).or_else(|| {
        cypher25_number_literal(s).map(|lit| match lit {
            NumberLiteral::Int(i) => i as f64,
            NumberLiteral::Double(d) => d,
        })
    })
}

/// Java `String.trim()`: strip leading/trailing characters ≤ U+0020.
pub(super) fn trim_java(s: &str) -> &str {
    s.trim_matches(|c: char| c <= '\u{0020}')
}

/// The sign a number literal leads with.
#[derive(Debug, PartialEq, Eq, Copy, Clone)]
enum Sign {
    Positive,
    Negative,
}

impl Sign {
    fn is_negative(self) -> bool {
        self == Sign::Negative
    }
}

/// The one-sign rule every string→number parser in this module shares:
/// exactly one optional sign leads the number, and a body that is empty or
/// begins with another sign is not a number. The sign is returned typed —
/// `None` when no sign was stripped — so a grammar that takes no `+` (the
/// Cypher25 literal) rejects it at its own call site. Callers trim their
/// own input first; the Cypher25 fallback trims again after the strip,
/// where whitespace or a comment may sit between sign and digits.
fn strip_sign(s: &str) -> Option<(Option<Sign>, &str)> {
    let (sign, body) = match s.strip_prefix('-') {
        Some(rest) => (Some(Sign::Negative), rest),
        None => match s.strip_prefix('+') {
            Some(rest) => (Some(Sign::Positive), rest),
            None => (None, s),
        },
    };
    if body.is_empty() || body.starts_with(['+', '-']) {
        return None;
    }
    Some((sign, body))
}
