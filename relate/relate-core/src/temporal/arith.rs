//! Temporal arithmetic: duration add/subtract and scaling, plus the civil-day
//! count pair. The difference family (`duration.between`) lives in
//! [`super::between`], avg()'s duration fold in [`super::avg`].
//!
//! Every computation that touches a user-controlled magnitude (duration
//! components, civil-date years, offsets) goes through checked arithmetic or
//! chrono's `try_*` / `checked_*` constructors and returns
//! `Err(Error::ty(..))` on out-of-range results. Nothing in this module may
//! panic on query input.

use chrono::{Datelike, Duration as ChronoDur, NaiveDate, NaiveDateTime, NaiveTime, Timelike};

use crate::{Error, Result, Value};

use super::exact::DurationFields;
use super::zone::{
    add_offset, calendar_zone, frame_offset_at_utc, resolve_frame, sub_offset, OverlapPolicy,
};
use super::{
    nanos_to_time, range_err, split_seconds, time_to_nanos, DurationBound, Temporal, NANOS_PER_DAY,
};

/// Days from 1970-01-01 to `year-month-day` in the proleptic Gregorian
/// calendar (days-from-civil over i128, so civil years — i64, parsed
/// unbounded up to ±i64::MAX — cannot overflow). The one civil-day count:
/// civil-date arithmetic here and the Bolt Date struct (ADR-0325) use it.
pub fn civil_epoch_days(year: i64, month: u32, day: u32) -> i128 {
    let mut y = i128::from(year);
    let mut m = i128::from(month);
    if m <= 2 {
        y -= 1;
        m += 9;
    } else {
        m -= 3;
    }
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + i128::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// The inverse of [`civil_epoch_days`]: the proleptic-Gregorian
/// `year-month-day` that is `days` days from 1970-01-01 (civil-from-days
/// over i128, matching the forward direction's unbounded civil years).
/// The one inverse: changelog date rendering and any other days→date
/// consumer consults it instead of re-deriving the algorithm.
pub fn civil_from_days(days: i128) -> (i64, u32, u32) {
    let ymd = ymd_from_days(days);
    (ymd.year, ymd.month, ymd.day)
}

/// [`civil_from_days`]'s [`Ymd`]-shaped core — the inverse the internal
/// calendar arithmetic reads, so it speaks the one date type.
pub(super) fn ymd_from_days(days: i128) -> Ymd {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = era * 400 + yoe;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    Ymd {
        year: if m <= 2 { y + 1 } else { y } as i64,
        month: m,
        day: d,
    }
}

/// The civil wall clock's epoch seconds — [`civil_epoch_days`]'s day
/// count plus the time of day — the one derivation the Bolt packers read
/// for both civil forms (ADR-0683).
pub fn civil_epoch_seconds(year: i64, month: u32, day: u32, time: NaiveTime) -> i128 {
    civil_epoch_days(year, month, day) * 86_400 + i128::from(time.num_seconds_from_midnight())
}

/// `dt + d`, erroring instead of panicking when the result is out of chrono
/// range or the duration itself is out of `TimeDelta` bounds.
pub(super) fn checked_add_dur(dt: NaiveDateTime, d: Option<ChronoDur>) -> Result<NaiveDateTime> {
    let d = d.ok_or_else(range_err)?;
    dt.checked_add_signed(d).ok_or_else(range_err)
}

/// The proleptic month index of `(year, month)` — months since January of
/// year zero, `year * 12 + month - 1` — the one derivation every month
/// arithmetic here reads: the month-step totals ([`add_months`],
/// [`civil_add_months`]) and between's month count.
pub(super) fn month_index(year: i64, month: u32) -> i128 {
    i128::from(year) * 12 + i128::from(month) - 1
}

/// The proleptic-Gregorian length of `month` in `year`, or `None` when
/// `month` is not a month: February follows the 4/100/400 leap rule.
/// Divisibility tests read the same for negative years, so the calendar
/// stays proleptic on both sides of year zero.
pub(super) fn days_in_month(year: i64, month: u32) -> Option<u32> {
    Some(match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => return None,
    })
}

/// A local calendar date with an unbounded year: the shape both the chrono
/// kinds and the proleptic civil forms (±999999999) read through — the one
/// y/m/d type the temporal module reasons in (component accessors, the
/// month step, between's operand parts).
#[derive(Clone, Copy)]
pub(super) struct Ymd {
    pub(super) year: i64,
    pub(super) month: u32,
    pub(super) day: u32,
}

impl From<NaiveDate> for Ymd {
    fn from(d: NaiveDate) -> Self {
        Ymd {
            year: i64::from(d.year()),
            month: d.month(),
            day: d.day(),
        }
    }
}

impl Ymd {
    /// The chrono date these civil fields name — `None` when the year
    /// is outside `i32` (chrono's own year type) or the calendar is
    /// impossible: the one narrowing-then-`from_ymd_opt` step every
    /// civil-to-chrono boundary reads, so no site spells the two-step
    /// itself.
    pub(super) fn to_chrono(self) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(i32::try_from(self.year).ok()?, self.month, self.day)
    }

    /// The proleptic epoch day count — the one derivation every day
    /// arithmetic here reads.
    pub(super) fn epoch_days(self) -> i128 {
        civil_epoch_days(self.year, self.month, self.day)
    }
}

/// The date moved by `months` calendar months over the unbounded civil
/// calendar, the day clamped to the target month's length — the one
/// month-step rule: [`add_months`] (chrono range) delegates here, and
/// between's decomposition steps through it. One home for the month-step
/// rule and the month-length fact ([`days_in_month`]).
///
/// The two invariants below hold by construction (`rem_euclid` lands the
/// month in 1..=12, and every month of every i64 year has a length), so
/// they are stated as expects — the same discipline as
/// [`shift_time_of_day`]'s bounded narrowing — never silent fallbacks.
pub(super) fn civil_add_months(date: Ymd, months: i64) -> Result<Ymd> {
    // The step total over the proleptic month index; unbounded i64 years
    // make it an i128, checked back to the i64 year range.
    let total = month_index(date.year, date.month) + i128::from(months);
    let year = i64::try_from(total.div_euclid(12)).map_err(|_| range_err())?;
    let month = u32::try_from(total.rem_euclid(12) + 1).expect("rem_euclid lands a valid month");
    let length = days_in_month(year, month).expect("every civil month has a length");
    Ok(Ymd {
        year,
        month,
        day: date.day.min(length),
    })
}

pub(super) fn add_months(dt: NaiveDateTime, months: i64) -> Result<NaiveDateTime> {
    // The one month-step rule is the civil one ([`civil_add_months`]);
    // the chrono-range check stays at this boundary ([`Ymd::to_chrono`]).
    let stepped = civil_add_months(Ymd::from(dt.date()), months)?;
    let date = stepped.to_chrono().ok_or_else(range_err)?;
    Ok(date.and_time(dt.time()))
}

/// Shift a time of day by `nanos`, wrapping within the day. `rem_euclid`
/// bounds the result to `[0, NANOS_PER_DAY)`, so it is a within-day nanosecond
/// count by construction and the `i64` conversion cannot fail.
///
/// A time has no date, so a duration's calendar components (months, days)
/// are dropped before its sub-day tail reaches here — the mirror of
/// [`add_to_date`]'s sub-day truncation, and the answer the reference
/// engine's `time + duration` gives.
fn shift_time_of_day(tm: NaiveTime, nanos: i128) -> NaiveTime {
    let within_day = (i128::from(time_to_nanos(tm)) + nanos).rem_euclid(NANOS_PER_DAY);
    nanos_to_time(i64::try_from(within_day).expect("rem_euclid bounds a within-day nanos count"))
}

/// The arithmetic combinators of the stored triple
/// ([`DurationFields`](super::exact::DurationFields), the model
/// [`duration_fields`] extracts and every add/subtract arm consumes).
impl DurationFields {
    /// The checked componentwise negation: the one spelling of
    /// `-months / -days / -nanos`, shared by subtraction's additive twin
    /// and the ISO parse's leading sign.
    pub(super) fn negated(self) -> Result<Self> {
        Ok(Self {
            months: self.months.checked_neg().ok_or_else(range_err)?,
            days: self.days.checked_neg().ok_or_else(range_err)?,
            nanos: self.nanos.checked_neg().ok_or_else(range_err)?,
        })
    }

    /// The stored triple as a duration value, unchecked — a value that
    /// already passed the seam (an operand), rendered in an overflow
    /// sentence.
    pub(super) fn to_value(self) -> Temporal {
        Temporal::Duration {
            months: self.months,
            days: self.days,
            nanos: self.nanos,
        }
    }

    /// The close-back to a value through the one assembly seam, which
    /// applies the representability bound — the mirror of
    /// [`Self::negated`], so no producer hand-unpacks the triple.
    pub(super) fn to_temporal_exact(self) -> Result<Temporal> {
        Temporal::duration_checked_exact(self.months, self.days, self.nanos)
    }

    /// [`Self::to_temporal_exact`]'s approximate twin: the close-back for
    /// the `f64` producers (scaling's fold, avg's), whose rounded image
    /// the shared seam's inclusive bound accepts — so no approximate
    /// producer hand-unpacks the triple either.
    pub(super) fn to_temporal(self) -> Result<Temporal> {
        Temporal::duration_checked(self.months, self.days, self.nanos)
    }
}

/// The one duration-extraction boundary: the components of a duration
/// operand, with the family's single type error ("expected duration") —
/// add/sub/scale, and avg's lane read ([`super::avg`]), all
/// route through here, so a later duration operation cannot grow a
/// second spelling.
pub(super) fn duration_fields(t: &Temporal) -> Result<DurationFields> {
    let Temporal::Duration {
        months,
        days,
        nanos,
    } = t
    else {
        return Err(Error::ty("expected duration"));
    };
    Ok(DurationFields {
        months: *months,
        days: *days,
        nanos: *nanos,
    })
}

/// The checked nanosecond tail of every duration application: a
/// user-controlled nanosecond count moves a datetime by whole nanoseconds,
/// erroring instead of panicking past chrono's range — the one spelling of
/// the nanos-fits-`ChronoDur` policy, shared by the civil and zoned arms.
///
/// The count is split into whole seconds and the sub-second remainder
/// before it reaches chrono, never narrowed to an i64 nanosecond total:
/// i64 nanoseconds end near 292 years, well inside the datetime range,
/// so a total over that span (`duration({seconds: -63800000000})`) must
/// still move the value. Only a result past the datetime range errors.
fn checked_add_nanos(dt: NaiveDateTime, nanos: i128) -> Result<NaiveDateTime> {
    let (secs, sub_second) = split_seconds(nanos);
    let secs = i64::try_from(secs).map_err(|_| range_err())?;
    let sub_second =
        u32::try_from(sub_second).expect("split_seconds bounds a sub-second nanos count");
    checked_add_dur(dt, ChronoDur::new(secs, sub_second))
}

/// Which of the two duration-combining operators a duration pair goes
/// through: the lanes combine one way, and the overflow sentence names
/// the operation.
#[derive(Clone, Copy)]
enum DurationSum {
    Add,
    Subtract,
}

impl DurationSum {
    fn verb(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Subtract => "subtract",
        }
    }

    fn apply(self, left: i128, right: i128) -> i128 {
        match self {
            Self::Add => left + right,
            Self::Subtract => left - right,
        }
    }
}

/// `duration ± duration`, lane by lane as the reference engine does:
/// months, days and seconds each combine in a `long` (a lane past it is
/// the sentence naming both operands), the sub-second counts combine
/// unnormalized, and the result goes through the one assembly seam, which
/// applies the representability bound — its overflow names the combined
/// lanes. The exact sum carries the strict stored-model bound.
fn combine_durations(a: DurationFields, b: DurationFields, op: DurationSum) -> Result<Temporal> {
    let lane = |left: i64, right: i64| i64::try_from(op.apply(i128::from(left), i128::from(right)));
    let (a_seconds, a_nanos) = split_seconds(a.nanos);
    let (b_seconds, b_nanos) = split_seconds(b.nanos);
    let seconds = op.apply(a_seconds, b_seconds);
    let overflow = || {
        Error::argument_overflow(format!(
            "Can not {} duration {} and {} without causing overflow.",
            op.verb(),
            a.to_value().iso_string(),
            b.to_value().iso_string()
        ))
    };
    let months = lane(a.months, b.months).map_err(|_| overflow())?;
    let days = lane(a.days, b.days).map_err(|_| overflow())?;
    let seconds = i64::try_from(seconds).map_err(|_| overflow())?;
    let nanos = i64::try_from(op.apply(a_nanos, b_nanos))
        .expect("two sub-second counts combine inside i64");
    Temporal::duration_checked_lanes(months, days, seconds, nanos, DurationBound::Exact)
}

/// Apply a duration's three fields to a civil datetime — the
/// months→days→nanos tail the `LocalDateTime` and `Date` arms run, in that
/// order, with the same checking the zoned arm's steps apply.
fn add_months_days_nanos(dt: NaiveDateTime, f: DurationFields) -> Result<NaiveDateTime> {
    let dt = add_months(dt, f.months)?;
    let dt = checked_add_dur(dt, ChronoDur::try_days(f.days))?;
    checked_add_nanos(dt, f.nanos)
}

/// `date + duration`: a date has no time of day, so the sub-day
/// nanosecond tail is dropped, not added — truncating toward zero keeps a
/// negative component smaller than one day from stealing an extra
/// calendar day. The i128 day count may exceed i64 for extreme durations;
/// error honestly instead of wrapping through `as`.
fn add_to_date(date: NaiveDate, f: DurationFields) -> Result<NaiveDate> {
    let extra_days = i64::try_from(f.nanos / NANOS_PER_DAY).map_err(|_| range_err())?;
    let f = DurationFields {
        days: f.days.checked_add(extra_days).ok_or_else(range_err)?,
        nanos: 0,
        ..f
    };
    Ok(add_months_days_nanos(date.and_time(NaiveTime::MIN), f)?.date())
}

/// One calendar-unit shift of a wall clock: [`CivilUnit::Months`] with
/// day-of-month clamping, [`CivilUnit::Days`] as a plain day count.
#[derive(Clone, Copy)]
pub(super) enum CivilUnit {
    Months(i64),
    Days(i64),
}

impl CivilUnit {
    /// `local` shifted by this unit on the naive calendar — the step a
    /// `localdatetime` takes, and the wall-clock half of
    /// [`zoned_civil_step`].
    pub(super) fn shift(self, local: NaiveDateTime) -> Result<NaiveDateTime> {
        match self {
            Self::Months(months) => add_months(local, months),
            Self::Days(days) => checked_add_dur(local, ChronoDur::try_days(days)),
        }
    }
}

/// One calendar-unit shift of a zoned wall clock ([`CivilUnit::shift`]).
/// A tz-database `calendar` (a [`calendar_zone`] reading) re-resolves
/// the offset at the zone's own reading of the shifted wall clock — the
/// construction rule (ADR-0178), the one [`resolve_frame`] policy: a DST
/// overlap keeps the current offset while it stays valid, a gap shifts
/// forward. An offset-only spelling (`None`) carries no calendar, so the
/// step keeps the value's offset. Answers the shifted UTC instant and its
/// offset: the additive family's civil steps and the difference family's
/// stepped start ([`super::between`]) share it.
pub(super) fn zoned_civil_step(
    utc: NaiveDateTime,
    offset: i32,
    calendar: Option<&str>,
    unit: CivilUnit,
) -> Result<(NaiveDateTime, i32)> {
    let local = unit.shift(add_offset(utc, offset)?)?;
    let (local, offset) = resolve_frame(local, calendar, offset, OverlapPolicy::Prefer(offset))?;
    Ok((sub_offset(local, offset)?, offset))
}

/// The zoned `datetime` arm of [`add_duration`]: the calendar components
/// move the wall clock civilly (two steps, each re-resolving the offset —
/// the order the reference engine applies them in) and the sub-day tail
/// moves the UTC instant — the reference engine's split. `P1D` keeps the
/// wall time across a DST change and takes the offset the zone has on the
/// new day; `PT24H` keeps the instant and the wall time moves with the
/// offset change; a sub-day shift that crosses a transition resolves at
/// the instant, never through a wall clock the zone does not have. A zone
/// without a calendar to re-resolve against — an offset-only spelling
/// (`Z`, `+01:00`) or a fixed-rules named one (the `UTC`/`GMT`-prefixed
/// family) — keeps its offset; the family's rules never move it.
fn add_zoned_duration(
    utc: NaiveDateTime,
    offset: i32,
    zone: Option<&str>,
    f: DurationFields,
) -> Result<(NaiveDateTime, i32)> {
    let calendar = calendar_zone(zone);
    let (utc, offset) = zoned_civil_step(utc, offset, calendar, CivilUnit::Months(f.months))?;
    // The day step's re-resolved offset only fixes the instant the sub-day
    // tail runs from; a calendar zone's final offset comes from that
    // tail's result.
    let (utc, offset) = zoned_civil_step(utc, offset, calendar, CivilUnit::Days(f.days))?;
    let utc = checked_add_nanos(utc, f.nanos)?;
    // The sub-day tail re-resolves at the instant — the one
    // [`frame_offset_at_utc`] policy the difference family's
    // end-instant re-expression shares: an instant names exactly one
    // offset in a calendar zone, never a wall clock to shift; an
    // offset-only zone keeps its offset.
    let offset = frame_offset_at_utc(calendar, offset, utc)?;
    Ok((utc, offset))
}

pub fn add_duration(t: &Temporal, d: &Temporal) -> Result<Temporal> {
    add_fields(t, duration_fields(d)?)
}

/// The one duration-operand core every add and subtract spell routes
/// through: `t` plus the duration components `f`, by `t`'s kind.
fn add_fields(t: &Temporal, f: DurationFields) -> Result<Temporal> {
    match t {
        Temporal::Duration { .. } => combine_durations(duration_fields(t)?, f, DurationSum::Add),
        Temporal::Date(date) => Ok(Temporal::Date(add_to_date(*date, f)?)),
        Temporal::LocalDateTime(dt) => Ok(Temporal::LocalDateTime(add_months_days_nanos(*dt, f)?)),
        Temporal::DateTime { utc, offset, zone } => {
            let (utc, offset) = add_zoned_duration(*utc, *offset, zone.as_deref(), f)?;
            Ok(Temporal::DateTime {
                utc,
                offset,
                zone: zone.clone(),
            })
        }
        Temporal::LocalTime(tm) => Ok(Temporal::LocalTime(shift_time_of_day(*tm, f.nanos))),
        Temporal::Time { time, offset } => Ok(Temporal::Time {
            time: shift_time_of_day(*time, f.nanos),
            offset: *offset,
        }),
        Temporal::CivilDate { .. } | Temporal::CivilDateTime { .. } | Temporal::CivilZoned(_) => {
            Err(Error::ty("civil date arithmetic out of range"))
        }
    }
}

pub fn sub_duration(t: &Temporal, d: &Temporal) -> Result<Temporal> {
    let f = duration_fields(d)?;
    match t {
        // Duration minus duration subtracts lane by lane — the overflow
        // sentence names the right operand as written, not negated.
        Temporal::Duration { .. } => {
            combine_durations(duration_fields(t)?, f, DurationSum::Subtract)
        }
        _ => add_fields(t, f.negated()?),
    }
}

/// The arithmetic a duration is scaled by: `duration * n` (either operand
/// order) or `duration / n`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DurationScaling {
    Multiply,
    Divide,
}

impl DurationScaling {
    /// One `double` lane scaled: multiplied by the factor, or divided by
    /// it.
    fn scaled(self, lane: f64, factor: f64) -> f64 {
        match self {
            Self::Multiply => lane * factor,
            Self::Divide => lane / factor,
        }
    }
}

/// The number a duration is scaled by, keeping the operand's kind: an
/// integer multiplies the lanes exactly, a float scales them as
/// `double`s.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DurationFactor {
    Integer(i64),
    Float(f64),
}

impl DurationFactor {
    /// The factor a number value is, `None` for any other value.
    pub fn of(value: &Value) -> Option<Self> {
        match value {
            Value::Int(i) => Some(Self::Integer(*i)),
            Value::Float(f) => Some(Self::Float(*f)),
            _ => None,
        }
    }

    fn as_f64(self) -> f64 {
        match self {
            Self::Integer(i) => i as f64,
            Self::Float(f) => f,
        }
    }
}

/// Scale a duration by a number (openCypher `duration * n` / `duration / n`).
pub fn scale_duration(
    t: &Temporal,
    scaling: DurationScaling,
    factor: DurationFactor,
) -> Result<Temporal> {
    let fields = duration_fields(t)?;
    match (scaling, factor) {
        // The reference engine multiplies by an integer on the `long`
        // path: each stored lane (months, days, floored seconds and the
        // sub-second count) times the factor, exact, any lane past `long`
        // the sentence naming both operands — no `double` rounding
        // (`PT0.000000001S * 9007199254740993` keeps its last
        // nanosecond). The products are the constructor's lanes, so the
        // representability bound names them.
        (DurationScaling::Multiply, DurationFactor::Integer(n)) => {
            let lane = |value: i128| {
                // A stored seconds lane is `i64`-bounded, but the product is
                // checked all the same: no stored value can panic it.
                value
                    .checked_mul(i128::from(n))
                    .and_then(|product| i64::try_from(product).ok())
                    .ok_or_else(|| {
                        Error::argument_overflow(format!(
                            "Can not multiply duration {} with {} without causing overflow.",
                            t.iso_string(),
                            Value::Int(n).pretty_print()
                        ))
                    })
            };
            let (seconds, sub_second) = split_seconds(fields.nanos);
            Temporal::duration_checked_lanes(
                lane(i128::from(fields.months))?,
                lane(i128::from(fields.days))?,
                lane(seconds)?,
                lane(sub_second)?,
                DurationBound::Exact,
            )
        }
        // Otherwise (a float factor either way, and the divisor: the
        // reference's `div` takes a `double` whatever the divisor's type)
        // the engine scales each stored component as one `double` —
        // multiplied by the factor, or divided by it (never multiplied by
        // its reciprocal: `duration('PT0.000000049S') / 49` is
        // `PT0.000000001S`, where `49 * (1 / 49)` truncates to zero) — and
        // folds the result through its `approximate` cascade, whose lane
        // cast rejects a NaN or out-of-range double naming it
        // (`Value was Infinity`). A float zero divisor is no error of its
        // own: each lane answers its IEEE quotient and the cascade judges
        // it, months first. The lane read (`DurationFields::lanes`)
        // splits the stored nanosecond total into its floored seconds and
        // non-negative sub-second pair (the reference's stored fields), so
        // a large factor scales seconds in seconds — one nanosecond
        // `double` would round the total above 2^53 nanoseconds
        // (`duration('PT1H') * 1.0E15` is exactly `PT1000000000000000H`).
        _ => {
            let n = factor.as_f64();
            fields
                .lanes()
                .map(|lane| scaling.scaled(lane, n))
                .approximate()?
                .to_temporal(DurationBound::Approximate)
        }
    }
}
