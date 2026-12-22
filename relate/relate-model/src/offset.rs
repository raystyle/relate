//! The ±HH:MM offset grammar (the `uuid.rs` precedent: the model owns
//! the spelling and the parse, the persistence codec imports it). The
//! documented `relate_model::serde_value::parse_numeric_offset` path
//! stays alive through a re-export.

use chrono::FixedOffset;

/// Parse exactly six ASCII bytes in signed `±HH:MM` form into a fixed offset.
///
/// The sign, two hour digits, colon, and two minute digits are required. Minutes
/// must be at most 59, and the resulting offset must fit chrono's `FixedOffset`
/// range. Returns `None` for malformed or out-of-range input, including
/// non-ASCII text, without panicking.
///
/// ```
/// use relate_model::serde_value::parse_numeric_offset;
///
/// assert_eq!(parse_numeric_offset("+02:30").unwrap().local_minus_utc(), 9_000);
/// assert_eq!(parse_numeric_offset("-05:45").unwrap().local_minus_utc(), -20_700);
/// assert!(parse_numeric_offset("+00:60").is_none());
/// assert!(parse_numeric_offset("é+02:30").is_none());
/// ```
pub fn parse_numeric_offset(s: &str) -> Option<FixedOffset> {
    let bytes = s.as_bytes();
    if bytes.len() != 6 || !bytes.is_ascii() || bytes[3] != b':' {
        return None;
    }
    let sign: i32 = match bytes[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digit = |b: u8| -> Option<i32> { b.is_ascii_digit().then(|| i32::from(b - b'0')) };
    let h = digit(bytes[1])?
        .checked_mul(10)?
        .checked_add(digit(bytes[2])?)?;
    let m = digit(bytes[4])?
        .checked_mul(10)?
        .checked_add(digit(bytes[5])?)?;
    if m > 59 {
        return None;
    }
    let seconds = h
        .checked_mul(3600)?
        .checked_add(m.checked_mul(60)?)?
        .checked_mul(sign)?;
    FixedOffset::east_opt(seconds)
}

/// Render a minute-aligned fixed offset in the parser's own `±HH:MM`
/// form (`+00:00` for zero) — the writer half of this module's one
/// grammar, the inverse of [`parse_numeric_offset`].
///
/// ```
/// use chrono::FixedOffset;
/// use relate_model::serde_value::format_numeric_offset;
///
/// assert_eq!(format_numeric_offset(&FixedOffset::east_opt(9_000).unwrap()), "+02:30");
/// assert_eq!(format_numeric_offset(&FixedOffset::west_opt(18_000).unwrap()), "-05:00");
/// assert_eq!(format_numeric_offset(&FixedOffset::east_opt(0).unwrap()), "+00:00");
/// ```
pub fn format_numeric_offset(offset: &FixedOffset) -> String {
    let secs = offset.local_minus_utc();
    let sign = if secs < 0 { '-' } else { '+' };
    let abs = secs.unsigned_abs();
    format!("{}{:02}:{:02}", sign, abs / 3600, (abs % 3600) / 60)
}
