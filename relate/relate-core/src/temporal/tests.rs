use std::cmp::Ordering;
use std::collections::BTreeMap;

use super::clock::now_dt;
use super::construct::date_from_week;
use super::test_support::{
    assert_each_errs_without_unwinding, component_map, EPOCH_REF_MILLIS, EPOCH_REF_SECONDS,
};
use super::*;

#[test]
fn week_date() {
    let d = date_from_week(1816, 1, Weekday::Mon).unwrap();
    assert_eq!(d.format("%Y-%m-%d").to_string(), "1816-01-01");
}

/// The kind's UPPER wire spelling and its inverse are one table: the
/// inventory walks every kind, every kind's `wire_name` round-trips
/// through `from_wire_name`, and no other string parses — the
/// `valueType()` wire vocabulary the catalogue's temporal rows declare
/// and `value_type_name` renders has the one home the spellings table
/// gives it (REL8-2761's drift-test reader included).
#[test]
fn the_wire_name_round_trips_every_kind() {
    assert_eq!(EVERY_KIND.len(), 6);
    for kind in EVERY_KIND {
        assert_eq!(
            TemporalKind::from_wire_name(kind.wire_name()),
            Some(kind),
            "{}'s wire name must round-trip",
            kind.wire_name()
        );
    }
    // Not wire spellings: the lowercase call name, the CamelCase
    // sentence name, a padded or lowered wire name, the catalogue's
    // non-temporal cells.
    for other in [
        "date",
        "Date",
        "date ",
        "zoned datetime",
        "ANY",
        "LIST<ANY>",
        "INTEGER | FLOAT | DURATION",
        "",
    ] {
        assert_eq!(TemporalKind::from_wire_name(other), None, "{other:?}");
    }
}

#[test]
fn week_year_and_weekday_accessors() {
    let d = Temporal::Date(NaiveDate::from_ymd_opt(1984, 1, 1).unwrap());
    assert_eq!(d.component("weekYear"), Ok(Value::Int(1983)));
    assert_eq!(d.component("week"), Ok(Value::Int(52)));
    assert_eq!(d.component("weekDay"), Ok(Value::Int(7)));
    assert_eq!(d.component("dayOfWeek"), Ok(Value::Int(7)));
}

/// chrono represents a leap second as second 59 with a fraction >= 1e9; the
/// truncation quantum must not wrap that out-of-day fraction to midnight.
#[test]
fn truncate_time_preserves_leap_second_encoding() {
    let leap = Temporal::Time {
        time: NaiveTime::from_hms_nano_opt(23, 59, 59, 1_234_567_890).unwrap(),
        offset: 0,
    };
    // Second-or-coarser units keep the represented second, no leap marker.
    let expected = |h, m, s| Temporal::Time {
        time: NaiveTime::from_hms_opt(h, m, s).unwrap(),
        offset: 0,
    };
    assert_eq!(
        truncate(ClockKind::Time, "second", &leap, None).unwrap(),
        expected(23, 59, 59)
    );
    assert_eq!(
        truncate(ClockKind::Time, "minute", &leap, None).unwrap(),
        expected(23, 59, 0)
    );
    assert_eq!(
        truncate(ClockKind::Time, "hour", &leap, None).unwrap(),
        expected(23, 0, 0)
    );
    assert_eq!(
        truncate(ClockKind::Time, "day", &leap, None).unwrap(),
        expected(0, 0, 0)
    );
    // Sub-second units truncate the fraction and keep the leap marker.
    assert_eq!(
        truncate(ClockKind::Time, "millisecond", &leap, None).unwrap(),
        Temporal::Time {
            time: NaiveTime::from_hms_nano_opt(23, 59, 59, 1_234_000_000).unwrap(),
            offset: 0,
        }
    );
    assert_eq!(
        truncate(ClockKind::Time, "microsecond", &leap, None).unwrap(),
        Temporal::Time {
            time: NaiveTime::from_hms_nano_opt(23, 59, 59, 1_234_567_000).unwrap(),
            offset: 0,
        }
    );
}

/// REL8-2573's truncation twin: a truncation unit keeps the sub-second
/// groups at its own granularity — the extras' finer groups refine below
/// them, and a group at or above the unit replaces the whole part. The
/// reference engine merges the finer groups into the truncated value and
/// drops them from the map before its one-step sub-second assignment runs
/// (live Neo4j 2026.10.2 over `2020-01-01T12:30:30.123456789+01:00`:
/// `{truncate: 'millisecond', microsecond: 5}` answers `.123005` — the
/// truncated milliseconds kept — while `{truncate: 'microsecond',
/// microsecond: 5}` answers `.000005` and `{truncate: 'microsecond',
/// millisecond: 5}` answers `.005`, the group replacing the whole part).
#[test]
fn truncation_subsecond_extras_merge_below_the_unit() {
    let dt = || parse_iso("datetime", "2020-01-01T12:30:30.123456789+01:00").unwrap();
    let trunc = |unit: &str, entries: &[(&str, Value)]| {
        truncate(
            ClockKind::DateTime,
            unit,
            &dt(),
            Some(&component_map(entries)),
        )
        .unwrap()
        .iso_string()
    };
    // A finer group under `millisecond` merges below the kept milliseconds.
    assert_eq!(
        trunc("millisecond", &[("microsecond", Value::Int(5))]),
        "2020-01-01T12:30:30.123005+01:00"
    );
    assert_eq!(
        trunc("millisecond", &[("nanosecond", Value::Int(2))]),
        "2020-01-01T12:30:30.123000002+01:00"
    );
    // `nanosecond` under `microsecond` merges below the kept
    // microsecond-of-second.
    assert_eq!(
        trunc("microsecond", &[("nanosecond", Value::Int(2))]),
        "2020-01-01T12:30:30.123456002+01:00"
    );
    // A group at or above the unit replaces the whole part — an extras
    // `millisecond` under `millisecond`, an extras `microsecond` or
    // `millisecond` under `microsecond`.
    assert_eq!(
        trunc("millisecond", &[("millisecond", Value::Int(7))]),
        "2020-01-01T12:30:30.007+01:00"
    );
    assert_eq!(
        trunc("microsecond", &[("microsecond", Value::Int(5))]),
        "2020-01-01T12:30:30.000005+01:00"
    );
    assert_eq!(
        trunc("microsecond", &[("millisecond", Value::Int(5))]),
        "2020-01-01T12:30:30.005+01:00"
    );
    // A surviving at-or-above group replaces what the merge built, too:
    // the millisecond the unit kept does not survive an extras one.
    assert_eq!(
        trunc(
            "millisecond",
            &[
                ("millisecond", Value::Int(7)),
                ("nanosecond", Value::Int(3))
            ]
        ),
        "2020-01-01T12:30:30.007+01:00"
    );
    // The merge narrows the finer bounds exactly as a map `millisecond`
    // would: a microsecond above 999 under `millisecond` is the typed
    // 22N03 rejection, not a wrapped contribution.
    let err = truncate(
        ClockKind::DateTime,
        "millisecond",
        &dt(),
        Some(&component_map(&[("microsecond", Value::Int(1_000))])),
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("expected microsecond in the range 0 to 999"),
        "{err}"
    );
    // No sub-second extras: the truncated part carries.
    assert_eq!(
        trunc("millisecond", &[("hour", Value::Int(11))]),
        "2020-01-01T11:30:30.123+01:00"
    );
}

#[test]
fn duration_component_table() {
    let d = construct_duration(Some(&Value::map(
        [
            ("years".into(), Value::Int(1)),
            ("months".into(), Value::Int(4)),
            ("days".into(), Value::Int(10)),
            ("hours".into(), Value::Int(1)),
            ("minutes".into(), Value::Int(1)),
            ("seconds".into(), Value::Int(1)),
            ("nanoseconds".into(), Value::Int(111111111)),
        ]
        .into_iter()
        .collect::<BTreeMap<_, _>>(),
    )))
    .unwrap();
    assert_eq!(d.component("years"), Ok(Value::Int(1)));
    assert_eq!(d.component("quarters"), Ok(Value::Int(5)));
    assert_eq!(d.component("months"), Ok(Value::Int(16)));
    assert_eq!(d.component("weeks"), Ok(Value::Int(1)));
    assert_eq!(d.component("minutes"), Ok(Value::Int(61)));
    assert_eq!(d.component("seconds"), Ok(Value::Int(3661)));
    assert_eq!(d.component("quartersOfYear"), Ok(Value::Int(1)));
    assert_eq!(d.component("monthsOfQuarter"), Ok(Value::Int(1)));
    assert_eq!(d.component("monthsOfYear"), Ok(Value::Int(4)));
    assert_eq!(d.component("daysOfWeek"), Ok(Value::Int(3)));
    assert_eq!(d.component("millisecondsOfSecond"), Ok(Value::Int(111)));
    assert_eq!(
        d.component("nanosecondsOfSecond"),
        Ok(Value::Int(111111111))
    );
}

#[test]
fn datetime_timezone_and_epoch_accessors() {
    let d = construct_datetime(Some(&component_map(&[
        ("year", Value::Int(1984)),
        ("month", Value::Int(11)),
        ("day", Value::Int(11)),
        ("hour", Value::Int(12)),
        ("minute", Value::Int(31)),
        ("second", Value::Int(14)),
        ("nanosecond", Value::Int(645876123)),
        ("timezone", Value::String("Europe/Stockholm".into())),
    ])))
    .unwrap();
    assert_eq!(
        d.component("timezone"),
        Ok(Value::String("Europe/Stockholm".into()))
    );
    assert_eq!(d.component("offset"), Ok(Value::String("+01:00".into())));
    assert_eq!(
        d.component("epochSeconds"),
        Ok(Value::Int(EPOCH_REF_SECONDS))
    );
    assert_eq!(d.component("epochMillis"), Ok(Value::Int(EPOCH_REF_MILLIS)));
}

#[test]
fn datetime_tostring_roundtrip_equals() {
    let d = construct_datetime(Some(&Value::map(
        [
            ("year".into(), Value::Int(1984)),
            ("month".into(), Value::Int(10)),
            ("day".into(), Value::Int(11)),
            ("hour".into(), Value::Int(12)),
            ("minute".into(), Value::Int(31)),
            ("second".into(), Value::Int(14)),
            ("nanosecond".into(), Value::Int(645876123)),
            ("timezone".into(), Value::String("+01:00".into())),
        ]
        .into_iter()
        .collect::<BTreeMap<_, _>>(),
    )))
    .unwrap();
    assert_eq!(d.iso_string(), "1984-10-11T12:31:14.645876123+01:00");
    let parsed = parse_iso("datetime", &d.iso_string()).unwrap();
    assert_eq!(d.compare(&parsed), Some(std::cmp::Ordering::Equal));
    assert_eq!(
        format_pattern(&d, "yyyy-MM-dd'T'HH:mm:ss.SSSZ").unwrap(),
        "1984-10-11T12:31:14.645+0100"
    );
}

/// The value layer's two renderings: `full_seconds_string` (the
/// `toString` policy, ADR-0448) always emits the seconds field — Cypher
/// prints `toString(localtime('10:00'))` as `'10:00:00'`, never
/// `'10:00'` — while `iso_string` keeps the truncated whole-minute form.
#[test]
fn full_seconds_string_always_emits_the_seconds_field() {
    let cases = [
        ("localtime", "10:00", "10:00:00"),
        ("localtime", "10:00:30", "10:00:30"),
        ("localtime", "10:00:30.250", "10:00:30.25"),
        ("time", "10:00", "10:00:00Z"),
        ("time", "10:00+02:00", "10:00:00+02:00"),
        ("localdatetime", "2020-01-01T10:00", "2020-01-01T10:00:00"),
        ("datetime", "2020-01-01T10:00Z", "2020-01-01T10:00:00Z"),
        (
            "datetime",
            "2020-01-01T10:00+02:00",
            "2020-01-01T10:00:00+02:00",
        ),
    ];
    for (kind, input, expected) in cases {
        let value = parse_iso(kind, input).unwrap();
        assert_eq!(
            value.full_seconds_string(),
            expected,
            "for {kind}('{input}')"
        );
    }
    // The ISO rendering keeps its truncation of a whole minute.
    assert_eq!(
        parse_iso("localtime", "10:00").unwrap().iso_string(),
        "10:00"
    );
    assert_eq!(
        parse_iso("localdatetime", "2020-01-01T10:00")
            .unwrap()
            .iso_string(),
        "2020-01-01T10:00"
    );
}

#[test]
fn truncate_week_day_of_week() {
    let d = construct_date(Some(&Value::map(
        [
            ("year".into(), Value::Int(1984)),
            ("month".into(), Value::Int(10)),
            ("day".into(), Value::Int(11)),
        ]
        .into_iter()
        .collect::<BTreeMap<_, _>>(),
    )))
    .unwrap();
    let extra = Value::map(
        [("dayOfWeek".into(), Value::Int(2))]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
    );
    let out = truncate(ClockKind::Date, "week", &d, Some(&extra)).unwrap();
    assert_eq!(out.iso_string(), "1984-10-09");
}

/// Every `parse_pattern` arm must return `Err` on malformed input instead of
/// panicking. Covers the four historically verified panic inputs plus one
/// malformed variant per remaining arm (memdb-merge/03-temporal-parse-safety).
#[test]
fn parse_pattern_never_panics_on_malformed_input() {
    let cases: &[(&str, &str, &str)] = &[
        // Verified panic inputs.
        ("datetime", "abc", "yyyy-MM-ddXXX"),
        ("date", "abc", "yyyy-MM-dd a"),
        ("datetime", "abc", "pppyy-MM-dd"),
        ("datetime", "abc", "yyyy, DDD 'day of year' c 'day-of-week'"),
        // Remaining arms, one malformed variant each.
        ("duration", "abc", "yyyy-MM-dd"),
        ("date", "2015-01-01", "JJ"),
        ("datetime", "2015-01", "yyyy-MM"),
        ("localtime", "abc def", "H G"),
        ("localdatetime", "abc", "yyyy-MM-dd VV"),
        ("date", "abc", "yyyy-MM-dd EEEE"),
        // Civil (out-of-range) date hits the former `unreachable!()`.
        ("date", "2015-17-21", "yyyy-MM-dd EEEE"),
        ("datetime", "abc", "EEEE, MMMM d, G uuuu"),
        ("datetime", "abc", "yyyy-MM-dd k:mm z"),
        ("datetime", "abc", "yyyy-MM-dd K:mm a O"),
        ("datetime", "abc", "yyyy LLL d, A m s"),
        ("datetime", "abc", "'Nano:' n 'of day:' N yyyy-MM-dd"),
        ("datetime", "abc", "yyyy-MM-dd hh:mm a VV B"),
        ("datetime", "abc", "YYYY-'W'ww-e"),
        ("datetime", "abc", "QQQQ yyyy 'day': D"),
        // Compact arms: wrong length, and a multi-byte value whose byte
        // length matches the guard but whose slices are not char boundaries.
        ("date", "201501a", "yyyyMMdd"),
        ("date", "201\u{e5}071", "yyyyMMdd"),
        ("localtime", "12345678", "HHmmssSSS"),
        ("localtime", "1234x", "HHmmss"),
        ("localdatetime", "201501011210", "yyyyMMddHHmmss"),
        ("datetime", "2015010112101x", "yyyyMMddHHmmssZ"),
        ("time", "99xx99+01", "HHmmssZ"),
        // parse_iso fallback paths reachable from parse_pattern.
        ("time", "\u{e5}", "HH"),
        ("date", "2015W5\u{e5}5", "yyyy"),
        ("date", "not-a-date", "yyyy"),
    ];
    assert_each_errs_without_unwinding(cases.iter().map(|&(kind, value, pattern)| {
        (
            format!("parse_pattern({kind:?}, {value:?}, {pattern:?})"),
            move || parse_pattern(kind, value, pattern),
        )
    }));
}

/// `timestamp()` must read the pinned statement instant, not the wall clock:
/// it agrees with `datetime().epochMillis` and does not move while the guard
/// is held.
#[test]
fn now_epoch_millis_matches_pinned_datetime_and_stays_fixed() {
    let _clock = QueryClockGuard::new();
    let epoch_millis = now_dt()
        .component("epochMillis")
        .expect("datetime() exposes epochMillis");
    let Value::Int(expected) = epoch_millis else {
        panic!("epochMillis must be an INTEGER, got {epoch_millis:?}");
    };
    assert_eq!(now_epoch_millis(), expected);
    // Long enough for any wall-clock read to have crossed a millisecond.
    std::thread::sleep(std::time::Duration::from_millis(10));
    assert_eq!(now_epoch_millis(), expected);
}

// ADR-0325/0329: the typed helpers the Bolt structures rest on. The
// UTC-instant resolver's own cases live in `zone.rs` (ADR-0340).
#[test]
fn zoned_equality_degrades_not_panics_on_out_of_range_offset() {
    // The Bolt parameter decoders accept any i32 offset, so utc + offset can
    // leave chrono's range; equality (and every bucket derived from its
    // identity) degrades to the UTC wall clock instead of panicking.
    let extreme = |zone: Option<&str>| Temporal::DateTime {
        utc: chrono::NaiveDateTime::MAX,
        offset: 100_000,
        zone: zone.map(str::to_string),
    };
    let payload = extreme(None);
    let twin = payload.clone();
    assert!(payload.equals(&twin));
    assert_eq!(payload.datetime_eq_identity(), twin.datetime_eq_identity());
    // Distinct zones stay distinct even on the degraded local clock.
    assert!(!payload.equals(&extreme(Some("Europe/Stockholm"))));
    // Rendering the same payload takes the same stated UTC fallback: the
    // wall clock is the UTC value unchanged and the suffix is the supplied
    // offset (+27:46:40), so a regression that rendered another clock or
    // suffix without panicking still fails here.
    assert_eq!(
        payload.iso_string(),
        format!(
            "{}+27:46:40",
            chrono::NaiveDateTime::MAX.format("%Y-%m-%dT%H:%M:%S%.9f")
        )
    );
}

// Temporal `=` is offset/zone-sensitive and is not `compare() == Equal`.
#[test]
fn temporal_equality_is_offset_and_zone_sensitive() {
    use crate::temporal::ZoneId;
    use chrono::NaiveTime;

    let time = |h, m, offset| Temporal::Time {
        time: NaiveTime::from_hms_opt(h, m, 0).expect("valid time"),
        offset,
    };
    // Same instant, different offsets: unequal, and ordered on the offset.
    let a = time(12, 0, 3600);
    let b = time(11, 0, 0);
    assert!(!a.equals(&b));
    assert_eq!(a.compare(&b), Some(Ordering::Greater));
    // `Z` and `+00:00` are the same time.
    assert!(time(12, 0, 0).equals(&time(12, 0, 0)));

    // The two halves of a DST fall-back overlap: equal, yet ordered.
    let utc = chrono::NaiveDate::from_ymd_opt(2025, 10, 26)
        .expect("valid date")
        .and_hms_opt(0, 30, 0)
        .expect("valid time");
    let first = Temporal::DateTime {
        utc,
        offset: 7200,
        zone: Some("Europe/Stockholm".into()),
    };
    let second = Temporal::DateTime {
        utc: utc + chrono::Duration::hours(1),
        offset: 3600,
        zone: Some("Europe/Stockholm".into()),
    };
    assert!(first.equals(&second));
    assert_eq!(first.compare(&second), Some(Ordering::Less));
    // A named zone never equals the offset it denotes.
    let plain = Temporal::DateTime {
        utc,
        offset: 3600,
        zone: None,
    };
    assert!(!plain.equals(&second));
    // Durations are equality-only.
    let d = Temporal::Duration {
        months: 0,
        days: 1,
        nanos: 0,
    };
    assert!(d.equals(&d));
    assert_eq!(d.compare(&d), None);
    assert_eq!(ZoneId::of(Some("Z"), 0), ZoneId::Offset(0));
}

/// REL8-2574: `ORDER BY`/`min`/`max` rank durations by the Cypher manual's
/// fixed approximate-length conversion (year = 365.2425 days, month =
/// 30.436875 days, day = 24h) — never the stored `(months, days, nanos)`
/// triple lexicographically, which `PT12H < PT36H < P1D < P1M` (months
/// first) gets backwards against live Neo4j's by-length
/// `PT12H < P1D < PT36H < P1M`. `<`/`>`/`<=`/`>=` stay undefined
/// ([`temporal_equality_is_offset_and_zone_sensitive`]'s `d.compare(&d) ==
/// None`), and `=` stays component-wise (checked below): only the
/// `total_cmp` ranking changes.
#[test]
fn duration_total_cmp_ranks_by_approximate_length() {
    let dur = |months, days, hours: i64| Temporal::Duration {
        months,
        days,
        nanos: i128::from(hours) * NANOS_PER_HOUR,
    };
    let p1d = dur(0, 1, 0);
    let pt36h = dur(0, 0, 36);
    let pt12h = dur(0, 0, 12);
    let p1m = dur(1, 0, 0);

    // The reported repro: live Neo4j 2026.11.0 orders
    // `PT12H < P1D < PT36H < P1M`; the stored triple's lexicographic
    // (months, days, nanos) order would put `P1D` and `PT36H` the other
    // way around because it never reads their actual lengths.
    assert_eq!(pt12h.total_cmp(&p1d), Ordering::Less);
    assert_eq!(p1d.total_cmp(&pt36h), Ordering::Less);
    assert_eq!(pt36h.total_cmp(&p1m), Ordering::Less);

    // Control: two durations already in length order under the old
    // lexicographic triple rank must stay in that order (the regression
    // this fix must not flip).
    assert_eq!(pt12h.total_cmp(&pt36h), Ordering::Less);

    // Equal-length near-ties resolve by the documented conversion, not by
    // a float rounding error: `P1M` (30.436875 days) is shorter than
    // `P31D` (31 days); `P1Y` (12 months = 365.2425 days) is longer than
    // `P365D`; `PT8765H` (8765 h = 365.2083(3) days) is shorter than
    // `P1Y` (365.2425 days).
    assert_eq!(dur(1, 0, 0).total_cmp(&dur(0, 31, 0)), Ordering::Less);
    assert_eq!(dur(12, 0, 0).total_cmp(&dur(0, 365, 0)), Ordering::Greater);
    assert_eq!(dur(0, 0, 8765).total_cmp(&dur(12, 0, 0)), Ordering::Less);

    // Two distinct triples landing on the exact same approximate length
    // (`P1D` and `PT24H`, unequal under `=`) must not collapse to `Equal`:
    // a proper `Ord` ranks `Equal` only when nothing else distinguishes a
    // pair, and an `Equal` here would make `min`/`max`'s fold
    // (`fold::extreme_offer`) answer whichever of the two the executor
    // visited first — order-dependent, not value-dependent. The stored
    // triple is the deterministic tiebreak: `(0, 0, 24h)` < `(0, 1, 0)`.
    let pt24h = dur(0, 0, 24);
    assert_ne!(p1d.total_cmp(&pt24h), Ordering::Equal);
    assert_eq!(pt24h.total_cmp(&p1d), Ordering::Less);
    assert_eq!(p1d.total_cmp(&pt24h), Ordering::Greater);

    // A duration still ties with itself.
    assert_eq!(p1d.total_cmp(&p1d), Ordering::Equal);

    // The ranking change never touches `<`/`>`/`<=`/`>=` (still null) or
    // `=` (still component-wise): `P1D` and `PT24H` are the same length
    // but stay unequal.
    assert_eq!(p1d.compare(&pt36h), None);
    assert!(!p1d.equals(&pt24h));
}

#[test]
fn chronological_same_instant_and_same_representation() {
    // The TemporalChronologicalCompare matrix rows that pin the two
    // relations: one instant under several offset/zone spellings, the DST
    // fall-back overlap (equal representation, different instants), and
    // Z == +00:00.
    let dt = |s| parse_iso("datetime", s).unwrap();
    let offset = dt("2020-01-01T12:00+01:00");
    let zulu = dt("2020-01-01T11:00Z");
    assert!(offset.same_instant(&zulu));
    assert!(!offset.equals(&zulu));
    let named = dt("2020-01-01T12:00[Europe/Stockholm]");
    assert!(offset.same_instant(&named));
    assert!(!offset.equals(&named));
    let early = dt("2020-10-25T02:30+02:00[Europe/Stockholm]");
    let late = dt("2020-10-25T02:30+01:00[Europe/Stockholm]");
    assert!(!early.same_instant(&late));
    assert!(early.equals(&late));
    let z = dt("2020-01-01T12:00Z");
    let plus = dt("2020-01-01T12:00+00:00");
    assert!(z.same_instant(&plus));
    assert!(z.equals(&plus));
    // Unlike kinds never reach the relations in the operator, and the
    // relations themselves stay false for them.
    let d = parse_iso("date", "2020-01-01").unwrap();
    assert!(!d.same_instant(&zulu));
    assert!(!d.equals(&zulu));
}

#[test]
fn chronological_instant_ordering_for_zoned_kinds() {
    let dt = |s| parse_iso("datetime", s).unwrap();
    // Equal instants under different offsets must order Equal -- the plain
    // `compare` tie-breaks by offset there, which the chronological
    // operator must not inherit.
    let offset = dt("2020-01-01T12:00+01:00");
    let zulu = dt("2020-01-01T11:00Z");
    assert_eq!(
        offset.instant_ordering(&zulu),
        Some(std::cmp::Ordering::Equal)
    );
    let t = |s| parse_iso("time", s).unwrap();
    // Zoned times order by instant across midnight, unwrapped.
    let past_midnight = t("23:30-02:00"); // 01:30 UTC the next day
    let early_utc = t("01:30Z");
    assert_eq!(
        past_midnight.instant_ordering(&early_utc),
        Some(std::cmp::Ordering::Greater)
    );
    assert!(!past_midnight.same_instant(&early_utc));
    let before_midnight = t("00:30+02:00"); // 22:30 UTC the previous day
    assert_eq!(
        before_midnight.instant_ordering(&early_utc),
        Some(std::cmp::Ordering::Less)
    );
    // Same clock reading, different day: a different instant (the
    // feature's "across midnight" row -- si false, before true).
    assert!(!before_midnight.same_instant(&t("22:30Z")));
    // Same local clock, different offsets: the smaller offset is the
    // earlier instant.
    assert_eq!(
        t("12:00+02:00").instant_ordering(&t("12:00+01:00")),
        Some(std::cmp::Ordering::Less)
    );
}

/// The CIP-228 pattern-form predicate and the construction policy read the
/// same vocabulary — the six base constructors and their six GQL alias
/// spellings, case-insensitively — and agree on all of it: every name the
/// dialect gate accepts constructs through `construct_named` (uppercase
/// variants included), and a non-constructor name does neither.
#[test]
fn accepts_pattern_covers_the_constructors_and_their_aliases() {
    let constructors: &[(&str, &str)] = &[
        ("date", "2024-06-27"),
        ("time", "14:30:45Z"),
        ("localtime", "14:30:45"),
        ("datetime", "2024-06-27T14:30:45Z"),
        ("localdatetime", "2024-06-27T14:30:45"),
        ("duration", "P1D"),
        ("local_time", "14:30:45"),
        ("local_datetime", "2024-06-27T14:30:45"),
        ("local_date_time", "2024-06-27T14:30:45"),
        ("zoned_time", "14:30:45+02:00"),
        ("zoned_datetime", "2024-06-27T14:30:45+02:00"),
        ("zoned_date_time", "2024-06-27T14:30:45+02:00"),
    ];
    for &(name, value) in constructors {
        for spelling in [name.to_string(), name.to_ascii_uppercase()] {
            assert!(accepts_pattern(&spelling), "{spelling}");
            assert!(
                construct_named(&spelling, &[Value::String(value.into())]).is_ok(),
                "{spelling} must construct through the same vocabulary"
            );
        }
    }
    for name in [
        "vector",
        "coalesce",
        "datetime_from_epoch",
        "date.truncate",
        "",
    ] {
        assert!(!accepts_pattern(name), "{name}");
        assert!(
            construct_named(name, &[Value::String("P1D".into())]).is_err(),
            "{name} is not a constructor"
        );
    }
}

/// REL8-2289: the ISO quarter date form — `±YYYYQn` names the first day of
/// that quarter, in a `date` literal and as the date part of a datetime
/// body (live 2026.10.1: sign optional, four year digits, uppercase `Q`,
/// quarter 1-4; lowercase and short years are rejections).
#[test]
fn the_quarter_date_form_names_the_quarters_first_day() {
    assert_eq!(
        parse_iso("date", "2022Q2").unwrap().iso_string(),
        "2022-04-01"
    );
    assert_eq!(
        parse_iso("date", "+2022Q4").unwrap().iso_string(),
        "2022-10-01"
    );
    assert_eq!(
        parse_iso("localdatetime", "2022Q2T12:00")
            .unwrap()
            .iso_string(),
        "2022-04-01T12:00"
    );
    for rejected in ["2022q2", "22Q2", "2022Q5", "2022Q"] {
        assert!(
            parse_iso("date", rejected).is_err(),
            "date('{rejected}') parsed"
        );
    }
}

/// REL8-2289: a `,` is the ISO decimal separator wherever a `.` fraction
/// goes — time-of-day texts (bare and inside datetime bodies) and duration
/// components (live 2026.10.1).
#[test]
fn a_comma_is_the_decimal_separator_in_time_and_duration_texts() {
    assert_eq!(
        parse_iso("time", "12:01:01,12345643").unwrap().iso_string(),
        "12:01:01.12345643Z"
    );
    assert_eq!(
        parse_iso("localdatetime", "2022-04-01T12:01:01,5")
            .unwrap()
            .iso_string(),
        "2022-04-01T12:01:01.5"
    );
    // The compact spelling with a comma fraction keeps its negative
    // offset — the offset split sees the comma exactly like the dot
    // spelling (a silent fraction/offset fold is the regression this
    // pins).
    assert_eq!(
        parse_iso("time", "120101,5-05:00").unwrap().iso_string(),
        "12:01:01.5-05:00"
    );
    // The `seconds` component is the whole-second field (Neo4j's own
    // decomposition); the fraction lands in `nanosecondsOfSecond`.
    let dur = parse_iso("duration", "PT1,5S").unwrap();
    assert_eq!(dur.component("seconds").unwrap(), Value::Int(1));
    assert_eq!(
        dur.component("nanosecondsOfSecond").unwrap(),
        Value::Int(500_000_000)
    );
}
