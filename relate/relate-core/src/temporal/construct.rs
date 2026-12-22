//! Construction of temporal values from components and maps. The
//! zone-resolution cluster lives in [`super::zone`] (ADR-0340), the
//! truncation cluster in [`super::truncate`], and the CIP-223 pattern
//! formatter in [`super::format`].

use chrono::{
    Datelike, Days, Duration as ChronoDur, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Weekday,
};

use crate::{bare_type_name, Error, Result, Value};

use super::arith::Ymd;
use super::clock::now_value;
use super::clock::{self, ClockKind};
use super::constructor_name::base_spelling;
use super::exact::{exact_number, DurationLanes, ExactNumber};
use super::field::DurationLane;
use super::field::NANOS_PER_DAY;
use super::field_rules::{
    self, DateForm, EpochField, Fields, Sources, ValidatedMap, DAY_OF_QUARTER_KEYS,
    DAY_OF_WEEK_KEYS, ORDINAL_DAY_KEYS,
};
use super::parse::{parse_iso, parse_pattern};
use super::zone::{add_offset, apply_timezone, offset_from_map, IanaAt, ResolvedZone};
use super::{
    civil_from_days, invalid_duration, weekday_from_i, CivilZonedFields, DurationBound,
    DurationField, Temporal, MONTHS_PER_QUARTER, NANOS_PER_MICRO, NANOS_PER_MILLI,
    NANOS_PER_SECOND,
};

/// The integer a temporal component map holds under `k`, or `None` when the
/// field is absent or null. A present non-integer is Neo4j's 22G06
/// non-assignable component (an `ArgumentError`): an integer-typed component
/// map never reads a float/string/bool/list value as an absent field. Null is
/// ignored, as Neo4j filters null-valued fields before constructing.
pub(super) fn map_int(map: &Fields, k: &str) -> Result<Option<i64>> {
    match map.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Int(v)) => Ok(Some(*v)),
        Some(other) => Err(Error::argument_error(format!(
            "cannot assign '{k}' of a {}",
            bare_type_name(other)
        ))),
    }
}

/// [`map_int`] narrowed to the bounded integer a component stores (`u32` for
/// a date/time field, `i32` for a calendar year). The one home of the
/// conversion and its typed out-of-range error.
pub(super) fn map_int_bounded<T>(map: &Fields, k: &str, msg: &str) -> Result<Option<T>>
where
    T: TryFrom<i64>,
{
    map_int(map, k)?
        .map(|value| T::try_from(value).map_err(|_| Error::argument_error(msg)))
        .transpose()
}

/// The first present spelling of a multi-spelling field (`dayOfWeek`/
/// `dayofweek`), validated through [`map_int`]. The first spelling keeps the
/// documented precedence when both are present.
pub(super) fn map_int_alias(map: &Fields, keys: &[&str]) -> Result<Option<i64>> {
    for key in keys {
        if let Some(value) = map_int(map, key)? {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

/// `(epoch seconds, subsecond nanos)` named by the epoch field `field` —
/// the field [`field_rules::validate_map`] selected, read through its own
/// key family, so the validator and the reader cannot disagree about which
/// field names the instant.
fn epoch_from_map(m: &Fields, field: EpochField) -> Result<(i64, u32)> {
    // The validator proved one spelling carries a non-null value; the alias
    // reader keeps the first-spelling precedence and the 22G06 rejection for
    // a non-integer.
    let value = map_int_alias(m, field.keys())?
        .ok_or_else(|| Error::argument_error(format!("{} must be an integer", field.name())))?;
    Ok(field.split(value))
}

/// The far-epoch civil construction for `datetime({epochMillis|epochSeconds:
/// ...})` (ADR-0683): `Some(Ok(value))` when the named instant is outside
/// chrono's range and the map carries no component override — the wall
/// clock is the UTC instant itself, `Z` zone; `Some(Err(..))` when it does
/// (the civil forms carry no construction vocabulary); `None` when the
/// instant is in chrono's range, the kind is not zoned, or the epoch field
/// does not read — the chrono path answers those unchanged.
fn far_epoch_zoned(kind: ClockKind, m: &Fields, field: EpochField) -> Option<Result<Temporal>> {
    if kind != ClockKind::DateTime {
        return None;
    }
    let (secs, nanos) = match epoch_from_map(m, field) {
        Ok(pair) => pair,
        // A non-integer epoch value: the chrono path raises its own
        // typed rejection.
        Err(_) => return None,
    };
    if chrono::DateTime::from_timestamp(secs, nanos).is_some() {
        return None;
    }
    if m.iter()
        .any(|(key, value)| !field_rules::is_epoch_field(key) && !value.is_null())
    {
        return Some(Err(Error::argument_error("epoch out of range")));
    }
    let total_nanos = i128::from(secs) * NANOS_PER_SECOND + i128::from(nanos);
    let days = total_nanos.div_euclid(NANOS_PER_DAY);
    let nanos_of_day = total_nanos.rem_euclid(NANOS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    // The civil family's own documented range (TCK ±999999999): an
    // instant past it — reachable through `epochSeconds`, whose i64
    // seconds span ~292 billion years — is the typed out-of-range
    // rejection, not an unbounded civil value.
    if !(-999_999_999..=999_999_999).contains(&year) {
        return Some(Err(Error::argument_error("epoch out of range")));
    }
    let time = NaiveTime::from_num_seconds_from_midnight_opt(
        u32::try_from(nanos_of_day / NANOS_PER_SECOND).ok()?,
        u32::try_from(nanos_of_day % NANOS_PER_SECOND).ok()?,
    )?;
    Some(Ok(Temporal::CivilZoned(Box::new(CivilZonedFields {
        year,
        month,
        day,
        time,
        offset: 0,
        zone: Some("Z".into()),
    }))))
}

/// The UTC naive datetime the selected epoch field names. Epoch fields are
/// instants on the UTC timeline by definition, so the conversion itself
/// needs no zone.
fn epoch_utc_dt(m: &Fields, field: EpochField) -> Result<NaiveDateTime> {
    let (secs, nanos) = epoch_from_map(m, field)?;
    // `split` answers nanos already in `0..=999_999_999`, so no clamp or
    // unchecked cast is needed here.
    chrono::DateTime::from_timestamp(secs, nanos)
        .map(|d| d.naive_utc())
        .ok_or_else(|| Error::argument_error("epoch out of range"))
}

pub(super) fn date_from_parts(year: i32, month: u32, day: u32) -> Result<NaiveDate> {
    NaiveDate::from_ymd_opt(year, month, day).ok_or_else(|| Error::argument_error("invalid date"))
}

pub(super) fn date_from_week(year: i32, week: u32, dow: Weekday) -> Result<NaiveDate> {
    // chrono's `from_isoywd_opt` computes `year ± 1` internally *before* its
    // range guard, so i32-extreme years (reachable here from week-date
    // strings, e.g. '2147483647W526') panic inside chrono. Restrict to
    // chrono's range ±1: the internal `year ± 1` then stays within i32 and
    // any genuinely out-of-range result still returns `None`.
    if !(-262_144..=262_144).contains(&year) {
        return Err(Error::argument_error("invalid week date"));
    }
    NaiveDate::from_isoywd_opt(year, week, dow)
        .ok_or_else(|| Error::argument_error("invalid week date"))
}

/// Whether a constructor argument is the clock-reading map form. The
/// literal fold consults this: a clock reading samples the clock, so folding
/// it would bake a lowering-time instant into the plan.
pub fn samples_clock(arg: &Value) -> bool {
    let Value::Map(m) = arg else {
        return false;
    };
    let defaulted = field_rules::null_components_as_defaults(m);
    field_rules::is_clock_reading(defaulted.as_ref().unwrap_or(m))
}

/// The map-argument policy for a clock-capable kind: [`field_rules::validate_map`]
/// admits the map and names its route — an epoch field names an instant, a
/// timezone-only map is the clock reading, every other map is the
/// component-field map.
fn construct_map(kind: ClockKind, m: &Fields) -> Result<Temporal> {
    let defaulted = field_rules::null_components_as_defaults(m);
    let m = defaulted.as_ref().unwrap_or(m);
    match field_rules::validate_map(kind, m)? {
        ValidatedMap::Epoch(field) => epoch_map(kind, m, field),
        ValidatedMap::Clock => clock::clock_from_map(kind, m),
        ValidatedMap::Fields(validated) => field_map(kind, m, &validated),
    }
}

/// The epoch map form: the instant the epoch field names, then every other
/// component field applied over its wall clock in the resolved zone. The
/// component-field policy is the one that reads those overrides, so the
/// validator's "component fields and `timezone` stay legal overrides"
/// contract and the reader cannot diverge (Neo4j-verified:
/// `datetime({epochSeconds: 0, year: 2020})` is `2020-01-01T00:00Z`, and
/// `{epochMillis: 0, minute: 5, timezone: '+02:00'}` is
/// `1970-01-01T02:05+02:00`).
fn epoch_map(kind: ClockKind, m: &Fields, field: EpochField) -> Result<Temporal> {
    // A far epoch instant is outside chrono's range: the zoned
    // construction takes the civil representation (ADR-0683's
    // construction twin), with no component overrides — the civil forms
    // carry no construction vocabulary, so a map carrying one keeps the
    // chrono-bound rejection.
    if let Some(result) = far_epoch_zoned(kind, m, field) {
        return result;
    }
    let utc = epoch_utc_dt(m, field)?;
    let resolved = offset_from_map(m, IanaAt::Utc(utc))?;
    // The instant's wall clock in the resolved zone is this map's source
    // date/time; the epoch spellings are replaced by it and every other key
    // (component fields, `timezone`) is carried through unchanged.
    let mut component_map: Fields = m
        .iter()
        .filter(|(key, _)| !field_rules::is_epoch_field(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    component_map.insert(
        "datetime".into(),
        Value::temporal(clock::zoned(utc, resolved)),
    );
    let validated = field_rules::validate_fields(kind, &component_map)?;
    field_map(kind, &component_map, &validated)
}

/// The component-field map constructor for `kind` — the map path for maps
/// [`field_rules::validate_map`] routed to the component fields (and the epoch
/// form, once its instant is the map's source), after the field policy admitted
/// the field set and resolved its form and sources.
fn field_map(
    kind: ClockKind,
    m: &Fields,
    validated: &field_rules::Validated<'_>,
) -> Result<Temporal> {
    let form = validated.form;
    let sources = &validated.sources;
    Ok(match kind {
        ClockKind::Date => Temporal::Date(date_from_map(m, form, sources.date)?),
        ClockKind::LocalTime => Temporal::LocalTime(time_from_map(m, sources)?),
        ClockKind::Time => {
            let time = time_from_map(m, sources)?;
            // A `time` map has no date fields (`accepts` rejects them), so
            // the date comes from a zoned `time` source or the epoch default.
            let date = match sources.time {
                Some(Temporal::DateTime { utc, offset, .. }) => add_offset(*utc, *offset)?.date(),
                _ => date_from_parts(1970, 1, 1)?,
            };
            let (utc, resolved) = apply_timezone(date.and_time(time), m)?;
            time_wall_clock(utc, resolved.offset)?
        }
        ClockKind::LocalDateTime => Temporal::LocalDateTime(
            date_from_map(m, form, sources.date)?.and_time(time_from_map(m, sources)?),
        ),
        ClockKind::DateTime => {
            let local = date_from_map(m, form, sources.date)?.and_time(time_from_map(m, sources)?);
            let (utc, resolved) = apply_timezone(local, m)?;
            clock::zoned(utc, resolved)
        }
    })
}

/// The one constructor entry: the clock reading (`None`), the value
/// construction (`Some`), or the map policy — the five kinds differ only in
/// the vocabulary the kind supplies.
pub(super) fn construct(kind: ClockKind, arg: Option<&Value>) -> Result<Temporal> {
    match arg {
        None => Ok(now_value(kind)),
        Some(Value::String(value)) => parse_iso(kind.name(), value),
        // A duration is not a temporal source any clock constructor accepts:
        // Neo4j reports it as the call's own failure — ProcedureCallFailed
        // under 42001 (probed 2026-11-20 on 2026.10.1), not as a
        // value-conversion failure.
        Some(Value::Temporal(t)) if t.is_duration() => Err(Error::procedure_call(format!(
            "Invalid call signature: {}() does not accept a duration",
            kind.name()
        ))),
        Some(Value::Temporal(value)) => temporal_of(kind, value),
        Some(Value::Map(m)) => construct_map(kind, m),
        // Live reports every non-temporal, non-map single argument the same
        // way (probed 2026-11-20 on 2026.10.1: date(123) and
        // localdatetime(123) are both 42001).
        Some(_) => Err(Error::procedure_call(format!(
            "Invalid call signature: {}()",
            kind.name()
        ))),
    }
}

/// The value conversion each kind applies to an existing temporal (`date(x)`,
/// `time(x)`, …). `datetime` keeps a zoned source verbatim; `time` keeps the
/// source's offset where it carries one. A source without the part a kind
/// needs is a typed rejection (`datetime(date(…))`, `date(localtime(…))`).
fn temporal_of(kind: ClockKind, value: &Temporal) -> Result<Temporal> {
    Ok(match kind {
        ClockKind::Date => Temporal::Date(date_of(value)?),
        ClockKind::Time => {
            let time = time_of(value).ok_or_else(|| Error::ty("cannot convert to time"))?;
            let offset = match value {
                Temporal::Time { offset, .. } | Temporal::DateTime { offset, .. } => *offset,
                Temporal::CivilZoned(fields) => fields.offset,
                _ => 0,
            };
            Temporal::Time { time, offset }
        }
        ClockKind::LocalTime => time_of(value)
            .map(Temporal::LocalTime)
            .ok_or_else(|| Error::ty("cannot convert to localtime"))?,
        // Every dated-and-timed source reads as its local wall clock; a
        // source without both halves is the typed rejection.
        ClockKind::LocalDateTime => match value {
            Temporal::LocalDateTime(_)
            | Temporal::CivilDateTime { .. }
            | Temporal::DateTime { .. } => Temporal::LocalDateTime(local_dt_of(value)?),
            _ => return Err(Error::ty("cannot convert to localdatetime")),
        },
        ClockKind::DateTime => match value {
            // A zoned source is kept verbatim, either representation.
            Temporal::DateTime { .. } | Temporal::CivilZoned(_) => value.clone(),
            Temporal::LocalDateTime(_) | Temporal::CivilDateTime { .. } => {
                clock::zoned(local_dt_of(value)?, ResolvedZone::utc())
            }
            _ => return Err(Error::ty("cannot convert to datetime")),
        },
    })
}

/// A constructor call with more than the two arguments the grammar
/// defines. The message follows the executor's `invalid_arity` shape
/// (`InvalidNumberOfArguments: <name>() requires <range>`); it is spelled
/// here because core cannot call that helper (the dependency points the
/// other way).
fn too_many_arguments(name: &str, got: usize) -> Error {
    Error::syntax(format!(
        "InvalidNumberOfArguments: {name}() requires zero to two arguments, got {got}"
    ))
}

/// The one name-keyed temporal construction policy: the spelling
/// canonicalization (`local_time` → `localtime`, …), the two-argument
/// `value, pattern` form, and the base constructors — shared by the
/// executor's builtin dispatch, the scan-predicate specialization, and
/// the front-end's literal folding, so no two of them can disagree on
/// what `date("…")` means. Callers passing zero arguments get the clock
/// reading (`QueryClockGuard` pins it per statement).
pub fn construct_named(name: &str, vals: &[Value]) -> Result<Value> {
    let canon = base_spelling(name);
    match vals {
        // The clock reading: the base constructor with no argument.
        [] => base_value(&canon, None),
        [Value::Null] => Ok(Value::Null),
        [value] => base_value(&canon, Some(value)),
        // CIP-228 `(value, pattern)`: a null on either side constructs null.
        [value, pattern] => match (value, pattern) {
            (Value::Null, _) | (_, Value::Null) => Ok(Value::Null),
            (Value::String(value), Value::String(pattern)) => {
                Ok(Value::temporal(parse_pattern(&canon, value, pattern)?))
            }
            (Value::String(_), _) => Err(Error::invalid_argument_type("temporal pattern")),
            // Live splits the operand faults by side: a non-string value is
            // the call's own failure (ProcedureCallFailed under 42001,
            // probed 2026-11-20 on 2026.10.1), while a non-string pattern
            // stays the runtime Type mismatch (`InvalidArgumentType`, 22G03)
            // the row above reports.
            _ => Err(Error::procedure_call(format!(
                "Invalid call signature for {name}: the value must be a STRING when a pattern is given"
            ))),
        },
        // Every other arity is the typed arity rejection, never a silent
        // construction from the first argument.
        _ => Err(too_many_arguments(name, vals.len())),
    }
}

/// The zero/one-argument construction: a clock kind through the one
/// [`construct`] entry, `duration` through its own ISO/map constructor.
fn base_value(canon: &str, arg: Option<&Value>) -> Result<Value> {
    match ClockKind::from_name(canon) {
        Some(kind) => construct(kind, arg).map(Value::temporal),
        None if canon == "duration" => construct_duration(arg).map(Value::temporal),
        None => Err(Error::ty("unknown temporal constructor")),
    }
}

pub fn construct_date(arg: Option<&Value>) -> Result<Temporal> {
    construct(ClockKind::Date, arg)
}

/// The calendar date a value reads as. A civil datetime's date is outside
/// chrono's range by construction (that is why it is civil), so the reader
/// answers the authored unreadable-source rejection rather than a generic
/// conversion failure.
pub(super) fn date_of(t: &Temporal) -> Result<NaiveDate> {
    match t {
        Temporal::Date(d) => Ok(*d),
        Temporal::CivilDate { year, month, day } => {
            // `Ymd::to_chrono` narrows honestly (never `as i32`, which
            // would wrap extreme civil years into chrono range), so only
            // representable years can succeed.
            Ymd {
                year: *year,
                month: *month,
                day: *day,
            }
            .to_chrono()
            .ok_or_else(|| Error::ty("civil date out of chrono range"))
        }
        Temporal::LocalDateTime(dt) => Ok(dt.date()),
        Temporal::CivilDateTime { .. } | Temporal::CivilZoned(_) => {
            Err(field_rules::cannot_get_temporal("date", t))
        }
        Temporal::DateTime { utc, offset, .. } => Ok(add_offset(*utc, *offset)?.date()),
        _ => Err(Error::ty("cannot convert to date")),
    }
}

/// The date a component map names, reading the fields of the form
/// [`field_rules::validate_fields`] resolved — so presence is decided once, and a
/// null-valued form field cannot select a form here that the validator
/// ignored (or vice versa). `source` is the validated `date`/`datetime`
/// source temporal, supplying every form's defaults.
fn date_from_map(m: &Fields, form: DateForm, source: Option<&Temporal>) -> Result<NaiveDate> {
    let source = source.map(date_of).transpose()?;
    match form {
        DateForm::Week => week_from_map(m, source),
        DateForm::Ordinal => ordinal_from_map(m, source),
        DateForm::Quarter => quarter_from_map(m, source),
        DateForm::Calendar => calendar_from_map(m, source),
    }
}

/// The `year` field, else the source date's calendar year, else zero (the
/// documented default of an unset year).
fn year_from_map(m: &Fields, source: Option<NaiveDate>) -> Result<i32> {
    Ok(map_int_bounded(m, "year", "invalid date")?
        .or_else(|| source.map(|d| d.year()))
        .unwrap_or(0))
}

/// The calendar form (`month`/`day` over the source date).
fn calendar_from_map(m: &Fields, source: Option<NaiveDate>) -> Result<NaiveDate> {
    let year = year_from_map(m, source)?;
    let month = map_int_bounded(m, "month", "invalid date")?
        .or_else(|| source.map(|d| d.month()))
        .unwrap_or(1);
    let day = map_int_bounded(m, "day", "invalid date")?
        .or_else(|| source.map(|d| d.day()))
        .unwrap_or(1);
    date_from_parts(year, month, day)
}

/// The week form: the ISO week-year and weekday the source date falls in,
/// overridden by the map's own `year`/`week`/`dayOfWeek`.
fn week_from_map(m: &Fields, source: Option<NaiveDate>) -> Result<NaiveDate> {
    let (default_year, default_week, default_dow) = match source {
        Some(d) => (
            d.iso_week().year(),
            d.iso_week().week(),
            i64::from(d.weekday().number_from_monday()),
        ),
        None => (0, 1, 1),
    };
    let year = map_int_bounded(m, "year", "invalid date")?.unwrap_or(default_year);
    let week = map_int_bounded(m, "week", "invalid date")?.unwrap_or(default_week);
    let dow = map_int_alias(m, DAY_OF_WEEK_KEYS)?.unwrap_or(default_dow);
    date_from_week(year, week, weekday_from_i(dow))
}

/// The ordinal form: `year` plus `ordinalDay`.
fn ordinal_from_map(m: &Fields, source: Option<NaiveDate>) -> Result<NaiveDate> {
    let year = year_from_map(m, source)?;
    // The ordinal form is selected by `ordinalDay` itself, so the non-null
    // integer the validator admitted is what is read here.
    let ordinal = map_int_alias(m, ORDINAL_DAY_KEYS)?
        .expect("the ordinal form implies a non-null ordinalDay");
    let ordinal = u32::try_from(ordinal).map_err(|_| Error::argument_error("invalid date"))?;
    NaiveDate::from_yo_opt(year, ordinal).ok_or_else(|| Error::argument_error("invalid date"))
}

/// The quarter form: an optional `quarter` (defaulting to the source date's
/// month, or January) and an optional `dayOfQuarter`.
fn quarter_from_map(m: &Fields, source: Option<NaiveDate>) -> Result<NaiveDate> {
    let year = year_from_map(m, source)?;
    let default_month = source.map(|d| d.month()).unwrap_or(1);
    let quarter = map_int(m, "quarter")?.unwrap_or_else(|| i64::from((default_month - 1) / 3 + 1));
    // Quarter-of-year math on a user-controlled i64: compute in i128 and
    // error on anything out of range instead of wrapping a u32. A quarter
    // outside 1..=4, or `quarter: 0` (whose first month is not a month),
    // reaches the typed `invalid date` error — never a silent clamp.
    let quarter_month = |moq: u32| -> Result<u32> {
        let month = (i128::from(quarter) - 1) * MONTHS_PER_QUARTER + i128::from(moq);
        u32::try_from(month).map_err(|_| Error::argument_error("invalid date"))
    };
    let Some(day_of_quarter) = map_int_alias(m, DAY_OF_QUARTER_KEYS)? else {
        // The month within the quarter keeps the source date's position, and
        // its day of month carries over unchanged.
        let moq = (default_month.saturating_sub(1) % 3) + 1;
        let day = source.map(|d| d.day()).unwrap_or(1);
        return date_from_parts(year, quarter_month(moq)?, day);
    };
    let dq = u32::try_from(day_of_quarter)
        .ok()
        .filter(|dq| *dq >= 1)
        .ok_or_else(|| Error::argument_error("invalid date"))?;
    let start = date_from_parts(year, quarter_month(1)?, 1)?;
    start
        .checked_add_days(Days::new(u64::from(dq - 1)))
        .ok_or_else(|| Error::argument_error("invalid date"))
}

fn time_from_map(m: &Fields, sources: &Sources<'_>) -> Result<NaiveTime> {
    // An embedded `time`/`datetime` value supplies the base clock; a map
    // without one starts at midnight.
    let base = sources.time.and_then(time_of).unwrap_or(NaiveTime::MIN);
    time_from_map_with_base(base, m)
}

/// The time of day a component map names, overridden field by field on top
/// of `base`. One override block shared by construction (base midnight or an
/// embedded temporal) and truncation (base the truncated input's time).
pub(super) fn time_from_map_with_base(base: NaiveTime, m: &Fields) -> Result<NaiveTime> {
    let hour = map_int_bounded(m, "hour", "invalid time")?.unwrap_or(base.hour());
    let minute = map_int_bounded(m, "minute", "invalid time")?.unwrap_or(base.minute());
    let second = map_int_bounded(m, "second", "invalid time")?.unwrap_or(base.second());
    let nano = nano_with_subsecond_fields(base.nanosecond(), m)?;
    NaiveTime::from_hms_nano_opt(hour, minute, second, nano)
        .ok_or_else(|| Error::argument_error("invalid time"))
}

/// The subsecond digit groups a temporal map names — the concept behind
/// the reference engine's `validNano`: a group that is `None` reads as
/// zero, and the finer groups' bounds narrow when a coarser one is
/// present ([`SubsecondGroups::sum_nanos`]). The construction policy
/// ([`nano_with_subsecond_fields`]) and the truncation pre-merge
/// (`truncate::subsecond_merged`) both speak it, so the two cannot
/// disagree about a bound or a presence rule.
#[derive(Clone, Copy)]
pub(super) struct SubsecondGroups {
    pub(super) millisecond: Option<i64>,
    pub(super) microsecond: Option<i64>,
    pub(super) nanosecond: Option<i64>,
}

impl SubsecondGroups {
    /// The groups a component map names — a null-valued entry reads as
    /// absent, like every field reader.
    pub(super) fn from_map(m: &Fields) -> Result<Self> {
        Ok(Self {
            millisecond: map_int(m, "millisecond")?,
            microsecond: map_int(m, "microsecond")?,
            nanosecond: map_int(m, "nanosecond")?,
        })
    }

    /// Whether any group is named — the one presence rule: the map
    /// policy replaces the base's sub-second part exactly when this
    /// holds, and carries it otherwise.
    pub(super) fn names_any(self) -> bool {
        self.millisecond.is_some() || self.microsecond.is_some() || self.nanosecond.is_some()
    }

    /// Sum the groups into a nanosecond count, each validated against its
    /// narrowing bound. The upper bound (exclusive) of a group is the
    /// span of the nearest present coarser group in this group's own
    /// units — a second's worth when none is present: `millisecond`
    /// always stops at 1000, `microsecond` at 1000 when milliseconds are
    /// supplied (else 1_000_000), and `nanosecond` at 1000 when
    /// microseconds are supplied, else 1_000_000 when milliseconds are,
    /// else 1_000_000_000 — Neo4j's `validNano` rule, derived once from
    /// the ordered unit table instead of stated per group. The bounded
    /// groups sum below a second, so the narrowing to `u32` is exact.
    pub(super) fn sum_nanos(self) -> Result<u32> {
        // Coarsest first, each with the nanoseconds one of its units spans.
        let table = [
            ("millisecond", self.millisecond, NANOS_PER_MILLI),
            ("microsecond", self.microsecond, NANOS_PER_MICRO),
            ("nanosecond", self.nanosecond, 1),
        ];
        let mut coarser_span = NANOS_PER_SECOND;
        let mut total: i128 = 0;
        for (field, value, unit_nanos) in table {
            let Some(value) = value else { continue };
            let bound = i64::try_from(coarser_span / unit_nanos)
                .expect("a subsecond group bound is at most 10^9");
            if !(0..bound).contains(&value) {
                return Err(Error::argument_error(format!(
                    "specified numeric value out of range: expected {field} in the range 0 to {} but found {value}",
                    bound - 1
                )));
            }
            total += i128::from(value) * unit_nanos;
            coarser_span = unit_nanos;
        }
        Ok(u32::try_from(total).expect("the bounded subsecond groups sum below a second"))
    }
}

/// The sub-second part a component map names over `base`: present
/// subsecond fields name the WHOLE part — the reference engine assigns
/// all subsecond groups in one step, an absent group reading as zero, so
/// the map's groups replace the base's sub-second part rather than adding
/// to it (live Neo4j 2026.11: `datetime({epochMillis: 3, nanosecond: 2})`
/// is `.000000002` — the epoch instant contributes only its whole seconds
/// — and `datetime({epochMillis: 3, microsecond: 2})` is `.000002`).
/// With no subsecond field the base's part carries over unchanged —
/// chrono's leap-second encoding included (a fraction >= 1e9 on second
/// 59, which `truncate_time` and its test deliberately preserve); a
/// `NaiveTime`'s nanosecond is a representable encoding by construction,
/// so the carried base needs no range check of its own.
fn nano_with_subsecond_fields(base: u32, m: &Fields) -> Result<u32> {
    let groups = SubsecondGroups::from_map(m)?;
    if !groups.names_any() {
        return Ok(base);
    }
    groups.sum_nanos()
}

/// The time of day a value reads as, or `None` when it carries none. The
/// proleptic civil datetime answers its own wall clock, the same value
/// [`Temporal::has_time`] admits.
pub(super) fn time_of(t: &Temporal) -> Option<NaiveTime> {
    match t {
        Temporal::LocalTime(t) | Temporal::Time { time: t, .. } => Some(*t),
        Temporal::LocalDateTime(dt) => Some(dt.time()),
        Temporal::CivilDateTime { time, .. } => Some(*time),
        Temporal::CivilZoned(fields) => Some(fields.time),
        Temporal::DateTime { utc, offset, .. } => utc
            .checked_add_signed(ChronoDur::seconds(i64::from(*offset)))
            .map(|local| local.time()),
        _ => None,
    }
}

pub fn construct_localtime(arg: Option<&Value>) -> Result<Temporal> {
    construct(ClockKind::LocalTime, arg)
}

pub fn construct_time(arg: Option<&Value>) -> Result<Temporal> {
    construct(ClockKind::Time, arg)
}

/// The wall-clock `Temporal::Time` of the UTC instant `utc` read at
/// `offset` — the shared tail of `construct_time`'s epoch and field-map
/// paths (F-1-20).
fn time_wall_clock(utc: NaiveDateTime, offset: i32) -> Result<Temporal> {
    let wall = add_offset(utc, offset)?;
    Ok(Temporal::Time {
        time: wall.time(),
        offset,
    })
}

pub fn construct_localdatetime(arg: Option<&Value>) -> Result<Temporal> {
    construct(ClockKind::LocalDateTime, arg)
}

pub(super) fn local_dt_of(t: &Temporal) -> Result<NaiveDateTime> {
    match t {
        Temporal::LocalDateTime(dt) => Ok(*dt),
        Temporal::Date(d) => Ok(d.and_time(NaiveTime::MIN)),
        Temporal::DateTime { utc, offset, .. } => add_offset(*utc, *offset),
        _ => Err(Error::ty("cannot convert to localdatetime")),
    }
}

pub fn construct_datetime(arg: Option<&Value>) -> Result<Temporal> {
    construct(ClockKind::DateTime, arg)
}

pub fn construct_duration(arg: Option<&Value>) -> Result<Temporal> {
    match arg {
        Some(Value::String(s)) => parse_iso("duration", s),
        Some(Value::Temporal(t)) if t.is_duration() => Ok((**t).clone()),
        Some(Value::Map(m)) => duration_from_map(m),
        // Live reports the unconstructible argument as the call's own
        // failure (duration(123) is 42001, probed 2026-11-20 on 2026.10.1).
        _ => Err(Error::procedure_call("Invalid call signature: duration()")),
    }
}

/// The duration a component map names. Every map key that names a duration
/// field contributes through the one field table (`DurationField::from_map_key`);
/// null fields are ignored, as Neo4j filters them before constructing, and a
/// map with no non-null field names no unit (22N30). Integer-only maps take
/// the exact i64 lane arithmetic; any float sends the whole map through the
/// approximate f64 cascade, matching Neo4j's all-integral-values split.
fn duration_from_map(m: &Fields) -> Result<Temporal> {
    let mut values: std::collections::BTreeMap<DurationField, ExactNumber> =
        std::collections::BTreeMap::new();
    for (key, value) in m.iter().filter(|(_, value)| !value.is_null()) {
        // A non-null field no duration unit names is Neo4j's
        // `Unknown field: foo`; a null one was filtered above, like every
        // other null field.
        let field = DurationField::from_map_key(key)
            .ok_or_else(|| Error::ty(format!("Unknown field: {key}")))?;
        values.insert(field, exact_number(key, value)?);
    }
    if values.is_empty() {
        return Err(field_rules::at_least_one_unit());
    }
    // Integer-only maps take the lane arithmetic; the all-integral split is
    // taken once, here, so the lane sum never re-checks it.
    let integers: Option<std::collections::BTreeMap<DurationField, i128>> = values
        .iter()
        .map(|(field, number)| number.as_int().map(|n| (*field, n)))
        .collect();
    if let Some(integers) = integers {
        return integral_duration(&integers);
    }
    // Any float field sends the whole map through the reference's
    // `double` lane cascade: every field a `double`, each lane summed in
    // its unit (`years * 12 + months`, `hours * 3600 + minutes * 60 +
    // seconds`, …) and folded through `approximate`, whose lane cast
    // rejects a NaN or out-of-range double naming it.
    let lane = |lane: DurationLane| {
        DurationField::lane_fields(lane).fold(0.0, |sum, field| {
            let value = values.get(&field).map_or(0.0, |number| match number {
                ExactNumber::Int(i) => *i as f64,
                ExactNumber::Float(f) => *f,
            });
            sum + value * field.lane_and_unit().1 as f64
        })
    };
    DurationLanes {
        months: lane(DurationLane::Months),
        days: lane(DurationLane::Days),
        seconds: lane(DurationLane::Seconds),
        nanos: lane(DurationLane::SubSecond),
    }
    .approximate()?
    .to_temporal(DurationBound::Approximate)
}

/// Build a duration from integer map fields through Neo4j's lane arithmetic:
/// years/months, weeks/days, hours/minutes/seconds and the three sub-second
/// fields each sum in one lane, then each lane is narrowed to i64 (22N28 on
/// overflow) and the assembled value goes through [`Temporal::duration_checked`],
/// the one representability seam every producer shares. Sub-second nanos fold
/// into the seconds lane for that bound; the stored value keeps the exact i128
/// nanosecond total.
fn integral_duration(values: &std::collections::BTreeMap<DurationField, i128>) -> Result<Temporal> {
    // Every lane is summed from the one field table
    // ([`DurationField::lane_and_unit`], walked in cascade order), so a
    // field added to the vocabulary cannot be dropped from a lane. An absent
    // field contributes zero. The nanosecond tier splits at whole seconds: its
    // seconds lane counts in seconds, its sub-second lane in nanoseconds.
    // The sums are exact; a lane past `long` is the reference's
    // invalid-duration rejection naming the lane's own fields as the
    // builder reads them (`years=…, months=…`, `hours=…, minutes=…,
    // seconds=…`).
    let lane = |lane: DurationLane| {
        let fields = || DurationField::lane_fields(lane);
        let value = |field: DurationField| values.get(&field).copied().unwrap_or(0);
        let total: i128 = fields()
            .map(|field| value(field) * field.lane_and_unit().1)
            .sum();
        i64::try_from(total).map_err(|_| {
            let named: Vec<String> = fields()
                .map(|field| format!("{}={}", field.name(), value(field)))
                .collect();
            invalid_duration(named.join(", "))
        })
    };
    let months = lane(DurationLane::Months)?;
    let days = lane(DurationLane::Days)?;
    let seconds = lane(DurationLane::Seconds)?;
    let subsecond = lane(DurationLane::SubSecond)?;
    Temporal::duration_checked_lanes(months, days, seconds, subsecond, DurationBound::Exact)
}
