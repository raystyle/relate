//! Temporal difference (`duration.between` and its per-unit form): classify
//! the operand pair once into a comparison domain, then shape the difference
//! per unit. Split from [`super::arith`] so the additive/scaling family and
//! the between family each own one job.
//!
//! Every computation over a user-controlled magnitude goes through checked
//! arithmetic or chrono's `try_*` / `checked_*` constructors and returns
//! `Err(Error::ty(..))` on out-of-range results. Nothing in this module may
//! panic on query input.

use std::cmp::Ordering;

use chrono::{NaiveDateTime, NaiveTime};

use crate::{Error, Result};

use super::arith::{
    civil_add_months, month_index, ymd_from_days, zoned_civil_step, CivilUnit, Ymd,
};
use super::zone::{
    add_offset, calendar_zone, resolve_frame, sub_offset, zone_offset_at, zone_region, Frame,
    OverlapPolicy,
};
use super::{range_err, time_to_nanos, utc_epoch_nanos, utc_time_nanos, Temporal, NANOS_PER_DAY};

fn utc_in_zone(local: NaiveDateTime, zone: &str) -> Option<NaiveDateTime> {
    // The single-or-earliest rule is the exported resolver (ADR-0178); its
    // gap/unknown-zone outcomes collapse to this path's `None`, and the
    // checked subtraction keeps an out-of-range `local - offset` a `None`.
    let offset = zone_offset_at(zone, local).ok()?;
    sub_offset(local, offset).ok()
}

/// The time of day `tm` on `ctx`'s wall date: the date a time of day
/// borrows from the dated side of its pair.
fn on_ctx_date(tm: NaiveTime, ctx: &Temporal) -> Option<NaiveDateTime> {
    Some(wall_dt(ctx)?.date().and_time(tm))
}

/// `t` read at the zone the pair classified (`zone`), anchored to `ctx`'s
/// wall date when `t` is a local time of day. An offset time never reaches
/// this reader: [`PairDomain::TimeInstant`] owns it ([`offset_instant`]);
/// nor does a date or local datetime, whose pairs with a datetime step
/// the zoned pair's local timeline ([`PairDomain::ZonedPair`]).
fn as_utc_instant(t: &Temporal, ctx: &Temporal, zone: &str) -> Option<NaiveDateTime> {
    match t {
        Temporal::LocalTime(tm) => utc_in_zone(on_ctx_date(*tm, ctx)?, zone),
        Temporal::DateTime { utc, .. } => Some(*utc),
        Temporal::Date(_)
        | Temporal::LocalDateTime(_)
        | Temporal::Time { .. }
        | Temporal::Duration { .. }
        | Temporal::CivilDate { .. }
        | Temporal::CivilDateTime { .. }
        | Temporal::CivilZoned(_) => None,
    }
}

/// The UTC instant of an offset-carrying operand: a datetime's own, or an
/// offset time read at its own offset on `ctx`'s wall date
/// ([`on_ctx_date`]).
fn offset_instant(t: &Temporal, ctx: &Temporal) -> Option<NaiveDateTime> {
    match t {
        Temporal::DateTime { utc, .. } => Some(*utc),
        Temporal::Time { time, offset } => {
            let local = on_ctx_date(*time, ctx)?;
            // checked_neg: a user-parsed offset can be exactly i32::MIN, and
            // that reading stays a typed no-reading error (pinned by
            // `temporal_arith_out_of_range_errors_not_panics`).
            add_offset(local, offset.checked_neg()?).ok()
        }
        Temporal::Date(_)
        | Temporal::LocalDateTime(_)
        | Temporal::LocalTime(_)
        | Temporal::CivilDate { .. }
        | Temporal::CivilDateTime { .. }
        | Temporal::CivilZoned(_)
        | Temporal::Duration { .. } => None,
    }
}

fn wall_dt(t: &Temporal) -> Option<NaiveDateTime> {
    match t {
        Temporal::Date(d) => Some(d.and_time(NaiveTime::MIN)),
        Temporal::LocalDateTime(dt) => Some(*dt),
        Temporal::DateTime { utc, offset, .. } => add_offset(*utc, *offset).ok(),
        // The civil forms carry no chrono wall clock for the stepper.
        Temporal::LocalTime(_)
        | Temporal::Time { .. }
        | Temporal::CivilDate { .. }
        | Temporal::CivilDateTime { .. }
        | Temporal::CivilZoned(_)
        | Temporal::Duration { .. } => None,
    }
}

/// One operand of a pair with a `datetime` side, in the form the
/// reference engine's stepper holds it between unit steps.
#[derive(Clone, Copy)]
enum PairSide {
    /// A `localdatetime`, or a `date` at midnight: a wall clock with no
    /// offset of its own. It steps on the naive calendar and is attached
    /// to the pair's frame afresh at every reading ([`resolve_frame`] at the
    /// earliest occurrence), so
    /// a stepped clock that left a DST gap reads its own wall time, never
    /// the original's shifted one.
    Naive(NaiveDateTime),
    /// A `datetime`: its UTC instant and its own offset. It steps on its
    /// zone's local timeline ([`zoned_civil_step`]).
    Zoned { utc: NaiveDateTime, offset: i32 },
}

impl PairSide {
    /// The side's wall clock and offset at `frame`: a zoned side's own,
    /// a naive side attached to the frame.
    fn attach(self, frame: Frame<'_>) -> Option<(NaiveDateTime, i32)> {
        match self {
            Self::Naive(wall) => {
                resolve_frame(wall, frame.calendar, frame.offset, OverlapPolicy::Earliest).ok()
            }
            Self::Zoned { utc, offset } => Some((add_offset(utc, offset).ok()?, offset)),
        }
    }

    /// The side's UTC instant at `frame`.
    fn instant(self, frame: Frame<'_>) -> Option<NaiveDateTime> {
        match self {
            Self::Naive(_) => {
                let (wall, offset) = self.attach(frame)?;
                sub_offset(wall, offset).ok()
            }
            Self::Zoned { utc, .. } => Some(utc),
        }
    }

    /// The side shifted by one calendar unit — the reference engine's
    /// `plus` on the operand's own type: a naive wall clock on the naive
    /// calendar, a zoned one on its zone's local timeline (a DST gap
    /// shifts the stepped clock forward, an overlap keeps its offset
    /// while it stays valid). Only the start operand steps, and a zoned
    /// start is the frame's own zone.
    fn step(self, frame: Frame<'_>, unit: CivilUnit) -> Option<Self> {
        match self {
            Self::Naive(wall) => Some(Self::Naive(unit.shift(wall).ok()?)),
            Self::Zoned { utc, offset } => {
                let (utc, offset) = zoned_civil_step(utc, offset, frame.calendar, unit).ok()?;
                Some(Self::Zoned { utc, offset })
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimeReading {
    Wall,
    Utc,
}

fn time_nanos_of(t: &Temporal, reading: TimeReading) -> Option<i64> {
    match t {
        Temporal::LocalTime(tm) => Some(time_to_nanos(*tm)),
        Temporal::Time { time, offset } => Some(match reading {
            TimeReading::Utc => utc_time_nanos(*time, *offset),
            TimeReading::Wall => time_to_nanos(*time),
        }),
        Temporal::Date(_) => Some(0),
        Temporal::LocalDateTime(dt) => Some(time_to_nanos(dt.time())),
        Temporal::DateTime { utc, offset, .. } => match reading {
            TimeReading::Utc => Some(time_to_nanos(utc.time())),
            TimeReading::Wall => {
                let local = add_offset(*utc, *offset).ok()?;
                Some(time_to_nanos(local.time()))
            }
        },
        Temporal::Duration { .. } => None,
        Temporal::CivilDate { .. } => Some(0),
        Temporal::CivilDateTime { time, .. } => Some(time_to_nanos(*time)),
        // A far-year zoned datetime carries no chrono wall clock to read
        // the nanos from (ADR-0683); the between stepper treats it as the
        // no-reading the other civil forms give the zoned conversions.
        // The far-year zoned form has no reading for the between stepper:
        // its zoned conversions are chrono-bound (ADR-0683), so it declines
        // whole, the same no-reading the other civil forms give the zoned
        // paths.
        Temporal::CivilZoned(_) => None,
    }
}

/// One difference in the producer's own terms: the calendar decomposition
/// (`months`, then `days`, then sub-day `nanos`) that `Full` and `Months`
/// read, and the whole-span `span_days` / `span_nanos` that `Days` and
/// `Seconds` read. Each producer computes every field once; only
/// [`shaped_duration`] selects, so no producer pre-projects for a unit.
/// The two spans may read different timelines: the naive domains read
/// both off the pair's own, while the zoned-pair stepper
/// ([`zoned_pair_duration`]) reads `span_days` off the local pair and
/// `span_nanos` off the instants — the reference engine's per-unit
/// answers.
struct BetweenFields {
    months: i64,
    /// Producer-bounded: the epoch-day remainder after the month step
    /// ([`calendar_fields`]) — at most the days of two consecutive
    /// months — so it fits `i64` by construction. The unbounded magnitude
    /// is `span_days`, range-checked only when the `Days` unit keeps it.
    days: i64,
    nanos: i128,
    span_days: i128,
    span_nanos: i128,
}

impl BetweenFields {
    /// A difference that is entirely nanoseconds (a pair with a time-of-day
    /// side): no calendar months or days in the decomposition; the `Days`
    /// unit reads the whole days the span covers, truncated toward zero.
    fn from_nanos(nanos: i128) -> Self {
        Self {
            months: 0,
            days: 0,
            nanos,
            span_days: nanos / NANOS_PER_DAY,
            span_nanos: nanos,
        }
    }
}

/// Shape a [`BetweenFields`] per `unit`: `Full` keeps the calendar
/// decomposition, `Months` the month count, `Days` the whole-span day count,
/// `Seconds` the whole-span nanosecond count. The one place the per-unit
/// `Duration` shaping lives; the assembly goes through
/// [`Temporal::duration_checked`], so a between result cannot exceed the
/// duration representability bound either.
fn shaped_duration(fields: BetweenFields, unit: BetweenUnit) -> Result<Temporal> {
    // `span_days` is the unbounded magnitude (a civil span over unbounded
    // i64 years), range-checked against the day bound only when the `Days`
    // unit keeps it.
    let (months, days, nanos) = match unit {
        BetweenUnit::Full => (fields.months, fields.days, fields.nanos),
        BetweenUnit::Months => (fields.months, 0, 0),
        BetweenUnit::Days => (
            0,
            i64::try_from(fields.span_days).map_err(|_| range_err())?,
            0,
        ),
        BetweenUnit::Seconds => (0, 0, fields.span_nanos),
    };
    Temporal::duration_checked(months, days, nanos)
}

pub fn duration_between(a: &Temporal, b: &Temporal) -> Result<Temporal> {
    duration_between_unit(a, b, BetweenUnit::Full)
}

#[derive(Clone, Copy, Debug)]
pub enum BetweenUnit {
    Full,
    Months,
    Days,
    Seconds,
}

impl BetweenUnit {
    fn requires_date(self) -> bool {
        match self {
            Self::Months | Self::Days => true,
            Self::Full | Self::Seconds => false,
        }
    }
}

/// A civil value's parts: the unbounded-year calendar date ([`Ymd`]) and
/// the within-day nanosecond count, named so call sites cannot swap
/// fields.
#[derive(Clone, Copy)]
struct CivilParts {
    date: Ymd,
    nanos: i64,
}

/// The parts of an in-chrono-range datetime — the one lowering from
/// chrono's world into the parts every date-like pair decomposes through:
/// the chrono-range domains (wall, instant, zoned-as-UTC) lower their
/// resolved datetimes into it ([`calendar_duration`]), and `civil_parts`
/// lowers its in-range operands the same way. The proleptic civil
/// calendar is the same calendar inside chrono's range.
fn datetime_parts(dt: NaiveDateTime) -> CivilParts {
    CivilParts {
        date: Ymd::from(dt.date()),
        nanos: time_to_nanos(dt.time()),
    }
}

fn civil_parts(t: &Temporal) -> Option<CivilParts> {
    let ymd = |year: &i64, month: &u32, day: &u32| Ymd {
        year: *year,
        month: *month,
        day: *day,
    };
    match t {
        Temporal::CivilDate { year, month, day } => Some(CivilParts {
            date: ymd(year, month, day),
            nanos: 0,
        }),
        Temporal::CivilDateTime {
            year,
            month,
            day,
            time,
        } => Some(CivilParts {
            date: ymd(year, month, day),
            nanos: time_to_nanos(*time),
        }),
        Temporal::Date(d) => Some(datetime_parts(d.and_time(NaiveTime::MIN))),
        Temporal::LocalDateTime(dt) => Some(datetime_parts(*dt)),
        _ => None,
    }
}

/// Whether `t` is a genuinely civil value (unbounded i64 years).
fn is_civil(t: &Temporal) -> bool {
    matches!(
        t,
        Temporal::CivilDate { .. } | Temporal::CivilDateTime { .. }
    )
}

/// The civil parts of both operands when they are date-like and at least one
/// is a genuinely civil value (unbounded i64 years); `None` leaves the pair
/// to the chrono/zone domains below.
fn civil_parts_pair(a: &Temporal, b: &Temporal) -> Option<(CivilParts, CivilParts)> {
    if !is_civil(a) && !is_civil(b) {
        return None;
    }
    Some((civil_parts(a)?, civil_parts(b)?))
}

/// The month count of the calendar difference `a → end`, over the pair's
/// start and its crossing-adjusted end ([`crossed_day_parts`]) — the one
/// rule every `duration.between` / `duration.inMonths` decomposition
/// reads. Neo4j's `TemporalValue.until` hands the pair to java.time
/// (`LocalDate`'s date rule, after `LocalDateTime`'s crossing
/// adjustment), whose private `monthsUntil` packs each side's proleptic
/// month index with its day of month and divides the packed difference
/// by the pack width with truncation, so a month counts only once the
/// end day of month has covered the start's — `2024-01-31 → 2024-02-29`
/// is zero months, where a clamp-overshoot probe counts one because the
/// clamped step (`01-31 + 1M = 02-29`) lands on the end without passing
/// it — and the truncated (not floored) division keeps the backward
/// direction symmetric (`2024-03-31 → 2024-02-29` stays minus one month,
/// not two).
fn months_between(a: CivilParts, end: CivilParts) -> i128 {
    /// The pack width: one past the longest month, so the day of month
    /// rides in the packed value without carrying into the month index.
    const PACK: i128 = 32;
    let pack =
        |p: CivilParts| month_index(p.date.year, p.date.month) * PACK + i128::from(p.date.day);
    (pack(end) - pack(a)) / PACK
}

/// `b` at the day the pair's time of day crosses — the end-date
/// adjustment java.time's `LocalDateTime.until(other, MONTHS)` makes
/// before its date-only month count: `b`'s date steps back one day when
/// `b` reads later in the calendar but earlier in the day, forward one
/// day in the mirrored case, and not at all otherwise (a pair with no
/// time of day, or an equal one, never crosses).
fn crossed_day_parts(a: CivilParts, b: CivilParts) -> CivilParts {
    let a_days = a.date.epoch_days();
    let b_days = b.date.epoch_days();
    let shift = match (b_days.cmp(&a_days), b.nanos.cmp(&a.nanos)) {
        (Ordering::Greater, Ordering::Less) => -1,
        (Ordering::Less, Ordering::Greater) => 1,
        _ => 0,
    };
    // No crossing returns `b` itself: `ymd_from_days` normalizes, so it
    // is not the identity on a date the calendar does not carry.
    if shift == 0 {
        return b;
    }
    CivilParts {
        date: ymd_from_days(b_days + shift),
        nanos: b.nanos,
    }
}

/// The whole months from `a` to `b` — java.time's `LocalDateTime.until(b,
/// MONTHS)`: the [`months_between`] count over the crossing-adjusted end
/// ([`crossed_day_parts`]). Unbounded i64 years: the count is i128,
/// checked into the Duration field's i64.
fn months_until(a: CivilParts, b: CivilParts) -> Result<i64> {
    i64::try_from(months_between(a, crossed_day_parts(a, b))).map_err(|_| range_err())
}

/// The whole days from `a` to `b` — java.time's `LocalDateTime.until(b,
/// DAYS)`: the day count to the crossing-adjusted end
/// ([`crossed_day_parts`]), so a day counts only once `b`'s time of day
/// has covered `a`'s.
fn days_until(a: CivilParts, b: CivilParts) -> i128 {
    crossed_day_parts(a, b).date.epoch_days() - a.date.epoch_days()
}

/// The calendar difference between two date-like parts on their own
/// timeline — the one decomposition every naive domain lowers into: the
/// chrono-range domains through [`datetime_parts`]
/// ([`calendar_duration`]), the unbounded civil pair directly
/// ([`PairDomain::Civil`]). The one crossing adjustment
/// ([`crossed_day_parts`]), the [`months_until`] count over it, the
/// clamped month step ([`civil_add_months`]), the day remainder to the
/// crossed end, and the exact sub-day remainder; the whole-span
/// magnitudes feed the `Days` and `Seconds` units. The zoned-pair
/// stepper ([`zoned_pair_duration`]) reads the same month and day counts
/// on its own timeline.
///
/// A raw day-of-month difference used to shape the civil path's month-end
/// spans as `P1M-2D` (`+…-01-31 → +…-02-29`) and cross-sign spans as
/// `P1M-15D` where the same calendar positions in chrono range answer
/// `P16D`.
fn calendar_fields(a: CivilParts, b: CivilParts) -> Result<BetweenFields> {
    // The one crossing adjustment: the month count, the day remainder and
    // the sub-day remainder all read `b` at the day the pair's time of
    // day crosses ([`crossed_day_parts`]).
    let end = crossed_day_parts(a, b);
    let months = months_until(a, b)?;
    // The clamped month step lands the calendar month; the time of day is
    // `a`'s own — a month step never changes it.
    let after_m = civil_add_months(a.date, months)?;
    let a_days = a.date.epoch_days();
    let b_days = b.date.epoch_days();
    let end_days = end.date.epoch_days();
    // The day remainder to the crossed end, bounded by the days of (at
    // most) two consecutive months since the month step lands within one
    // calendar month of it.
    let days = end_days - after_m.epoch_days();
    // The sub-day remainder after both steps: the stepped date is within
    // a day of `b`, so this stays inside one day of nanoseconds.
    let nanos = (b_days - end_days) * NANOS_PER_DAY + i128::from(b.nanos - a.nanos);
    // The whole-span magnitudes: the exact nanosecond total, and whole
    // days truncated toward zero out of it — the days covered in the
    // direction of travel, the reference engine's `inDays` answer for a
    // datetime pair. Fits i128 for any i64 year (~5.8e35 ns at
    // ±i64::MAX years).
    let span_nanos = (b_days - a_days) * NANOS_PER_DAY + i128::from(b.nanos) - i128::from(a.nanos);
    Ok(BetweenFields {
        months,
        days: i64::try_from(days).map_err(|_| range_err())?,
        nanos,
        span_days: span_nanos / NANOS_PER_DAY,
        span_nanos,
    })
}

/// The one classification of the operand pair that selects the comparison
/// domain (F-1-3): every predicate is evaluated exactly once here, and
/// `duration_between_unit` matches on the outcome instead of re-deriving it.
enum PairDomain<'a> {
    /// Both operands are date-like and at least one is a genuinely civil
    /// value (unbounded i64 years): the exact i128 difference.
    Civil { a: CivilParts, b: CivilParts },
    /// Both operands are times of day: compare within-day nanos, read at UTC
    /// when both are zoned (`TimeReading::Utc`). Month- and day-sized units
    /// are undefined for a pair with no date.
    BothTimes { reading: TimeReading },
    /// One operand is a time of day and the other is dated (non-IANA datetime
    /// or date-like): wall-clock within-day nanos, never at UTC, keeping the
    /// zero-month/zero-day reading.
    TimeAndDated,
    /// An offset time against a datetime: the time borrows the datetime's
    /// wall date (`ctx`) at its own offset, and the instant span between
    /// the two is the difference, all nanoseconds — the time side has no
    /// date to decompose months or days from.
    TimeInstant { ctx: &'a Temporal },
    /// A `datetime` against a `datetime`, a `date` or a `localdatetime`
    /// — at least one side carrying zone-ness of its own (a named zone,
    /// an offset, or no zone at all): the pair steps the start's local
    /// timeline ([`zoned_pair_duration`]), never the UTC instants'
    /// calendar. `frame` is the zoned operand's zone (the start's when
    /// both are zoned) — the zone a naive side attaches to and the end
    /// reads at — and `a`/`b` the operands in stepper form, extracted
    /// once at the classification so the consumer never re-matches the
    /// values.
    ZonedPair {
        frame: Frame<'a>,
        a: PairSide,
        b: PairSide,
    },
    /// A local time against an IANA-zoned datetime (`ctx`): compare at
    /// `zone`, the time anchored to `ctx`'s wall date.
    Zoned { zone: &'a str, ctx: &'a Temporal },
    /// Neither operand is zoned: compare naive wall clocks.
    Wall,
}

/// An operand's comparison shape, classified once per operand so the pair
/// match never re-probes the value.
enum OperandShape<'a> {
    /// A time of day; `zoned` distinguishes `Temporal::Time` (an
    /// offset-carrying time) from `Temporal::LocalTime`.
    Time { zoned: bool },
    /// A `Temporal::DateTime` with everything its pairs read: `zone` the
    /// named-zone id the transport carries (the IANA region it names; the
    /// tz-database single-word names and the offset spellings carry none,
    /// ADR-0325), `frame` the zone a pair it frames is read in — the
    /// tz-database calendar the zone spelling resolves through
    /// ([`calendar_zone`], the resolution set — the single-word names
    /// included) and the value's own offset — and `side` the value in
    /// stepper form, both built once here so no arm rebuilds them.
    DateTime {
        zone: Option<&'a str>,
        frame: Frame<'a>,
        side: PairSide,
    },
    /// A chrono-range date (at midnight) or local datetime: its wall
    /// clock.
    Naive(NaiveDateTime),
    /// A civil value or duration.
    Other,
}

fn operand_shape(t: &Temporal) -> OperandShape<'_> {
    match t {
        Temporal::LocalTime(_) => OperandShape::Time { zoned: false },
        Temporal::Time { .. } => OperandShape::Time { zoned: true },
        Temporal::DateTime {
            zone, offset, utc, ..
        } => OperandShape::DateTime {
            zone: zone_region(zone.as_deref()),
            frame: Frame {
                calendar: calendar_zone(zone.as_deref()),
                offset: *offset,
            },
            side: PairSide::Zoned {
                utc: *utc,
                offset: *offset,
            },
        },
        Temporal::Date(d) => OperandShape::Naive(d.and_time(NaiveTime::MIN)),
        Temporal::LocalDateTime(dt) => OperandShape::Naive(*dt),
        Temporal::CivilDate { .. }
        | Temporal::CivilDateTime { .. }
        | Temporal::CivilZoned(_)
        | Temporal::Duration { .. } => OperandShape::Other,
    }
}

fn pair_domain<'a>(a: &'a Temporal, b: &'a Temporal) -> PairDomain<'a> {
    if let Some((a_parts, b_parts)) = civil_parts_pair(a, b) {
        return PairDomain::Civil {
            a: a_parts,
            b: b_parts,
        };
    }
    use OperandShape::*;
    match (operand_shape(a), operand_shape(b)) {
        // Both time-of-day: within-day nanos, read at UTC when both zoned.
        (Time { zoned: za }, Time { zoned: zb }) => PairDomain::BothTimes {
            reading: if za && zb {
                TimeReading::Utc
            } else {
                TimeReading::Wall
            },
        },
        // An offset time against any datetime: the time takes the
        // datetime's date, keeping its own offset, and the pair compares
        // instants — never times of day, which drop the date the offset
        // shift can cross.
        (Time { zoned: true }, DateTime { .. }) => PairDomain::TimeInstant { ctx: b },
        (DateTime { .. }, Time { zoned: true }) => PairDomain::TimeInstant { ctx: a },
        // A local time against a non-IANA datetime, or any time of day
        // against a date-like value: wall-clock nanos, never at UTC.
        (Time { zoned: false }, DateTime { zone: None, .. })
        | (DateTime { zone: None, .. }, Time { zoned: false })
        | (Time { .. }, Naive(_) | Other)
        | (Naive(_) | Other, Time { .. }) => PairDomain::TimeAndDated,
        // A local time against an IANA-zoned datetime reads the pair at
        // its zone.
        (
            Time { zoned: false },
            DateTime {
                zone: Some(zone), ..
            },
        ) => PairDomain::Zoned { zone, ctx: b },
        (
            DateTime {
                zone: Some(zone), ..
            },
            Time { zoned: false },
        ) => PairDomain::Zoned { zone, ctx: a },
        // A `datetime` start against a `datetime`, `date` or
        // `localdatetime` end: the pair steps the start's local timeline,
        // framed by the start's own zone-ness — the tz-database calendar
        // its zone spelling resolves through (the resolution set: an IANA
        // region or one of the database's single-word names, where the
        // transport id the `zone` field carries drops the single-word
        // set), or its own offset for the offset-completable spellings.
        (DateTime { frame, side, .. }, DateTime { side: end, .. }) => PairDomain::ZonedPair {
            frame,
            a: side,
            b: end,
        },
        (DateTime { frame, side, .. }, Naive(wall)) => PairDomain::ZonedPair {
            frame,
            a: side,
            b: PairSide::Naive(wall),
        },
        // A `date` or `localdatetime` start against a `datetime` end: the
        // naive start attaches to the end's zone-ness, which frames the
        // pair.
        (Naive(wall), DateTime { frame, side, .. }) => PairDomain::ZonedPair {
            frame,
            a: PairSide::Naive(wall),
            b: side,
        },
        // The remaining pairs hold no `datetime` with a reading beside
        // them: wall clocks (a civil value or duration has none, the
        // typed no-reading error).
        (Naive(_) | Other, Naive(_) | Other)
        | (DateTime { .. }, Other)
        | (Other, DateTime { .. }) => PairDomain::Wall,
    }
}

/// Both operands mapped by `f`, or the `duration.between` type error when a
/// value has no reading in the pair's domain. The one map-or-error step: the
/// datetime resolvers and the time-of-day arm share it.
fn map_pair<T>(a: &Temporal, b: &Temporal, f: impl Fn(&Temporal) -> Option<T>) -> Result<(T, T)> {
    let map_one = |t: &Temporal| f(t).ok_or_else(between_err);
    Ok((map_one(a)?, map_one(b)?))
}

/// Error returned when an operand has no reading in the pair's comparison
/// domain (`duration.between`'s typed no-reading signal).
fn between_err() -> Error {
    Error::ty("duration.between")
}

/// Shape the difference between the pair's two resolved datetimes per
/// `unit`: both lower to [`CivilParts`] ([`datetime_parts`]) and the one
/// [`calendar_fields`] decomposition shapes them.
fn calendar_duration(da: NaiveDateTime, db: NaiveDateTime, unit: BetweenUnit) -> Result<Temporal> {
    shaped_duration(
        calendar_fields(datetime_parts(da), datetime_parts(db))?,
        unit,
    )
}

/// The difference across a pair with a `datetime` side — the reference
/// engine's stepper, the inverse of its `datetime + duration` split: the
/// calendar units step the start's local timeline, the sub-day tail
/// moves the instant. Each unit reads the pair at `frame` (a naive side
/// attached to it, the end's instant read at it): the month count over
/// [the start's wall clock, the end's], the start stepped by the months,
/// the day count over [the stepped start's wall clock, the end's], the
/// start stepped by the days, and the sub-day remainder as the true
/// instant distance from that stepped start to the end. Every step reads
/// the stepped start afresh, so a month step landing in a DST gap counts
/// its days from the shifted clock (`Jan 29 02:30 → Mar 30 03:00`, both
/// `[Europe/Stockholm]`, is `P2MT23H30M`), and a naive start keeps its
/// own wall clock between steps (`localdatetime('2026-03-29T02:30')` →
/// `Mar 30 04:00[Europe/Stockholm]` is `P1DT1H30M`).
///
/// A DST-crossing or offset-shifted pair therefore answers its local
/// calendar, not the UTC instants' (`Sep 25 12:00+02:00 → Nov 25
/// 12:00+01:00`, both `[Europe/Stockholm]`, is `P2M`, not `P2MT1H`;
/// `localdatetime('2026-03-28T01:00') → Mar 30 04:00[Europe/Stockholm]`
/// is `P2DT3H`, not the instants' `P2DT2H`), while a pair of instants
/// that differ only in zone still answers zero and a spring-forward day
/// still answers its elapsed hours (`01:00+01:00 → 04:00+02:00` is
/// `PT2H`, never the wall `PT3H`). `Months` reads the month count,
/// `Days` the unstepped pair's whole local days, `Seconds` the instant
/// span. A side whose wall clock leaves chrono's range has no local
/// timeline to decompose on: the typed `duration.between` no-reading,
/// never a fabricated reading.
fn zoned_pair_duration(
    frame: Frame<'_>,
    a: PairSide,
    b: PairSide,
    unit: BetweenUnit,
) -> Result<Temporal> {
    let local = |side: PairSide| Some(datetime_parts(side.attach(frame)?.0));
    let b_utc = b.instant(frame).ok_or_else(between_err)?;
    let end = datetime_parts(frame.wall_at(b_utc).ok_or_else(between_err)?);
    let start = local(a).ok_or_else(between_err)?;
    let months = months_until(start, end)?;
    let after_months = a
        .step(frame, CivilUnit::Months(months))
        .ok_or_else(between_err)?;
    let days = days_until(local(after_months).ok_or_else(between_err)?, end);
    let days = i64::try_from(days).map_err(|_| range_err())?;
    let stepped = after_months
        .step(frame, CivilUnit::Days(days))
        .ok_or_else(between_err)?;
    let stepped_utc = stepped.instant(frame).ok_or_else(between_err)?;
    let a_utc = a.instant(frame).ok_or_else(between_err)?;
    shaped_duration(
        // The spans the stepper owns: the sub-day remainder on the
        // instant timeline (the stepped start is within a day of the
        // end's local reading, so it stays inside one day of nanoseconds
        // plus the offset change across it), the unstepped pair's whole
        // local days, and the whole instant span — where the naive
        // domains read the parts' own nanoseconds for both spans.
        BetweenFields {
            months,
            days,
            nanos: utc_epoch_nanos(b_utc) - utc_epoch_nanos(stepped_utc),
            span_days: days_until(start, end),
            span_nanos: utc_epoch_nanos(b_utc) - utc_epoch_nanos(a_utc),
        },
        unit,
    )
}

fn time_only_duration(
    a: &Temporal,
    b: &Temporal,
    reading: TimeReading,
    unit: BetweenUnit,
) -> Result<Temporal> {
    let (a_nanos, b_nanos) = map_pair(a, b, |t| time_nanos_of(t, reading))?;
    shaped_duration(
        BetweenFields::from_nanos(i128::from(b_nanos) - i128::from(a_nanos)),
        unit,
    )
}

impl PairDomain<'_> {
    fn check_unit(&self, unit: BetweenUnit) -> Result<()> {
        match self {
            Self::BothTimes { .. } if unit.requires_date() => {
                Err(Error::ty("Unsupported unit for a pair of times"))
            }
            Self::BothTimes { .. }
            | Self::TimeAndDated
            | Self::Civil { .. }
            | Self::TimeInstant { .. }
            | Self::Zoned { .. }
            | Self::ZonedPair { .. }
            | Self::Wall => Ok(()),
        }
    }
}

pub fn duration_between_unit(a: &Temporal, b: &Temporal, unit: BetweenUnit) -> Result<Temporal> {
    let domain = pair_domain(a, b);
    domain.check_unit(unit)?;
    match domain {
        PairDomain::Civil {
            a: a_parts,
            b: b_parts,
        } => shaped_duration(calendar_fields(a_parts, b_parts)?, unit),
        PairDomain::BothTimes { reading } => time_only_duration(a, b, reading, unit),
        PairDomain::TimeAndDated => time_only_duration(a, b, TimeReading::Wall, unit),
        PairDomain::TimeInstant { ctx } => {
            let (da, db) = map_pair(a, b, |t| offset_instant(t, ctx))?;
            let span = (db - da).num_nanoseconds().ok_or_else(range_err)?;
            shaped_duration(BetweenFields::from_nanos(i128::from(span)), unit)
        }
        PairDomain::Zoned { zone, ctx } => {
            let (da, db) = map_pair(a, b, |t| as_utc_instant(t, ctx, zone))?;
            calendar_duration(da, db, unit)
        }
        PairDomain::ZonedPair { frame, a, b } => zoned_pair_duration(frame, a, b, unit),
        PairDomain::Wall => {
            let (da, db) = map_pair(a, b, wall_dt)?;
            calendar_duration(da, db, unit)
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use super::*;

    #[test]
    fn pair_domain_distinguishes_both_times_from_time_and_dated() {
        let zoned_a = Temporal::Time {
            time: NaiveTime::from_hms_opt(10, 0, 0).unwrap(),
            offset: 3600,
        };
        let zoned_b = Temporal::Time {
            time: NaiveTime::from_hms_opt(12, 0, 0).unwrap(),
            offset: 7200,
        };
        let local_t = Temporal::LocalTime(NaiveTime::from_hms_opt(10, 0, 0).unwrap());
        let date = Temporal::Date(NaiveDate::from_ymd_opt(2026, 6, 1).unwrap());

        assert!(matches!(
            pair_domain(&zoned_a, &zoned_b),
            PairDomain::BothTimes {
                reading: TimeReading::Utc
            }
        ));
        assert!(matches!(
            pair_domain(&zoned_a, &local_t),
            PairDomain::BothTimes {
                reading: TimeReading::Wall
            }
        ));
        assert!(matches!(
            pair_domain(&local_t, &date),
            PairDomain::TimeAndDated
        ));
        assert!(matches!(
            pair_domain(&zoned_a, &date),
            PairDomain::TimeAndDated
        ));

        assert!(duration_between_unit(&zoned_a, &zoned_b, BetweenUnit::Days).is_err());
        assert!(duration_between_unit(&zoned_a, &zoned_b, BetweenUnit::Months).is_err());
        assert!(duration_between_unit(&zoned_a, &date, BetweenUnit::Days).is_ok());
        assert!(duration_between_unit(&local_t, &date, BetweenUnit::Months).is_ok());
    }
}
