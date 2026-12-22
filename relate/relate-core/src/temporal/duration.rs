//! ISO-8601 duration parsing: the numeral form (`P1Y2M3DT4H5M6.7S`,
//! including the calendar/colon spellings) built through the exact
//! component arithmetic of [`super::exact`].

use crate::{Error, Result};

use super::exact::{f64_to_i128_range, saturating_trunc_i64, DurationTiers, ExactAccumulator};
use super::rejection::unparseable_duration_text;
use super::split_leading_sign;
use super::{
    decimal_comma_as_dot, invalid_duration, range_err, seconds_fraction_over_budget, DurationBound,
    DurationField, Temporal, MONTHS_PER_YEAR, NANOS_PER_SECOND,
};

pub(super) fn parse_duration_iso(input: &str) -> Result<Temporal> {
    // The parsed text carries the normalized separator: a `,` fraction is
    // the same spelling as its `.` twin before any grammar reads it. The
    // text is read exactly as written — the grammar's designator scan
    // answers surrounding whitespace with the reference engine's own
    // rejection, never a trim that silently removes it (the
    // literal-entry rule is [`parse_iso`](super::parse)'s; this grammar
    // owns the same answer for every direct caller).
    let s = decimal_comma_as_dot(input);
    // Neo4j's ISO duration pattern is case-insensitive (`P5d`, `p1dt2h`), so
    // the body folds once here: the designator, the time marker and the unit
    // letters are plain upper-case matches below and in the scanner, never a
    // per-letter case pair.
    //
    // One optional sign, through the one leading-sign rule the offset
    // grammar shares ([`split_leading_sign`]): a leading `-` negates, a
    // leading `+` is consumed, and anything else keeps the body as
    // written.
    let (neg, body) = split_leading_sign(&s);
    let folded = body.to_ascii_uppercase();
    let Some(body) = folded.strip_prefix('P') else {
        return Err(unparseable_duration_text());
    };
    // A present-but-empty time half is the dangling `T` of `PT`/`P1YT`, and
    // an entirely empty body (`P`) names no component either. Both used to
    // reach `parse_duration_part` as empty runs — whose guards only fire on a
    // unit letter — and silently produced a zero duration.
    // The ISO grammar is case-insensitive (Neo4j compiles it with
    // CASE_INSENSITIVE), so `PT1h` and `P1dt2h` name the same components as
    // their uppercase spellings.
    let (date, time) = match body.split_once('T') {
        Some((_, "")) => return Err(unparseable_duration_text()),
        Some((date, time)) => (date, Some(time)),
        None => (body, None),
    };
    if date.is_empty() && time.is_none() {
        return Err(unparseable_duration_text());
    }
    let mut tiers = DurationTiers::default();
    let mut components = Vec::new();
    if is_datetime_style_duration(date, time) {
        parse_duration_datetime_style(date, time, &mut tiers)?;
    } else {
        // One flag for the whole spelling: the decimal-only-in-the-last-
        // component rule spans both halves.
        let mut decimal_seen = false;
        parse_duration_part(
            date,
            Part::Date,
            &mut tiers,
            &mut decimal_seen,
            &mut components,
        )?;
        if let Some(t) = time {
            parse_duration_part(
                t,
                Part::Time,
                &mut tiers,
                &mut decimal_seen,
                &mut components,
            )?;
        }
        // A numeral spelling of whole components is the reference's
        // integer path: its own lane checks and overflow sentences.
        if !components
            .iter()
            .any(|c| c.has_fraction && c.field != DurationField::Seconds)
        {
            return integral_lanes(&components, neg);
        }
    }
    let f = tiers.finish()?;
    let f = if neg { f.negated()? } else { f };
    // The stored triple's range contract, shared with every duration
    // producer: Neo4j rejects a duration whose average length in seconds
    // does not fit the stored second count (`P3507324295524M`,
    // `PT2562047788015216H`). The ISO spelling is exact, so it also rejects
    // the `2^63`-second image rounding keeps alive for scaling
    // (`PT9223372036854775808S`).
    f.to_temporal_exact()
}

/// Which half of the ISO spelling a component run belongs to — the tier
/// vocabulary [`parse_duration_part`] matches on.
#[derive(Clone, Copy)]
enum Part {
    Date,
    Time,
}

/// One scanned duration component: the numeral's sign-applied whole part, its
/// sign-applied `f64` fractional remainder, and the unit letter it qualifies.
/// (The ISO grammar's decimal-only-in-the-last-component rule reads the
/// numeral's spelling, not its value, so `P1.0Y2.5M` is rejected while
/// `P1Y2.5M` is legal; the scanner applies it.)
struct Component {
    whole: i128,
    frac: f64,
    /// The sign-applied numeral as the one `f64` Java's `Double.parseDouble`
    /// reads from its text — the value the hour and minute components sum
    /// through ([`flush_clock_components`]).
    numeral: f64,
    unit: char,
    /// The numeral's fractional spelling, the one fact both the
    /// decimal-mark rule and the seconds precision budget read: `None`
    /// when it carries no decimal mark, else the mark's digit count
    /// (`"1.5"` → `Some(1)`, the mark-only `"1."` → `Some(0)`).
    frac_digits: Option<usize>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
enum ScanState {
    #[default]
    Idle,
    SignMinus,
    Digits {
        negative: bool,
        buf: String,
    },
}

enum ScanStep {
    Continue,
    Emit {
        negative: bool,
        buf: String,
        unit: char,
    },
}

fn is_numeral_char(c: char) -> bool {
    c.is_ascii_digit() || c == '.'
}

impl ScanState {
    fn feed(&mut self, c: char) -> Result<ScanStep> {
        let state = std::mem::take(self);
        match (state, c) {
            (Self::Idle, '-') => {
                *self = Self::SignMinus;
                Ok(ScanStep::Continue)
            }
            (sign @ (Self::Idle | Self::SignMinus), c) if is_numeral_char(c) => {
                *self = Self::Digits {
                    negative: matches!(sign, Self::SignMinus),
                    buf: String::from(c),
                };
                Ok(ScanStep::Continue)
            }
            (Self::Digits { negative, mut buf }, c) if is_numeral_char(c) => {
                buf.push(c);
                *self = Self::Digits { negative, buf };
                Ok(ScanStep::Continue)
            }
            (Self::Digits { negative, buf }, unit) => {
                *self = Self::Idle;
                Ok(ScanStep::Emit {
                    negative,
                    buf,
                    unit,
                })
            }
            (Self::Idle | Self::SignMinus, _) => Err(unparseable_duration_text()),
        }
    }

    fn finish(&mut self) -> Result<()> {
        match std::mem::take(self) {
            Self::Idle => Ok(()),
            Self::SignMinus | Self::Digits { .. } => Err(unparseable_duration_text()),
        }
    }
}

/// The component scanner for one half of an ISO duration. It owns the
/// numeral accumulation, the one-sign-per-numeral rule and the
/// empty/trailing/dangling validation; [`parse_duration_part`] keeps the
/// letter → field match, the accumulator call and the spelling-wide
/// decimal-only-in-the-last-component rule the scanner only reports on.
struct ComponentScanner<'a> {
    chars: std::str::Chars<'a>,
    state: ScanState,
}

impl<'a> ComponentScanner<'a> {
    /// A scanner over one half's run.
    fn new(s: &'a str) -> Self {
        Self {
            chars: s.chars(),
            state: ScanState::Idle,
        }
    }

    /// The next component in the run, or `None` at its end. A repeated
    /// sign and a trailing numeral or dangling sign are typed errors,
    /// never silent zeroes or dropped components; a numeral carrying no
    /// digit is [`split_duration_numeral`]'s own rejection.
    fn next_component(&mut self) -> Result<Option<Component>> {
        for c in self.chars.by_ref() {
            if let ScanStep::Emit {
                negative,
                buf,
                unit,
            } = self.state.feed(c)?
            {
                let (whole, frac, frac_digits) = split_duration_numeral(&buf)?;
                let numeral: f64 = if frac_digits.is_some() {
                    buf.parse().map_err(|_| unparseable_duration_text())?
                } else {
                    whole as f64
                };
                let (whole, frac, numeral) = if negative {
                    (whole.checked_neg().ok_or_else(range_err)?, -frac, -numeral)
                } else {
                    (whole, frac, numeral)
                };
                return Ok(Some(Component {
                    whole,
                    frac,
                    numeral,
                    unit,
                    frac_digits,
                }));
            }
        }
        self.state.finish()?;
        Ok(None)
    }
}

/// Parse one half's component run. `decimal_seen` is the run-spanning flag:
/// the ISO grammar allows a decimal numeral only in the duration's final
/// component (`P1.5Y1M` is not a duration; `PT1H1.5M` is), so the first
/// half's final state seeds the second through the shared flag.
///
/// Each half's components appear at most once, in the half's canonical
/// order — `Y M W D` in the date half, `H M S` in the time one (ISO
/// 8601's order, the one the reference engine's grammar matches in): a
/// repeated (`P1Y1Y`) or reordered (`P1D1Y`, `PT1S1M`) component is the
/// reference engine's parse rejection, never a second contribution to
/// the same tier. The order itself is not restated here: the vocabulary
/// declares its fields largest unit first, so the derived `Ord` on
/// [`DurationField`] already ranks `Y M W D` and `H M S`.
fn parse_duration_part(
    s: &str,
    part: Part,
    tiers: &mut DurationTiers,
    decimal_seen: &mut bool,
    components: &mut Vec<ParsedComponent>,
) -> Result<()> {
    let mut scanner = ComponentScanner::new(s);
    // The hour and minute components of the time half, held until the half
    // ends: their fraction folds through one `f64` ([`flush_clock_components`]).
    let mut clock = Vec::new();
    // The previous component's field; each half starts empty, so a lone
    // component of any unit parses.
    let mut previous: Option<DurationField> = None;
    while let Some(component) = scanner.next_component()? {
        // Neo4j rejects a component after a decimal one with a parse
        // failure under 22007, so the whole spelling is a typed
        // `ArgumentError` here.
        if *decimal_seen {
            return Err(decimal_outside_last_component());
        }
        *decimal_seen = component.frac_digits.is_some();
        // Integer parts stay exact (checked i128): a component above 2^53
        // must keep every digit, or `PT9223372036854775807S` renders
        // minutes/seconds off by one. Only the fraction goes through f64 —
        // it feeds the sub-day remainder, below the nanosecond resolution.
        //
        // The ISO spelling's thin letter→field match; the field's tier and
        // scale are the one [`DurationField`] table's facts. The fraction
        // parks in the month tier and [`DurationTiers`]'s cascade owns the
        // month -> day carry, the same path the map constructor's
        // `years`/`months` fields take. The body is already upper-cased by
        // [`parse_duration_iso`], and the half (`Part`) still decides M:
        // months in the date half, minutes in the time one.
        let field = match (component.unit, part) {
            ('Y', Part::Date) => DurationField::Years,
            ('M', Part::Date) => DurationField::Months,
            ('W', Part::Date) => DurationField::Weeks,
            ('D', Part::Date) => DurationField::Days,
            ('H', Part::Time) => DurationField::Hours,
            ('M', Part::Time) => DurationField::Minutes,
            ('S', Part::Time) => DurationField::Seconds,
            _ => return Err(unparseable_duration_text()),
        };
        // Strictly after the previous component: a repeat (the same field)
        // and a reorder (an earlier one) are both the parse rejection.
        if previous.is_some_and(|seen| field <= seen) {
            return Err(unparseable_duration_text());
        }
        previous = Some(field);
        components.push(ParsedComponent {
            field,
            whole: component.whole,
            frac: component.frac,
            has_fraction: component.frac_digits.is_some(),
        });
        if matches!(field, DurationField::Hours | DurationField::Minutes) {
            clock.push((field, component));
            continue;
        }
        accumulate_component(
            field,
            component.whole,
            component.frac,
            component.frac_digits,
            tiers,
        )?;
    }
    flush_clock_components(clock, tiers)
}

/// The hour and minute components land in the seconds lane. With no
/// fraction among them each lands exactly, as every component does. With
/// one (it can only be the last component, so it is the last of these
/// too) Neo4j's parser sums them as doubles — each numeral
/// `Double.parseDouble`d, times 3600 or 60 — and splits that sum into
/// whole seconds and a truncated nanosecond remainder, while the seconds
/// component beside them stays an exact decimal (live-verified 2026.11.0
/// over 48 fractional hour/minute spellings: `PT7.999999999H` is
/// `PT7H59M59.999996399S`, `PT999999999.999999999H` is `PT1000000000H`,
/// `P100DT999999999H30.999999999M` is `P100DT999999999H31M`).
///
/// The floating-point fold is deliberate: it reproduces Neo4j's, so an
/// exact whole-plus-fraction sum here would be the divergence.
fn flush_clock_components(
    clock: Vec<(DurationField, Component)>,
    tiers: &mut DurationTiers,
) -> Result<()> {
    let fractional = clock.iter().any(|(_, c)| c.frac_digits.is_some());
    if !fractional {
        for (field, c) in clock {
            accumulate_component(field, c.whole, c.frac, c.frac_digits, tiers)?;
        }
        return Ok(());
    }
    let seconds: f64 = clock
        .iter()
        .map(|(field, c)| {
            let (_, scale) = field.tier_and_scale();
            c.numeral * (scale / NANOS_PER_SECOND) as f64
        })
        .sum();
    let whole = seconds.trunc();
    let nanos = ((seconds - whole) * NANOS_PER_SECOND as f64).trunc();
    tiers
        .seconds
        .add_whole(f64_to_i128_range(whole)?, NANOS_PER_SECOND)?;
    tiers.seconds.add_whole(f64_to_i128_range(nanos)?, 1)
}

/// One scanned numeral component of the numeral spelling, kept for the
/// reference's integer path ([`integral_duration`]).
struct ParsedComponent {
    field: DurationField,
    whole: i128,
    frac: f64,
    has_fraction: bool,
}

/// The numeral spelling read the way the reference engine's integer path
/// reads it. Each numeral is a `long` (a wider one is `Value was
/// <numeral>`), the month and day lanes scale and add with their own
/// named sentences (`years=…`, `years=…, months=…`, `weeks=…`, `weeks=…,
/// days=…`), the hours scale names itself (`hours=…`), the time lanes sum
/// under the six-field sentence, and the signed lanes go through the
/// constructor's four-lane guard. The caller takes this path only when no
/// fraction sits outside the seconds component.
fn integral_lanes(components: &[ParsedComponent], neg: bool) -> Result<Temporal> {
    let numeral = |field: DurationField| -> Result<i64> {
        components
            .iter()
            .find(|c| c.field == field)
            .map_or(Ok(0), |c| {
                i64::try_from(c.whole).map_err(|_| invalid_duration(c.whole))
            })
    };
    let scaled = |value: i64, field: DurationField, named: String| {
        value
            .checked_mul(lane_unit(field))
            .ok_or_else(|| invalid_duration(named))
    };
    let years = numeral(DurationField::Years)?;
    let months_acc = scaled(years, DurationField::Years, format!("years={years}"))?;
    let months = numeral(DurationField::Months)?;
    let months_acc = months_acc
        .checked_add(months)
        .ok_or_else(|| invalid_duration(format!("years={years}, months={months}")))?;
    let weeks = numeral(DurationField::Weeks)?;
    let days_acc = scaled(weeks, DurationField::Weeks, format!("weeks={weeks}"))?;
    let days = numeral(DurationField::Days)?;
    let days_acc = days_acc
        .checked_add(days)
        .ok_or_else(|| invalid_duration(format!("weeks={weeks}, days={days}")))?;
    let hours = numeral(DurationField::Hours)?;
    let seconds_from_hours = scaled(hours, DurationField::Hours, format!("hours={hours}"))?;
    let minutes = numeral(DurationField::Minutes)?;
    let seconds = numeral(DurationField::Seconds)?;
    // The seconds fraction is at most nine digits, so its sign-applied
    // value is below one second and the nanosecond count fits `i64`.
    let nanos = match components
        .iter()
        .find(|c| c.field == DurationField::Seconds)
    {
        Some(c) => saturating_trunc_i64((c.frac * NANOS_PER_SECOND as f64).round())?,
        None => 0,
    };
    let seconds_acc = seconds
        .checked_add(seconds_from_hours)
        .and_then(|sum| sum.checked_add(minutes.checked_mul(lane_unit(DurationField::Minutes))?))
        .ok_or_else(|| {
            invalid_duration(format!(
                "months={months_acc}, days={days_acc}, hours={hours}, minutes={minutes}, \
                 seconds={seconds}, nanos={nanos}"
            ))
        })?;
    // The leading sign applies last, as a wrapping `long` product — the
    // reference's `sign * months`.
    let sign: i64 = if neg { -1 } else { 1 };
    Temporal::duration_checked_lanes(
        months_acc.wrapping_mul(sign),
        days_acc.wrapping_mul(sign),
        seconds_acc.wrapping_mul(sign),
        nanos.wrapping_mul(sign),
        DurationBound::Exact,
    )
}

/// A duration field's unit in its storage lane, as the `i64` the reference
/// multiplies in (`years` → 12 months, `hours` → 3600 seconds).
fn lane_unit(field: DurationField) -> i64 {
    i64::try_from(field.lane_and_unit().1).expect("every lane unit fits i64")
}

/// Split a duration component numeral (`"12"`, `"1.5"`, `".5"`, `"1."`)
/// into its exact integer part, its `f64` fractional remainder, and its
/// fractional spelling — the mark's digit count, `None` when the numeral
/// carries no decimal mark, the mark-only `"1."` counting zero — from
/// the one split this function already performs. Both duration
/// spellings consume the same triple.
///
/// A numeral carries at least one digit: the empty run (`PY`, the empty
/// colon field of a `T:37:21` half) and the mark-only `.` are not
/// components and must not fabricate a zero — the legal `.5` and `1.`
/// spellings carry one.
fn split_duration_numeral(num: &str) -> Result<(i128, f64, Option<usize>)> {
    if !num.bytes().any(|b| b.is_ascii_digit()) {
        return Err(unparseable_duration_text());
    }
    let (whole, frac, frac_digits) = match num.split_once('.') {
        Some((whole, frac)) => (whole, frac, Some(frac.len())),
        None => (num, "", None),
    };
    let whole = if whole.is_empty() {
        0
    } else {
        // A whole part that fails to parse is one of two shapes: an
        // all-digit numeral too wide for `i128` — the range rejection
        // both spellings answer — or a mixed run (`a5`) that is not a
        // numeral at all.
        whole.parse::<i128>().map_err(|_| {
            if whole.bytes().all(|b| b.is_ascii_digit()) {
                invalid_duration(whole)
            } else {
                unparseable_duration_text()
            }
        })?
    };
    let frac = if frac.is_empty() {
        0.0
    } else {
        format!("0.{frac}")
            .parse::<f64>()
            .map_err(|_| unparseable_duration_text())?
    };
    Ok((whole, frac, frac_digits))
}

/// The decimal-only-in-the-last-component rejection, the one spelling
/// every non-final fraction answers. The numeral form's rule spans the
/// whole duration across both halves (the flag in
/// [`parse_duration_part`]); the datetime-style time half carries the
/// same rule across its colon fields.
fn decimal_outside_last_component() -> Error {
    Error::argument_error(
        "Text cannot be parsed to a Duration: a decimal is only allowed in the last component",
    )
}

/// The seconds fraction's digit budget, the one precision policy both
/// duration spellings' seconds fields answer through the one predicate
/// — the numeral form's `S` component and the datetime-style seconds
/// field alike. The field is named the same typed way for both
/// spellings; a wider fraction names a sub-nanosecond value, which the
/// reference engine refuses to parse — never a silent truncation to the
/// nanosecond tier.
fn seconds_fraction_within_budget(field: DurationField, frac_digits: Option<usize>) -> Result<()> {
    if matches!(field, DurationField::Seconds)
        && frac_digits.is_some_and(seconds_fraction_over_budget)
    {
        return Err(unparseable_duration_text());
    }
    Ok(())
}

/// The accumulate step every component of either spelling takes — the
/// seconds-fraction budget, then the field's accumulator add — one
/// policy site for the numeral loop and the datetime-style zip alike.
/// (The decimal-only-in-the-last-component rule is the numeral
/// spelling's own: [`parse_duration_part`] applies it around this call,
/// and the datetime-style half never carries it.)
fn accumulate_component(
    field: DurationField,
    whole: i128,
    frac: f64,
    frac_digits: Option<usize>,
    tiers: &mut DurationTiers,
) -> Result<()> {
    seconds_fraction_within_budget(field, frac_digits)?;
    let slot = field.slot(tiers);
    slot.accumulator.add_unit(whole, frac, slot.scale)
}

/// The shape test both datetime-style halves share: a run of digits, that
/// half's separator, and dots (the ISO decimal mark). A separator-bearing
/// string is non-empty by construction.
fn metadata_style(s: &str, sep: char) -> bool {
    s.contains(sep)
        && s.chars()
            .all(|c| c.is_ascii_digit() || c == sep || c == '.')
}

fn is_datetime_style_duration(date: &str, time: Option<&str>) -> bool {
    metadata_style(date, '-') || time.is_some_and(|t| metadata_style(t, ':'))
}

/// The datetime-style spelling's field ranges — the one home of the
/// five whole-value limits (live-verified 2026.11.0:
/// `P0001-12-31T24:59:59` and `P0001-12-31T23:60:60` answer,
/// `P0001-13-01`, `P0001-12-32`, `PT25:00:00` and `PT00:61` are the
/// unparseable text): months 0 to 12, days 0 to 31, hours 0 to 24,
/// minutes and seconds 0 to 60 (a sixtieth second carries into the
/// minute); the year is unbounded. The date and time halves both read
/// them through [`within_limit`].
const MAX_MONTH: i128 = 12;
const MAX_DAY: i128 = 31;
const MAX_HOUR: i128 = 24;
const MAX_MINUTE: i128 = 60;
const MAX_SECOND: i128 = 60;

/// The one bound check of the datetime-style halves: a whole value past
/// its field's limit is the unparseable duration text.
fn within_limit(whole: i128, limit: i128) -> Result<i128> {
    if whole > limit {
        return Err(unparseable_duration_text());
    }
    Ok(whole)
}

fn parse_duration_datetime_style(
    date: &str,
    time: Option<&str>,
    tiers: &mut DurationTiers,
) -> Result<()> {
    if !date.is_empty() {
        parse_duration_date(date, &mut tiers.months, &mut tiers.days)?;
    }
    if let Some(t) = time {
        // Same exact-integer policy as [`parse_duration_part`]: the
        // colon-separated fields carry their whole part through i128
        // arithmetic, only the fraction through f64. The table states
        // the visit order and each field's largest whole value; each
        // field's scale comes from the one [`DurationField`] table,
        // never restated here.
        const TIME_FIELDS: [(DurationField, i128); 3] = [
            (DurationField::Hours, MAX_HOUR),
            (DurationField::Minutes, MAX_MINUTE),
            (DurationField::Seconds, MAX_SECOND),
        ];
        // The decimal-only-in-the-last-component rule, the numeral
        // spelling's own, carried across this half's fields: a
        // fractional field followed by another field
        // (`…T01.5:30`) is the same rejection; the final field's
        // fraction (`…T14:37:21.545`) keeps parsing.
        let mut decimal_seen = false;
        // The visit pairs each field with its text once: the zip stops at
        // the shorter side, so a shorter half (`…T14`) stays legitimate,
        // and a field left over after it is a fourth with no slot
        // (`…T14:37:21:99`) that must not be dropped.
        let mut fields = t.split(':');
        for ((field, limit), text) in TIME_FIELDS.iter().zip(fields.by_ref()) {
            if decimal_seen {
                return Err(decimal_outside_last_component());
            }
            // The same accumulate step the numeral spelling takes.
            let (whole, frac, frac_digits) = split_duration_numeral(text)?;
            within_limit(whole, *limit)?;
            decimal_seen = frac_digits.is_some();
            accumulate_component(*field, whole, frac, frac_digits, tiers)?;
        }
        if fields.next().is_some() {
            return Err(unparseable_duration_text());
        }
    }
    Ok(())
}

/// The date half of the dash-separated datetime-style spelling
/// (`2012-02-02` = year-month-day), parsed through the same `Result`
/// discipline as the colon-separated time half: an unparseable field is a
/// typed error, never a silent drop that loses the day.
fn parse_duration_date(
    date: &str,
    months: &mut ExactAccumulator,
    days: &mut ExactAccumulator,
) -> Result<()> {
    let mut fields = date.split('-');
    if let Some(year) = fields.next() {
        months.add_whole(parse_duration_date_field(year)?, MONTHS_PER_YEAR)?;
    }
    if let Some(month) = fields.next() {
        months.add_whole(
            within_limit(parse_duration_date_field(month)?, MAX_MONTH)?,
            1,
        )?;
    }
    if let Some(day) = fields.next() {
        days.add_whole(within_limit(parse_duration_date_field(day)?, MAX_DAY)?, 1)?;
    }
    // The date half is exactly three fields; a fourth (`P2012-02-02-04`)
    // has no slot and must not be dropped.
    if fields.next().is_some() {
        return Err(unparseable_duration_text());
    }
    Ok(())
}

fn parse_duration_date_field(field: &str) -> Result<i128> {
    field
        .parse::<i128>()
        .map_err(|_| unparseable_duration_text())
}

#[cfg(test)]
#[path = "duration_kla_tests.rs"]
mod tests;
