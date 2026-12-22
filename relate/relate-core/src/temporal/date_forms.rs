//! The date-part grammar the flexible ladder reads: the one table of
//! spelling rows ([`DATE_FORMS`]) `parse_date_flexible` walks, each row
//! one date spelling — the quarter form, the dashed and compact ISO
//! calendars, the completion spellings, the week forms and the ordinal
//! forms — answering the one chrono-then-civil decode
//! ([`DecodedDate`]'s, ADR-0683): a year inside chrono's range
//! its date, a year outside it the civil fields, one walk serving both
//! representations. The grammar this module states is the date part's
//! alone: the part is the one split's ([`split::split_date_time`]'s),
//! its edges already declined there, and the wall seam
//! ([`wall::parse_wall`]) hands it to the ladder [`parse`] owns.
//! Every year slot reads through the one admission
//! ([`parse::admissible_year`]) — the reference engine's expanded
//! year, a sign plus one to nine digits or an unsigned four, kept at
//! any width by the quarter, year-month and dashed ordinal slots and
//! by the year-alone row a signed digit run falls to
//! (live-verified 2026.10.2) — and the sign-free slots state their
//! own digit-run guards ([`fixed_digit_run`]'s, the one proof).

use chrono::NaiveDate;

use crate::Result;

use super::arith::{civil_epoch_days, civil_from_days, days_in_month, Ymd};
use super::construct::date_from_week;
use super::field::first_month_of_quarter;
use super::field_rules::check_day_of_week_text;
use super::parse::{
    admissible_year, chrono_year_max, chrono_year_min, parse_dashed_calendar, FieldGrammar,
    YearRule,
};
use super::weekday_from_i;

/// Whether `(year, month, day)` names a proleptic-Gregorian calendar date
/// for any `i64` year — the check chrono cannot make outside its own range.
/// The far-year calendar check both civil readers state: the dashed
/// decoder's ([`decode_strict_date`]'s) and the flexible ladder's
/// ([`date_forms::civil_date_flexible`]'s).
pub(crate) fn is_civil_date(year: i64, month: u32, day: u32) -> bool {
    days_in_month(year, month).is_some_and(|length| (1..=length).contains(&day))
}

/// The date part a strict dashed read decodes to — the date analogue of
/// [`Wall`]: chrono's representation for a year inside its range, the
/// civil fields for one outside it (ADR-0683's chrono-then-civil
/// ladder, the date half of it). One decoder answers the range and
/// calendar checks for both of its consumers — [`parse_date_str`] and
/// the flexible ladder's widened rows ([`date_forms`]'s, which yield
/// this same decode so one walk serves both representations) — and
/// [`parse_date_str`] dispatches on the variant, [`civil_wall`] claims
/// only the civil arm — so the split is stated once.
pub(super) enum DecodedDate {
    Chrono(NaiveDate),
    Civil { year: i64, month: u32, day: u32 },
}

/// The year inside chrono's `NaiveDate` range as the `i32` that range
/// proves it fits — `None` outside it, the civil side of the
/// chrono-then-civil decode (ADR-0683). The one statement of the
/// chrono/civil representation split and its one narrowing, consulted
/// by the dashed decoder ([`decode_strict_date`]'s) and the flexible
/// ladder's decode helpers (`date_forms`') alike.
pub(super) fn chrono_year(year: i64) -> Option<i32> {
    (i64::from(chrono_year_min())..=i64::from(chrono_year_max()))
        .contains(&year)
        .then(|| i32::try_from(year).expect("the range check admits only i32 years"))
}

/// The ISO quarter date forms — `±YYYYQn`, `±YYYY-Qn`, `±YYYY-Qn-d`
/// and `±YYYY-Qn-dd` (the day of the quarter, one or two digits) and the
/// compact `±YYYYQndd`, a built date (the fall-through family's
/// contract, like the week rows beside it). The year slot reads through
/// the one admission ([`admissible_year`]): the sign is ISO 8601's
/// expanded year, kept at any width (live-verified 2026.10.2:
/// `date('+123Q2')` answers 0123-04-01, `date('-123Q2')` -0123-04-01,
/// `date('-2024Q1')` -2024-01-01, `date('+10000Q1')` +10000-01-01 and
/// `date('-10000Q4')` -10000-10-01 there), where an unsigned year is
/// exactly its four digits; `Q` is uppercase and the quarter one digit
/// 1-4 — lowercase `q`, a two-digit quarter and a short unsigned year
/// are rejections, never quarter spellings. The day of the quarter runs
/// 1 to the quarter's length (live-verified 2026.11.0:
/// `date('2024-Q1-91')` answers 2024-03-31, `2024-Q1-92` and `2023-Q1-91`
/// are rejections, `2024-Q1-00` too; `2024Q145` answers 2024-02-14 and
/// `2024-Q101` is a rejection — the day follows a dash or, with no dash
/// before the `Q`, two digits). The month is [`first_month_of_quarter`],
/// the field module's one derivation of the quarter→month relation.
fn quarter_date(t: &str, year_rule: YearRule) -> Option<DecodedDate> {
    let (year, month, day) = quarter_fields(t, year_rule)?;
    decoded_calendar(year, month, day)
}

/// The quarter spelling's fields — the year slot through the one
/// admission (a dash after it is the dashed spelling), the quarter its
/// one digit 1-4, the optional day of the quarter walked month by month
/// through [`days_in_month`] into the civil month and day — the row's
/// own read, dispatched through the one decode ([`decoded_calendar`]'s).
fn quarter_fields(t: &str, year_rule: YearRule) -> Option<(i64, u32, u32)> {
    let (year_part, rest) = t.split_once('Q')?;
    let (year_part, dashed) = match year_part.strip_suffix('-') {
        Some(stripped) => (stripped, true),
        None => (year_part, false),
    };
    let year = admissible_year(year_part, year_rule)?;
    let (quarter_digit, tail) = rest.split_at_checked(1)?;
    let quarter = match quarter_digit.as_bytes() {
        [digit @ b'1'..=b'4'] => u32::from(digit - b'0'),
        _ => return None,
    };
    let first_month =
        first_month_of_quarter(quarter).expect("the digit pattern bounds the quarter to 1..=4");
    let mut day_of_quarter = match (tail, tail.strip_prefix('-')) {
        ("", _) => 1,
        (_, Some(day)) if (1..=2).contains(&day.len()) => digits_value(day)?,
        (compact, None) if !dashed && compact.len() == 2 => digits_value(compact)?,
        _ => return None,
    };
    for month in first_month..first_month + 3 {
        let length = days_in_month(year, month)?;
        if (1..=length).contains(&day_of_quarter) {
            return Some((year, month, day_of_quarter));
        }
        day_of_quarter = day_of_quarter.checked_sub(length)?;
    }
    None
}

/// An all-ASCII-digit run as the number it names, `None` for an empty
/// run or a sign — the day slots' guard beside [`fixed_digit_run`].
fn digits_value(part: &str) -> Option<u32> {
    (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())).then(|| part.parse().ok())?
}

/// The dashed ISO calendar row of [`DATE_FORMS`]: the one dashed reader
/// ([`parse_dashed_calendar`]) under the lenient field grammar, the
/// year-width rule shared with the civil walk inside the reader —
/// chrono's `%Y` scans one to four unsigned digits, so without the rule
/// the row would read `999-01-01` as year 999, where the reference
/// engine's four-digit year rejects the text. The reader is shared with
/// the walk; the grammar is not — the lenient one is this row's own
/// pinned part grammar (the one-or-two-digit widths `2024-1-1` the
/// reference engine also accepts, the three-digit fields `2024-001-001`
/// declined), where the walk's strict one is its (any digit width).
fn dashed_calendar_date(t: &str) -> Option<NaiveDate> {
    // The ladder row is the literal's: the strict year widths — the
    // stored decode never reaches the flexible ladder (a stored value
    // spells the canonical dashed form the civil walk reads).
    let (year, month, day) = parse_dashed_calendar(t, FieldGrammar::Lenient, YearRule::Strict)?;
    Ymd { year, month, day }.to_chrono()
}

/// The compact ISO calendar row of [`DATE_FORMS`]: `YYYYMMDD`, exactly
/// eight digits read as fixed-width fields ([`fixed_digit_run`]'s, the
/// one proof) — never chrono's `%Y%m%d`, whose one-digit month and day
/// would read the seven-digit `0001012` as 0001-01-2, where it is the
/// compact ordinal row's year and day-of-year (live-verified 2026.11.0:
/// `date('0001012')` answers 0001-01-12).
/// Unsigned alone — the reference engine takes no sign on a compact
/// spelling, a signed digit run reading as the year-alone row's
/// expanded year there (live-verified 2026.10.2: `date('+20240101')`
/// answers +20240101-01-01, never 2024-01-01).
fn compact_calendar_date(t: &str) -> Option<NaiveDate> {
    fixed_digit_run(t, 8)?;
    Ymd {
        year: i64::from(fixed_digit_run(&t[..4], 4)?),
        month: fixed_digit_run(&t[4..6], 2)?,
        day: fixed_digit_run(&t[6..], 2)?,
    }
    .to_chrono()
}

/// The year-month completion row of [`DATE_FORMS`] — `±YYYY-MM`, the
/// month's first day. The year slot reads through the one admission
/// ([`admissible_year`]), the split at the year's own trailing
/// separator, so the expanded year parses at any width
/// (live-verified 2026.10.2: `date('+10000-01')` answers +10000-01-01,
/// `date('-0123-01')` -0123-01-01, `date('-1-01')` -0001-01-01, the far
/// `date('+999999999-01')` +999999999-01-01, and the ten-digit
/// `date('+1234567890-01')` its unparseable text there), where an
/// unsigned year is exactly its four digits. The month slot is its
/// digit run alone — exactly two digits, `2024-1` and `2024-0001`
/// unparseable there and `2024-+1` too, where `u32`'s own parse would
/// admit the `+`; the three-digit `2024-001` is the ordinal row's day
/// slot below, not this row's month.
fn year_month_date(t: &str, year_rule: YearRule) -> Option<DecodedDate> {
    let (year, month) = year_month_fields(t, year_rule)?;
    decoded_calendar(year, month, 1)
}

/// The year-month spelling's fields — the year slot through the one
/// admission, the month slot its two-digit run ([`fixed_digit_run`]'s,
/// the one proof) — the row's own read, dispatched through the one
/// decode ([`decoded_calendar`]'s).
fn year_month_fields(t: &str, year_rule: YearRule) -> Option<(i64, u32)> {
    let (year_part, month_part) = t.rsplit_once('-')?;
    let year = admissible_year(year_part, year_rule)?;
    Some((year, fixed_digit_run(month_part, 2)?))
}

/// The compact year-month completion row of [`DATE_FORMS`] — `YYYYMM`,
/// the month's first day, read through the compact calendar row
/// ([`compact_calendar_date`]'s decode, the canonical form's own).
/// Unsigned alone, the compact spellings' one rule
/// ([`compact_calendar_date`]'s, live-verified 2026.10.2:
/// `date('+202401')` answers +202401-01-01 there, the year-alone
/// row's expanded year, never 2024-01-01).
fn compact_year_month_date(t: &str) -> Option<NaiveDate> {
    fixed_digit_run(t, 6)
        .is_some()
        .then(|| compact_calendar_date(&format!("{t}01")))
        .flatten()
}

/// The year-alone completion row of [`DATE_FORMS`] — `±YYYY`, January
/// the first: the year slot reads through the one admission, so the
/// expanded year parses at any width (live-verified 2026.10.2:
/// `date('+10000')` answers +10000-01-01, `date('-123')` -0123-01-01
/// and the far `date('+999999999')` +999999999-01-01 there, the
/// ten-digit `+1234567890` its unparseable text and the unsigned
/// `10000` still exactly four digits). The ladder's last row: a signed
/// digit run no earlier row claims falls to it, the reference engine's
/// own fall-through — the compact ordinal row takes no sign, so
/// `date('+2016366')` reads here as the year 2016366, never the
/// ordinal day (live-verified 2026.10.2: +2016366-01-01 there, where
/// the dashed `+2016-366` keeps its sign and answers 2016-12-31).
fn year_alone_date(t: &str, year_rule: YearRule) -> Option<DecodedDate> {
    decoded_calendar(admissible_year(t, year_rule)?, 1, 1)
}

/// One date-part spelling: a decline is `Ok(None)`, a rejection `Err`
/// — only the week rows reject (a day of week outside 1..=7) — and a
/// match the one chrono-then-civil decode ([`DecodedDate`]'s). The
/// seam's [`YearRule`] rides every row: the widened rows' year slots
/// read it (the stored decode replaying a year the literal's gate
/// declines), the sign-free rows and the week spellings their own
/// fixed grammars.
type DateRow = fn(&str, YearRule) -> Result<Option<DecodedDate>>;

/// The date-part spellings the flexible ladder accepts, in try order:
/// the quarter form, the dashed and compact ISO calendars, the
/// year-month and compact year-month completions, the week (dashed and
/// both compact shapes) and ordinal (dashed and compact) forms, and the
/// year-alone completion last — the reference engine's own fall-through
/// order (live-verified 2026.10.2), a signed digit run the ordinal rows
/// never claim landing on the year-alone row's expanded year. One entry
/// per spelling — adding one is a row, not a branch in the chain; every
/// row reads the written spelling alone, the year slots through the one
/// admission and the sign-free slots their own digit-run guards.
const DATE_FORMS: &[DateRow] = &[
    |t, rule| Ok(quarter_date(t, rule)),
    |t, _| Ok(dashed_calendar_date(t).map(DecodedDate::Chrono)),
    |t, _| Ok(compact_calendar_date(t).map(DecodedDate::Chrono)),
    |t, rule| Ok(year_month_date(t, rule)),
    |t, _| Ok(compact_year_month_date(t).map(DecodedDate::Chrono)),
    |s, _| dashed_week_date(s).map(|date| date.map(DecodedDate::Chrono)),
    |s, _| compact_week_alone_date(s).map(|date| date.map(DecodedDate::Chrono)),
    |s, _| compact_week_date(s).map(|date| date.map(DecodedDate::Chrono)),
    |t, rule| Ok(ordinal_date(t, rule)),
    |t, _| Ok(compact_ordinal_date(t)),
    |t, rule| Ok(year_alone_date(t, rule)),
];

/// The flexible ladder's entry: the one walk over [`DATE_FORMS`] the
/// date decode owns — the strict dashed read first
/// ([`parse::decode_strict_date`]'s, chrono-then-civil), this ladder
/// the fall-through for every other spelling, its rows answering the
/// same decode ([`DecodedDate`]'s) so one walk serves the date and the
/// wall consumers alike. Every row reads the written spelling alone —
/// the year slots through the one admission ([`admissible_year`]),
/// the sign-free slots their own digit-run guards. The part this
/// ladder sees is the one split's ([`split::split_date_time`]'s) date
/// part; the whole-literal entry has no whitespace
/// ([`parse::parse_iso`]'s rule rejected it). The seam's [`YearRule`] threads through to the widened rows.
pub(super) fn parse_date_flexible(s: &str, year_rule: YearRule) -> Result<Option<DecodedDate>> {
    for form in DATE_FORMS {
        if let Some(date) = form(s, year_rule)? {
            return Ok(Some(date));
        }
    }
    Ok(None)
}

/// The one fixed-width digit-run proof — exactly `width` ASCII digits,
/// read as the number they name: the month and day slots and the
/// compact rows' whole-text guards consult it instead of each spelling
/// its own inline len-and-digit test. A `+`-prefixed or short run
/// declines, where `u32`'s own parse would admit the sign.
fn fixed_digit_run(part: &str, width: usize) -> Option<u32> {
    (part.len() == width && part.bytes().all(|b| b.is_ascii_digit()))
        .then(|| part.parse().ok())
        .flatten()
}

/// The one chrono-then-civil decode (ADR-0683) the widened rows share:
/// the year's range picks the representation — [`chrono_year`]'s
/// `i32` inside it, chrono's date through the caller's factory; the
/// civil fields outside it, through the caller's derivation (the
/// calendar check [`is_civil_date`]'s, or the ordinal's month/day pair
/// [`civil_month_day`]'s). An impossible date declines — the ladder's
/// own contract, never a typed error.
fn decoded_year(
    year: i64,
    chrono_date: impl FnOnce(i32) -> Option<NaiveDate>,
    civil_fields: impl FnOnce(i64) -> Option<(u32, u32)>,
) -> Option<DecodedDate> {
    if let Some(year) = chrono_year(year) {
        return chrono_date(year).map(DecodedDate::Chrono);
    }
    let (month, day) = civil_fields(year)?;
    Some(DecodedDate::Civil { year, month, day })
}

/// The calendar spelling's decode — the quarter, year-month and
/// year-alone rows': chrono's date inside the range, an impossible
/// calendar a decline (the ladder's own contract), the calendar check
/// ([`is_civil_date`]'s) outside it.
fn decoded_calendar(year: i64, month: u32, day: u32) -> Option<DecodedDate> {
    decoded_year(
        year,
        |year| NaiveDate::from_ymd_opt(year, month, day),
        |year| is_civil_date(year, month, day).then_some((month, day)),
    )
}

/// The strict-seam year field as chrono's `i32`: [`admissible_year`]
/// under [`YearRule::Strict`] bounds the year to nine digits (or four
/// unsigned), so the narrowing is an invariant of the admission, not a
/// second decline.
fn strict_year_i32(field: &str) -> Option<i32> {
    admissible_year(field, YearRule::Strict)
        .map(|year| i32::try_from(year).expect("the strict admission bounds a year to nine digits"))
}

/// The week spellings' shared field read — the tail the week rows of
/// [`DATE_FORMS`] hand here beyond their `W`, under the reference
/// engine's own tail grammar (live-verified 2026.10.1): a week of one
/// or two digits, a day-of-week of exactly one digit, the day absent
/// meaning Monday. Digit runs only — `str`'s own integer parse would
/// admit a leading sign (`2026W+1` as week 1). The week is read before
/// the day, as the reference engine reads it: an invalid week declines
/// to the kind's unparseable text whatever the day, and a day digit
/// outside 1..=7 on a valid week is the reference engine's
/// `DayOfWeek` range rejection ([`check_day_of_week_text`], the map
/// constructors' range check on the text family's class) — never
/// a weekday `weekday_from_i`'s total map would wrap (`2026W010` is no
/// Sunday) and never unparseable text.
fn week_date_from(year: i32, week_part: &str, day_part: Option<&str>) -> Result<Option<NaiveDate>> {
    if !(1..=2).contains(&week_part.len()) || !week_part.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let day = match day_part {
        None => 1,
        Some(d) => match d.as_bytes() {
            [digit @ b'0'..=b'9'] => i64::from(digit - b'0'),
            _ => return Ok(None),
        },
    };
    // The gate above proves a one- or two-digit run, so the read is total.
    let week = week_part
        .parse()
        .expect("a one- or two-digit ASCII run parses as a week");
    // The constructor is total over the weekday (`weekday_from_i`
    // wraps), so it declines exactly on an invalid week — before the
    // day's range is read.
    let Some(date) = date_from_week(year, week, weekday_from_i(day)).ok() else {
        return Ok(None);
    };
    check_day_of_week_text(day)?;
    Ok(Some(date))
}

/// The dashed week row of [`DATE_FORMS`] — `±YYYY-Www[-D]`, the year
/// segment's trailing `-` its own separator. The year part reaches the
/// one admission ([`admissible_year`], the literal seam's strict
/// widths) in the same sign-bearing shape [`parse_dashed_calendar`]'s
/// leftmost segment does — the sign is ISO 8601's expanded year, kept
/// (live-verified 2026.10.1: the reference engine parses `+2024-W01-1`,
/// the short `+999-W01-1` — to 0998-12-31, week one of an ISO year
/// that begins the previous December — `-0001-W01` and `+10000-W01`,
/// and answers its unparseable-text rejection for `10000-W01`,
/// `999-W01` and the ten-digit zero-padded `+0000002024-W01-1`), where
/// unsigned is exactly four digits. The stored decode never reaches
/// the week rows: a stored value spells the canonical dashed calendar
/// form the civil walk reads.
fn dashed_week_date(s: &str) -> Result<Option<NaiveDate>> {
    let Some((year_segment, tail)) = s.split_once('W') else {
        return Ok(None);
    };
    let Some(year) = year_segment.strip_suffix('-').and_then(strict_year_i32) else {
        return Ok(None);
    };
    // The dashed tail carries its own `-` separator between the
    // fields.
    let (week_part, day_part) = match tail.split_once('-') {
        Some((week_part, day_part)) => (week_part, Some(day_part)),
        None => (tail, None),
    };
    week_date_from(year, week_part, day_part)
}

/// The compact week-alone row of [`DATE_FORMS`] — `YYYYWww`, no
/// separator, no day: the tail is the week alone, one or two digits.
/// The year keeps the signed expanded year through the one admission
/// ([`admissible_year`]) — the reference engine's own grammar
/// (live-verified 2026.10.1 and 2026.10.2: `+0999W01` parses there to
/// 0998-12-31, `-0001W01` to -0001-01-04, and the in-range `+2022W01`
/// to 2022-01-03), the same sign the dashed spelling carries.
fn compact_week_alone_date(t: &str) -> Result<Option<NaiveDate>> {
    let Some((year_part, tail)) = t.split_once('W') else {
        return Ok(None);
    };
    let Some(year) = strict_year_i32(year_part) else {
        return Ok(None);
    };
    week_date_from(year, tail, None)
}

/// The compact week-date row of [`DATE_FORMS`] — `YYYYWwwD`, no
/// separator, a day digit present: the tail's width is the shape,
/// exactly three, the week's two then the day's one. This spelling's
/// year is unsigned and exactly four digits, proven before any read:
/// the reference engine rejects a sign on it entirely
/// (live-verified 2026.10.1 and 2026.10.2 — `+2026W011`, `+2015W011`,
/// the far `+10000W011` and the negative `-0001W011` all answer its
/// unparseable-text rejection there), the sign belonging to the
/// week-alone and dashed spellings beside it, never this one — and
/// four digits is the one admission's own unsigned width
/// ([`admissible_year`]'s unsigned branch), stated here as the row's
/// digit guard the way the completion rows state theirs.
fn compact_week_date(t: &str) -> Result<Option<NaiveDate>> {
    let Some((year_part, tail)) = t.split_once('W') else {
        return Ok(None);
    };
    if tail.len() != 3 || year_part.len() != 4 || !year_part.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    // The guard above proves four ASCII digits.
    let year = year_part
        .parse()
        .expect("four ASCII digits parse as a year");
    let (Some(week_part), Some(day_part)) = (tail.get(..2), tail.get(2..)) else {
        return Ok(None);
    };
    week_date_from(year, week_part, Some(day_part))
}

/// The dashed ordinal date row of [`DATE_FORMS`] — `±YYYY-DDD`, the
/// year's day: the year slot reads through the one admission
/// ([`admissible_year`]), the split at the year's own trailing
/// separator, so the expanded year parses at any width
/// (live-verified 2026.10.2: `date('+10000-366')` answers +10000-12-31,
/// `date('-216-366')` -0216-12-31 — a leading-sign year slot the old
/// first-dash split could not reach — `date('+12-366')` 0012-12-31,
/// and the far leap years `date('+300000-366')` +300000-12-31 and
/// `date('+999999996-366')` +999999996-12-31 there), where an unsigned
/// year is exactly its four digits; the day slot is exactly its three
/// digits (`2024-36` and `2024-0366` unparseable there), and the day's
/// own value — day 366 of a non-leap year — the reference engine's
/// invalid-argument rejection, a different class than the format
/// family this row's decline answers.
fn ordinal_date(s: &str, year_rule: YearRule) -> Option<DecodedDate> {
    let (year, day) = ordinal_fields(s, year_rule)?;
    decoded_from_ordinal(year, day)
}

/// The dashed ordinal spelling's fields — the year slot through the one
/// admission, the day slot its three-digit run ([`fixed_digit_run`]'s,
/// the one proof) — the row's own read, dispatched through the one
/// decode ([`decoded_from_ordinal`]'s).
fn ordinal_fields(s: &str, year_rule: YearRule) -> Option<(i64, u32)> {
    let (year_part, day_part) = s.rsplit_once('-')?;
    let year = admissible_year(year_part, year_rule)?;
    Some((year, fixed_digit_run(day_part, 3)?))
}

/// The compact ordinal date row of [`DATE_FORMS`] — `YYYYDDD`, the
/// year's day, its year and day slots read straight off the
/// seven-digit run ([`decoded_from_ordinal`]'s decode). Unsigned
/// alone: the reference engine takes no sign on this spelling — a
/// signed run is the year-alone row's expanded year there, never an
/// ordinal day (live-verified 2026.10.2: `date('+2016366')` answers
/// +2016366-01-01 and `date('-2016366')` -2016366-01-01 there, where
/// the dashed `+2016-366` keeps its sign and answers 2016-12-31).
fn compact_ordinal_date(s: &str) -> Option<DecodedDate> {
    fixed_digit_run(s, 7)?;
    let year = admissible_year(&s[..4], YearRule::Strict)?;
    decoded_from_ordinal(year, fixed_digit_run(&s[4..], 3)?)
}

/// The ordinal spelling's decode — chrono's from-year-day inside the
/// range (an impossible day-of-year a decline, the ladder's own
/// contract), the ordinal's civil month/day pair
/// ([`civil_month_day`]'s) outside it.
fn decoded_from_ordinal(year: i64, ordinal: u32) -> Option<DecodedDate> {
    decoded_year(
        year,
        |year| NaiveDate::from_yo_opt(year, ordinal),
        |year| civil_month_day(year, ordinal),
    )
}

/// The month and day a year's ordinal day names on the civil calendar —
/// the one days-from-civil pair ([`civil_epoch_days`]'s forward,
/// [`civil_from_days`]'s inverse) carrying the ordinal, its year
/// equality the validity check: an ordinal past the year's last day
/// lands on the next year, day 366 of a non-leap far year the shape
/// that declines.
fn civil_month_day(year: i64, ordinal: u32) -> Option<(u32, u32)> {
    let days = civil_epoch_days(year, 1, 1) + i128::from(ordinal) - 1;
    let (ordinal_year, month, day) = civil_from_days(days);
    (ordinal_year == year).then_some((month, day))
}
