//! Parsing of temporal values: ISO-8601 forms, CIP-228 patterns, and durations.

use chrono::{Datelike, NaiveDate, NaiveTime};

use crate::{Error, Result, Value};

use super::clock::ClockKind;
use super::constructor_name::constructor_kind;
use super::date_forms::{chrono_year, is_civil_date, parse_date_flexible, DecodedDate};
use super::duration::parse_duration_iso;
use super::duration_pattern::parse_duration_pattern;
use super::pattern::{invalid_value, parse_instant_pattern};
use super::rejection::{checked_clock, unparseable_temporal_text};
use super::split::{split_bracket, split_date_time, split_offset, split_time_offset};
use super::wall::{parse_wall, CivilWall, Wall};
use super::zone::{is_zone_name_text, parse_offset};
use super::{decimal_comma_as_dot, Temporal, TemporalKind};

pub fn parse_iso(kind: &str, s: &str) -> Result<Temporal> {
    // The one kind classification: the constructor vocabulary's own
    // table ([`constructor_kind`] — case-insensitive over the alias
    // spellings, the same classifier every constructor-name reader
    // uses); its `None` is the unknown-kind rejection. The whitespace
    // rule and the arms below read this one classification — no second
    // table over the kind vocabulary exists here.
    let Some(known) = constructor_kind(kind) else {
        return Err(Error::ty(format!("unknown temporal kind {kind}")));
    };
    parse_iso_typed(known, s, Seam::Literal)
}

/// The value-decode entry (the WAL's tagged-JSON value form, the Query
/// API v2 typed-value codec): [`parse_iso`]'s grammar on the codec's
/// already-typed kind, but a decoded zone id is never re-rejected and a
/// decoded year is never re-width-capped — the decode replays what a
/// write seam or a peer engine already accepted, it is not the Cypher
/// literal's acceptance gate (the width cap is the literal's; the
/// stored model's civil fields are `i64`, and an older engine parsed
/// and WAL-persisted years the cap now declines, so the decode seam
/// reads them back under [`YearRule::Replay`]).
pub fn parse_stored_iso(kind: TemporalKind, s: &str) -> Result<Temporal> {
    parse_iso_typed(kind, s, Seam::Stored)
}

fn parse_iso_typed(kind: TemporalKind, s: &str, seam: Seam) -> Result<Temporal> {
    let year_rule = seam.year_rule();
    // The one whitespace rule, in the classified kind's own spelling,
    // read by both seams this funnel serves: the ISO temporal grammar
    // admits no whitespace — surrounding (`date(' 2024-02-29')`), against
    // the designator or the zone cut (`…T 10:15`, `…10:15 Z`), or between
    // fields (`2024- 02-29`, `12: 00`, `+02: 00`) — where the entry trim
    // and chrono's numeric fields silently skipped it. The reference
    // engine rejects each as unparseable text of the kind. The decode
    // seam ([`parse_stored_iso`]) replays canonical forms, which never
    // carry whitespace, so the rule declines nothing a write seam or a
    // peer engine accepted. The guarded body is the text before the zone
    // bracket ([`split_bracket`], which also declines a bracket the text
    // does not close at its end); a bracket's content is a zone id, whose
    // whitespace the zone lookup answers with its own rejection.
    let (body, _) = split_bracket(s, kind)?;
    if body.contains(char::is_whitespace) {
        return Err(unparseable_temporal_text(kind));
    }
    match kind {
        TemporalKind::Date => parse_date_str(s, year_rule),
        TemporalKind::LocalTime => parse_local_time(s),
        TemporalKind::Time => parse_zoned_time(s),
        TemporalKind::LocalDateTime => parse_localdatetime_str(s, year_rule),
        TemporalKind::DateTime => super::zoned::parse_zoned_dt(s, seam),
        TemporalKind::Duration => parse_duration_iso(s),
    }
}

/// The time kinds' one funnel: the decode, the kind's own
/// unparseable-text rejection, and the one classify→error step
/// ([`checked_clock`] — the leap second first, then the
/// seconds-fraction budget) — the one owner both time-kind parses
/// call, so neither policy can drift between them. The text a time
/// kind's parse hands the step is already the time part (a time-of-day
/// body carries no separator), so no split precedes the check. The
/// datetime kinds never pass through here: their bodies hand the
/// decoded clock to the wall seam ([`parse_wall`]), where the same
/// step answers for them.
fn time_component(kind: TemporalKind, text: &str) -> Result<NaiveTime> {
    let time = decode_time_of_day(text).ok_or_else(|| unparseable_temporal_text(kind))?;
    checked_clock(kind, time, text)
}

/// The ISO 8601 `T` designator a time-kind literal may carry, stripped
/// at the kind's own parser before the offset split and the time-of-day
/// ladder read the text. The accepted spellings are the kind's own row
/// ([`TemporalKind::designator_spellings`]), so the parser names its
/// kind once and the charset cannot drift from it. One strip per kind,
/// so neither the split nor the ladder re-reads the designator, and a
/// datetime body's `T`-split time part (never prefixed) is untouched.
fn strip_time_designator(s: &str, kind: TemporalKind) -> &str {
    s.strip_prefix(kind.designator_spellings()).unwrap_or(s)
}

/// The whole-text match's zone-name half: a bracket outside the
/// zone-name character grammar (a colon, as in `[+02:00]`) is the
/// kind's unparseable-text rejection before the zone is ever read — the
/// one gate the datetime and time literals share.
pub(super) fn ensure_zone_name_text(zone: &str, kind: TemporalKind) -> Result<()> {
    if is_zone_name_text(zone) {
        Ok(())
    } else {
        Err(unparseable_temporal_text(kind))
    }
}

/// A `time` literal: the bracketed-zone rejection and the offset split
/// are the kind's whole grammar — a literal carrying no offset marker
/// reads as the offset-zero wall clock. A `time` literal has no date, so
/// a bracketed zone name is not assignable to it; the reference engine
/// rejects the literal rather than dropping the zone.
fn parse_zoned_time(s: &str) -> Result<Temporal> {
    if let Some(bracket) = split_bracket(s, TemporalKind::Time)?.1 {
        // A bracket outside the zone-name grammar (`[+02:00]`) is the
        // unparseable `time` text, not the named-zone refusal.
        ensure_zone_name_text(bracket, TemporalKind::Time)?;
        return Err(Error::argument_error(
            "Using a named time zone is not valid for a time without a date.",
        ));
    }
    let (body, off) = split_time_offset(strip_time_designator(s, TemporalKind::Time));
    let time = time_component(TemporalKind::Time, body)?;
    let offset = off.map(parse_offset).transpose()?.unwrap_or(0);
    Ok(Temporal::Time { time, offset })
}

/// A `localtime` literal: the time kinds' funnel in the local kind's own
/// spelling. One arm and one parser per time kind: a `localtime` literal
/// never carries an offset, and its own parser says so with the kind's
/// unparseable-text rejection, rather than the kind falling out of a
/// shared guard into the unknown-kind arm.
fn parse_local_time(s: &str) -> Result<Temporal> {
    Ok(Temporal::LocalTime(time_component(
        TemporalKind::LocalTime,
        strip_time_designator(s, TemporalKind::LocalTime),
    )?))
}

pub fn parse_pattern(kind: &str, value: &str, pattern: &str) -> Result<Temporal> {
    if value.is_empty() || pattern.is_empty() {
        return Err(invalid_value("empty temporal value or pattern"));
    }
    if kind == "duration" {
        return parse_duration_pattern(value, pattern);
    }
    let kind = ClockKind::from_name(kind)
        .ok_or_else(|| invalid_value(format!("unknown temporal kind {kind}")))?;
    parse_instant_pattern(kind, value, pattern)
}

/// Chrono's minimum representable year — one bound of the pair
/// [`in_chrono_year_range`] compares against and the far-year
/// named-zone rejection's message names. (A `const` cannot read
/// chrono's bound — `year()` is not const — so the one home is this
/// fn pair, and no reader re-derives the pair from `NaiveDate`.)
pub(super) fn chrono_year_min() -> i32 {
    NaiveDate::MIN.year()
}

/// Chrono's maximum representable year — the pair's other bound.
pub(super) fn chrono_year_max() -> i32 {
    NaiveDate::MAX.year()
}

/// The entry a temporal text is decoded for — the one fact the two
/// entry points ([`parse_iso`], [`parse_stored_iso`]) thread through the
/// funnel, from which every per-seam policy derives: the zoned
/// literal's bracket zone-tail rule (the Cypher string constructor
/// rejects a bracketed `GMT`/`UTC` prefix carrying an offset tail, the
/// reference engine's region-id grammar for the bracket position; the
/// stored-value decode admits it — a value the engine has stored must
/// always read back) and the year admission ([`YearRule`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Seam {
    /// The Cypher literal: the reference engine's widths and region ids.
    Literal,
    /// The stored-value decode: replays what a write seam accepted.
    Stored,
}

impl Seam {
    /// The year admission this entry applies.
    pub(super) fn year_rule(self) -> YearRule {
        match self {
            Seam::Literal => YearRule::Strict,
            Seam::Stored => YearRule::Replay,
        }
    }
}

/// The seam a year field is admitted for — the one policy dimension
/// the year admission carries, derived from the entry's [`Seam`]. The literal seam applies the
/// reference engine's widths ([`YearRule::Strict`]); the stored-decode
/// seam replays any year a write seam or a peer engine already
/// accepted ([`YearRule::Replay`]) — the widths are the literal's gate,
/// not the stored model's bound.
#[derive(Clone, Copy)]
pub(super) enum YearRule {
    /// The reference engine's year-field widths: a signed year is the
    /// sign plus one to nine digits, an unsigned one exactly four.
    Strict,
    /// Any well-formed year the stored model can hold: the sign and
    /// digit grammar ([`admissible_year`]'s parse) still applies, the
    /// widths do not — an older engine could have parsed and persisted
    /// any year the digits named.
    Replay,
}

/// The one year-field admission — width and value together, so a field
/// that passes one test never waits on another for its decline:
/// signed is ISO 8601's expanded spelling — the sign is the marker,
/// one to nine digits behind it, leading zeros included
/// (`+999-01-01`, `-500-01-01`, `+0010000-01-01` is +10000) — and
/// unsigned is exactly four digits, the reference engine's own year
/// rule (its manual's years 0000..=9999 carry four digits, so
/// `999-01-01` is as unparseable there as `10000-01-01` is). The
/// nine-digit cap is the reference engine's year-field bound too
/// (live-verified 2026.10.1: `+999999999-01-01` parses there, while
/// `+1000000000-01-01` and the zero-padded `+0999999999-01-01` — ten
/// digits for an in-range value — are unparseable text, so the cap
/// counts digits, not value), and it is what keeps the far-year civil
/// body inside ±999999999. The decimal parse inside the admission owns
/// the sign-and-digits grammar — at most one leading sign, digits
/// after (`++2024-01-01`, `-+2024-01-01` and `+abc-01-01` are not
/// years) — so a width-passing field that names no number declines
/// here. The one rule every year reader states — inside
/// [`parse_dashed_calendar`] for both of its grammars, inside the two
/// week rows that keep their sign ([`dashed_week_date`],
/// [`compact_week_alone_date`]), and inside the flexible ladder's
/// quarter, year-month, ordinal and year-alone rows
/// ([`date_forms`]'s field readers); the seam's
/// [`YearRule`] widens or keeps the widths.
pub(super) fn admissible_year(field: &str, rule: YearRule) -> Option<i64> {
    // The sign is one byte, so one to nine digits behind it is a field
    // of two to ten; an unsigned year is exactly its four digits.
    // Everything else — the sign grammar, the digits, the value — is
    // the parse's, reading the field whole. The replay seam keeps the
    // parse and drops the widths.
    let width = if field.starts_with(['+', '-']) {
        matches!(rule, YearRule::Replay) || (2..=10).contains(&field.len())
    } else {
        matches!(rule, YearRule::Replay) || field.len() == 4
    };
    width.then(|| field.parse().ok()).flatten()
}

/// The field grammar a dashed calendar spelling reads under — the two
/// policies its two readers genuinely differ on, and only those: each
/// month and day field's digit width.
/// Both grammars read digit runs — a `+`-prefixed field is a month or a
/// day in neither (`2024-+1-01` declines under both, as it does in the
/// reference engine; `u32`'s own from_str would admit one, so the
/// strict arm spells its digit test instead of inheriting it).
/// `Strict` is the civil walk's whole-segment run (any digit
/// width — `2024-001-001` and `2024-012-01` are values);
/// `Lenient` is chrono's numeric field (one or two digits, nothing
/// after — `2024-1-1` parses and `2024-001-001` does not).
#[derive(Clone, Copy)]
pub(super) enum FieldGrammar {
    Strict,
    Lenient,
}

/// One month or day field of a dashed calendar spelling, read under the
/// caller's [`FieldGrammar`] — the one field parse; the grammar is the
/// only difference between the readers, and the digit set is not a
/// difference: both arms read ASCII digits only.
fn dashed_field(segment: &str, grammar: FieldGrammar) -> Option<u32> {
    let width_admitted = match grammar {
        // The civil walk's whole-segment read: a digit run of any
        // width, the parse itself only the overflow check.
        FieldGrammar::Strict => true,
        // Chrono's numeric field: one or two digits, the segment
        // consumed whole.
        FieldGrammar::Lenient => matches!(segment.len(), 1 | 2),
    };
    (width_admitted && segment.bytes().all(|b| b.is_ascii_digit()))
        .then(|| segment.parse().ok())
        .flatten()
}

/// The dashed calendar spelling's one reader — the skeleton the civil
/// walk and the dashed calendar row of [`DATE_FORMS`] share, their one
/// difference named as the grammar argument. The fields read
/// right-to-left, the year last: the year admission
/// ([`admissible_year`]) owns the whole year field — its width and its
/// sign-and-digits grammar (at most one leading sign, digits after —
/// `++2024-01-01` and `-+2024-01-01` are not years) — the three-part
/// split owns the field count (a fourth dash field joins the year
/// part, which then cannot parse — `2024-01-01-05` has no slot), the
/// same three-field rule [`parse_duration_date`] carries, and the year
/// part is the split's leftmost segment, leading sign included — the
/// expanded spelling `-999-01-01`'s year part is `-999`. An unsigned
/// year is exactly four digits and a signed one at most nine digits
/// behind its sign — [`admissible_year`]'s widths under the literal
/// seam's [`YearRule::Strict`], stated once for both grammars: a year
/// past 9999 is ISO 8601's expanded form, which carries its sign
/// (`+10000-01-01`, never `+1000000000-01-01`), and a year under four
/// digits is no four-digit year at all. The part this reader sees is
/// the one split's ([`split_date_time`]'s) date part; the whole-literal
/// entry has no whitespace ([`parse_iso`]'s rule rejected it).
pub(super) fn parse_dashed_calendar(
    s: &str,
    grammar: FieldGrammar,
    year_rule: YearRule,
) -> Option<(i64, u32, u32)> {
    let mut parts = s.rsplitn(3, '-');
    let day = dashed_field(parts.next()?, grammar)?;
    let month = dashed_field(parts.next()?, grammar)?;
    let year = admissible_year(parts.next()?, year_rule)?;
    Some((year, month, day))
}

fn parse_date_str(s: &str, year_rule: YearRule) -> Result<Temporal> {
    // The one date decoder's split, dispatched: chrono's representation
    // inside the range, the civil fields outside it; a decline hands the
    // literal to the flexible ladder, whose own rows answer this same
    // decode ([`DecodedDate`]'s, the widened spellings' years included).
    let decoded = match decode_strict_date(s, year_rule)? {
        Some(decoded) => decoded,
        None => parse_date_flexible(s, year_rule)?
            .ok_or_else(|| unparseable_temporal_text(TemporalKind::Date))?,
    };
    match decoded {
        DecodedDate::Chrono(date) => Ok(Temporal::Date(date)),
        DecodedDate::Civil { year, month, day } => Ok(Temporal::CivilDate { year, month, day }),
    }
}

/// Decode a dashed calendar date under the strict grammar into the one
/// representation its year picks, the calendar checked on both sides of
/// the range: inside it [`NaiveDate::from_ymd_opt`] is the calendar,
/// and outside it [`is_civil_date`] is (the check chrono cannot make
/// for an `i64` year) — each refusal the one typed `invalid date`
/// rejection naming the text. `Ok(None)` is the declined read (no
/// dashed spelling), which each consumer answers its own way: the
/// flexible ladder, or the civil fallback's decline. The caller's
/// [`YearRule`] is the seam's: the literal keeps the reference's
/// widths, the stored decode replays any persisted year.
pub(super) fn decode_strict_date(s: &str, year_rule: YearRule) -> Result<Option<DecodedDate>> {
    let Some((year, month, day)) = parse_dashed_calendar(s, FieldGrammar::Strict, year_rule) else {
        return Ok(None);
    };
    if let Some(year) = chrono_year(year) {
        let date = NaiveDate::from_ymd_opt(year, month, day)
            .ok_or_else(|| Error::ty(format!("invalid date '{s}'")))?;
        return Ok(Some(DecodedDate::Chrono(date)));
    }
    if !is_civil_date(year, month, day) {
        return Err(Error::ty(format!("invalid date '{s}'")));
    }
    Ok(Some(DecodedDate::Civil { year, month, day }))
}

/// `date(s)` for the exact padded-ISO calendar form `YYYY-MM-DD` —
/// ASCII digits in the year, month and day slots, dashes in the fixed
/// separators — as [`parse_date_str`] builds it, without the
/// split-and-parse walk. `None` for any other shape or for an impossible
/// calendar date: the caller then constructs through the general policy
/// (and reports its typed error). The per-row scan path reads stored
/// padded-ISO birthdays this way; the mirrored reading is pinned by a
/// differential test against `parse_date_str`.
pub fn padded_iso_date_value(s: &str) -> Option<Value> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let digits = |slot: &[u8]| slot.iter().all(u8::is_ascii_digit);
    if !(digits(&b[..4]) && digits(&b[5..7]) && digits(&b[8..])) {
        return None;
    }
    let year: i32 = s[..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..].parse().ok()?;
    NaiveDate::from_ymd_opt(year, month, day).map(|d| Value::temporal(Temporal::Date(d)))
}

fn parse_localdatetime_str(s: &str, year_rule: YearRule) -> Result<Temporal> {
    let (body, off) = split_offset(s);
    // A local datetime carries no offset and no zone: when the shared
    // split finds an offset marker, the whole literal is refused — the
    // reference engine rejects the text, it never reads the wall clock
    // out of it and silently drops the zone. A bracketed zone without an
    // offset marker reaches the body parse below and fails there under
    // the same rejection.
    if off.is_some() {
        return Err(unparseable_temporal_text(TemporalKind::LocalDateTime));
    }
    // The seam words every rejection on the local kind: the unparseable
    // decline its own text, the classified rejections their messages —
    // the leap second the reference engine's component text, the
    // over-wide seconds fraction the fraction family's per-type text.
    let (date_s, time_s) = split_date_time(body);
    match parse_wall(TemporalKind::LocalDateTime, date_s, time_s, year_rule)? {
        Wall::Chrono(dt) => Ok(Temporal::LocalDateTime(dt)),
        Wall::Civil(CivilWall {
            year,
            month,
            day,
            time,
        }) => Ok(Temporal::CivilDateTime {
            year,
            month,
            day,
            time,
        }),
    }
}

/// The time-of-day ladder's decode, before any policy: the one spelling
/// every time-text reader shares — the time kinds' funnel
/// ([`time_component`]) and the wall clock's decode
/// ([`wall_body_clock`], read once at the wall seam), which hand the
/// decoded clock to the funnels and the wall seam, where the one
/// classify→error step ([`checked_clock`]) answers for every reader.
/// `None` — no ladder row matched — is the unparseable text, which
/// every reader's kind owner words with its own rejection
/// ([`unparseable_temporal_text`]).
pub(super) fn decode_time_of_day(input: &str) -> Option<NaiveTime> {
    compact_time_text(input)
        .as_deref()
        .and_then(parse_time_formats)
}

/// The text the time-of-day ladder parses: the literal with its decimal
/// separator normalized, and a bare digit run completed into its
/// six-digit compact spelling (hour alone, hour and minute). Every other
/// shape — the six-digit form, the colon spellings, junk — parses as
/// written. A digit run of any other length is not a compact form, and a
/// digit run under a fraction is a form only at six digits (`12345.5` is
/// not `12:34:05.5` — the ladder's numeric rows read one-or-two digits):
/// `None`, the unparseable text the kind owner words.
fn compact_time_text(input: &str) -> Option<std::borrow::Cow<'_, str>> {
    let s = decimal_comma_as_dot(input);
    if !s.chars().all(|c| c.is_ascii_digit()) {
        // A fraction form is the ladder's own six-digit run; a shorter
        // one is a near-miss, not a form.
        if let Some((run, frac)) = s.split_once('.') {
            if run.chars().all(|c| c.is_ascii_digit())
                && frac.chars().all(|c| c.is_ascii_digit())
                && run.len() != 6
            {
                return None;
            }
        }
        return Some(s);
    }
    match s.len() {
        1 | 2 => Some(std::borrow::Cow::Owned(format!("{s:0>2}0000"))),
        4 => Some(std::borrow::Cow::Owned(format!("{s}00"))),
        6 => Some(s),
        _ => None,
    }
}

/// The one time-of-day spelling mechanism, shared by the literal and its
/// padded compact form: the format ladder. The `%.f` rows own the
/// optional fraction, so a tail that is not a pure digit run — an offset
/// marker, junk — matches no row. `None` — no row matched; the funnel
/// owns the rejection.
fn parse_time_formats(s: &str) -> Option<NaiveTime> {
    ["%H:%M:%S%.f", "%H:%M", "%H%M%S%.f"]
        .iter()
        .find_map(|fmt| NaiveTime::parse_from_str(s, fmt).ok())
}

pub fn datetime_from_epoch(seconds: i64, nanos: i64) -> Result<Temporal> {
    let utc = chrono::DateTime::from_timestamp(seconds, nanos.clamp(0, 999_999_999) as u32)
        .ok_or_else(super::range_err)?
        .naive_utc();
    Ok(Temporal::DateTime {
        utc,
        offset: 0,
        zone: Some("Z".into()),
    })
}

/// Construct a UTC `Temporal::DateTime` from wide nanoseconds since UNIX epoch.
pub fn datetime_from_epoch_nanos(nanos: i128) -> Result<Temporal> {
    let (secs, sub) = super::split_seconds_checked(nanos)?;
    datetime_from_epoch(secs, i64::from(sub))
}

pub fn datetime_from_epoch_millis(ms: i64) -> Result<Temporal> {
    datetime_from_epoch_nanos(i128::from(ms) * 1_000_000)
}
