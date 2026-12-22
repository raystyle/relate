//! The literal-splitting seams of the temporal grammar: the bracket split,
//! the offset splits and the date-time split — each cuts a literal's text
//! into the parts the decode seams read, deciding nothing about their
//! grammar.

use crate::Result;

use super::decimal_comma_as_dot;
use super::rejection::unparseable_temporal_text;
use super::zone::{parse_offset, ZONE_DESIGNATOR_SPELLINGS};
use super::TemporalKind;

/// Whether a `-` split is a compact time's offset rather than part of its
/// fraction: the body is a digits-and-separator run under
/// [`decimal_comma_as_dot`], and the tail is a non-empty offset by the one
/// grammar [`zone::parse_offset`] owns — so the offset spelling set has
/// exactly one owner, in prose as well as in code.
fn compact_time_offset(body: &str, off: &str) -> bool {
    // The offset half reads the one grammar `zone::parse_offset` owns —
    // a second offset spelling here could disagree with the parser that
    // consumes the split (an empty tail is not an offset: the grammar
    // reads it as zero, this predicate must not).
    decimal_comma_as_dot(body)
        .chars()
        .all(|c| c.is_ascii_digit() || c == '.')
        && !off.is_empty()
        && parse_offset(off).is_ok()
}

/// A zoned literal split at its bracket: the core before it and the
/// bracket's content when one is present — the one split the datetime
/// and time literals share, beside the offset splits. The reference
/// engine matches the whole text, so a bracket the text does not close
/// exactly once at its end (`[UTC`, `[UTC]]`, `[UTC]x`, `[[UTC]`) is the
/// kind's unparseable-text rejection.
pub(super) fn split_bracket(s: &str, kind: TemporalKind) -> Result<(&str, Option<&str>)> {
    let Some((core, rest)) = s.split_once('[') else {
        return Ok((s, None));
    };
    rest.strip_suffix(']')
        .filter(|zone| !zone.contains(['[', ']']))
        .map(|zone| (core, Some(zone)))
        .ok_or_else(|| unparseable_temporal_text(kind))
}

/// The date-time separator's accepted spellings: ISO 8601's `T` and the
/// lowercase twin the reference engine accepts beside it
/// (`localdatetime('2024-02-29t10:15')` answers `2024-02-29T10:15`
/// there, either case in either position) — one table for every reader
/// of the separator fact: the one body split ([`split_date_time`]) and
/// the offset split's `-`-arm shape test ([`split_offset`]). Not the
/// time kinds' leading designator vocabulary
/// ([`TemporalKind::designator_spellings`]): that prefix position is
/// its own rule, and the reference engine accepts a lowercase `t` there
/// for `time` only. No date spelling carries either letter, so the
/// splits and the shape test need no other guard.
const DATE_TIME_SEPARATORS: [char; 2] = ['T', 't'];

/// The one date-time split of a datetime body: the date part and the
/// time text around the first separator spelling
/// ([`DATE_TIME_SEPARATORS`]). The time text is empty when the body
/// carries no separator (a date-only body) and when the separator is
/// bare (`2024-02-29T`) — the two name the same midnight wall, so one
/// shape carries both. The body carries no whitespace by now
/// ([`parse_iso_typed`]'s rule). Every reader of the parts reads this one
/// split: the zoned seam's date-only guard
/// ([`names_time_part`](super::wall::names_time_part)) and the wall seam
/// — its one clock decode and its date ladder — and the rejection
/// classifier, which the seam hands the same time part; no second split
/// of the body exists.
pub(super) fn split_date_time(body: &str) -> (&str, &str) {
    body.split_once(DATE_TIME_SEPARATORS).unwrap_or((body, ""))
}

/// Split a trailing offset off a temporal literal's body. The zone
/// designator — [`ZONE_DESIGNATOR_SPELLINGS`], the one spelling table
/// the offset grammar and the zone classifier read — and `+` split
/// wherever they are found: neither spelling appears in a date
/// spelling, so its position needs no body-shape test, and the found
/// spelling onward is the offset string handed to the one grammar
/// ([`zone::parse_offset`]), so a tail after the designator (`…Zjunk`)
/// is that grammar's rejection, never a silently dropped suffix. A `-`
/// does — the month's own dash is a `-` a date body legitimately
/// carries — so the `-` arm splits only after a body carrying a
/// date-time separator ([`DATE_TIME_SEPARATORS`]) or `:`, the one shape
/// a legal offset takes in a date-bearing kind (`2024-02` is
/// year-month, not the year `2024` with a `-02` offset). The `time`
/// kind's compact-dash rule — a body with neither separator nor `:` can
/// still be a compact time-of-day whose tail is its offset — is
/// [`split_time_offset`]'s own, on top of this split.
pub(super) fn split_offset(s: &str) -> (&str, Option<&str>) {
    if let Some(i) = s.find(ZONE_DESIGNATOR_SPELLINGS) {
        return (&s[..i], Some(&s[i..]));
    }
    if let Some(i) = s.rfind('+') {
        if i > 0 {
            return (&s[..i], Some(&s[i..]));
        }
    }
    split_dash_offset(s, |body, _| {
        body.contains(DATE_TIME_SEPARATORS) || body.contains(':')
    })
    .unwrap_or((s, None))
}

/// The one trailing-`-` offset arm both splits state: the last `-`
/// splits the text when a digit precedes it (a leading or
/// non-digit-flanked dash is never an offset) and the caller's shape
/// test admits the `(body, tail-after-dash)` pair.
fn split_dash_offset(s: &str, admits: impl Fn(&str, &str) -> bool) -> Option<(&str, Option<&str>)> {
    let i = s.rfind('-')?;
    (i > 0 && s.as_bytes()[i - 1].is_ascii_digit() && admits(&s[..i], &s[i + 1..]))
        .then(|| (&s[..i], Some(&s[i..])))
}

/// A `time` literal's offset split: [`split_offset`]'s grammar plus the
/// compact-dash rule only that kind earns — a `time` body with no
/// date-time separator and no `:` is a compact time-of-day, so a
/// digits-and-separator run before a trailing `-` is the time and the
/// tail its offset ([`compact_time_offset`], the time kind's one
/// spelling of it — its digit-and-dot body test is itself the
/// no-separator/no-`:` test, so the rule is stated once there).
pub(super) fn split_time_offset(s: &str) -> (&str, Option<&str>) {
    split_dash_offset(s, compact_time_offset).unwrap_or_else(|| split_offset(s))
}
