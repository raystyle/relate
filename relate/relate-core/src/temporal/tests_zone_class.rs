//! The named-zone classification's tests (ADR-0856): the tz database's
//! single-word names are named zones, an invalid spelling is a typed
//! error, and every view of "is this a named zone" agrees. The rows are
//! the behaviors probed against the reference engine (Neo4j 2026.10.2
//! community): `Japan`, `CET`, `UTC`, `GMT` are accepted and `EST` is
//! rejected.

use super::component::read;
use super::test_support::component_map;
use super::zone::{canonical_zone_id, zone_kind, zone_region, ZoneError};
use super::*;

/// The single-word tz-database names the reference engine accepts as
/// regions, with the offset each has on 2024-03-10 12:00.
const BARE_REGIONS: [(&str, &str); 3] =
    [("Japan", "+09:00"), ("CET", "+01:00"), ("Iran", "+03:30")];

#[test]
fn a_single_word_region_literal_is_a_bracketed_named_zone() {
    for (zone, offset) in BARE_REGIONS {
        let value = parse_iso("datetime", &format!("2024-03-10T12:00[{zone}]")).unwrap();
        assert_eq!(
            value.iso_string(),
            format!("2024-03-10T12:00{offset}[{zone}]"),
            "{zone}"
        );
        assert_eq!(
            read(&value, "timezone").unwrap(),
            Value::String(zone.into()),
            "{zone} .timezone"
        );
    }
}

#[test]
fn a_single_word_region_map_timezone_names_the_zone() {
    let value = construct_datetime(Some(&component_map(&[
        ("year", Value::Int(2024)),
        ("month", Value::Int(3)),
        ("day", Value::Int(10)),
        ("hour", Value::Int(12)),
        ("timezone", Value::String("Japan".into())),
    ])))
    .unwrap();
    assert_eq!(value.iso_string(), "2024-03-10T12:00+09:00[Japan]");
}

#[test]
fn the_transport_set_is_the_resolution_set() {
    // Every spelling a value can carry answers one named-zone view: the
    // transport id (`zone_region`), the canonical id and the zone-kind
    // classification agree, so a value never loses a zone name on a
    // round trip.
    for named in [
        "Europe/Stockholm",
        "Japan",
        "CET",
        "Iran",
        "UTC",
        "GMT",
        "GMT+03:00",
    ] {
        assert_eq!(zone_region(Some(named)), Some(named), "{named}");
        assert_eq!(
            canonical_zone_id(named).unwrap().as_deref(),
            Some(named),
            "{named}"
        );
    }
    for offset_only in ["Z", "+01:00"] {
        assert_eq!(zone_region(Some(offset_only)), None, "{offset_only}");
        assert_eq!(canonical_zone_id(offset_only), Ok(None), "{offset_only}");
    }
}

#[test]
fn a_single_word_region_keeps_its_calendar_in_arithmetic() {
    // The Japan side has a fixed +09:00; the Berlin side re-resolves its
    // DST calendar, so the pair is a zoned pair, not an instant pair.
    let japan = parse_iso("datetime", "2024-03-10T12:00[Japan]").unwrap();
    let berlin = parse_iso("datetime", "2024-03-31T12:00[Europe/Berlin]").unwrap();
    assert!(duration_between_unit(&japan, &berlin, BetweenUnit::Days).is_ok());
    assert_eq!(
        zone_region(Some("Japan")),
        zone::calendar_zone(Some("Japan"))
    );
}

#[test]
fn a_short_id_the_reference_engine_refuses_is_not_a_zone() {
    for zone in ["EST", "MST", "HST", "Nowhere", "Nowhere/Land"] {
        assert!(
            matches!(zone_kind(zone), zone::ZoneSpec::Invalid(_)),
            "{zone}"
        );
        assert_eq!(zone_region(Some(zone)), None, "{zone}");
        assert_eq!(
            canonical_zone_id(zone),
            Err(ZoneError::UnknownZone),
            "{zone}"
        );
        let literal = parse_iso("datetime", &format!("2024-03-10T12:00[{zone}]"));
        assert!(
            literal
                .as_ref()
                .is_err_and(|e| e.to_string().contains("unknown timezone")),
            "{zone}: {literal:?}"
        );
        let map = construct_datetime(Some(&component_map(&[
            ("year", Value::Int(2024)),
            ("timezone", Value::String(zone.into())),
        ])));
        assert!(
            map.as_ref()
                .is_err_and(|e| e.to_string().contains("unknown timezone")),
            "{zone}: {map:?}"
        );
    }
}

#[test]
fn the_database_sibling_ids_of_the_refused_short_ids_stay_regions() {
    for zone in ["EST5EDT", "MST7MDT", "PST8PDT", "CST6CDT", "Etc/GMT+5"] {
        assert_eq!(zone_region(Some(zone)), Some(zone), "{zone}");
    }
}

#[test]
fn a_malformed_prefixed_tail_is_offset_only_in_every_view() {
    // `zone_id` owns the named-zone set: a `GMT`/`UTC`-prefixed spelling
    // whose tail is no offset is offset-only for the transport id, the
    // canonical id and the `.timezone` accessor alike, and the literal
    // refuses it.
    for zone in ["GMT+x", "UTC+-01:00"] {
        assert_eq!(zone_region(Some(zone)), None, "{zone}");
        assert_eq!(canonical_zone_id(zone), Ok(None), "{zone}");
        let value = Temporal::DateTime {
            utc: chrono::NaiveDate::from_ymd_opt(2024, 3, 10)
                .unwrap()
                .and_hms_opt(11, 0, 0)
                .unwrap(),
            offset: 3600,
            zone: Some(zone.into()),
        };
        assert_eq!(
            read(&value, "timezone").unwrap(),
            Value::String("+01:00".into()),
            "{zone} .timezone"
        );
        assert!(
            parse_iso("datetime", &format!("2024-03-10T12:00[{zone}]")).is_err(),
            "{zone} literal"
        );
    }
}

#[test]
fn the_pattern_zone_reader_refuses_the_short_ids_too() {
    assert!(parse_pattern("datetime", "2024-03-10 Europe/Berlin", "yyyy-MM-dd VV").is_ok());
    for zone in ["EST", "MST", "HST"] {
        assert!(
            parse_pattern("datetime", &format!("2024-03-10 {zone}"), "yyyy-MM-dd VV").is_err(),
            "{zone}"
        );
    }
}
