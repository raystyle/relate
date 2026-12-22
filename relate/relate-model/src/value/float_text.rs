//! The engine's one float-text vocabulary (ADR-0743 item 5): the
//! non-finite spelling table with its parse and render directions, and the
//! two renderers — [`float_text`], read by every text form of a float (the
//! `Value` display/literal, the Query API v2 `Float` encoding, EWKT point
//! text, the tagged JSON codec), and [`java_double_text`], read by
//! `toString()` alone (ADR-0759) — so the spellings cannot drift per site.

/// The three non-finite spellings of the Query API `Float` encoding —
/// the centralized fact [`float_text`] writes and
/// [`parse_non_finite_float_text`] reads back. Exactly these three:
/// the typed-wire decoders tighten to them (ADR-0743 item 5).
const NON_FINITE_FLOAT_TEXT: [(&str, f64); 3] = [
    ("NaN", f64::NAN),
    ("Infinity", f64::INFINITY),
    ("-Infinity", f64::NEG_INFINITY),
];

/// The parse direction of the non-finite spellings: the spelled
/// float, or `None` for any other string (finite spellings are a
/// caller's `str::parse`). The one spelling table every typed-wire
/// float decoder consults.
pub fn parse_non_finite_float_text(s: &str) -> Option<f64> {
    NON_FINITE_FLOAT_TEXT
        .iter()
        .find(|(spelling, _)| *spelling == s)
        .map(|(_, value)| *value)
}

/// The render direction of the non-finite spellings: the text of one
/// non-finite float, or `None` for a finite one — total, so no public
/// panic path sits beside the total renderer [`float_text`]. Every
/// non-finite `f64` is one of the table's three (the invariant the
/// WAL writer's coordinate arm relies on at its already-discriminated
/// call site).
pub fn non_finite_float_text_of(f: f64) -> Option<&'static str> {
    NON_FINITE_FLOAT_TEXT
        .iter()
        // `f == NaN` is false for every NaN, so equality alone picks
        // the two infinities; the NaN pair needs the kind comparison.
        .find(|(_, value)| f == *value || (f.is_nan() && value.is_nan()))
        .map(|(spelling, _)| *spelling)
}

/// The engine's one float rendering policy: `NaN`, `Infinity`, `-Infinity`,
/// otherwise Rust's shortest round-tripping decimal with a `.0` appended when
/// `Display` emits no fractional part (so `1.0` never reads as the integer
/// `1`), never scientific notation. Every float text form —
/// `CypherValue::Display`, `wire::json_f64` (ADR-0858), `relate_core::Value`
/// display/literal, the Query API v2 `Float` encoding, EWKT point text, and
/// `.mode cypher` — reads this one function.
pub fn float_text(f: f64) -> String {
    if let Some(spelling) = non_finite_float_text_of(f) {
        return spelling.into();
    }
    let mut rendered = format!("{f}");
    if !rendered.contains('.') {
        rendered.push_str(".0");
    }
    rendered
}

/// The `toString()` float text (ADR-0759): Java's `Double.toString`, the
/// form Neo4j's `toString(float)` returns. A second renderer beside
/// [`float_text`] for one stated reason — that parity contract, which only
/// `toString()` carries; every other text form keeps [`float_text`].
/// Non-finite values take the same three spellings; `10^-3 <= |f| < 10^7`
/// (and `±0.0`) renders [`float_text`]'s plain decimal; everything else
/// renders `d.dddEn` — one digit before the point, at least one after, the
/// sign on the mantissa, no `+` or zero padding on the exponent — with the
/// shortest round-tripping digits, widened to the closest round-tripping
/// two-digit mantissa when the shortest is one digit, as Java does
/// (`f64::from_bits(1)` → `4.9E-324`).
pub fn java_double_text(f: f64) -> String {
    // Java's plain range is `10^-3 <= |f| < 10^7` plus zero, which sits
    // below the range yet renders plain (`0.0`, never `0.0E0`).
    let plain = f == 0.0 || (1e-3..1e7).contains(&f.abs());
    if !f.is_finite() || plain {
        return float_text(f);
    }
    let mut scientific = format!("{f:e}");
    if has_single_digit_mantissa(&scientific) {
        // Java renders at least two digits — the closest two-digit decimal,
        // `{:.1e}`'s correctly rounded text. It is not always the digit plus
        // `.0` (`f64::from_bits(1)`'s shortest is `5e-324`, Java's
        // `4.9E-324`), and it always reads back as `f` (the exhaustive
        // `one_digit_shortest_floats_widen_to_a_round_tripping_pair` test
        // pins that over every such float).
        scientific = format!("{f:.1e}");
    }
    let (mantissa, exponent) =
        split_scientific(&scientific).expect("LowerExp text of a finite f64 carries one 'e'");
    format!("{mantissa}E{exponent}")
}

/// Split Rust's `LowerExp` text (`1.5e-7`) at its `e` into the mantissa
/// and exponent halves — the one splitter of that text; `None` for text
/// carrying no `e`. Total: a caller holding `LowerExp` text of a finite
/// `f64` (which always carries one `e`) states that invariant at its own
/// site.
pub fn split_scientific(text: &str) -> Option<(&str, &str)> {
    text.split_once('e')
}

/// Whether a `LowerExp` text's mantissa is a single digit (`5e-324`, `-1e7`)
/// — the shortest form Java widens to two digits. Text with no exponent
/// has no scientific mantissa to widen.
fn has_single_digit_mantissa(scientific: &str) -> bool {
    split_scientific(scientific).is_some_and(|(mantissa, _)| !mantissa.contains('.'))
}

#[cfg(test)]
mod tests {
    use super::{float_text, has_single_digit_mantissa, java_double_text};

    #[test]
    fn java_double_text_renders_scientific_outside_the_plain_range() {
        for (value, expected) in [
            (1.0e10, "1.0E10"),
            (1.0e-4, "1.0E-4"),
            (12_345_678.5, "1.23456785E7"),
            (-12_345_678.5, "-1.23456785E7"),
            (1.0e7, "1.0E7"),
            (0.000_999_999, "9.99999E-4"),
            (f64::MAX, "1.7976931348623157E308"),
            (f64::MIN_POSITIVE, "2.2250738585072014E-308"),
            (f64::from_bits(1), "4.9E-324"),
            (-f64::from_bits(1), "-4.9E-324"),
            (1.0e23, "1.0E23"),
            (2.5e-5, "2.5E-5"),
        ] {
            assert_eq!(java_double_text(value), expected, "{value:e}");
        }
    }

    #[test]
    fn java_double_text_renders_plain_decimal_inside_the_plain_range() {
        for (value, expected) in [
            (1.0e6, "1000000.0"),
            (0.001, "0.001"),
            (3.25, "3.25"),
            (11.5, "11.5"),
            (1.0, "1.0"),
            (-1.0, "-1.0"),
            (9_999_999.5, "9999999.5"),
            (9_999_999.999_999, "9999999.999999"),
            (0.0, "0.0"),
            (-0.0, "-0.0"),
        ] {
            assert_eq!(java_double_text(value), expected, "{value:e}");
            assert_eq!(java_double_text(value), float_text(value));
        }
    }

    #[test]
    fn java_double_text_keeps_the_non_finite_spellings() {
        for (value, expected) in [
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ] {
            assert_eq!(java_double_text(value), expected);
            assert_eq!(float_text(value), expected);
        }
    }

    /// Every float whose shortest decimal is one digit (`d×10^e`, each one
    /// reachable by parsing that decimal) widens to a two-digit mantissa
    /// that still reads back as the same float — the guarantee
    /// `java_double_text`'s widening relies on.
    #[test]
    fn one_digit_shortest_floats_widen_to_a_round_tripping_pair() {
        let mut checked = 0;
        for exponent in -324..=308 {
            for digit in 1..=9 {
                let value: f64 = format!("{digit}e{exponent}").parse().unwrap();
                if value == 0.0
                    || !value.is_finite()
                    || !has_single_digit_mantissa(&format!("{value:e}"))
                {
                    continue;
                }
                let text = java_double_text(value);
                assert_eq!(text.parse::<f64>().ok(), Some(value), "{text}");
                checked += 1;
            }
        }
        assert!(checked > 5000, "{checked}");
    }

    #[test]
    fn java_double_text_reads_back_as_the_same_float() {
        for value in [
            1.0e10,
            1.0e-4,
            12_345_678.5,
            f64::MAX,
            f64::from_bits(1),
            6.02e23,
        ] {
            let text = java_double_text(value);
            assert_eq!(text.parse::<f64>().ok(), Some(value), "{text}");
        }
    }
}
