//! The integer-token check that runs on JSON parameter text before it is
//! parsed (ADR-0860).
//!
//! serde_json keeps no source token, so once parsed `100000000000000000000`
//! and `1e20` are the same `f64`. The text is the only place the two differ,
//! so every surface that holds parameter JSON as text checks it here first.

/// The message every surface reports for an integer outside `i64`.
pub const INTEGER_OUT_OF_RANGE: &str = "integer exceeds i64 range";

/// Reject a JSON number written as an integer (no fraction, no exponent)
/// that does not fit `i64`. Strings are skipped; every other number, and
/// malformed text, is left for the JSON parser to judge.
///
/// ```
/// use relate_model::serde_value::check_integer_tokens;
///
/// assert!(check_integer_tokens(b"[18446744073709551616]").is_err());
/// assert!(check_integer_tokens(br#"["18446744073709551616"]"#).is_ok());
/// assert!(check_integer_tokens(b"1e20").is_ok());
/// ```
pub fn check_integer_tokens(text: &[u8]) -> Result<(), &'static str> {
    let mut i = 0;
    while i < text.len() {
        match text[i] {
            b'"' => i = skip_string(text, i + 1),
            b'-' | b'0'..=b'9' => {
                let end = text[i..]
                    .iter()
                    .position(|b| !matches!(b, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'))
                    .map_or(text.len(), |n| i + n);
                if is_out_of_range_integer(&text[i..end]) {
                    return Err(INTEGER_OUT_OF_RANGE);
                }
                i = end;
            }
            _ => i += 1,
        }
    }
    Ok(())
}

/// The index just past the closing quote of the string opening before `from`.
fn skip_string(text: &[u8], from: usize) -> usize {
    let mut i = from;
    while i < text.len() {
        match text[i] {
            b'\\' => i += 2,
            b'"' => return i + 1,
            _ => i += 1,
        }
    }
    text.len()
}

fn is_out_of_range_integer(token: &[u8]) -> bool {
    let digits = token.strip_prefix(b"-").unwrap_or(token);
    !digits.is_empty()
        && digits.iter().all(u8::is_ascii_digit)
        && std::str::from_utf8(token)
            .expect("a digit token is ASCII")
            .parse::<i64>()
            .is_err()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_outside_i64_are_refused_whatever_their_magnitude() {
        for text in [
            "9223372036854775808",
            "18446744073709551616",
            "-9223372036854775809",
            r#"{"a":[1,{"b":99999999999999999999}]}"#,
        ] {
            assert_eq!(
                check_integer_tokens(text.as_bytes()),
                Err(INTEGER_OUT_OF_RANGE)
            );
        }
    }

    #[test]
    fn in_range_integers_floats_and_strings_pass() {
        for text in [
            "9223372036854775807",
            "-9223372036854775808",
            "1e20",
            "100000000000000000000.0",
            "-1.5E+30",
            r#"{"s":"99999999999999999999","e":"a\"99999999999999999999"}"#,
            "not json 1",
        ] {
            assert_eq!(check_integer_tokens(text.as_bytes()), Ok(()), "{text}");
        }
    }
}
