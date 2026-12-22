//! OpenCypher temporal values (ADR-0021).

use std::fmt;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, Timelike, Weekday};

use crate::{Error, Value};

mod arith;
mod avg;
mod between;
mod builtin_returns;
pub mod civil_pack;
mod clock;
mod component;
mod construct;
mod constructor_name;
mod date_forms;
mod duration;
mod duration_pattern;
mod duration_tokens;
mod exact;
mod field;
mod field_rules;
mod format;
mod parse;
mod pattern;
mod rejection;
mod relations;
mod split;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_arith;
#[cfg(test)]
mod tests_avg;
#[cfg(test)]
mod tests_between;
#[cfg(test)]
mod tests_between_zoned;
#[cfg(test)]
mod tests_civil_zoned;
#[cfg(test)]
mod tests_clock;
#[cfg(test)]
mod tests_component;
#[cfg(test)]
mod tests_construct;
#[cfg(test)]
mod tests_date_only_zone;
#[cfg(test)]
mod tests_duration;
#[cfg(test)]
mod tests_duration_overflow;
#[cfg(test)]
mod tests_expanded_year_forms;
#[cfg(test)]
mod tests_fields;
#[cfg(test)]
mod tests_parse;
#[cfg(test)]
mod tests_pattern;
#[cfg(test)]
mod tests_ranges;
#[cfg(test)]
mod tests_separator_zone_case;
#[cfg(test)]
mod tests_week_forms;
#[cfg(test)]
mod tests_whitespace_edges;
#[cfg(test)]
mod tests_year_width;
#[cfg(test)]
mod tests_zone;
#[cfg(test)]
mod tests_zone_class;
mod truncate;
mod wall;
mod zone;
mod zoned;

use format::format_zone_offset;

pub use arith::{
    add_duration, civil_epoch_days, civil_epoch_seconds, civil_from_days, scale_duration,
    sub_duration, DurationFactor, DurationScaling,
};
pub use avg::{average_duration, DurationAverages};
pub use between::{duration_between, duration_between_unit, BetweenUnit};
pub use builtin_returns::{builtin_temporal_kind, temporal_returning_rows};
pub use clock::{
    clock_access, clock_spelling, clock_spelling_rows, clock_spellings, construct_clock,
    now_epoch_millis, now_utc_dt, ClockKind, ClockMode, QueryClockGuard, TransactionClock,
};
pub use construct::{
    construct_date, construct_datetime, construct_duration, construct_localdatetime,
    construct_localtime, construct_named, construct_time, samples_clock,
};
pub use constructor_name::{accepts_pattern, clock_kind, constructor_kind, is_constructor};
pub use format::format_pattern;
pub use parse::{
    datetime_from_epoch, datetime_from_epoch_millis, datetime_from_epoch_nanos,
    padded_iso_date_value, parse_iso, parse_pattern, parse_stored_iso,
};
pub use truncate::{truncate, truncate_now};
pub use zone::{
    canonical_stored_zone, canonical_zone_id, zone_offset_and_id_at, zone_offset_and_id_utc,
    zone_offset_at, zone_offset_at_utc, zone_region, ZoneError, MAX_OFFSET_SECONDS,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Temporal {
    Date(NaiveDate),
    /// Out-of-range proleptic date (TCK ±999999999).
    CivilDate {
        year: i64,
        month: u32,
        day: u32,
    },
    LocalTime(NaiveTime),
    Time {
        time: NaiveTime,
        offset: i32,
    },
    LocalDateTime(NaiveDateTime),
    CivilDateTime {
        year: i64,
        month: u32,
        day: u32,
        time: NaiveTime,
    },
    DateTime {
        utc: NaiveDateTime,
        offset: i32,
        zone: Option<String>,
    },
    /// Out-of-range zoned datetime (TCK ±999999999): the wall clock as
    /// proleptic civil fields — [`CivilZonedFields`], [`Temporal::CivilDateTime`]'s
    /// payload plus the offset and optional zone spelling
    /// [`Temporal::DateTime`] carries. Only a written-offset zone spec (`Z`,
    /// a numeric offset, a `GMT`/`UTC`-prefixed one) constructs one
    /// (ADR-0683); the instant is the wall clock minus the
    /// offset, computed over the wide day arithmetic and never a chrono
    /// conversion. The payload is boxed: unboxed it is 56 bytes against
    /// the chrono `DateTime` variant's 48, and `Temporal` growing past 48
    /// grows every row's `Value` with it — the far-year form is rare
    /// enough to pay one allocation instead.
    CivilZoned(Box<CivilZonedFields>),
    Duration {
        months: i64,
        days: i64,
        nanos: i128,
    },
}

/// The boxed payload of [`Temporal::CivilZoned`] (ADR-0683): the wall
/// clock's proleptic civil fields plus the offset and optional zone
/// spelling — the fields a `parse_zoned_dt` far-year fallback fills and
/// every zoned relation reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CivilZonedFields {
    /// The wall clock's proleptic year, ±999999999.
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub time: NaiveTime,
    pub offset: i32,
    pub zone: Option<String>,
}

impl CivilZonedFields {
    /// The UTC instant in epoch nanoseconds — the wall clock minus the
    /// offset over the wide day arithmetic (the one civil derivation the
    /// relations' zoned view and the executor's group/index key read:
    /// `relations::ZonedView`). Never a chrono conversion.
    pub fn epoch_nanos(&self) -> i128 {
        civil_epoch_days(self.year, self.month, self.day) * NANOS_PER_DAY
            + i128::from(time_to_nanos(self.time))
            - i128::from(self.offset) * 1_000_000_000
    }
}

/// The six temporal type kinds, one per Cypher type name — the variant
/// grouping the type-name spelling and the ORDER BY sub-ranks both key
/// off, so it exists in one place. Declared in the ORDER BY rank order:
/// ZONED DATETIME < LOCAL DATETIME < DATE < ZONED TIME < LOCAL TIME <
/// DURATION (live Neo4j 2026.10.1, value-independent), so a kind's
/// discriminant is that rank's offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemporalKind {
    DateTime,
    LocalDateTime,
    Date,
    Time,
    LocalTime,
    Duration,
}

/// Every kind, in the ORDER BY rank order the enum declares — the one
/// inventory the wire-name inverse ([`TemporalKind::from_wire_name`])
/// walks, so the parse and the render read one table. A new variant
/// lands here with its [`TemporalKind::spellings`] row; the round-trip
/// test pins the inventory's size.
const EVERY_KIND: [TemporalKind; 6] = [
    TemporalKind::DateTime,
    TemporalKind::LocalDateTime,
    TemporalKind::Date,
    TemporalKind::Time,
    TemporalKind::LocalTime,
    TemporalKind::Duration,
];

impl TemporalKind {
    /// The kind's three spellings — the lowercase name [`Self::name`]
    /// answers (the `Temporal::kind_name` spelling the temporal module's
    /// own paths read: the ISO parse, the constructor errors, the
    /// truncate procedure names), the CamelCase name [`Self::camel_name`]
    /// answers (`typename.rs::camel_value_name` reads it for live's
    /// `Type mismatch: … but was <Type>` sentences), and the
    /// `valueType()` UPPER wire name [`Self::wire_name`] answers (the
    /// spelling `typename.rs::value_type_name` renders and the
    /// signature registry's declared-return-type reader parses through
    /// [`Self::from_wire_name`]) — plus the ISO 8601 `T` designator
    /// spellings [`Self::designator_spellings`] answers (the `time`
    /// kind's pattern compiles case-insensitive, the `localtime` kind's
    /// uppercase only, the other kinds' literals carry none: a datetime
    /// body's `T` is the date-time separator, never a prefix) — from one
    /// table, so a variant is named once and the vocabularies cannot
    /// drift apart.
    fn spellings(self) -> (&'static str, &'static str, &'static str, &'static [char]) {
        match self {
            TemporalKind::DateTime => ("datetime", "DateTime", "ZONED DATETIME", &[]),
            TemporalKind::LocalDateTime => {
                ("localdatetime", "LocalDateTime", "LOCAL DATETIME", &[])
            }
            TemporalKind::Date => ("date", "Date", "DATE", &[]),
            TemporalKind::Time => ("time", "Time", "ZONED TIME", &['T', 't']),
            TemporalKind::LocalTime => ("localtime", "LocalTime", "LOCAL TIME", &['T']),
            TemporalKind::Duration => ("duration", "Duration", "DURATION", &[]),
        }
    }

    /// The kind's lowercase name — the `Temporal::kind_name` spelling,
    /// owned by the kind so the variant partition has one owner.
    pub(crate) fn name(self) -> &'static str {
        self.spellings().0
    }

    /// The kind's CamelCase sentence name — the spelling live's
    /// `Type mismatch: … but was <Type>` sentences render for the kind,
    /// which `typename.rs::camel_value_name` and the static validation
    /// layer's operand-mismatch sentences read.
    pub fn camel_name(self) -> &'static str {
        self.spellings().1
    }

    /// The kind's `valueType()` UPPER wire name — the spelling
    /// `typename.rs::value_type_name`'s temporal arm renders, the one
    /// the signature registry's temporal-returning rows declare, and the
    /// one `StaticArgKind::wire_name`'s temporal arm reads, so the wire
    /// vocabulary lives on the kind like the other two spellings.
    /// In-crate readers only, like [`Self::name`]; the cross-crate
    /// reader is the inverse, [`Self::from_wire_name`], and the
    /// kind-level wire rendering crosses as
    /// [`StaticArgKind::wire_name`](crate::StaticArgKind::wire_name).
    pub(crate) fn wire_name(self) -> &'static str {
        self.spellings().2
    }

    /// The kind the lowercase name spelling names — the inverse of
    /// [`Self::name`], the durable codec's tag dispatch (the WAL's
    /// tagged-JSON value form), so the tag→kind direction reads the one
    /// spelling table instead of re-stating the tags; `None` for every
    /// other string. Case-sensitive like [`Self::from_wire_name`]: the
    /// tag is the encoder's own spelling, not a user call name.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        EVERY_KIND.iter().copied().find(|kind| kind.name() == name)
    }

    /// The kind the `valueType()` UPPER wire name names — the inverse of
    /// [`Self::wire_name`], the one parse of the catalogue's declared
    /// temporal return types (the registry drift test's
    /// `FunctionMeta::temporal_return_kind` reads it); `None` for every
    /// other string. Case-sensitive over the wire spellings: they are
    /// the catalogue's own UPPER names, not a user call name.
    pub fn from_wire_name(name: &str) -> Option<Self> {
        EVERY_KIND
            .iter()
            .copied()
            .find(|kind| kind.wire_name() == name)
    }

    /// The ISO 8601 `T` designator spellings the kind's string literal may
    /// carry — read from the kind's one [`Self::spellings`] row, so the
    /// accepted set derives from the kind and cannot drift from it.
    pub(super) fn designator_spellings(self) -> &'static [char] {
        self.spellings().3
    }

    /// The reference engine's per-type temporal-text rejection sentence —
    /// the one spelling of the text every temporal parse rejection
    /// answers, on this kind's own CamelCase name. The two rejection
    /// classes (`rejection.rs`'s constructors) wrap this one sentence in
    /// their own `Error` class; the kind→class routing stays the
    /// constructors' single match. Public beside
    /// [`Self::camel_name`]'s spelling: the test layers' shared
    /// rejection tables derive their expected text through it
    /// (`relate-test-support`'s per-kind helper), so no second spelling
    /// of the sentence exists outside this one.
    pub fn text_cannot_be_parsed_to(self) -> String {
        format!("Text cannot be parsed to a {}", self.camel_name())
    }
}

impl Temporal {
    /// This value's type kind — the one spelling of the variant grouping
    /// (the civil out-of-range forms share their kind's name).
    pub fn kind(&self) -> TemporalKind {
        match self {
            Temporal::DateTime { .. } | Temporal::CivilZoned(_) => TemporalKind::DateTime,
            Temporal::LocalDateTime(_) | Temporal::CivilDateTime { .. } => {
                TemporalKind::LocalDateTime
            }
            Temporal::Date(_) | Temporal::CivilDate { .. } => TemporalKind::Date,
            Temporal::Time { .. } => TemporalKind::Time,
            Temporal::LocalTime(_) => TemporalKind::LocalTime,
            Temporal::Duration { .. } => TemporalKind::Duration,
        }
    }

    /// Whether this value is a duration — the one guard the
    /// arithmetic and aggregate arms match on, derived from the
    /// canonical variant grouping ([`Temporal::kind`]).
    pub fn is_duration(&self) -> bool {
        self.kind() == TemporalKind::Duration
    }
}

/// The zoned facts of a `DateTime` in either representation (ADR-0683) —
/// the shape [`Temporal::zoned_parts`] publishes and the one the temporal
/// relations and the Bolt encoder read: the wide UTC instant in epoch
/// nanoseconds, the offset, and the already-classified named-zone id
/// (`None` for a plain offset spelling). Named fields, so a consumer never
/// has to know a positional order to read the three facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ZonedParts<'a> {
    /// The UTC instant in epoch nanoseconds — the value the ordering
    /// relations rank by and the executor's group/index key keys on. Wide
    /// `i128` throughout (never `timestamp_nanos`, an `i64` that
    /// overflows far inside chrono's range).
    ///
    /// The derived `Ord` is the zoned ordering itself — instant, then
    /// offset, then the named-zone id with the offset-only spellings first
    /// (`None < Some(_)`): the field order below is that chain, and the
    /// ordering relations' kind-key comparison is its one consumer, never
    /// a re-derived copy.
    pub instant: i128,
    pub offset: i32,
    /// The named-zone id (an IANA region, or a `GMT`/`UTC`-prefixed
    /// fixed-offset zone), `None` for a plain offset spelling.
    pub region: Option<&'a str>,
}

/// The zone half of a `DateTime`'s equality identity (TCK TemporalCompare):
/// a named zone — an IANA region *or* a `GMT`/`UTC`-prefixed fixed-offset
/// zone, the reference engine's `ZoneId.of("UTC")` family — is identified
/// by its name, so the two halves of a DST fall-back overlap stay equal and
/// `datetime('…[UTC]')` never equals the `Z` it prints beside; every other
/// spelling (`Z`, `+00:00`, …) by the UTC offset it denotes, so `Z` equals
/// `+00:00` while a named zone never equals the offset it happens to
/// denote.
///
/// The variant order carries the ordering the reference engine gives the
/// two identities — an offset-only zone sorts before every named one — so
/// the derived `Ord` agrees with [`ZonedParts`]'s zoned ordering instead of
/// contradicting it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ZoneId {
    Offset(i32),
    Named(String),
}

impl ZoneId {
    /// The identity of a `DateTime`'s `zone` at `offset`.
    pub fn of(zone: Option<&str>, offset: i32) -> ZoneId {
        Self::of_region(zone_region(zone), offset)
    }

    /// The identity of an **already-classified** region at `offset` — the
    /// shape the zoned view yields (`relations::zoned_parts`), so a
    /// consumer holding the resolved region never re-runs the spelling
    /// classification. Crate-internal: [`ZoneId::of`] is the one public
    /// entry, so a caller holding a raw zone spelling cannot reach this
    /// form and mistake a spelling for a region.
    pub(crate) fn of_region(region: Option<&str>, offset: i32) -> ZoneId {
        match region {
            Some(name) => ZoneId::Named(name.to_string()),
            None => ZoneId::Offset(offset),
        }
    }
}

/// Which bound a [`Temporal::duration_checked_lanes`] producer takes:
/// [`DurationBound::Exact`] for exact integer arithmetic (strict stored
/// model), [`DurationBound::Approximate`] for the `f64` lane fold, whose
/// rounded `i64::MAX` image the shared seam still accepts.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DurationBound {
    Exact,
    Approximate,
}

impl DurationBound {
    /// The largest whole-seconds count the bound accepts: `i64::MAX` for
    /// exact arithmetic, `2^63` (the `f64` image of `i64::MAX`) for the
    /// `f64` lane fold.
    fn max_seconds(self) -> i128 {
        match self {
            Self::Exact => i128::from(i64::MAX),
            Self::Approximate => MAX_DURATION_SECONDS,
        }
    }
}

impl Temporal {
    /// The one place a duration's stored `(months, days, nanos)` triple is
    /// assembled, and the one place its representability bound lives: the
    /// sub-day part must fit Neo4j's `i64` seconds field (inclusive of
    /// `2^63`, the `f64` image of `i64::MAX` that the scaling path still
    /// casts back), and the duration's average length in seconds
    /// ([`checked_average_length_seconds`] plus `seconds`) must fit an `i64`
    /// (`DurationValue.assertNoOverflow`). Every producer — the ISO
    /// numeral parser, the pattern parser, the map constructor, scaling and
    /// duration addition — builds through this seam, so one value is
    /// accepted or rejected regardless of how it was spelled; a value past
    /// the bound is Neo4j's interval-field overflow, never a silently larger
    /// duration. Neo4j's constructor enforces the same bound (verified
    /// against Neo4j 5: `duration({months: 4000000000000})` errors, while the
    /// same value via `* 1.0` errors identically).
    pub(crate) fn duration_checked(months: i64, days: i64, nanos: i128) -> Result<Temporal, Error> {
        let (seconds, sub_second) = split_seconds(nanos);
        Self::assemble_duration(
            months,
            days,
            seconds,
            sub_second,
            DurationBound::Approximate,
        )
    }

    /// [`Temporal::duration_checked`] with the strict stored-model bound for
    /// producers whose arithmetic is exact (the ISO and pattern parsers, the
    /// all-integer map constructor, negation and addition). Neo4j's duration
    /// stores its sub-day part as an `i64` seconds field, so exactly `2^63`
    /// seconds is not representable (`duration('PT9223372036854775808S')`
    /// overflows); only the `f64` scaling path produces that image by
    /// rounding `i64::MAX` and casts it back, which is why the shared seam
    /// accepts it.
    pub(crate) fn duration_checked_exact(
        months: i64,
        days: i64,
        nanos: i128,
    ) -> Result<Temporal, Error> {
        let (seconds, sub_second) = split_seconds(nanos);
        Self::assemble_duration(months, days, seconds, sub_second, DurationBound::Exact)
    }

    /// [`Temporal::duration_checked`] for a producer that holds the
    /// reference constructor's own four lanes — the strict bound, and an
    /// overflow that names those lanes as the producer passed them (the
    /// sub-second lane need not be normalized: `duration({seconds: 1,
    /// nanoseconds: 1000000000})` names `nanos=1000000000`).
    pub(crate) fn duration_checked_lanes(
        months: i64,
        days: i64,
        seconds: i64,
        nanos: i64,
        bound: DurationBound,
    ) -> Result<Temporal, Error> {
        Self::assemble_duration(months, days, i128::from(seconds), i128::from(nanos), bound)
    }

    /// The one assembly behind the checked constructors: the lanes the
    /// producer holds (`seconds` and `nanos` as the reference's
    /// constructor receives them) fold into the stored nanosecond total,
    /// the representability bound applies, and a value past it is the
    /// reference's invalid-duration rejection naming those lanes
    /// ([`invalid_duration_err`]).
    fn assemble_duration(
        months: i64,
        days: i64,
        seconds: i128,
        nanos: i128,
        bound: DurationBound,
    ) -> Result<Temporal, Error> {
        let invalid = || invalid_duration_err(months, days, seconds, nanos);
        let total = seconds
            .checked_mul(NANOS_PER_SECOND)
            .and_then(|whole| whole.checked_add(nanos))
            .ok_or_else(invalid)?;
        let (whole_seconds, _) = split_seconds(total);
        if !(-MAX_DURATION_SECONDS..=bound.max_seconds()).contains(&whole_seconds) {
            return Err(invalid());
        }
        // The accepted `2^63` image (one past `i64`) is the lane the
        // reference holds as `i64::MAX`.
        let whole_seconds = whole_seconds.min(i128::from(i64::MAX));
        let terms = checked_average_length_seconds(months, days).ok_or_else(invalid)?;
        i64::try_from(i128::from(terms) + whole_seconds).map_err(|_| invalid())?;
        Ok(Temporal::Duration {
            months,
            days,
            nanos: total,
        })
    }

    pub fn kind_name(&self) -> &'static str {
        self.kind().name()
    }

    /// Whether the value carries a calendar date — the one statement of the
    /// capability partition, beside the type. The field policy
    /// (`field_rules::check_sources`), the truncation granularity rule and
    /// the part readers all read it, so no consumer keeps its own variant
    /// list.
    pub fn has_date(&self) -> bool {
        matches!(
            self.kind(),
            TemporalKind::Date | TemporalKind::LocalDateTime | TemporalKind::DateTime
        )
    }

    /// Whether the value carries a time of day (see [`Temporal::has_date`]).
    pub fn has_time(&self) -> bool {
        matches!(
            self.kind(),
            TemporalKind::LocalTime
                | TemporalKind::Time
                | TemporalKind::LocalDateTime
                | TemporalKind::DateTime
        )
    }

    /// Whether the value carries both halves (the `datetime` source field).
    pub fn has_date_and_time(&self) -> bool {
        self.has_date() && self.has_time()
    }

    pub fn iso_string(&self) -> String {
        format::render(self, false)
    }

    /// The full-precision ISO rendering: [`Temporal::iso_string`] with
    /// the time-of-day's seconds always present. The value layer's
    /// temporal rendering policy for every string-producing surface —
    /// `toString` (top-level, nested in a map or accepted list, or
    /// through `toStringOrNull`) and the interpolated-string scalar
    /// path — one rendering for one value, however it was built or
    /// wherever it is embedded (ADR-0448).
    pub fn full_seconds_string(&self) -> String {
        format::render(self, true)
    }

    /// One component accessor (`d.year`, `t.offsetMinutes`, `dur.months`).
    /// The reference engine rejects a component the value's kind does not
    /// carry, so [`component::read`] is the whole policy: the reader answers
    /// a component its kind carries or the read is a typed error.
    pub fn component(&self, key: &str) -> Result<Value, Error> {
        component::read(self, key)
    }
}

impl fmt::Display for Temporal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.iso_string())
    }
}

fn time_to_nanos(t: NaiveTime) -> i64 {
    t.num_seconds_from_midnight() as i64 * 1_000_000_000 + t.nanosecond() as i64
}

/// The ISO decimal separator policy for temporal literals: a `,` is
/// accepted wherever a `.` fraction goes (live 2026.10.1), and no temporal
/// literal grammar has another comma — so the one normalization, borrowed
/// when no comma is present, serves the time-of-day and duration parsers
/// alike.
pub(super) fn decimal_comma_as_dot(s: &str) -> std::borrow::Cow<'_, str> {
    if s.contains(',') {
        std::borrow::Cow::Owned(s.replace(',', "."))
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

/// The seconds fraction's digit budget — the width the one published
/// predicate ([`seconds_fraction_over_budget`]) compares against: the
/// decimal width of the nanosecond resolution ([`NANOS_PER_SECOND`]).
const SECONDS_FRACTION_DIGITS: usize = NANOS_PER_SECOND.ilog10() as usize;

/// Whether a seconds fraction of `digits` digits is wider than the
/// nanosecond tier's decimal width ([`SECONDS_FRACTION_DIGITS`]) — the
/// one published budget predicate every temporal grammar's fraction
/// policy reads: the duration text's seconds fields (their digit count
/// from the numeral split) and the string kinds' classified rejection
/// (derived from the literal's text) alike.
pub(super) fn seconds_fraction_over_budget(digits: usize) -> bool {
    digits > SECONDS_FRACTION_DIGITS
}

/// The one leading-sign rule, shared by the offset grammar
/// ([`zone::grammar::parse_offset`]) and the ISO duration grammar: whether
/// `s` negates (`-`), and `s` with exactly one sign character stripped
/// (`+` or `-`; an unsigned spelling keeps its body).
pub(in crate::temporal) fn split_leading_sign(s: &str) -> (bool, &str) {
    (s.starts_with('-'), s.strip_prefix(['+', '-']).unwrap_or(s))
}

/// Nanoseconds of the UTC clock time a `Time` denotes. Deliberately *not*
/// wrapped at midnight: an offset can push the wall clock out of the day, and
/// the ordering contract is this signed value plus the offset. The lowest
/// shared home for its two consumers — the relations (`temporal/relations.rs`)
/// and `between`'s unit arithmetic, which shares the signed-nanos convention.
pub(super) fn utc_time_nanos(t: NaiveTime, offset: i32) -> i64 {
    time_to_nanos(t) - i64::from(offset) * 1_000_000_000
}

/// The wide epoch nanoseconds of a chrono UTC datetime: through the
/// seconds pair, never `timestamp_nanos` (an `i64` that overflows far
/// inside chrono's range). The chrono half of the one instant derivation
/// — [`CivilZonedFields::epoch_nanos`] is the civil half — and the one
/// spelling every within-`temporal` consumer reads: the relations' kind
/// keys and `between`'s instant spans.
fn utc_epoch_nanos(utc: NaiveDateTime) -> i128 {
    let instant = utc.and_utc();
    i128::from(instant.timestamp()) * 1_000_000_000 + i128::from(instant.timestamp_subsec_nanos())
}

/// The wall clock of a zoned datetime as its normalized `(year, month,
/// day, time)` parts (ADR-0683): the relations construct it from either
/// representation — a chrono wall clock through its calendar fields, a
/// civil one from its own — so equality is the tuple's (see
/// `relations::ZonedView`). The type lives here, at the crate's temporal
/// root, because it is the public signature type of
/// [`Temporal::datetime_eq_identity`]. Named for its shape:
/// `zone::WallClock` owns the resolver concept.
pub type WallClockParts = (i64, u32, u32, NaiveTime);

/// The one floored decomposition of a stored nanosecond count: whole
/// seconds and the non-negative sub-second remainder. The split floors, so
/// a negative sub-second duration lands on seconds = -1 with a
/// non-negative remainder — Neo4j's own stored model — and every reader of
/// the seconds/sub-second pair shares the one rounding convention.
fn split_seconds(nanos: i128) -> (i128, i128) {
    (
        nanos.div_euclid(NANOS_PER_SECOND),
        nanos.rem_euclid(NANOS_PER_SECOND),
    )
}

/// Checked floored decomposition of wide nanoseconds into `(seconds, sub_second_nanos)`,
/// mapping out-of-range values to a temporal range error.
pub(super) fn split_seconds_checked(nanos: i128) -> crate::Result<(i64, u32)> {
    let (secs, sub) = split_seconds(nanos);
    let seconds = i64::try_from(secs).map_err(|_| range_err())?;
    let sub_nanos = u32::try_from(sub).map_err(|_| range_err())?;
    Ok((seconds, sub_nanos))
}

/// `n` is always a within-day nanosecond count (rem_euclid at the call sites),
/// so the conversion is infallible in practice; fall back instead of unwrap.
fn nanos_to_time(n: i64) -> NaiveTime {
    let secs = (n / 1_000_000_000) as u32;
    let nano = (n % 1_000_000_000) as u32;
    NaiveTime::from_num_seconds_from_midnight_opt(secs, nano).unwrap_or(NaiveTime::MIN)
}

/// Error returned when a temporal computation overflows the representable
/// range (chrono dates ±262143 years, i64 duration months/days, i128 nanos).
/// The honest contract for out-of-range results is an error, never a panic.
pub(super) fn range_err() -> Error {
    Error::ty("temporal value out of range")
}

/// The reference's duration overflow rejection
/// (`Invalid value for duration, will cause overflow. Value was
/// <description>`, an `ArgumentError` under 22N28): the description names
/// what the failing operation held — the four constructor lanes
/// ([`invalid_duration_err`]), a field pair (`years=…, months=…`), or the
/// double a lane cast refused ([`unsafe_double_err`]). The one spelling
/// every checked duration producer reports.
pub(super) fn invalid_duration(description: impl std::fmt::Display) -> Error {
    Error::argument_overflow(format!(
        "Invalid value for duration, will cause overflow. Value was {description}"
    ))
}

/// [`invalid_duration`] for a duration whose lanes cannot be stored
/// (`DurationValue.assertNoOverflow`): the four lanes as the producing
/// operation passed them to the constructor.
pub(super) fn invalid_duration_err(months: i64, days: i64, seconds: i128, nanos: i128) -> Error {
    invalid_duration(format_args!(
        "months={months}, days={days}, seconds={seconds}, nanos={nanos}"
    ))
}

/// The reference's `safeDoubleToLong` rejection: a lane double that is NaN
/// or past the `long` range, named as Java renders it (`NaN`,
/// `Infinity`, `1.0E20`).
pub(super) fn unsafe_double_err(v: f64) -> Error {
    invalid_duration(relate_model::value::java_double_text(v))
}

/// The one spelling of a duration arithmetic overflow: Neo4j's 22N28
/// (`ArithmeticException`) text, naming the operation that overflowed
/// (`duration()` for construction, the field for pattern formatting).
pub(super) fn duration_overflow_err(operation: &str) -> Error {
    Error::ty(format!(
        "the result of the operation '{operation}' has caused an overflow"
    ))
}

/// Narrow one i128 lane total to the i64 a duration component stores.
/// Components that overflow individually but cancel stay representable because
/// the lanes are summed before this check (Neo4j's exact wide arithmetic).
pub(super) fn checked_lane(value: i128, operation: &str) -> crate::Result<i64> {
    i64::try_from(value).map_err(|_| duration_overflow_err(operation))
}

/// The `Temporal` payload a field map holds under `k`, or `None` when the
/// key is absent or non-temporal. Shared by the constructors and the zone
/// resolution (`construct.rs`, `zone.rs`); the scalar extraction is the
/// canonical [`Value::as_temporal`]. The field *policy* never reads a source
/// field through this — a present non-temporal value is a typed rejection
/// there (`field_rules`), not an absent field.
pub(super) fn map_temporal<'a>(map: &'a crate::value::ValueMap, k: &str) -> Option<&'a Temporal> {
    map.get(k).and_then(Value::as_temporal)
}

/// The value a `(spelling, value)` table names, or `None` — the one keyed
/// table lookup behind every `from_name` ([`clock::ClockKind`],
/// [`component::Component`], its duration sibling), so no table is walked by
/// a hand-rolled copy.
pub(super) fn lookup<T: Copy>(table: &[(&str, T)], name: &str) -> Option<T> {
    table
        .iter()
        .find(|(spelling, _)| *spelling == name)
        .map(|(_, value)| *value)
}

/// [`lookup`] over any ASCII casing, without allocating — the one
/// case-insensitive table walk behind every `from_name_ignore_case`
/// ([`clock::ClockKind`], the temporal-returning builtin
/// classification), so no classifier restates the predicate.
pub(super) fn lookup_ignore_case<T: Copy>(table: &[(&str, T)], name: &str) -> Option<T> {
    table
        .iter()
        .find(|(spelling, _)| spelling.eq_ignore_ascii_case(name))
        .map(|(_, value)| *value)
}

fn weekday_from_i(i: i64) -> Weekday {
    // `i.rem_euclid(7)` is total (unlike `(i - 1).rem_euclid(7)`, which
    // overflows at i64::MIN) and selects the same weekday for every input:
    // 1..=6 -> Mon..Sat, 0 -> Sun.
    match i.rem_euclid(7) {
        1 => Weekday::Mon,
        2 => Weekday::Tue,
        3 => Weekday::Wed,
        4 => Weekday::Thu,
        5 => Weekday::Fri,
        6 => Weekday::Sat,
        _ => Weekday::Sun,
    }
}

/// The duration field vocabulary — fields, tiers, unit scales and the
/// average-month/overflow facts — lives in [`field`]; these names are the
/// facade the sibling modules read through `super::`.
use field::{
    checked_average_length_seconds, DurationField, AVG_NANOS_PER_MONTH, DAYS_PER_WEEK,
    MAX_DURATION_SECONDS, MINUTES_PER_HOUR, MONTHS_PER_QUARTER, MONTHS_PER_YEAR, NANOS_PER_DAY,
    NANOS_PER_HOUR, NANOS_PER_MICRO, NANOS_PER_MILLI, NANOS_PER_MINUTE, NANOS_PER_SECOND,
    SECONDS_PER_DAY, SECONDS_PER_HOUR, SECONDS_PER_MINUTE,
};
