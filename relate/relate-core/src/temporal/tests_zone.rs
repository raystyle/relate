//! Zoned-datetime tests: IANA offset resolution, DST gaps and overlaps, and
//! the offset/zone agreement rules.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use super::test_support::{component_map, naive_utc};
use super::zone::{
    iana_offset_at, invalid_offset, offset_from_map, parse_offset, resolve_wall_forward,
    zone_offset_mismatch, IanaAt, OverlapPolicy, ResolvedZone,
};
use super::*;

/// The exported resolver's three outcomes (ADR-0178). A unique wall time
/// resolves; a DST gap and an unknown zone name are the two typed errors; a
/// DST overlap takes the earliest (pre-transition) occurrence.
#[test]
fn zone_offset_at_resolves_unique_wall_time() {
    let local = NaiveDate::from_ymd_opt(1970, 1, 1)
        .unwrap()
        .and_hms_opt(2, 15, 0)
        .unwrap();
    assert_eq!(zone_offset_at("Europe/Paris", local), Ok(3600));
}

#[test]
fn zone_offset_at_unknown_zone_is_typed_error() {
    let local = NaiveDate::from_ymd_opt(2021, 3, 28)
        .unwrap()
        .and_hms_opt(2, 30, 0)
        .unwrap();
    assert_eq!(
        zone_offset_at("Not/AZone", local),
        Err(ZoneError::UnknownZone)
    );
}

#[test]
fn zone_offset_at_dst_gap_is_typed_error() {
    let local = NaiveDate::from_ymd_opt(2021, 3, 28)
        .unwrap()
        .and_hms_opt(2, 30, 0)
        .unwrap();
    assert_eq!(
        zone_offset_at("Europe/Stockholm", local),
        Err(ZoneError::NonexistentWallTime)
    );
}

#[test]
fn zone_offset_at_dst_overlap_takes_earliest_offset() {
    let local = NaiveDate::from_ymd_opt(2021, 10, 31)
        .unwrap()
        .and_hms_opt(2, 30, 0)
        .unwrap();
    assert_eq!(zone_offset_at("Europe/Stockholm", local), Ok(7200));
}

/// The construction path resolves a DST gap forward and keeps the unknown
/// zone name a typed error (ADR-0178's gap rule refined by LABS-785).
#[test]
fn construct_datetime_iana_gap_shifts_and_unknown_zone_errors() {
    let fields = |timezone: &str| {
        Value::map(
            [
                ("year".into(), Value::Int(2021)),
                ("month".into(), Value::Int(3)),
                ("day".into(), Value::Int(28)),
                ("hour".into(), Value::Int(2)),
                ("minute".into(), Value::Int(30)),
                ("timezone".into(), Value::String(timezone.into())),
            ]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
        )
    };
    assert_eq!(
        construct_datetime(Some(&fields("Europe/Stockholm")))
            .unwrap()
            .iso_string(),
        "2021-03-28T03:30+02:00[Europe/Stockholm]"
    );
    assert_eq!(
        construct_datetime(Some(&fields("Not/AZone"))),
        Err(Error::ty("unknown timezone 'Not/AZone'"))
    );
}

/// F-1-32: a `time` truncate's `timezone` is resolved at the statement's
/// pinned UTC instant, read as a UTC instant (`IanaAt::Utc`), not as a UTC
/// wall clock re-read in the zone. 2021-10-31T01:30Z is transition-adjacent
/// for Stockholm: the UTC reading is +01:00, while reading the same wall
/// clock locally would land before the fall-back and take +02:00.
#[test]
fn time_truncate_resolves_timezone_at_the_pinned_utc_instant() {
    let _clock = QueryClockGuard::pinned_at(naive_utc(2021, 10, 31, 1, 30, 0), 0);
    let extra = Value::map(
        [("timezone".into(), Value::String("Europe/Stockholm".into()))]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
    );
    let value = Temporal::Time {
        time: NaiveTime::from_hms_opt(12, 31, 14).unwrap(),
        offset: 0,
    };
    let out = truncate(ClockKind::Time, "hour", &value, Some(&extra)).unwrap();
    assert_eq!(out.iso_string(), "12:00+01:00");
}

#[test]
fn zone_region_classifies_the_named_zone_ids() {
    assert_eq!(
        zone_region(Some("Europe/Stockholm")),
        Some("Europe/Stockholm")
    );
    // The `GMT`/`UTC`-prefixed family is a named zone id — the reference
    // engine's `ZoneId.of("UTC")` family, a region there, never a
    // `ZoneOffset`: `datetime('…[UTC]')` renders `…Z[UTC]` and never
    // equals the `Z` it prints beside.
    for named in ["UTC", "GMT", "GMT+03:00", "UTC-05:30"] {
        assert_eq!(zone_region(Some(named)), Some(named), "{named}");
    }
    // The database's single-word names are named zones too (ADR-0856),
    // pinned beside the rest of the class in `tests_zone_class.rs`.
    assert_eq!(zone_region(Some("Iran")), Some("Iran"));
    // Offset-only spellings stay offset-only.
    for offset_only in [None, Some("Z"), Some("+01:00")] {
        assert_eq!(zone_region(offset_only), None, "{offset_only:?}");
    }
}

/// An explicit offset beside a bracketed zone disambiguates a DST fall-back
/// overlap, so the two halves of the repeated wall clock are both
/// representable — equal under `Temporal::equals`, ordered by
/// `Temporal::compare` (TCK TemporalCompare).
#[test]
fn zoned_literal_offset_disambiguates_a_dst_overlap() {
    let first = parse_iso("datetime", "2020-10-25T02:30+02:00[Europe/Stockholm]").unwrap();
    let second = parse_iso("datetime", "2020-10-25T02:30+01:00[Europe/Stockholm]").unwrap();
    // The offset beside the zone is preserved exactly as the literal
    // supplied it; the whole-minute wall clock keeps the ISO truncation,
    // while the `toString` rendering carries the seconds (ADR-0448).
    assert_eq!(
        first.iso_string(),
        "2020-10-25T02:30+02:00[Europe/Stockholm]"
    );
    assert_eq!(
        second.iso_string(),
        "2020-10-25T02:30+01:00[Europe/Stockholm]"
    );
    assert_eq!(
        first.full_seconds_string(),
        "2020-10-25T02:30:00+02:00[Europe/Stockholm]"
    );
    assert!(first.equals(&second));
    assert_eq!(first.compare(&second), Some(Ordering::Less));
    // A wall clock that writes no offset resolves at its earliest
    // (pre-transition) occurrence — the same half the `+02:00` literal
    // names — while a DST gap shifts the clock forward (Neo4j's
    // `ZonedDateTime` rule).
    let no_offset = parse_iso("datetime", "2020-10-25T02:30[Europe/Stockholm]").unwrap();
    assert_eq!(
        no_offset.iso_string(),
        "2020-10-25T02:30+02:00[Europe/Stockholm]"
    );
    assert_eq!(first.compare(&no_offset), Some(Ordering::Equal));
    let gap = parse_iso("datetime", "2021-03-28T02:30[Europe/Stockholm]").unwrap();
    assert_eq!(gap.iso_string(), "2021-03-28T03:30+02:00[Europe/Stockholm]");
    // An explicit offset cannot name a wall clock the zone never produces.
    assert_eq!(
        parse_iso("datetime", "2021-03-28T02:30+01:00[Europe/Stockholm]"),
        Err(Error::ty("ambiguous datetime"))
    );
}

/// A zoned literal whose wall clock occurs twice on a DST fall-back night
/// resolves at the earlier, pre-transition occurrence when it writes no
/// offset — the java.time rule the reference engine answers
/// (`2024-10-27T01:30[Europe/London]` is the `+01:00` half,
/// `2024-11-03T01:30[America/New_York]` the `-04:00` half); an explicit
/// offset still selects its own half, a spring-forward gap keeps its
/// forward shift, and an unambiguous wall clock on the same night keeps
/// its single offset.
#[test]
fn zoned_literal_dst_fall_back_resolves_the_earlier_occurrence() {
    let london = parse_iso("datetime", "2024-10-27T01:30[Europe/London]").unwrap();
    assert_eq!(
        london.full_seconds_string(),
        "2024-10-27T01:30:00+01:00[Europe/London]"
    );
    let new_york = parse_iso("datetime", "2024-11-03T01:30[America/New_York]").unwrap();
    assert_eq!(
        new_york.full_seconds_string(),
        "2024-11-03T01:30:00-04:00[America/New_York]"
    );
    // The offset naming the later occurrence still selects it, and the
    // half hour before the fall-back is unambiguous at the summer offset.
    assert_eq!(
        parse_iso("datetime", "2024-10-27T01:30+00:00[Europe/London]")
            .unwrap()
            .full_seconds_string(),
        "2024-10-27T01:30:00Z[Europe/London]"
    );
    assert_eq!(
        parse_iso("datetime", "2024-10-27T00:30[Europe/London]")
            .unwrap()
            .full_seconds_string(),
        "2024-10-27T00:30:00+01:00[Europe/London]"
    );
    // A spring-forward gap keeps its forward shift.
    assert_eq!(
        parse_iso("datetime", "2024-03-31T02:30[Europe/Stockholm]")
            .unwrap()
            .full_seconds_string(),
        "2024-03-31T03:30:00+02:00[Europe/Stockholm]"
    );
}

/// REL8-2615: a bare `GMT`/`UTC` bracketed zone is a *named* zone id —
/// the reference engine's `ZoneId.of("UTC")` family, a zone region with
/// fixed rules there, never a `ZoneOffset`. The value keeps the id (live
/// reference: `datetime('2024-02-29T10:15[UTC]')` renders
/// `2024-02-29T10:15:00Z[UTC]`, an IANA bracket unchanged beside it),
/// identifies by it — so it never equals the `Z` it prints beside, while
/// two `[UTC]` spellings of one instant stay equal — and orders after
/// every offset-only spelling of the same instant (the
/// offset-zone-before-named-zone tiebreak: `Z` < `[UTC]`).
#[test]
fn utc_bracketed_zone_is_a_named_zone_id() {
    let utc = parse_iso("datetime", "2024-02-29T10:15[UTC]").unwrap();
    let utc_again = parse_iso("datetime", "2024-02-29T10:15[UTC]").unwrap();
    // The zone id renders in brackets beside the zero offset's `Z`, both
    // with and without a written matching offset, and an IANA bracket is
    // unchanged — the engines-agree guard.
    assert_eq!(utc.iso_string(), "2024-02-29T10:15Z[UTC]");
    assert_eq!(utc.full_seconds_string(), "2024-02-29T10:15:00Z[UTC]");
    assert_eq!(
        parse_iso("datetime", "2024-02-29T10:15+00:00[UTC]")
            .unwrap()
            .full_seconds_string(),
        "2024-02-29T10:15:00Z[UTC]"
    );
    assert_eq!(
        parse_iso("datetime", "2024-02-29T10:15[Europe/Stockholm]")
            .unwrap()
            .full_seconds_string(),
        "2024-02-29T10:15:00+01:00[Europe/Stockholm]"
    );
    // The bare prefixed spellings keep their id; `GMT` and `UTC` name
    // different zones, each never equal to the offset it denotes. (A
    // prefix carrying an offset tail names no region and is rejected —
    // [`prefixed_zone_tails_are_rejected_in_literal_brackets`].)
    let gmt = parse_iso("datetime", "2024-02-29T10:15[GMT]").unwrap();
    assert_eq!(gmt.full_seconds_string(), "2024-02-29T10:15:00Z[GMT]");
    // The same instant, spelled offset-only: `Z` and `+00:00` are each
    // other's equal, never the named zone's.
    let z = parse_iso("datetime", "2024-02-29T10:15Z").unwrap();
    let zero = parse_iso("datetime", "2024-02-29T10:15+00:00").unwrap();
    assert!(z.equals(&zero));
    assert!(!utc.equals(&z));
    assert!(!utc.equals(&zero));
    assert!(utc.equals(&utc_again));
    assert!(!utc.equals(&gmt));
    assert!(!gmt.equals(&z));
    // Ordering ranks the instant first, then the offset, then the zone —
    // so the same instant's offset-only spellings order before its named
    // ones, and two named ids of one instant order by name.
    assert_eq!(z.compare(&utc), Some(Ordering::Less));
    assert_eq!(utc.compare(&z), Some(Ordering::Greater));
    assert_eq!(utc.compare(&utc_again), Some(Ordering::Equal));
    assert_eq!(utc.compare(&gmt), Some(Ordering::Greater));
    // The exported resolvers read the written-offset family through the
    // one offset grammar at either reading — fixed rules, so no wall clock
    // or instant moves it. The bare written spellings (`Z`, a numeric
    // offset) are not zone ids: a wire `tz_id` names a zone
    // (ADR-0177 item 4).
    let wall = naive_utc(2024, 2, 29, 10, 15, 0);
    assert_eq!(zone_offset_at("UTC", wall), Ok(0));
    assert_eq!(zone_offset_at("GMT+03:00", wall), Ok(10800));
    assert_eq!(zone_offset_at_utc("UTC", wall), Ok(0));
    assert_eq!(zone_offset_at_utc("GMT+03:00", wall), Ok(10800));
    assert_eq!(zone_offset_at("Z", wall), Err(ZoneError::UnknownZone));
    assert_eq!(zone_offset_at("+01:00", wall), Err(ZoneError::UnknownZone));
    // A mixed-case bare spelling canonicalizes — the prefix upper-cased —
    // so the id that renders and travels is the id a peer decodes.
    assert_eq!(
        parse_iso("datetime", "2024-02-29T10:15[utc]")
            .unwrap()
            .full_seconds_string(),
        "2024-02-29T10:15:00Z[UTC]"
    );
    assert_eq!(
        construct_datetime(Some(&component_map(&[
            ("year", Value::Int(2024)),
            ("timezone", Value::String("utc".into())),
        ])))
        .unwrap()
        .iso_string(),
        "2024-01-01T00:00Z[UTC]"
    );
}

/// The reference engine matches the literal's whole text, so a bracket
/// not closed exactly once at the text's end is the kind's
/// unparseable-text rejection, whatever the zone inside it.
#[test]
fn an_unclosed_or_overclosed_bracket_is_unparseable_text() {
    for (kind, text, message) in [
        ("datetime", "2024-02-29T10:15[UTC", "DateTime"),
        ("datetime", "2024-02-29T10:15[UTC]]", "DateTime"),
        ("datetime", "2024-02-29T10:15[UTC]x", "DateTime"),
        ("datetime", "2024-02-29T10:15[[UTC]", "DateTime"),
        ("datetime", "2024-02-29T10:15[@]", "DateTime"),
        (
            "datetime",
            "2024-02-29T10:15[Europe/Stockholm]]",
            "DateTime",
        ),
        ("time", "10:15[Europe/Stockholm", "Time"),
        ("time", "10:15[+02]]", "Time"),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap_err().to_string(),
            format!("type error: Text cannot be parsed to a {message}"),
            "{text}"
        );
    }
}

/// A bracketed `GMT`/`UTC` prefix carrying an offset tail names no zone
/// region — the reference engine parses the bracket as a region id, so
/// `datetime('2024-02-29T10:15[GMT+2]')` and
/// `datetime('2024-02-29T10:15[UTC+02:00]')` are rejected. A tail inside
/// the zone-name character grammar leaves the region parse's remainder
/// unparsed at the prefix's end (the `Invalid value for TimeZone`
/// spelling); a tail carrying a character the grammar never admits (a
/// colon) fails the literal's whole-text match. The bare prefix in any
/// casing, an IANA region, a tz-database prefixed link (`GMT0`) and a
/// written offset stay accepted, and the seams that carry a prefixed
/// zone id — the map constructor and the exported resolvers — are
/// untouched. The unit-level class is the clock kinds' parse-fault class
/// (`Error::ty`); a literal's compile-time construction re-classes it to
/// the `SyntaxError` class the query level answers with.
#[test]
fn prefixed_zone_tails_are_rejected_in_literal_brackets() {
    for (text, message) in [
        (
            "2024-02-29T10:15[GMT+2]",
            "Invalid value for TimeZone: Text 'GMT+2' could not be parsed, \
             unparsed text found at index 3",
        ),
        (
            "2024-02-29T10:15[UTC+02:00]",
            "Text cannot be parsed to a DateTime",
        ),
        (
            "2024-02-29T13:15[UTC+03:00]",
            "Text cannot be parsed to a DateTime",
        ),
        (
            "2024-02-29T13:15[gmt+3]",
            "Invalid value for TimeZone: Text 'gmt+3' could not be parsed, \
             unparsed text found at index 3",
        ),
        (
            "2024-02-29T10:15[UTC+00:00]",
            "Text cannot be parsed to a DateTime",
        ),
        (
            "2024-02-29T10:15[GMT-5]",
            "Invalid value for TimeZone: Text 'GMT-5' could not be parsed, \
             unparsed text found at index 3",
        ),
        // A supplied offset beside the bracket does not rescue the tail.
        (
            "2024-02-29T10:15+02:00[GMT+2]",
            "Invalid value for TimeZone: Text 'GMT+2' could not be parsed, \
             unparsed text found at index 3",
        ),
        // A bare numeric offset in the bracket names no region either: a
        // colon fails the whole-text match, any other spelling stops the
        // region parse at index 0 — matching or mismatching a written
        // offset, in range or not.
        (
            "2024-02-29T10:15[+02:00]",
            "Text cannot be parsed to a DateTime",
        ),
        (
            "2024-02-29T10:15[-05:00]",
            "Text cannot be parsed to a DateTime",
        ),
        (
            "2024-02-29T10:15[+19:00]",
            "Text cannot be parsed to a DateTime",
        ),
        (
            "2024-02-29T10:15[02:00]",
            "Text cannot be parsed to a DateTime",
        ),
        (
            "2024-02-29T10:15+02:00[+02:00]",
            "Text cannot be parsed to a DateTime",
        ),
        (
            "2024-02-29T10:15+02:00[+03:00]",
            "Text cannot be parsed to a DateTime",
        ),
        (
            "2024-02-29T10:15Z[+00:00]",
            "Text cannot be parsed to a DateTime",
        ),
        (
            "2024-02-29T10:15[+02]",
            "Invalid value for TimeZone: Text '+02' could not be parsed, \
             unparsed text found at index 0",
        ),
        (
            "2024-02-29T10:15[+0200]",
            "Invalid value for TimeZone: Text '+0200' could not be parsed, \
             unparsed text found at index 0",
        ),
        (
            "2024-02-29T10:15+02:00[+0200]",
            "Invalid value for TimeZone: Text '+0200' could not be parsed, \
             unparsed text found at index 0",
        ),
        (
            "2024-02-29T10:15[+]",
            "Invalid value for TimeZone: Text '+' could not be parsed, \
             unparsed text found at index 0",
        ),
        (
            "2024-02-29T10:15[02]",
            "Invalid value for TimeZone: Text '02' could not be parsed, \
             unparsed text found at index 0",
        ),
    ] {
        assert_eq!(
            parse_iso("datetime", text).unwrap_err().to_string(),
            format!("type error: {message}"),
            "{text}"
        );
    }
    // The accepted set: the bare prefix in any casing, an IANA region, a
    // tz-database prefixed link, a written offset.
    for text in [
        "2024-02-29T10:15[UTC]",
        "2024-02-29T10:15[GMT]",
        "2024-02-29T10:15[utc]",
        "2024-02-29T10:15[GMT0]",
        "2024-02-29T10:15[Europe/Stockholm]",
        "2024-02-29T10:15[Etc/GMT+2]",
        "2024-02-29T10:15[Z]",
        "2024-02-29T10:15[z]",
        "2024-02-29T10:15+02:00",
    ] {
        assert!(parse_iso("datetime", text).is_ok(), "{text}");
    }
    // `time` has no date for a zone: a bracket in the zone-name grammar is
    // the named-zone refusal, one outside it (a colon) the unparseable
    // text; the map seam's `timezone: '+02:00'` is not a bracket and stays.
    for (text, message) in [
        (
            "10:15[+02:00]",
            "type error: Text cannot be parsed to a Time",
        ),
        (
            "10:15+02:00[UTC+02:00]",
            "type error: Text cannot be parsed to a Time",
        ),
        (
            "10:15[+02]",
            "semantic error: Using a named time zone is not valid for a time without a date.",
        ),
        (
            "10:15[Europe/Stockholm]",
            "semantic error: Using a named time zone is not valid for a time without a date.",
        ),
    ] {
        assert_eq!(
            parse_iso("time", text).unwrap_err().to_string(),
            message,
            "{text}"
        );
    }
    assert!(construct_datetime(Some(&component_map(&[
        ("year", Value::Int(2024)),
        ("timezone", Value::String("+02:00".into())),
    ])))
    .is_ok());
    // The seams a prefixed zone id travels keep resolving it.
    let wall = naive_utc(2024, 2, 29, 10, 15, 0);
    assert_eq!(zone_offset_at("GMT+03:00", wall), Ok(10800));
    assert_eq!(
        construct_datetime(Some(&component_map(&[
            ("year", Value::Int(2025)),
            ("timezone", Value::String("GMT+03:00".into())),
        ])))
        .unwrap()
        .iso_string(),
        "2025-01-01T00:00+03:00[GMT+03:00]"
    );
}

/// A bracketed named zone must agree with a supplied offset: the zone's own
/// offset is authoritative, so a contradicting offset is rejected instead of
/// being silently replaced.
#[test]
fn named_zone_offset_must_match_the_zone() {
    for invalid in [
        "1984-07-07T12:34+03:00[Europe/Stockholm]",
        "2012-11-04T00:59:59-06:00[America/Chicago]",
        "2021-03-28T00:59:59+01:00[Europe/London]",
        "2019-10-30T07:54:02.129790999+01:00[UTC]",
    ] {
        assert!(parse_iso("datetime", invalid).is_err(), "{invalid}");
    }
    assert!(parse_iso("datetime", "1984-07-07T12:34+02:00[Europe/Stockholm]").is_ok());
    assert!(parse_iso("datetime", "2019-10-30T07:54:02+00:00[UTC]").is_ok());
}

/// A zone offset is bounded at ±18:00, and a `time` literal can never carry a
/// bracketed zone name (it has no date to resolve it against).
#[test]
fn offsets_are_bounded_and_time_literals_reject_named_zones() {
    assert!(parse_iso("datetime", "2018-04-01T12:45:45+45").is_err());
    assert!(parse_iso("datetime", "2018-04-01T12:45:45+18:00").is_ok());
    assert!(parse_iso("datetime", "2018-04-01T12:45:45+18:01").is_err());
    assert!(parse_iso("time", "07:54:02.129790999+00:00[UTC]").is_err());
    assert!(parse_iso("time", "12:34:56[Europe/Stockholm]").is_err());
}

/// A `GMT`/`UTC` prefixed zone keeps its spelling as the value's zone id
/// while the arithmetic uses the numeric tail — and the id is named, so the
/// ISO rendering brackets it exactly as the reference engine renders the
/// `ZoneId.of("GMT+03:00")` family back.
#[test]
fn gmt_prefixed_zones_keep_their_spelling() {
    let dt = construct_datetime(Some(&component_map(&[
        ("year", Value::Int(2025)),
        ("timezone", Value::String("GMT+03:00".into())),
    ])))
    .unwrap();
    assert_eq!(
        dt.component("timezone").unwrap(),
        Value::String("GMT+03:00".into())
    );
    assert_eq!(
        dt.component("offset").unwrap(),
        Value::String("+03:00".into())
    );
    assert_eq!(dt.component("offsetMinutes").unwrap(), Value::Int(180));
    assert_eq!(dt.iso_string(), "2025-01-01T00:00+03:00[GMT+03:00]");
}

/// A numeric `timezone` spelling keeps its text as the stored zone: the
/// `=` identity, the ISO suffix and the wire read it as offset-only, while
/// the pattern formatter's zone-id fields (`VV`, `z`) read the spelling it
/// wrote.
#[test]
fn numeric_timezone_spellings_keep_their_text() {
    let dt = construct_datetime(Some(&component_map(&[
        ("year", Value::Int(2024)),
        ("timezone", Value::String("+01:00".into())),
    ])))
    .unwrap();
    assert_eq!(dt.iso_string(), "2024-01-01T00:00+01:00");
    assert_eq!(format_pattern(&dt, "VV").unwrap(), "+01:00");
    assert_eq!(format_pattern(&dt, "z").unwrap(), "+01:00");
}

/// The canonical spelling of a stored zone id: the prefixed family
/// canonicalized from its own tail, every other spelling verbatim — the
/// one rule the value-entry seams (`convert::cypher_to_value`) apply, so
/// a zone string a model, wire or reader carried keeps the id the
/// engine's own constructors would have kept.
#[test]
fn canonical_stored_zone_spellings() {
    assert_eq!(canonical_stored_zone("utc"), "UTC");
    assert_eq!(canonical_stored_zone("gmt+3"), "GMT+03:00");
    assert_eq!(canonical_stored_zone("UTC+00:00"), "UTC");
    for verbatim in ["Europe/Stockholm", "+01:00", "Z", "Iran"] {
        assert_eq!(canonical_stored_zone(verbatim), verbatim, "{verbatim}");
    }
}

/// A malformed `GMT`/`UTC` tail never joins the named family: the
/// classifier's gate proves the tail parses, so `GMT+x` stays
/// offset-only — inert beside the offset, exactly as it was before the
/// family became named — and never renders a contradictory bracket or
/// travels as a `tz_id` the resolvers reject.
#[test]
fn malformed_prefixed_tails_stay_offset_only() {
    assert_eq!(zone_region(Some("GMT+x")), None);
    assert_eq!(zone_region(Some("UTC+abc")), None);
    assert_eq!(canonical_stored_zone("GMT+x"), "GMT+x");
    let wall = naive_utc(2024, 2, 29, 10, 15, 0);
    assert_eq!(zone_offset_at("GMT+x", wall), Err(ZoneError::UnknownZone));
}

/// The one overlap policy: each variant keeps or rejects its own
/// occurrence, so no resolver re-spells the earlier/later match.
#[test]
fn overlap_policy_picks_the_occurrence_it_names() {
    let (earlier, later) = (7200, 3600);
    assert_eq!(OverlapPolicy::Earliest.pick(earlier, later), Some(earlier));
    assert_eq!(
        OverlapPolicy::Prefer(later).pick(earlier, later),
        Some(later)
    );
    assert_eq!(OverlapPolicy::Prefer(0).pick(earlier, later), Some(earlier));
    assert_eq!(
        OverlapPolicy::Require(later).pick(earlier, later),
        Some(later)
    );
    assert_eq!(OverlapPolicy::Require(0).pick(earlier, later), None);
}

/// A supplied offset is `Require`d by the one resolver: it must name the
/// zone's own occurrence, and cannot name a wall clock in a DST gap.
#[test]
fn resolve_wall_forward_requires_a_supplied_offset() {
    let at = |m, d, h| naive_utc(2020, m, d, h, 30, 0);
    let zone = "Europe/Stockholm";
    // Unique wall clock: the matching offset stands, another is a mismatch.
    let summer = at(7, 1, 12);
    assert_eq!(
        resolve_wall_forward(zone, summer, OverlapPolicy::Require(7200)).unwrap(),
        (summer, 7200)
    );
    assert_eq!(
        resolve_wall_forward(zone, summer, OverlapPolicy::Require(3600)),
        Err(zone_offset_mismatch(zone))
    );
    // Overlap: `Require` picks the named occurrence, `Earliest` the first.
    let overlap = at(10, 25, 2);
    assert_eq!(
        resolve_wall_forward(zone, overlap, OverlapPolicy::Require(3600))
            .unwrap()
            .1,
        3600
    );
    assert_eq!(
        resolve_wall_forward(zone, overlap, OverlapPolicy::Earliest).unwrap(),
        (overlap, 7200)
    );
    // Gap: an explicit offset is ambiguous; without one the clock shifts.
    let gap = at(3, 29, 2);
    assert!(resolve_wall_forward(zone, gap, OverlapPolicy::Require(3600)).is_err());
    assert_eq!(
        resolve_wall_forward(zone, gap, OverlapPolicy::Earliest).unwrap(),
        (at(3, 29, 3), 7200)
    );
}

/// ADR-0340: the UTC-instant resolver shares the typed failure
/// vocabulary; an instant is never ambiguous, so an unknown zone is
/// the only error.
#[test]
fn zone_offset_at_utc_is_typed_and_unambiguous() {
    // Either side of the 2021-10-31 Stockholm fall-back: two instants,
    // two offsets.
    assert_eq!(
        zone_offset_at_utc("Europe/Stockholm", naive_utc(2021, 10, 31, 0, 30, 0)),
        Ok(7200)
    );
    assert_eq!(
        zone_offset_at_utc("Europe/Stockholm", naive_utc(2021, 10, 31, 1, 30, 0)),
        Ok(3600)
    );
    assert_eq!(
        zone_offset_at_utc("Mars/Base", naive_utc(2021, 10, 31, 1, 30, 0)),
        Err(ZoneError::UnknownZone)
    );
    // The wall-clock resolver's gap outcome cannot arise at an instant:
    // the local reading 2021-03-28T02:30 does not exist, while the UTC
    // instant 00:30 resolves normally (01:30 CET, before the switch).
    let before_transition = naive_utc(2021, 3, 28, 0, 30, 0);
    assert_eq!(
        zone_offset_at_utc("Europe/Stockholm", before_transition),
        Ok(3600)
    );
}

/// F-1-27: a missing `timezone` key is the documented UTC default; a
/// present but non-string value is a typed error, never a silent default.
#[test]
fn offset_from_map_distinguishes_missing_from_malformed_timezone() {
    let at = || IanaAt::Local(naive_utc(2021, 1, 1, 0, 0, 0));
    let missing = crate::value::ValueMap::new();
    assert_eq!(
        offset_from_map(&missing, at()),
        Ok(ResolvedZone {
            offset: 0,
            zone: Some("Z".into()),
        })
    );
    let malformed = [("timezone".into(), Value::Int(42))]
        .into_iter()
        .collect::<crate::value::ValueMap>();
    assert_eq!(
        offset_from_map(&malformed, at()),
        Err(Error::argument_error("timezone must be STRING"))
    );
}

/// LABS-871: the offset grammar carries at most one leading sign — a
/// second sign character is the digit-or-colon tail check's typed
/// rejection, never a sign silently folded away: `--01:00` used to
/// answer `-01:00`.
#[test]
fn parse_offset_carries_at_most_one_leading_sign() {
    assert_eq!(parse_offset("+01:00"), Ok(3600));
    assert_eq!(parse_offset("-01:00"), Ok(-3600));
    assert_eq!(parse_offset("-0130"), Ok(-5400));
    assert_eq!(parse_offset("-05"), Ok(-18000));
    assert_eq!(parse_offset("Z"), Ok(0));
    assert_eq!(parse_offset("UTC"), Ok(0));
    assert_eq!(parse_offset("GMT+03:00"), Ok(10800));
    for s in [
        "--01:00",
        "+-01:00",
        "++01:00",
        "-+01:00",
        "UTC+-01:00",
        "GMT--05:00",
    ] {
        assert_eq!(parse_offset(s), Err(invalid_offset(s)), "{s}");
    }
}

/// An offset's minute and second fields run 0 to 59: 60 is a typed
/// rejection, never a carry into the hour (the G2 differential found
/// `time('23:00:00.5-14:60')` answering `-15:00`; Neo4j rejects it).
#[test]
fn parse_offset_rejects_minute_and_second_fields_past_59() {
    assert_eq!(parse_offset("+14:59"), Ok(14 * 3600 + 59 * 60));
    assert_eq!(parse_offset("-05:30:59"), Ok(-(5 * 3600 + 30 * 60 + 59)));
    assert_eq!(parse_offset("+0059"), Ok(59 * 60));
    for s in [
        "+14:60",
        "-14:60",
        "+05:60:30",
        "+05:30:60",
        "-0560",
        "+005960",
        "GMT+01:60",
        "+00:99",
    ] {
        assert_eq!(parse_offset(s), Err(invalid_offset(s)), "{s}");
    }
}

/// `iana_offset_at` renders the same `unknown timezone` message for
/// both readings (the message single-sourced with ADR-0340).
#[test]
fn iana_offset_at_renders_one_unknown_zone_message() {
    let local = naive_utc(2021, 3, 28, 12, 0, 0);
    let expected = Error::ty("unknown timezone 'Not/AZone'");
    assert_eq!(
        iana_offset_at("Not/AZone", IanaAt::Local(local)),
        Err(expected.clone())
    );
    assert_eq!(
        iana_offset_at("Not/AZone", IanaAt::Utc(local)),
        Err(expected)
    );
}
