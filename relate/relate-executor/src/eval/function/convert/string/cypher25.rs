//! The Cypher25 number-literal fallback both pipelines share (ADR-0175):
//! Neo4j parses the string with the Cypher25 parser's `numberLiteral`
//! rule and converts the literal's value. The tokens are ASCII-digit —
//! `Character.digit` never reads here.

use std::borrow::Cow;

use relate_parser::lexer::CommentSkip;

use super::{strip_sign, Sign};

/// A Cypher25 number literal's value (ADR-0175's literal fallback).
#[derive(Debug, PartialEq)]
pub(super) enum NumberLiteral {
    Int(i64),
    Double(f64),
}

/// The Cypher25 lexer's SPACE set (Cypher25Lexer.g4): Unicode `White_Space`
/// plus U+001C–U+001F. This is the "Unicode trim" the literal fallback
/// applies, which is why `toInteger('\u{00A0}7\u{00A0}')` = 7 even though
/// `String.trim` leaves U+00A0 in place.
fn trim_cypher25(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\u{001C}'..='\u{001F}').contains(&c))
}

/// Removes Cypher `//` line and `/* */` block comments from `s`, replacing
/// each with a single space so tokens either side stay separate
/// (`1/*c*/2` is two tokens, not `12`). `None` for an unterminated block
/// comment, which the Cypher lexer rejects and which must not parse. The
/// comment rule itself is spelled once, in the parser's
/// [`relate_parser::lexer::skip_comment`].
fn strip_cypher_comments(s: &str) -> Option<Cow<'_, str>> {
    // The overwhelmingly common case is a literal with no comment marker at
    // all: hand the input back borrowed instead of copying it.
    if !s.contains("//") && !s.contains("/*") {
        return Some(Cow::Borrowed(s));
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut pos = 0;
    while pos < bytes.len() {
        match relate_parser::lexer::skip_comment(bytes, pos) {
            CommentSkip::Skipped(end) => {
                out.push(' ');
                pos = end;
            }
            CommentSkip::NotComment => {
                let ch = s[pos..]
                    .chars()
                    .next()
                    .expect("pos stays on a character boundary");
                out.push(ch);
                pos += ch.len_utf8();
            }
            CommentSkip::Unterminated => return None,
        }
    }
    Some(Cow::Owned(out))
}

/// The shared Cypher25 number-literal fallback (ADR-0175): Neo4j parses the
/// string with the Cypher25 parser's `numberLiteral` rule and converts the
/// literal's value. Unicode whitespace trims; one optional `-` is accepted
/// (`+` is not: `'+0x1F'` is null); lowercase `0x`/`0o` prefix hex/octal
/// integers (uppercase `0X`/`0O` is not: `'0X1F'` is null); decimal integers
/// take underscores (`1_000`); decimal doubles take underscores and one
/// trailing `f`/`F`/`d`/`D` suffix via `Double.parseDouble`
/// (`DecimalDoubleLiteral.stringToDouble`), while an integer token with a
/// trailing letter is not a number (`'2f'`, `'2L'`). Integer literals outside
/// the `i64` range are no value (Neo4j's `Long.decode`/`parseLong` throws).
pub(super) fn cypher25_number_literal(s: &str) -> Option<NumberLiteral> {
    // Neo4j parses the whole string with the Cypher parser, whose lexer
    // skips `//` line and `/* */` block comments, so `'1 // :('` and
    // `'-/* x */ 1'` are number literals.
    let stripped = strip_cypher_comments(s)?;
    let s = trim_cypher25(&stripped);
    // The Cypher25 literal grammar takes no `+` (`'+0x1F'` is null): the
    // shared rule's stripped sign is rejected here, and the sign is decoded
    // in the same match. Whitespace or a comment may sit between the sign
    // and the digits, so the body is trimmed after the strip.
    let (sign, unsigned) = strip_sign(s)?;
    let negative = match sign {
        Some(Sign::Negative) => true,
        Some(Sign::Positive) => return None,
        None => false,
    };
    let body = trim_cypher25(unsigned);
    // UNSIGNED_HEX_INTEGER / UNSIGNED_OCTAL_INTEGER (lowercase prefix only).
    if let Some(hex) = body.strip_prefix("0x") {
        return parse_radix_literal(negative, hex, 16).map(NumberLiteral::Int);
    }
    if let Some(oct) = body.strip_prefix("0o") {
        return parse_radix_literal(negative, oct, 8).map(NumberLiteral::Int);
    }
    cypher25_decimal(negative, body)
}

/// The fallback's decimal forms: a DECIMAL_DOUBLE token (digits `.` digits,
/// `.` digits, or digits exponent — Cypher25Lexer.g4 L59, tolerating a
/// trailing identifier whose value survives only as one `f`/`F`/`d`/`D`
/// suffix) or an UNSIGNED_DECIMAL_INTEGER token (digits with underscores,
/// trailing letters failing the value parse).
fn cypher25_decimal(negative: bool, body: &str) -> Option<NumberLiteral> {
    let bytes = body.as_bytes();
    let len = bytes.len();
    // A run of INTEGER_PARTs: [0-9] ('_'? [0-9])*.
    let run = |mut i: usize| -> usize {
        while i < len {
            if bytes[i].is_ascii_digit() {
                i += 1;
            } else if bytes[i] == b'_' && i + 1 < len && bytes[i + 1].is_ascii_digit() {
                i += 2;
            } else {
                break;
            }
        }
        i
    };
    let int_end = run(0);
    let has_int = int_end > 0;
    let mut i = int_end;
    let mut has_dot = false;
    let mut has_frac = false;
    if i < len && bytes[i] == b'.' {
        has_dot = true;
        i += 1;
        let frac_end = run(i);
        has_frac = frac_end > i;
        i = frac_end;
    }
    let mut has_exp = false;
    if i < len && matches!(bytes[i], b'e' | b'E') {
        let mut j = i + 1;
        if j < len && matches!(bytes[j], b'+' | b'-') {
            j += 1;
        }
        let exp_end = run(j);
        if exp_end > j {
            has_exp = true;
            i = exp_end;
        }
    }
    let suffix = &body[i..];
    let is_double = (has_dot && has_frac) || (has_int && !has_dot && has_exp);
    if is_double {
        // DecimalDoubleLiteral.stringToDouble: with an underscore the text
        // must match the double matcher — which allows no suffix — before the
        // underscores strip; without, Double.parseDouble takes one suffix.
        let d = if body.contains('_') {
            if !suffix.is_empty() {
                return None;
            }
            body.replace('_', "").parse::<f64>().ok()?
        } else {
            let core = suffix
                .strip_prefix(['f', 'F', 'd', 'D'])
                .filter(|rest| rest.is_empty())
                .map_or(body, |_| &body[..i]);
            core.parse::<f64>().ok()?
        };
        return Some(NumberLiteral::Double(if negative { -d } else { d }));
    }
    // UNSIGNED_DECIMAL_INTEGER: StringDecimalInteger.stringToLong — with an
    // underscore the text must be digits with single underscores between
    // digit runs; without, plain parseLong. Either way, i64 range.
    let joined = join_underscored(body, 10)?;
    let signed = if negative {
        format!("-{joined}")
    } else {
        joined
    };
    signed.parse::<i64>().ok().map(NumberLiteral::Int)
}

/// Join a digit string that may carry Cypher25 underscore separators into
/// the plain digit string: every `_`-separated part must be non-empty and
/// all `radix` digits (a text without an underscore is a single part).
/// `None` rejects the literal.
fn join_underscored(digits: &str, radix: u32) -> Option<String> {
    let ok = |t: &str| !t.is_empty() && t.bytes().all(|b| (b as char).is_digit(radix));
    // Validate in place, then strip: one pass over the parts, one build.
    digits.split('_').all(ok).then(|| digits.replace('_', ""))
}

/// A hex/octal literal's value: digits with the Cypher25 underscore rule
/// (`(_?[0-9a-fA-F]+)+` after the prefix — one optional underscore per digit
/// group, a leading one included), judged against the `i64` range like
/// Java's `Long.decode` (overflow is no value).
fn parse_radix_literal(negative: bool, digits: &str, radix: u32) -> Option<i64> {
    let digits = digits.strip_prefix('_').unwrap_or(digits);
    let joined = join_underscored(digits, radix)?;
    // A final typed conversion owns the `i64` bound, the negative side
    // included: `-2^63` parses, one past `i64::MAX` does not.
    let magnitude = i128::from_str_radix(&joined, radix).ok()?;
    i64::try_from(if negative { -magnitude } else { magnitude }).ok()
}
