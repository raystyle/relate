//! The temporal component-accessor vocabulary and the one reader per
//! component.
//!
//! Neo4j rejects a component read on a kind that has no such component
//! (`date().hour`, `duration({days: 1}).year`, `date().epochSeconds`) with a
//! typed `TypeError`; the engine answered null. The readers below are the one
//! exposure source: a component is answered when the kind's part readers
//! produce it and rejected otherwise ([`read`]), so no second table can
//! admit a component a reader cannot produce.

use chrono::{NaiveTime, Timelike};

use crate::{Error, Result, Value};

use super::arith::Ymd;
use super::civil_epoch_days;
use super::field::{quarter_of_month, quarter_start_month};
use super::zone::{add_offset, zone_region};
use super::{
    format_zone_offset, lookup, split_seconds, Temporal, DAYS_PER_WEEK, MINUTES_PER_HOUR,
    MONTHS_PER_QUARTER, MONTHS_PER_YEAR, NANOS_PER_MICRO, NANOS_PER_MILLI, SECONDS_PER_HOUR,
    SECONDS_PER_MINUTE,
};

/// One calendar/time component an accessor can read. The variants are the
/// accessor vocabulary, not per-kind: [`component_value`] answers only the
/// kinds that carry the part, and its `None` is the typed rejection's cue.
/// Private to this module: the name table's inverse and the reader are its
/// only users.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Component {
    Year,
    Month,
    Day,
    OrdinalDay,
    Quarter,
    Week,
    WeekYear,
    DayOfWeek,
    DayOfQuarter,
    Hour,
    Minute,
    Second,
    Millisecond,
    Microsecond,
    Nanosecond,
    Timezone,
    Offset,
    OffsetSeconds,
    OffsetMinutes,
    EpochSeconds,
    EpochMillis,
}

impl Component {
    /// The accessor spellings, lower-case. `weekDay` is Neo4j's alias for
    /// `dayOfWeek`, so both names map to one variant. This is the only name
    /// table; [`Component::from_name`] is its inverse.
    const TABLE: &'static [(&'static str, Component)] = &[
        ("year", Component::Year),
        ("month", Component::Month),
        ("day", Component::Day),
        ("ordinalday", Component::OrdinalDay),
        ("quarter", Component::Quarter),
        ("week", Component::Week),
        ("weekyear", Component::WeekYear),
        ("dayofweek", Component::DayOfWeek),
        ("weekday", Component::DayOfWeek),
        ("dayofquarter", Component::DayOfQuarter),
        ("hour", Component::Hour),
        ("minute", Component::Minute),
        ("second", Component::Second),
        ("millisecond", Component::Millisecond),
        ("microsecond", Component::Microsecond),
        ("nanosecond", Component::Nanosecond),
        ("timezone", Component::Timezone),
        ("offset", Component::Offset),
        ("offsetseconds", Component::OffsetSeconds),
        ("offsetminutes", Component::OffsetMinutes),
        ("epochseconds", Component::EpochSeconds),
        ("epochmillis", Component::EpochMillis),
    ];

    fn from_name(name: &str) -> Option<Self> {
        lookup(Self::TABLE, name)
    }
}

/// One duration component. Neo4j exposes only the plural aggregate
/// spellings (`years`, not `year`); the singular calendar names are not
/// duration components at all.
#[derive(Clone, Copy)]
enum DurationComponent {
    Years,
    Quarters,
    Months,
    Weeks,
    Days,
    Hours,
    Minutes,
    Seconds,
    Millis,
    Micros,
    Nanos,
    MonthsOfYear,
    QuartersOfYear,
    MonthsOfQuarter,
    DaysOfWeek,
    MinutesOfHour,
    SecondsOfMinute,
    MillisOfSecond,
    MicrosOfSecond,
    NanosOfSecond,
}

impl DurationComponent {
    /// The duration accessor spellings, lower-case; the inverse is
    /// [`DurationComponent::from_name`].
    const TABLE: &'static [(&'static str, DurationComponent)] = &[
        ("years", DurationComponent::Years),
        ("quarters", DurationComponent::Quarters),
        ("months", DurationComponent::Months),
        ("weeks", DurationComponent::Weeks),
        ("days", DurationComponent::Days),
        ("hours", DurationComponent::Hours),
        ("minutes", DurationComponent::Minutes),
        ("seconds", DurationComponent::Seconds),
        ("milliseconds", DurationComponent::Millis),
        ("microseconds", DurationComponent::Micros),
        ("nanoseconds", DurationComponent::Nanos),
        ("monthsofyear", DurationComponent::MonthsOfYear),
        ("quartersofyear", DurationComponent::QuartersOfYear),
        ("monthsofquarter", DurationComponent::MonthsOfQuarter),
        ("daysofweek", DurationComponent::DaysOfWeek),
        ("minutesofhour", DurationComponent::MinutesOfHour),
        ("secondsofminute", DurationComponent::SecondsOfMinute),
        ("millisecondsofsecond", DurationComponent::MillisOfSecond),
        ("microsecondsofsecond", DurationComponent::MicrosOfSecond),
        ("nanosecondsofsecond", DurationComponent::NanosOfSecond),
    ];

    fn from_name(name: &str) -> Option<Self> {
        lookup(Self::TABLE, name)
    }
}

/// Every duration accessor spelling, in table order — the enumeration the
/// component tests walk, so a test's key set derives from this one table
/// and never from a second copy of the vocabulary (`ClockKind::all` is
/// the calendar-side sibling of the same shape).
#[cfg(test)]
pub(super) fn duration_accessor_names() -> impl Iterator<Item = &'static str> {
    DurationComponent::TABLE.iter().map(|(name, _)| *name)
}

/// The component `key` of `t`, or the typed rejection the reference engine
/// raises for a component the value's kind does not carry. The reader's own
/// `None` *is* the exposure policy: there is no second table to disagree
/// with, and an unreadable stored value is the reader's typed range failure
/// rather than an internal error.
pub(super) fn read(t: &Temporal, key: &str) -> Result<Value> {
    let name = key.to_ascii_lowercase();
    if let Temporal::Duration {
        months,
        days,
        nanos,
    } = t
    {
        let component =
            DurationComponent::from_name(&name).ok_or_else(|| no_component("duration", key))?;
        return duration_component(*months, *days, *nanos, component);
    }
    // A proleptic civil form reads as the kind it extends (`kind_name`).
    let kind = t.kind_name();
    let component = Component::from_name(&name).ok_or_else(|| no_component(kind, key))?;
    component_value(t, component)?.ok_or_else(|| no_component(kind, key))
}

/// The one rejection spelling for an accessor a kind does not carry.
fn no_component(kind: &str, key: &str) -> Error {
    Error::ty(format!("no such component '{key}' on a {kind} value"))
}

/// An ISO-8601 week and the week-year that owns it.
struct IsoWeek {
    week_year: i64,
    week: i64,
}

impl Ymd {
    /// ISO weekday, Monday = 1 .. Sunday = 7 (1970-01-01 was a Thursday).
    fn day_of_week(self) -> i64 {
        // The remainder is 0..=6, so the narrowing is exact.
        (self.epoch_days() + 3).rem_euclid(7) as i64 + 1
    }

    fn ordinal_day(self) -> i64 {
        let jan_first = civil_epoch_days(self.year, 1, 1);
        // Within 0..=365 by construction.
        (self.epoch_days() - jan_first) as i64 + 1
    }

    fn quarter(self) -> u32 {
        quarter_of_month(self.month)
    }

    fn day_of_quarter(self) -> i64 {
        let quarter_start = civil_epoch_days(self.year, quarter_start_month(self.month), 1);
        // Within a quarter, 0..=91 by construction.
        (self.epoch_days() - quarter_start) as i64 + 1
    }

    /// The ISO-8601 week and week-year over the wide day arithmetic, so a
    /// ±999999999 year reads exactly as an in-range one. The `year ± 1`
    /// below cannot overflow: a civil year is range-checked to ±999999999
    /// at construction (`construct.rs`).
    fn iso_week(self) -> IsoWeek {
        let week = (self.ordinal_day() - self.day_of_week() + 10) / 7;
        if week < 1 {
            IsoWeek {
                week_year: self.year - 1,
                week: iso_weeks_in_year(self.year - 1),
            }
        } else if week > iso_weeks_in_year(self.year) {
            IsoWeek {
                week_year: self.year + 1,
                week: 1,
            }
        } else {
            IsoWeek {
                week_year: self.year,
                week,
            }
        }
    }
}

/// 53 for a year whose first or last day is a Thursday (a leap year's last
/// day is one weekday past its first, so leapness needs no separate test);
/// 52 otherwise.
fn iso_weeks_in_year(year: i64) -> i64 {
    const THURSDAY: i64 = 4;
    let day_of_week = |month, day| Ymd { year, month, day }.day_of_week();
    if day_of_week(1, 1) == THURSDAY || day_of_week(12, 31) == THURSDAY {
        53
    } else {
        52
    }
}

/// The date part of a clock value: its local calendar date. `None` for a
/// kind without a date; an out-of-range `utc + offset` (reachable from a
/// decoded parameter) is the typed range failure, never a silent UTC
/// reading.
fn date_part(t: &Temporal) -> Result<Option<Ymd>> {
    Ok(match t {
        Temporal::Date(d) => Some((*d).into()),
        Temporal::LocalDateTime(dt) => Some(dt.date().into()),
        Temporal::DateTime { utc, offset, .. } => Some(add_offset(*utc, *offset)?.date().into()),
        Temporal::CivilDate { year, month, day }
        | Temporal::CivilDateTime {
            year, month, day, ..
        } => Some(Ymd {
            year: *year,
            month: *month,
            day: *day,
        }),
        Temporal::CivilZoned(f) => Some(Ymd {
            year: f.year,
            month: f.month,
            day: f.day,
        }),
        _ => None,
    })
}

/// The time-of-day part of a clock value. The error contract is
/// [`date_part`]'s.
fn time_part(t: &Temporal) -> Result<Option<NaiveTime>> {
    Ok(match t {
        Temporal::LocalTime(tm) | Temporal::Time { time: tm, .. } => Some(*tm),
        Temporal::LocalDateTime(dt) => Some(dt.time()),
        Temporal::DateTime { utc, offset, .. } => Some(add_offset(*utc, *offset)?.time()),
        Temporal::CivilDateTime { time, .. } => Some(*time),
        Temporal::CivilZoned(f) => Some(f.time),
        _ => None,
    })
}

/// The UTC offset a zoned clock value carries; `None` for the zoneless
/// kinds.
fn offset_part(t: &Temporal) -> Option<i32> {
    match t {
        Temporal::Time { offset, .. } | Temporal::DateTime { offset, .. } => Some(*offset),
        Temporal::CivilZoned(f) => Some(f.offset),
        _ => None,
    }
}

/// The `timezone` rendering: the stored zone spelling when the value names
/// one (an IANA region or a fixed `+HH:MM`/`GMT+HH:MM` spelling), `Z` for
/// UTC, and the offset-only spelling otherwise — the same zero-offset rule
/// the ISO suffix uses.
fn timezone_part(t: &Temporal) -> Option<String> {
    let offset = offset_part(t)?;
    let named_zone = match t {
        Temporal::DateTime { zone, .. } => zone.as_deref(),
        Temporal::CivilZoned(f) => f.zone.as_deref(),
        _ => None,
    };
    // A numeric offset spelling renders through the one zero-offset rule
    // (`format_zone_offset` answers `Z` for 0, and a `Z`-zoned value is 0
    // by construction), so `.timezone` and `.offset` agree on `Z`; a
    // `GMT`/`UTC` prefixed spelling keeps its own text (Neo4j-verified:
    // `timezone: 'GMT'` answers `GMT` while `.offset` answers `Z`); a
    // value with no named zone renders its offset.
    Some(zone_region(named_zone).map_or_else(|| format_zone_offset(offset), String::from))
}

/// The one reader: the component's value for `t`, or `None` when the value's
/// kind carries no such part (the caller answers the typed rejection). An
/// unreadable stored value is the part reader's typed range failure.
fn component_value(t: &Temporal, component: Component) -> Result<Option<Value>> {
    // The calendar and clock components read one half each; a kind without
    // that half answers `None`.
    let ymd_int = |f: fn(Ymd) -> i64| -> Result<Option<Value>> {
        Ok(date_part(t)?.map(|d| Value::Int(f(d))))
    };
    let time_int = |f: fn(NaiveTime) -> i64| -> Result<Option<Value>> {
        Ok(time_part(t)?.map(|tm| Value::Int(f(tm))))
    };
    match component {
        Component::Year => ymd_int(|d| d.year),
        Component::Month => ymd_int(|d| i64::from(d.month)),
        Component::Day => ymd_int(|d| i64::from(d.day)),
        Component::OrdinalDay => ymd_int(Ymd::ordinal_day),
        Component::Quarter => ymd_int(|d| i64::from(d.quarter())),
        Component::Week => ymd_int(|d| d.iso_week().week),
        Component::WeekYear => ymd_int(|d| d.iso_week().week_year),
        Component::DayOfWeek => ymd_int(Ymd::day_of_week),
        Component::DayOfQuarter => ymd_int(Ymd::day_of_quarter),
        Component::Hour => time_int(|tm| i64::from(tm.hour())),
        Component::Minute => time_int(|tm| i64::from(tm.minute())),
        Component::Second => time_int(|tm| i64::from(tm.second())),
        Component::Millisecond => time_int(|tm| i64::from(tm.nanosecond() / 1_000_000)),
        Component::Microsecond => time_int(|tm| i64::from(tm.nanosecond() / 1_000)),
        Component::Nanosecond => time_int(|tm| i64::from(tm.nanosecond())),
        Component::Timezone => Ok(timezone_part(t).map(|z| Value::String(z.into()))),
        Component::Offset => {
            Ok(offset_part(t).map(|o| Value::String(format_zone_offset(o).into())))
        }
        Component::OffsetSeconds => Ok(offset_part(t).map(|o| Value::Int(i64::from(o)))),
        Component::OffsetMinutes => Ok(offset_part(t).map(|o| Value::Int(i64::from(o / 60)))),
        Component::EpochSeconds => Ok(epoch_millis(t)?.map(|ms| Value::Int(ms.div_euclid(1000)))),
        Component::EpochMillis => Ok(epoch_millis(t)?.map(Value::Int)),
    }
}

/// The zoned datetime's epoch milliseconds — the one epoch reading both
/// units derive from, as the reference engine does: a count that does not fit
/// i64 fails *both* `epochSeconds` and `epochMillis` (live: a year-500000000
/// datetime overflows its long on either accessor, while one at year
/// 285200616 reads exactly). The epoch components exist only on the zoned
/// datetime kinds; every other kind answers `None`.
fn epoch_millis(t: &Temporal) -> Result<Option<i64>> {
    // The one zoned-instant derivation (`Temporal::zoned_parts`, both
    // representations), never a per-consumer reassembly.
    let Some(parts) = t.zoned_parts() else {
        return Ok(None);
    };
    i64::try_from(parts.instant.div_euclid(NANOS_PER_MILLI))
        .map(Some)
        .map_err(|_| super::range_err())
}

fn duration_component(
    months: i64,
    days: i64,
    nanos: i128,
    component: DurationComponent,
) -> Result<Value> {
    // Each nanos lane's rounding, spelled once: the floored split of the
    // stored i128 nanos into whole seconds and the sub-second remainder
    // feeds the whole-second aggregate arms (truncating quotients, exactly
    // Neo4j's accessors) and the `…OfSecond` remainders, while the
    // nanosecond totals (`Nanos`, `Millis`, `Micros`) floor `nanos`
    // directly.
    //
    // The calendar arms truncate the stored months/days, and their `…Of…`
    // remainders take the sign of the stored component — the one
    // convention the clock accessors already carry and the reference
    // engine spells for every duration field: a negative duration
    // answers its own negative remainder (`P-10M` reads monthsOfYear =
    // -10), never a positive modulo. Every unit scale is the one field
    // table's (`field`, read through `super::`), never a literal restated
    // here; the months-of-year remainder answers its own arm and the
    // quarters-of-year count above it.
    let (total_seconds, sub_nanos) = split_seconds(nanos);
    let total_minutes = total_seconds / SECONDS_PER_MINUTE;
    let hours = total_seconds / SECONDS_PER_HOUR;
    // One lane: every arm answers an i128 — the stored i64s widened here,
    // the nanosecond totals already i128 — so the arms stay plain
    // arithmetic and the single narrowing below owns the whole range
    // contract: a component that does not fit i64 is the typed range
    // failure, never a truncating `as`.
    let months = i128::from(months);
    let days = i128::from(days);
    let months_of_year = months % MONTHS_PER_YEAR;
    let value = match component {
        DurationComponent::Years => months / MONTHS_PER_YEAR,
        DurationComponent::Months => months,
        DurationComponent::MonthsOfYear => months_of_year,
        DurationComponent::Quarters => months / MONTHS_PER_QUARTER,
        DurationComponent::QuartersOfYear => months_of_year / MONTHS_PER_QUARTER,
        DurationComponent::MonthsOfQuarter => months % MONTHS_PER_QUARTER,
        DurationComponent::Weeks => days / DAYS_PER_WEEK,
        DurationComponent::Days => days,
        DurationComponent::DaysOfWeek => days % DAYS_PER_WEEK,
        DurationComponent::Hours => hours,
        DurationComponent::Minutes => total_minutes,
        DurationComponent::MinutesOfHour => total_minutes % MINUTES_PER_HOUR,
        DurationComponent::Seconds => total_seconds,
        DurationComponent::SecondsOfMinute => total_seconds % SECONDS_PER_MINUTE,
        DurationComponent::Nanos => nanos,
        // Neo4j's accessors floor a negative nanosecond count
        // (`DurationValue.milliseconds`), so the i64::MIN edge is reachable
        // only through `div_euclid`; truncating division lands one unit
        // short (-9223372036854775807 instead of i64::MIN).
        DurationComponent::Millis => nanos.div_euclid(NANOS_PER_MILLI),
        DurationComponent::Micros => nanos.div_euclid(NANOS_PER_MICRO),
        DurationComponent::MillisOfSecond => sub_nanos / NANOS_PER_MILLI,
        DurationComponent::MicrosOfSecond => sub_nanos / NANOS_PER_MICRO,
        DurationComponent::NanosOfSecond => sub_nanos,
    };
    i64::try_from(value)
        .map(Value::Int)
        .map_err(|_| super::range_err())
}
