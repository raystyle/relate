//! Offset and near-boundary strictness: the temporal offset grammar and
//! chrono-range refusals, at every nesting depth.

use super::*;

#[test]
fn numeric_offsets_accept_signed_ascii_hours_and_minutes_in_chrono_range() {
    for (text, seconds) in [
        ("+02:30", 9_000),
        ("-05:45", -20_700),
        ("+23:59", 86_340),
        ("-23:59", -86_340),
        ("-00:00", 0),
    ] {
        let offset = parse_numeric_offset(text).unwrap();
        assert_eq!(offset.local_minus_utc(), seconds, "{text}");
        let time = serde_json::json!({"__type":"time", "value":"12:00:00", "offset":text});
        assert_eq!(
            try_json_to_cypher_value(&time).unwrap(),
            CypherValue::Time(NaiveTime::from_hms_opt(12, 0, 0).unwrap(), Some(offset))
        );
    }
}

#[test]
fn numeric_offsets_reject_malformed_unicode_and_out_of_range_input() {
    for text in [
        "+00:60",
        "+24:00",
        "+99:00",
        "+999999999999999999999:00",
        "+2:30",
        "+002:30",
        "+02:3",
        "+02:300",
        "02:30",
        "Z",
        "UTC",
        "é+02:30",
        "é2:30",
        "+é2:30",
        "+é:30",
        "+02:é0",
        "+0x:30",
        "+02:x0",
        "+02-30",
        " +02:30",
        "+02:30 ",
    ] {
        assert_eq!(parse_numeric_offset(text), None, "{text:?}");
        let time = serde_json::json!({"__type":"time", "value":"12:00:00", "offset":text});
        let error = try_json_to_cypher_value(&time).unwrap_err();
        assert_eq!(error.path, "$.offset", "{text:?}");
        assert_eq!(
            error.message, "expected ASCII ±HH:MM offset within 24 hours",
            "{text:?}"
        );
    }
}

#[test]
fn numeric_offsets_reject_ascii_punctuation_below_zero_at_every_digit() {
    assert_eq!(parse_numeric_offset("+0/:30"), None);
    for digit_index in [1, 2, 4, 5] {
        for punctuation in b'!'..=b'/' {
            let mut offset = *b"+02:30";
            offset[digit_index] = punctuation;
            let offset = std::str::from_utf8(&offset).unwrap();
            assert_eq!(parse_numeric_offset(offset), None, "{offset:?}");
        }
    }
}

#[test]
fn punctuation_offsets_return_time_serde_deserialize_errors() {
    for offset in ["+0/:30", "+/2:30", "+02:/0", "+02:3/"] {
        assert!(offset_rejected_via_serde(offset), "accepted {offset:?}");
        let json = serde_json::json!({"__type":"time", "value":"12:00:00", "offset":offset});
        let error = try_json_to_cypher_value(&json).unwrap_err();
        assert_eq!(error.path, "$.offset", "{offset:?}");
    }
}

#[test]
fn invalid_offsets_are_serde_errors_not_panics() {
    for offset in [
        "é+02:00",
        "+999999999999999999999:00",
        "+24:00",
        "+02:60",
        "+2:00",
        "  +02:00",
        "+02:00junk",
    ] {
        assert!(offset_rejected_via_serde(offset), "accepted {offset:?}");
    }
}

/// The one catch_unwind scaffold the serde-decode rejection tests share:
/// a `__type:time` envelope with `offset` decodes (through `CypherValue`'s
/// serde impl) to an error, never a panic.
#[track_caller]
fn offset_rejected_via_serde(offset: &str) -> bool {
    let json = serde_json::json!({"__type":"time", "value":"12:00:00", "offset":offset});
    let encoded = json.to_string();
    let parsed = std::panic::catch_unwind(|| serde_json::from_str::<CypherValue>(&encoded));
    assert!(parsed.is_ok(), "panicked for {offset:?}");
    parsed.unwrap().is_err()
}

#[test]
fn subminute_time_and_datetime_offsets_fail_json_and_serde_writes() {
    let time = NaiveTime::from_hms_opt(12, 34, 56).unwrap();
    for seconds in [1, -1] {
        let offset = FixedOffset::east_opt(seconds).unwrap();
        let dt = offset.with_ymd_and_hms(2024, 3, 14, 12, 34, 56).unwrap();
        for value in [
            CypherValue::Time(time, Some(offset)),
            CypherValue::DateTime(dt, Some("Europe/Stockholm".into())),
        ] {
            let error = cypher_value_to_json(&value).unwrap_err();
            assert_eq!(error.path, "$", "{value:?}");
            assert!(error.message.contains("minutes"), "{error}");
            for serde_error in [
                serde_json::to_value(&value).unwrap_err().to_string(),
                serde_json::to_string(&value).unwrap_err().to_string(),
            ] {
                assert!(serde_error.contains("$: "), "{serde_error}");
                assert!(serde_error.contains("minutes"), "{serde_error}");
            }
        }
        // A DateTime without a timezone name still has a fixed offset to validate.
        assert!(cypher_value_to_json(&CypherValue::DateTime(dt, None)).is_err());
    }
}

#[test]
fn subminute_offsets_report_nested_map_list_and_property_paths() {
    let offset = FixedOffset::west_opt(1).unwrap();
    let time = CypherValue::Time(NaiveTime::from_hms_opt(12, 0, 0).unwrap(), Some(offset));
    let datetime = CypherValue::DateTime(
        offset.with_ymd_and_hms(2024, 3, 14, 12, 0, 0).unwrap(),
        None,
    );
    for value in [time, datetime] {
        let nested = CypherValue::Map(IndexMap::from([
            ("__type".into(), CypherValue::Str("user data".into())),
            ("items".into(), CypherValue::List(vec![value])),
        ]));
        let outer = CypherValue::Map(IndexMap::from([("payload".into(), nested.clone())]));
        assert_eq!(
            cypher_value_to_json(&outer).unwrap_err().path,
            "$.payload.items[0]"
        );
        assert_eq!(
            props_to_json(&IndexMap::from([("payload".into(), nested)]))
                .unwrap_err()
                .path,
            "$.payload.items[0]"
        );
        let error = serde_json::to_string(&outer).unwrap_err().to_string();
        assert!(error.contains("$.payload.items[0]"), "{error}");
    }
}

#[test]
fn datetime_out_of_range_local_time_fails_json_serde_and_nested_properties() {
    for (utc, seconds) in [(NaiveDateTime::MAX, 3600), (NaiveDateTime::MIN, -3600)] {
        let offset = FixedOffset::east_opt(seconds).unwrap();
        let datetime = offset.from_utc_datetime(&utc);
        for name in [None, Some("Europe/Stockholm".to_string())] {
            let value = CypherValue::DateTime(datetime, name);
            let error = cypher_value_to_json(&value).unwrap_err();
            assert_eq!(error.path, "$");
            assert!(error.message.contains("local time out of range"), "{error}");
            let nested = CypherValue::Map(IndexMap::from([(
                "items".into(),
                CypherValue::List(vec![value]),
            )]));
            let outer = CypherValue::Map(IndexMap::from([("payload".into(), nested.clone())]));
            assert_eq!(
                cypher_value_to_json(&outer).unwrap_err().path,
                "$.payload.items[0]"
            );
            assert_eq!(
                props_to_json(&IndexMap::from([("payload".into(), nested)]))
                    .unwrap_err()
                    .path,
                "$.payload.items[0]"
            );
            for error in [
                serde_json::to_string(&outer).unwrap_err().to_string(),
                serde_json::to_value(&outer).unwrap_err().to_string(),
            ] {
                assert!(error.contains("$.payload.items[0]"), "{error}");
            }
        }
    }
}
