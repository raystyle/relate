//! The zone-offset grammar: the zone designator's accepted spellings,
//! the `GMT`/`UTC` prefix rule, the leading-sign rule, the signed
//! numeric offset spellings a zone or a pattern field completes
//! through, the bound they obey, and the canonical spelling of a
//! `GMT`/`UTC`-prefixed zone id (extracted from `zone.rs` with the
//! zone-name vocabulary when the file outgrew one concern).

use crate::{Error, Result};

use super::super::split_leading_sign;

/// The zone designator's accepted spellings: `Z` and the lowercase twin
/// the reference engine accepts beside it (`datetime('2024-02-29T10:15z')`
/// answers `2024-02-29T10:15Z` there, either case in either position).
/// The designator is the zero-offset zone spelling, so the pair belongs
/// to the one offset grammar, and every reader of the fact consults this
/// one table — [`parse_offset`]'s zero row and [`is_zone_designator`]
/// here, the zone classifier (`zone_kind`), the literal's offset split
/// (`split.rs::split_offset`), and the pattern-directed offset reader
/// (`pattern/fields.rs`) — no site re-spells the pair.
pub(in crate::temporal) const ZONE_DESIGNATOR_SPELLINGS: [char; 2] = ['Z', 'z'];

/// Whether a byte is one of the designator's spellings — the table's one
/// byte-level reading, for the readers that walk a text by position (the
/// pattern-directed offset reader). A byte outside ASCII maps to a char
/// the table does not carry, so a non-ASCII byte is never a designator.
pub(in crate::temporal) fn is_zone_designator_byte(b: u8) -> bool {
    ZONE_DESIGNATOR_SPELLINGS.contains(&char::from(b))
}

/// Whether a whole string is exactly the zone designator, either
/// spelling — the table's one whole-string reading, for the sites that
/// hold a complete spelling: the offset grammar's zero row and the
/// zone classifier's UTC row.
pub(in crate::temporal) fn is_zone_designator(s: &str) -> bool {
    matches!(s.as_bytes(), [b] if is_zone_designator_byte(*b))
}

/// The `GMT`/`UTC` prefix and the tail it leaves, or `None` when `z`
/// carries no such prefix. The one prefix rule: the zone classifier,
/// [`parse_offset`] and [`prefixed_zone_id`] all read it, so the accepted
/// prefix set cannot drift. The probe is ASCII-case-insensitive
/// (`Gmt+01:00`, `uTc`), never a hand-enumerated casing table.
pub(in crate::temporal) fn split_zone_prefix(z: &str) -> Option<(&str, &str)> {
    let (prefix, rest) = z.split_at_checked(3)?;
    (prefix.eq_ignore_ascii_case("GMT") || prefix.eq_ignore_ascii_case("UTC"))
        .then_some((prefix, rest))
}

/// The numeric tail of a `GMT`/`UTC` prefixed fixed-offset spelling, or
/// `None` when `z` carries no such prefix — [`split_zone_prefix`]'s
/// tail-only reading, for the callers that classify by the tail's shape.
pub(in crate::temporal) fn strip_zone_prefix(z: &str) -> Option<&str> {
    split_zone_prefix(z).map(|(_, rest)| rest)
}

/// The character grammar of the reference engine's bracketed zone-name
/// field (`[a-zA-Z0-9~._ /+-]`, matched case-insensitively): a bracket
/// carrying any other character fails the literal's whole-text match
/// before the zone name is ever read.
fn is_zone_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '~' | '.' | '_' | ' ' | '/' | '+' | '-')
}

/// Whether a bracket's whole content stays inside the zone-name
/// character grammar ([`is_zone_name_char`]).
pub(in crate::temporal) fn is_zone_name_text(zone: &str) -> bool {
    zone.chars().all(is_zone_name_char)
}

/// The canonical rendering of a signed UTC offset — `±HH:MM`, a nonzero
/// second field spelled out, `+HH:00` at a whole hour: the one rendering
/// the ISO suffix, the pattern formatter's offset fields and the
/// canonical `GMT`/`UTC`-prefixed zone ids all use, so one offset has one
/// spelling.
pub(in crate::temporal) fn format_offset(secs: i32) -> String {
    let sign = if secs >= 0 { '+' } else { '-' };
    let abs = secs.unsigned_abs();
    let h = abs / 3600;
    let m = (abs % 3600) / 60;
    let s = abs % 60;
    if s != 0 {
        format!("{sign}{h:02}:{m:02}:{s:02}")
    } else if m == 0 {
        format!("{sign}{h:02}:00")
    } else {
        format!("{sign}{h:02}:{m:02}")
    }
}

/// The largest UTC offset the offset grammar accepts (`±18:00`), the bound
/// the reference engine enforces on a zone offset. Public so a surface that
/// builds a zoned value from components (the C ABI's params builder,
/// ADR-0502 §4) applies the same bound instead of re-deriving it.
pub const MAX_OFFSET_SECONDS: i64 = 18 * 3600;

/// The one spelling of an invalid offset (`+45`, a non-numeric field, an
/// out-of-range value).
pub(in crate::temporal) fn invalid_offset(s: &str) -> Error {
    Error::argument_error(format!("invalid timezone offset '{s}'"))
}

/// The UTC offset in seconds a zone spelling denotes: `Z`, a signed
/// numeric spelling — an hour run with optional minute and second fields,
/// compact (`-0130`) or colon-separated (`+01:30`) — or a `GMT`/`UTC`
/// prefixed one (`GMT+03:00`, bare `UTC`). The one offset grammar, beside
/// the classifier it shares [`strip_zone_prefix`] with. The grammar
/// carries at most one leading sign — the sign is optional, so a pattern
/// field reading an unsigned digit run takes it as positive — and the
/// digit-or-colon tail check is the typed rejection that answers a second
/// sign character, never a sign silently folded away.
///
/// The sum is checked through `unsigned_abs`: a user-controlled field can
/// saturate the signed total to `i64::MIN`, whose `abs()` panics in debug
/// builds, so the magnitude — never the signed value — is what the bound
/// compares.
pub(in crate::temporal) fn parse_offset(s: &str) -> Result<i32> {
    if is_zone_designator(s) {
        return Ok(0);
    }
    // A `GMT`/`UTC` prefixed fixed offset (`GMT+03:00`, `UTC`) is the same
    // offset as its numeric tail; the prefix is the zone spelling the value
    // renders, not part of the arithmetic. The rule reads the probe's own
    // shape — a bare prefix is offset zero — so a genuinely empty spelling
    // falls through to the digit guard's typed rejection below, never
    // silently reading as UTC.
    let numeric = match strip_zone_prefix(s) {
        Some("") => return Ok(0),
        Some(tail) => tail,
        None => s,
    };
    // One optional sign, through the one leading-sign rule
    // ([`split_leading_sign`]); the digit-or-colon tail check below is the
    // typed rejection that answers a second sign character.
    let (neg, rest) = split_leading_sign(numeric);
    let sign: i64 = if neg { -1 } else { 1 };
    if !rest.chars().all(|c| c.is_ascii_digit() || c == ':') {
        return Err(invalid_offset(s));
    }
    // Fields are user-controlled digit runs; a field that is not a number is
    // a typed rejection, never a silent zero.
    let field = |value: &str| -> Result<i64> { value.parse().map_err(|_| invalid_offset(s)) };
    let (h, m, sec): (i64, i64, i64) = if rest.contains(':') {
        // The split spells the optional minute/second defaulting once:
        // a shorter arm's missing fields are 0, a longer one is the typed
        // rejection — no per-field collect-then-index pair.
        match rest.split(':').collect::<Vec<_>>().as_slice() {
            [h] => (field(h)?, 0, 0),
            [h, m] => (field(h)?, field(m)?, 0),
            [h, m, sec] => (field(h)?, field(m)?, field(sec)?),
            _ => return Err(invalid_offset(s)),
        }
    } else {
        // The digit check above already proved the run is ASCII digits, so
        // the byte-sliced fields below are whole numerals.
        match rest.len() {
            0..=2 => (field(rest)?, 0, 0),
            4 => (field(&rest[..2])?, field(&rest[2..])?, 0),
            6 => (field(&rest[..2])?, field(&rest[2..4])?, field(&rest[4..])?),
            _ => return Err(invalid_offset(s)),
        }
    };
    // The minute and second fields are clock fields: 60 is no minute of an
    // offset (live-verified 2026.11.0: `time('12:00+14:60')` is the typed
    // rejection "Zone offset minutes not in valid range"), never a carry
    // into the hour.
    if m > 59 || sec > 59 {
        return Err(invalid_offset(s));
    }
    let total = sign
        * h.saturating_mul(3600)
            .saturating_add(m.saturating_mul(60))
            .saturating_add(sec);
    if total.unsigned_abs() > MAX_OFFSET_SECONDS as u64 {
        return Err(invalid_offset(s));
    }
    i32::try_from(total).map_err(|_| invalid_offset(s))
}

/// The canonical spelling of a `GMT`/`UTC`-prefixed zone id — the prefix
/// upper-cased, the tail in the one canonical offset rendering the
/// spelling's own parse reads — the reference engine's `ZoneId.ofOffset`
/// form: `utc` is `UTC`, `gmt+3` is `GMT+03:00` (and a zero tail is the
/// bare prefix, `UTC+00:00` is `UTC`). The offset is derived from the
/// spelling, never supplied beside it, so one spelling canonicalizes to
/// one id; a malformed tail — reachable only through the value-entry
/// seam, which has no error channel (the literal, map and decode seams
/// reject it typed) — keeps its spelling verbatim, inert exactly as the
/// classifier leaves it.
pub(in crate::temporal) fn prefixed_zone_id(spelling: &str) -> String {
    match parse_offset(spelling) {
        Ok(offset) => {
            let (prefix, _) =
                split_zone_prefix(spelling).expect("the caller's classification proved the prefix");
            if offset == 0 {
                prefix.to_ascii_uppercase()
            } else {
                format!("{}{}", prefix.to_ascii_uppercase(), format_offset(offset))
            }
        }
        Err(_) => spelling.to_string(),
    }
}
