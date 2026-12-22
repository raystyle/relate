//! The temporal fidelity crossing (LABS-756): a temporal result arrives
//! as its stdlib type when that type can carry it losslessly, and as
//! `relate.Temporal` when it cannot — sub-microsecond nanoseconds, or
//! an IANA zone name. The rich type carries the engine's own canonical
//! text, so what Python sees reproduces what the engine prints.

use super::*;

#[test]
fn test_microsecond_datetime_result_is_stdlib_datetime() {
    with_py(|py| {
        let (value, type_name) = temporal_result(py, "datetime('2015-06-01T12:34:56.123456Z')");
        assert_eq!(type_name, "datetime");
        let dtmod = py.import("datetime").unwrap();
        assert!(value
            .is_instance(&dtmod.getattr("datetime").unwrap())
            .unwrap());
        assert_eq!(temporal_attr::<u32>(&value, "microsecond"), 123_456);
        assert_eq!(
            value
                .call_method0("utcoffset")
                .unwrap()
                .getattr("total_seconds")
                .unwrap()
                .call0()
                .unwrap()
                .extract::<f64>()
                .unwrap(),
            0.0
        );
    });
}

#[test]
fn test_sub_microsecond_datetime_result_is_temporal() {
    with_py(|py| {
        let (value, type_name) = temporal_result(py, "datetime('2015-06-01T12:34:56.123456789Z')");
        assert_eq!(type_name, "Temporal");
        assert_eq!(temporal_attr::<String>(&value, "kind"), "datetime");
        assert_eq!(
            temporal_attr::<String>(&value, "text"),
            "2015-06-01T12:34:56.123456789Z"
        );
        assert_eq!(temporal_attr::<u32>(&value, "nanosecond"), 123_456_789);
        assert_eq!(
            temporal_attr::<Option<i32>>(&value, "offset_seconds"),
            Some(0)
        );
        assert!(temporal_attr::<Option<String>>(&value, "zone_name").is_none());
        // `str()` and `repr()` reproduce the engine's canonical form.
        assert_eq!(
            value.str().unwrap().to_string(),
            "2015-06-01T12:34:56.123456789Z"
        );
        assert!(value
            .repr()
            .unwrap()
            .to_string()
            .contains("2015-06-01T12:34:56.123456789Z"));
        // `to_native()` is the documented lossy projection: microseconds only.
        let native = value.call_method0("to_native").unwrap();
        assert_eq!(temporal_attr::<u32>(&native, "microsecond"), 123_456);
    });
}

#[test]
fn test_named_zone_datetime_keeps_zone_name_across_dst() {
    with_py(|py| {
        // The two halves of Stockholm's 2020 fall-back overlap: same wall
        // clock, different offsets, one zone name for both — the zone name is
        // what stdlib loses.
        for (expr, text, offset) in [
            (
                "datetime('2020-10-25T02:30+02:00[Europe/Stockholm]')",
                "2020-10-25T02:30+02:00[Europe/Stockholm]",
                7_200,
            ),
            (
                "datetime('2020-10-25T02:30+01:00[Europe/Stockholm]')",
                "2020-10-25T02:30+01:00[Europe/Stockholm]",
                3_600,
            ),
        ] {
            let (value, type_name) = temporal_result(py, expr);
            assert_eq!(type_name, "Temporal", "{expr}");
            assert_eq!(
                temporal_attr::<String>(&value, "kind"),
                "datetime",
                "{expr}"
            );
            assert_eq!(temporal_attr::<String>(&value, "text"), text, "{expr}");
            assert_eq!(
                temporal_attr::<Option<String>>(&value, "zone_name").as_deref(),
                Some("Europe/Stockholm"),
                "{expr}"
            );
            assert_eq!(
                temporal_attr::<Option<i32>>(&value, "offset_seconds"),
                Some(offset),
                "{expr}"
            );
            assert_eq!(temporal_attr::<u32>(&value, "nanosecond"), 0, "{expr}");
            // The stdlib projection keeps the offset but drops the name.
            let native = value.call_method0("to_native").unwrap();
            assert!(temporal_attr::<Option<Py<PyAny>>>(&native, "tzinfo").is_some());
        }
    });
}

#[test]
fn test_named_zone_canonical_text_omits_whole_minute_seconds() {
    with_py(|py| {
        // The engine's canonical rendering drops a zero seconds field; the rich
        // type must carry that form, not a re-spelled `12:00:00`.
        let (value, type_name) =
            temporal_result(py, "datetime('1984-10-11T12:00+01:00[Europe/Stockholm]')");
        assert_eq!(type_name, "Temporal");
        assert_eq!(
            temporal_attr::<String>(&value, "text"),
            "1984-10-11T12:00+01:00[Europe/Stockholm]"
        );
    });
}

#[test]
fn test_sub_microsecond_time_result_is_temporal() {
    with_py(|py| {
        let (value, type_name) = temporal_result(py, "time('12:31:14.645876123Z')");
        assert_eq!(type_name, "Temporal");
        assert_eq!(temporal_attr::<String>(&value, "kind"), "time");
        assert_eq!(
            temporal_attr::<String>(&value, "text"),
            "12:31:14.645876123Z"
        );
        assert_eq!(temporal_attr::<u32>(&value, "nanosecond"), 645_876_123);
        assert_eq!(
            temporal_attr::<Option<i32>>(&value, "offset_seconds"),
            Some(0)
        );
        assert!(temporal_attr::<Option<String>>(&value, "zone_name").is_none());
    });
}

#[test]
fn test_microsecond_time_result_is_stdlib_time() {
    with_py(|py| {
        let (value, type_name) = temporal_result(py, "time('12:31:14.645876Z')");
        assert_eq!(type_name, "time");
        assert_eq!(temporal_attr::<u32>(&value, "microsecond"), 645_876);
    });
}

#[test]
fn test_offset_only_zone_spellings_stay_stdlib() {
    with_py(|py| {
        // The engine stores offset-only datetimes with a zone *spelling*
        // (`Z`, the map constructor's default), not a name. A stdlib
        // datetime keeps the offset those spellings denote, so nothing is
        // lost and the type must stay stdlib — a named zone is the only
        // zone a stdlib datetime cannot carry.
        for expr in [
            "datetime({year: 2024, month: 1, day: 2})",
            "datetime({year: 2024, month: 1, day: 2, timezone: 'Z'})",
        ] {
            let (value, type_name) = temporal_result(py, expr);
            assert_eq!(type_name, "datetime", "{expr}");
            assert_eq!(temporal_attr::<u32>(&value, "microsecond"), 0, "{expr}");
        }
    });
}

#[test]
fn test_named_utc_zone_result_is_temporal() {
    with_py(|py| {
        // A `UTC`-zoned value carries a named-zone id (`Z[UTC]`), exactly
        // like an IANA region — the one zone a stdlib datetime cannot
        // carry — so it crosses as the rich `Temporal`, its text and
        // `zone_name` carrying the id the engine kept.
        let (value, type_name) = temporal_result(
            py,
            "datetime({year: 2024, month: 1, day: 2, timezone: 'UTC'})",
        );
        assert_eq!(type_name, "Temporal");
        assert_eq!(temporal_attr::<String>(&value, "kind"), "datetime");
        assert_eq!(
            temporal_attr::<String>(&value, "text"),
            "2024-01-02T00:00Z[UTC]"
        );
        assert_eq!(temporal_attr::<u32>(&value, "nanosecond"), 0);
        assert_eq!(
            temporal_attr::<Option<i32>>(&value, "offset_seconds"),
            Some(0)
        );
        assert_eq!(
            temporal_attr::<Option<String>>(&value, "zone_name"),
            Some("UTC".to_string())
        );
    });
}

#[test]
fn test_sub_microsecond_localdatetime_result_is_temporal() {
    with_py(|py| {
        let (value, type_name) =
            temporal_result(py, "localdatetime('1984-10-11T12:31:14.645876123')");
        assert_eq!(type_name, "Temporal");
        assert_eq!(temporal_attr::<String>(&value, "kind"), "localdatetime");
        assert_eq!(
            temporal_attr::<String>(&value, "text"),
            "1984-10-11T12:31:14.645876123"
        );
        assert_eq!(temporal_attr::<u32>(&value, "nanosecond"), 645_876_123);
        assert!(temporal_attr::<Option<i32>>(&value, "offset_seconds").is_none());
        assert!(temporal_attr::<Option<String>>(&value, "zone_name").is_none());
    });
}

#[test]
fn test_microsecond_localdatetime_result_is_stdlib_datetime() {
    with_py(|py| {
        let (value, type_name) = temporal_result(py, "localdatetime('1984-10-11T12:31:14.645876')");
        assert_eq!(type_name, "datetime");
        assert_eq!(temporal_attr::<u32>(&value, "microsecond"), 645_876);
        assert!(value.call_method0("utcoffset").unwrap().is_none());
    });
}

#[test]
fn test_temporal_equality_uses_the_canonical_text() {
    with_py(|py| {
        let (a, _) = temporal_result(py, "datetime('2020-10-25T02:30+02:00[Europe/Stockholm]')");
        let (b, _) = temporal_result(py, "datetime('2020-10-25T02:30+02:00[Europe/Stockholm]')");
        let (c, _) = temporal_result(py, "datetime('2020-10-25T02:30+01:00[Europe/Stockholm]')");
        assert!(a.eq(&b).unwrap(), "same instant and zone must be equal");
        assert!(
            !a.eq(&c).unwrap(),
            "the two halves of the DST overlap are different instants"
        );
        assert_eq!(a.hash().unwrap(), b.hash().unwrap());
        // The rich type never equals its lossy stdlib projection.
        let native = a.call_method0("to_native").unwrap();
        assert!(!a.eq(&native).unwrap());
    });
}

#[test]
fn test_years_outside_the_stdlib_range_cross_as_iso_strings() {
    with_py(|py| {
        // Inside chrono's range (10000..=262143, 0 and negatives) and past
        // it: one spelling, the engine's ISO text, for every temporal kind
        // that carries a year.
        for (expr, text) in [
            ("date('+10000-01-01')", "+10000-01-01"),
            ("date('+262143-12-31')", "+262143-12-31"),
            ("date('+999999999-01-01')", "+999999999-01-01"),
            ("date('0000-01-01')", "0000-01-01"),
            ("date('-0001-06-15')", "-0001-06-15"),
            ("localdatetime('+10000-01-01T12:30')", "+10000-01-01T12:30"),
            (
                "localdatetime('+10000-01-01T12:30:00.123456789')",
                "+10000-01-01T12:30:00.123456789",
            ),
            ("datetime('+10000-01-01T12:30Z')", "+10000-01-01T12:30Z"),
            (
                "datetime('-0001-01-01T12:30+01:00')",
                "-0001-01-01T12:30+01:00",
            ),
        ] {
            let (value, type_name) = temporal_result(py, expr);
            assert_eq!(type_name, "str", "{expr}");
            assert_eq!(value.extract::<String>().unwrap(), text, "{expr}");
        }
    });
}

#[test]
fn test_stdlib_year_bounds_stay_stdlib_values() {
    with_py(|py| {
        for (expr, type_name) in [
            ("date('0001-01-01')", "date"),
            ("date('9999-12-31')", "date"),
            ("localdatetime('0001-01-01T00:00')", "datetime"),
            ("datetime('9999-12-31T23:59:59Z')", "datetime"),
        ] {
            assert_eq!(temporal_result(py, expr).1, type_name, "{expr}");
        }
    });
}
