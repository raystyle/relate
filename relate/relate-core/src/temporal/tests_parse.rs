//! The temporal literal-grammar tests: the ISO spellings each constructor
//! accepts and rejects — year-month and compact forms, offsets and zones
//! on the local kinds, the comma separator, the padded date fast path,
//! and the leap second (the pattern grammar's tests live in
//! `tests_pattern.rs`, the separator and zone-designator letter case in
//! `tests_separator_zone_case.rs`, the whitespace rules in
//! `tests_whitespace_edges.rs`, the accessors' in the sibling files).

use super::*;

#[test]
fn parse_iso_year_month_and_compact_time_offset() {
    assert_eq!(
        parse_iso("date", "2015-07").unwrap().iso_string(),
        "2015-07-01"
    );
    assert_eq!(
        parse_iso("time", "2140-00:00").unwrap().iso_string(),
        "21:40Z"
    );
    // The year-month slot's year reads through the one admission —
    // ISO 8601's expanded year, the sign plus one to nine digits at any
    // width (live-verified 2026.10.2 against a local reference
    // instance: `date('-123-01')` answers -0123-01-01,
    // `date('+123-01')` 0123-01-01, the wider rows in the table below),
    // pinned as controls so a future slot guard cannot silently drop
    // the sign the reference reads. The month slot is its digit run
    // alone: `2024-+1` and `2024-+12` answer the unparseable text
    // there, where `u32`'s own parse would admit the `+`.
    for (text, expected) in [
        ("-123-01", "-0123-01-01"),
        ("+123-01", "0123-01-01"),
        ("+2024-01", "2024-01-01"),
        ("+999-01", "0999-01-01"),
        ("+0999-01", "0999-01-01"),
        ("-999-01", "-0999-01-01"),
        ("-1-01", "-0001-01-01"),
        ("-1234-01", "-1234-01-01"),
        ("-0123-01", "-0123-01-01"),
        ("+10000-01", "+10000-01-01"),
        ("+0010000-01", "+10000-01-01"),
        ("+999999999-01", "+999999999-01-01"),
    ] {
        assert_eq!(
            parse_iso("date", text).unwrap().iso_string(),
            expected,
            "date('{text}')"
        );
    }
    for text in [
        "2024-+1",
        "2024-+12",
        "-123-+1",
        "+1234567890-01",
        "12345-01",
        "2024-1",
        "2024-0001",
    ] {
        assert_eq!(
            parse_iso("date", text).unwrap_err().to_string(),
            "type error: Text cannot be parsed to a Date",
            "date('{text}')"
        );
    }
}

/// The dashed ordinal slot's year reads through the same admission the
/// other year slots use — ISO 8601's expanded year, the sign plus one
/// to nine digits, at any width (live-verified 2026.10.2 against a
/// local reference instance: `date('+216-366')` answers 0216-12-31,
/// `date('-216-366')` -0216-12-31 — a leading-sign year slot the old
/// first-dash split could not reach — `date('+10000-366')`
/// +10000-12-31 and the far leap `date('+999999996-366')`
/// +999999996-12-31 there). The compact spelling takes no sign: a
/// signed digit run is the year-alone row's expanded year there (live:
/// `date('+2016366')` answers +2016366-01-01, never 2016-12-31),
/// pinned so the ladder's row order cannot silently regress.
#[test]
fn parse_iso_ordinal_year_slots() {
    for (text, expected) in [
        ("+2016-366", "2016-12-31"),
        ("+216-366", "0216-12-31"),
        ("-216-366", "-0216-12-31"),
        ("+12-366", "0012-12-31"),
        ("+10000-366", "+10000-12-31"),
        ("+999999996-366", "+999999996-12-31"),
        ("2016366", "2016-12-31"),
        ("+2016366", "+2016366-01-01"),
    ] {
        assert_eq!(
            parse_iso("date", text).unwrap().iso_string(),
            expected,
            "date('{text}')"
        );
    }
}

/// The ISO 8601 `T` designator on a time string: the reference engine's
/// time patterns admit it — the `time` pattern case-insensitively, the
/// `localtime` pattern uppercase only (live Neo4j 2026.11.0:
/// `localtime('T10:15')` → `10:15`, `time('T101530')` → `10:15:30Z`).
/// The designator rides the offset-carrying spellings too, and one
/// designator is the whole rule: a doubled or bare designator stays the
/// unparseable text.
#[test]
fn a_time_string_may_carry_the_t_designator() {
    assert_eq!(
        parse_iso("localtime", "T10:15").unwrap().iso_string(),
        "10:15"
    );
    assert_eq!(
        parse_iso("time", "T101530").unwrap().iso_string(),
        "10:15:30Z"
    );
    assert_eq!(parse_iso("time", "T10:15").unwrap().iso_string(), "10:15Z");
    assert_eq!(parse_iso("time", "T10:15Z").unwrap().iso_string(), "10:15Z");
    // The `time` pattern is case-insensitive; the `localtime` one is not.
    assert_eq!(
        parse_iso("time", "t101530").unwrap().iso_string(),
        "10:15:30Z"
    );
    assert!(parse_iso("localtime", "t10:15").is_err());
    // The designator rides an offset-carrying spelling too.
    assert_eq!(
        parse_iso("time", "T10:15+01:00").unwrap().iso_string(),
        "10:15+01:00"
    );
    assert_eq!(
        parse_iso("time", "T2140-02").unwrap().iso_string(),
        "21:40-02:00"
    );
    // One designator, never two, and never alone.
    assert!(parse_iso("time", "TT10:15").is_err());
    assert!(parse_iso("time", "T").is_err());
    assert!(parse_iso("localtime", "TT10:15").is_err());
}

/// REL8-2571: a year-month-only datetime body is year and month, not a
/// year with the month read as its offset — `datetime('2024-02')` was
/// `2024-01-01T00:00-02:00` (the `-02` consumed as a zone offset, the
/// month defaulted to January); live Neo4j 2026.11.0 reads
/// `2024-02-01T00:00Z` (and `localdatetime('2024-02')` →
/// `2024-02-01T00:00`). The agreeing shapes the card records keep
/// agreeing, and an offset after a time component — either sign, and the
/// hour-only spelling — still splits for the zoned kind and reads as its
/// zone; for the local kind the split's answer is a rejection, never a
/// silent drop of the zone (REL8-2577, pinned by the dedicated test
/// below). The compact-time offset split is the `time` kind's own and
/// stays.
#[test]
fn a_year_month_datetime_body_is_year_and_month_not_an_offset() {
    assert_eq!(
        parse_iso("datetime", "2024-02").unwrap().iso_string(),
        "2024-02-01T00:00Z"
    );
    assert_eq!(
        parse_iso("localdatetime", "2024-02").unwrap().iso_string(),
        "2024-02-01T00:00"
    );
    // The agreeing contrasts the card records.
    assert_eq!(
        parse_iso("date", "2024-02").unwrap().iso_string(),
        "2024-02-01"
    );
    assert_eq!(
        parse_iso("datetime", "2024-02-01").unwrap().iso_string(),
        "2024-02-01T00:00Z"
    );
    // A real offset follows a time component: positive and negative
    // colon forms, and the hour-only spelling.
    assert_eq!(
        parse_iso("datetime", "2024-02-01T00:00+02:00")
            .unwrap()
            .iso_string(),
        "2024-02-01T00:00+02:00"
    );
    assert_eq!(
        parse_iso("datetime", "2024-02-01T00:00:30-05:30")
            .unwrap()
            .iso_string(),
        "2024-02-01T00:00:30-05:30"
    );
    assert_eq!(
        parse_iso("datetime", "2024-02-01T00:00-02")
            .unwrap()
            .iso_string(),
        "2024-02-01T00:00-02:00"
    );
    // The compact-time offset is the `time` kind's rule and stays: a
    // digits-only body before the dash is a time, its tail the offset —
    // the dash spelling keeps its negative offset.
    assert_eq!(
        parse_iso("time", "2140-02").unwrap().iso_string(),
        "21:40-02:00"
    );
}

/// REL8-2577: a `localdatetime` literal that carries an offset or a zone
/// is a parse error, never the wall clock with the zone silently dropped
/// (the reference engine refuses the text). The offset-free forms keep
/// parsing, and the zoned kinds keep the offsets the local kind refuses.
#[test]
fn a_localdatetime_literal_with_an_offset_or_zone_is_a_parse_error() {
    for text in [
        "2024-02-29T10:15+02:00",
        "2024-02-29T10:15-02:00",
        "2024-02-29T10:15-02",
        "2024-02-29T10:15Z",
        "2024-02-29T10:15+01:00[Europe/Stockholm]",
        "2024-02-29T10:15[Europe/Stockholm]",
    ] {
        assert!(
            parse_iso("localdatetime", text).is_err(),
            "localdatetime('{text}') must not parse"
        );
    }
    // The offset-free controls.
    assert!(parse_iso("localdatetime", "2024-02-29T10:15").is_ok());
    assert!(parse_iso("localdatetime", "2024-02-29").is_ok());
    // The zoned kinds keep the offset the local kind refuses.
    assert!(parse_iso("datetime", "2024-02-29T10:15+02:00").is_ok());
    assert!(parse_iso("datetime", "2024-02-29T10:15+01:00[Europe/Stockholm]").is_ok());
}

/// REL8-2577: a compact time's fraction tail is a pure digit run — a tail
/// carrying an offset marker is a parse error for the local kind, never
/// the offset folded into the nanoseconds (`101530.5-02` read as
/// `10:15:30.502`). The digit run under a fraction owes the same
/// fixed-width forms: a shorter run is a near-miss, not a form
/// (`12345.5` is not `12:34:05.5`, `10.5` is not `10:00:00.5`).
#[test]
fn a_compact_time_fraction_tail_cannot_carry_an_offset_marker() {
    assert!(parse_iso("localtime", "101530.5-02").is_err());
    // The comma spelling folds the same way before the grammar sees it
    // (the separator normalizes first).
    assert!(parse_iso("localtime", "120101,5-05:00").is_err());
    // A non-digit tail is junk, not a fraction.
    assert!(parse_iso("localtime", "101530.5x").is_err());
    // A dot with no digits after it is malformed — the same answer the
    // colon spelling already gives.
    assert!(parse_iso("localtime", "101530.").is_err());
    assert!(parse_iso("localtime", "10:15:30.").is_err());
    // A short digit run under a fraction is not a form.
    assert!(parse_iso("localtime", "12345.5").is_err());
    assert!(parse_iso("localtime", "10.5").is_err());
    // The pure fraction still parses, and the zoned kind keeps its
    // compact offset spelling — both separators.
    assert!(parse_iso("localtime", "101530.5").is_ok());
    assert!(parse_iso("time", "101530.5-02").is_ok());
    assert!(parse_iso("time", "120101,5-05:00").is_ok());
}

/// The compact digit-run spellings of a local time are the reference
/// engine's fixed-width forms — `H`/`HH` (hour), `HHMM` (hour and
/// minute), `HHMMSS` — and nothing else. An odd-length digit run names no
/// such form: `101` is not `10:01`, `123` and `12345` are not near-miss
/// reads, and the text is a parse error.
#[test]
fn an_odd_length_digit_run_is_not_a_compact_time_form() {
    assert!(parse_iso("localtime", "101").is_err());
    assert!(parse_iso("localtime", "123").is_err());
    assert!(parse_iso("localtime", "12345").is_err());
    // The fixed-width forms keep parsing.
    assert!(parse_iso("localtime", "1").is_ok());
    assert!(parse_iso("localtime", "10").is_ok());
    assert!(parse_iso("localtime", "1015").is_ok());
    assert!(parse_iso("localtime", "101530").is_ok());
}

/// The padded-ISO fast value is the general construction's value, and
/// only ever answers for the exact padded form of a real calendar date:
/// the padded calendar dates must mirror what `construct_named` builds, a
/// padded form that is not a calendar date must decline where the general
/// policy errors, and every other spelling must get `None`. The scan fast
/// path's correctness is this mirror.
#[test]
fn padded_iso_date_value_mirrors_the_general_construction() {
    // The exact ten-byte padded form of real calendar dates.
    let padded = [
        "1990-01-01",
        "1985-06-15",
        "0000-01-01",
        "9999-12-31",
        "2000-02-29",
    ];
    let general = |case: &str| construct_named("date", &[Value::String(case.into())]);
    for case in padded {
        assert_eq!(
            padded_iso_date_value(case),
            Some(general(case).expect("calendar date constructs")),
            "{case:?}"
        );
    }
    // A padded form that is not a calendar date: neither the fast path
    // nor the general policy builds a value (the year is inside chrono's
    // range, so the calendar is checked).
    let impossible_padded = ["1990-02-30", "2000-13-01", "1990-00-10"];
    for case in impossible_padded {
        assert!(padded_iso_date_value(case).is_none(), "{case:?}");
        assert!(general(case).is_err(), "{case:?} constructed");
    }
    // Every other spelling — compact, month-only, week and ordinal
    // dates, signed and trimmed variants, garbage — declines.
    let other_spellings = [
        "19900101",
        "1990-01",
        "1990",
        "1816-W01-1",
        "2016-366",
        "+1990-01-01",
        " 1990-01-01",
        "1990-01-01 ",
        "990-01-01",
        "19900-01-01",
        "1990-1-01",
        "1990-01-1",
        "not a date",
        "",
    ];
    for case in other_spellings {
        assert!(padded_iso_date_value(case).is_none(), "{case:?}");
    }
}

/// At most one sign character before the year: the `i64` year parse owns
/// the sign grammar, so a second sign character (`-+2024-01-01`,
/// `++2024-01-01`, `+-2024-01-01`) is not a year — where the old
/// left-to-right walk read the remainder's own sign (`-+2024` as -2024).
/// The single-sign spellings keep their readings.
#[test]
fn a_second_sign_before_the_year_is_not_a_negative_year() {
    for rejected in [
        "-+2024-01-01",
        "--2024-01-01",
        "++2024-01-01",
        "+-2024-01-01",
    ] {
        assert!(
            parse_iso("date", rejected).is_err(),
            "{rejected} must not read as a year"
        );
    }
    assert_eq!(
        parse_iso("date", "-2024-01-01").unwrap().iso_string(),
        "-2024-01-01"
    );
    assert_eq!(
        parse_iso("date", "+2024-01-01").unwrap().iso_string(),
        "2024-01-01"
    );
    assert_eq!(
        parse_iso("localdatetime", "-2024-01-01T12:00")
            .unwrap()
            .iso_string(),
        "-2024-01-01T12:00"
    );
}

/// The civil date half is exactly three dash fields: the right-to-left
/// walk reads day, month, then the year part, so a fourth field
/// (`2024-01-01-05`) joins the year part and cannot parse — never a
/// silently dropped field. The shape declines in both ladders and
/// answers the kind's unparseable-text rejection, on the calendar
/// range's either side (the far-year civil body reads the same walk).
#[test]
fn a_fourth_dash_field_is_not_dropped() {
    for (kind, text) in [
        ("date", "2024-01-01-05"),
        ("localdatetime", "+999999999-01-01-05T12:00"),
        ("datetime", "+999999999-01-01-05T12:00Z"),
    ] {
        assert!(
            parse_iso(kind, text).is_err(),
            "{kind}('{text}') must not drop the fourth field"
        );
    }
    // The three-field spellings keep parsing, on either side of the
    // calendar range.
    assert_eq!(
        parse_iso("date", "2024-01-01").unwrap().iso_string(),
        "2024-01-01"
    );
    assert_eq!(
        parse_iso("localdatetime", "+999999999-01-01T12:00")
            .unwrap()
            .iso_string(),
        "+999999999-01-01T12:00"
    );
}

/// ISO-string parsing checks the calendar for in-range years: an impossible
/// leap day is a typed error, while out-of-chrono-range years keep the civil
/// representation — with the same calendar check applied to their month and
/// day before that representation is chosen.
#[test]
fn iso_date_rejects_impossible_calendar_dates() {
    assert!(parse_iso("date", "1983-02-29").is_err());
    assert!(parse_iso("localdatetime", "1983-02-29T01:01:01").is_err());
    assert!(parse_iso("date", "1990-02-30").is_err());
    assert_eq!(
        parse_iso("date", "+999999999-01-01").unwrap().iso_string(),
        "+999999999-01-01"
    );
    // Civil-range years get the same month/day check, not a free pass.
    for civil in [
        "+999999999-13-45",
        "+999999999-00-10",
        "+999999999-02-30",
        "+999999999-04-31",
        "-999999999-13-01",
        "-999999999-02-29",
    ] {
        assert!(parse_iso("date", civil).is_err(), "{civil}");
    }
    // The proleptic leap rule holds on both sides of year zero.
    assert!(parse_iso("date", "+999999996-02-29").is_ok());
    assert!(parse_iso("date", "-999999996-02-29").is_ok());
    assert!(parse_iso("date", "-999999998-02-29").is_err());
}

/// A month or day field carries no sign: both field grammars read digit
/// runs only, where `u32`'s own from_str admits a leading `+` —
/// `date('2024-+1-01')` answered 2024-01-01 through the strict arm,
/// where the reference engine rejects the text (live-verified
/// 2026.10.1, 22007 on every signed-field row). The datetime kinds
/// already declined the signed field — the offset split reads the
/// month's `+` as a zone marker first. The unsigned fields of one, two
/// and three digits, and the signed year — the one field a sign
/// belongs to — keep their readings.
#[test]
fn a_signed_month_or_day_field_is_unparseable() {
    for (kind, text, rejection) in [
        (
            "date",
            "2024-+1-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "2024-01-+1",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "2024-+1-1",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "2024-+001-+001",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "+999999999-+1-+1",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "localdatetime",
            "2024-+1-01T00:00",
            "type error: Text cannot be parsed to a LocalDateTime",
        ),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap_err().to_string(),
            rejection,
            "{kind}('{text}')"
        );
    }
}

/// The acceptance half of [`a_signed_month_or_day_field_is_unparseable`]:
/// the unsigned month and day fields of one, two and three digits, and
/// the signed year — the one field a sign belongs to — keep their
/// readings, so a failure here reports under its own name rather than
/// under the rejection test's.
#[test]
fn unsigned_month_and_day_fields_and_a_signed_year_keep_their_readings() {
    for (text, expected) in [
        ("2024-1-01", "2024-01-01"),
        ("2024-01-1", "2024-01-01"),
        ("2024-001-001", "2024-01-01"),
        ("+2024-01-01", "2024-01-01"),
    ] {
        assert_eq!(
            parse_iso("date", text).unwrap().iso_string(),
            expected,
            "date('{text}')"
        );
    }
}

/// REL8-2575: a leap second — second-of-minute 60 — is rejected in every
/// temporal literal spelling, never decoded into the invalid `:60` value
/// the engine kept and printed (`localtime('00:00:60')` answered
/// `00:00:60`). The reference engine's second-of-minute range is 0 - 59
/// and its message names it; chrono's decode models a leap second, which
/// the text funnels now refuse — the time-of-day funnel by rejecting, the
/// wall-clock decodes by classifying into one rejection arm. The `:59`
/// controls keep parsing, and 61 stays the funnel's own
/// unparseable-text rejection.
#[test]
fn second_of_minute_60_is_rejected_in_every_literal_spelling() {
    for (kind, text) in [
        ("localtime", "00:00:60"),
        ("time", "00:00:60"),
        ("localtime", "235960"),
        ("time", "235960.000000000"),
        ("localdatetime", "2024-02-29T23:59:60"),
        ("datetime", "2024-02-29T23:59:60"),
        ("datetime", "2024-02-29T23:59:60.5Z"),
        ("datetime", "2024-02-29T23:59:60+01:00[Europe/Stockholm]"),
        // A far-year civil body classifies the same way, so the component
        // message reaches the surface unchanged — the body parse and the
        // funnels answer one unparseable-text spelling per kind, so no
        // re-wording stands between the classifier and the answer.
        ("localdatetime", "+999999999-12-31T23:59:60"),
        ("datetime", "+999999999-12-31T23:59:60+01:00"),
        // A week-date body reaches the fallback arm of the body parse,
        // not the chrono format ladder — the one leap-second channel
        // classifies it too.
        ("localdatetime", "2024-W09-7T23:59:60"),
        ("datetime", "2024-W09-7T23:59:60"),
    ] {
        let err = parse_iso(kind, text).unwrap_err();
        assert!(
            err.to_string()
                .contains("Invalid value for SecondOfMinute (valid values 0 - 59): 60"),
            "{kind}('{text}'): {err}"
        );
    }
    // 61 is not a modeled leap second: the funnel's own rejection, the
    // local kind's unparseable-text spelling.
    let err = parse_iso("localtime", "00:00:61").unwrap_err();
    assert!(
        err.to_string() == "type error: Text cannot be parsed to a LocalTime",
        "{err}"
    );
    // The in-range second-of-minute controls keep parsing on every kind.
    for (kind, text) in [
        ("localtime", "00:00:59"),
        ("time", "00:00:59"),
        ("localdatetime", "2024-02-29T23:59:59"),
        ("datetime", "2024-02-29T23:59:59.5Z"),
        ("localdatetime", "+999999999-12-31T23:59:59"),
    ] {
        assert!(parse_iso(kind, text).is_ok(), "{kind}('{text}') rejected");
    }
}

/// REL8-2609: a seconds fraction wider than nine digits — the nanosecond
/// resolution's decimal width, the documented maximum — is the reference
/// engine's per-type parse rejection, never a silently truncated
/// nanosecond value (`localdatetime('…T10:15:30.1234567891')` answered
/// `…T10:15:30.123456789`). Every time-bearing string kind answers it:
/// both datetime kinds in every zone spelling (offset, `Z`, bracket),
/// the far-year civil body and the week-date fallback body, both time
/// kinds in colon and compact spellings, the decimal comma, and the
/// trailing-zero tenth digit — the budget counts digits, not value.
/// The unit-level rendering is the clock kinds' own parse-fault class
/// (`Error::ty`); a literal's compile-time construction re-classes it
/// to the `SyntaxError` class the query level answers with — the same
/// split every unparseable temporal text carries.
#[test]
fn an_over_wide_seconds_fraction_is_rejected_per_kind() {
    for (kind, text, ty) in [
        (
            "localdatetime",
            "2024-02-29T10:15:30.1234567891",
            "LocalDateTime",
        ),
        ("datetime", "2024-02-29T10:15:30.1234567891", "DateTime"),
        ("datetime", "2024-02-29T10:15:30.1234567891Z", "DateTime"),
        (
            "datetime",
            "2024-02-29T10:15:30.1234567891+05:30",
            "DateTime",
        ),
        (
            "datetime",
            "2024-02-29T10:15:30.1234567891[Asia/Tokyo]",
            "DateTime",
        ),
        // The far-year civil body completes through its own arm, the
        // week-date body through the fallback arm of the body parse —
        // every decode that accepted the text answers the budget.
        (
            "localdatetime",
            "+999999999-12-31T10:15:30.1234567891",
            "LocalDateTime",
        ),
        ("datetime", "+275760-09-13T10:15:30.1234567891Z", "DateTime"),
        (
            "localdatetime",
            "2024-W09-7T10:15:30.1234567891",
            "LocalDateTime",
        ),
        (
            "localdatetime",
            "2024-02-29T10:15:30,1234567891",
            "LocalDateTime",
        ),
        ("time", "10:15:30.1234567891", "Time"),
        ("time", "10:15:30.1234567891-05:00", "Time"),
        ("time", "101530.1234567891", "Time"),
        ("time", "101530,1234567891", "Time"),
        ("localtime", "10:15:30.1234567891", "LocalTime"),
        ("localtime", "101530.1234567891", "LocalTime"),
        // The budget counts digits: a tenth digit rejects even when it
        // names no more value (a trailing zero).
        ("localtime", "10:15:30.1234567890", "LocalTime"),
        ("datetime", "2024-02-29T10:15:30.1234567890Z", "DateTime"),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap_err().to_string(),
            format!("type error: Text cannot be parsed to a {ty}"),
            "{kind}('{text}')"
        );
    }
}

/// REL8-2609: the nine-digit-or-fewer fractions keep parsing — the
/// budget's floor is the documented maximum, not a smaller one — and the
/// rejections the over-wide fraction must not disturb keep their own
/// texts: a leap second its component message, a malformed or
/// minute-fraction body its whole-literal one.
#[test]
fn nine_digit_and_shorter_fractions_parse_and_neighbor_rejections_keep_their_texts() {
    for (kind, text, expected) in [
        (
            "localdatetime",
            "2024-02-29T10:15:30.123456789",
            "2024-02-29T10:15:30.123456789",
        ),
        (
            "datetime",
            "2024-02-29T10:15:30.123456789Z",
            "2024-02-29T10:15:30.123456789Z",
        ),
        ("time", "10:15:30.123456789", "10:15:30.123456789Z"),
        ("localtime", "10:15:30.123456789", "10:15:30.123456789"),
        (
            "localdatetime",
            "2024-02-29T10:15:30,1234",
            "2024-02-29T10:15:30.1234",
        ),
        (
            "datetime",
            "2024-02-29T10:15:30.5[Europe/Stockholm]",
            "2024-02-29T10:15:30.5+01:00[Europe/Stockholm]",
        ),
        ("time", "101530.5", "10:15:30.5Z"),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap().iso_string(),
            expected,
            "{kind}('{text}')"
        );
    }
    // The leap second keeps its component message — the budget is owed
    // only by a decoded clock, and the decode classifies `:60` first.
    for (kind, text) in [
        ("localtime", "10:15:60.1234567891"),
        ("localdatetime", "2024-02-29T10:15:60.1234567891"),
        ("datetime", "2024-02-29T10:15:60.1234567891Z"),
    ] {
        let err = parse_iso(kind, text).unwrap_err();
        assert!(
            err.to_string()
                .contains("Invalid value for SecondOfMinute (valid values 0 - 59): 60"),
            "{kind}('{text}'): {err}"
        );
    }
    // A body the decode never accepted keeps the kind's own
    // unparseable-text rejection: an impossible calendar date, and a
    // fraction after the minute field — never decoded, so never
    // truncated.
    for (kind, text, fragment) in [
        (
            "localdatetime",
            "2024-02-99T10:15:30.1234567891",
            "Text cannot be parsed to a LocalDateTime",
        ),
        (
            "localdatetime",
            "2024-02-29T10:15.1234567891",
            "Text cannot be parsed to a LocalDateTime",
        ),
        (
            "time",
            "10:15.1234567891",
            "Text cannot be parsed to a Time",
        ),
    ] {
        let err = parse_iso(kind, text).unwrap_err();
        assert!(
            err.to_string().contains(fragment),
            "{kind}('{text}'): {err}"
        );
    }
}

/// A seven-digit compact run is `YYYYDDD`, the year and the day of the
/// year, never `YYYYMMD`: chrono's one-digit-tolerant `%m%d` read
/// `0001012` as January 2nd (live-verified 2026.11.0: Neo4j answers
/// 0001-01-12, `0990129` 0990-05-09). Only the eight-digit run is the
/// compact calendar; the G2 temporal-grammar differential found it.
#[test]
fn a_seven_digit_compact_run_is_the_ordinal_form_in_every_date_kind() {
    for (kind, text, expected) in [
        ("date", "0001012", "0001-01-12"),
        ("date", "0990129", "0990-05-09"),
        ("date", "2024060", "2024-02-29"),
        ("date", "2024366", "2024-12-31"),
        ("datetime", "0001012", "0001-01-12T00:00Z"),
        ("localdatetime", "0001012", "0001-01-12T00:00"),
        ("localdatetime", "0990129T2330", "0990-05-09T23:30"),
        ("datetime", "0990129T2330", "0990-05-09T23:30Z"),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap().iso_string(),
            expected,
            "{kind}({text})"
        );
    }
    // The eight-digit calendar and six-digit year-month stay.
    assert_eq!(
        parse_iso("date", "20240229").unwrap().iso_string(),
        "2024-02-29"
    );
    assert_eq!(
        parse_iso("date", "202402").unwrap().iso_string(),
        "2024-02-01"
    );
    // A short or long digit run that is no compact form declines.
    for text in [
        "2024367",
        "2024000",
        "2024001x",
        "20240",
        "2024-1-1x",
        "202402291",
    ] {
        assert!(parse_iso("date", text).is_err(), "date({text})");
    }
}

/// The quarter date forms with a day of the quarter — `YYYY-Qn`,
/// `YYYY-Qn-dd`, `YYYYQndd` — are Neo4j's (live-verified 2026.11.0, the
/// answers below); Relate read only `YYYYQn`. The G2 temporal-grammar
/// differential found it: every spelling with a dash or a day was
/// rejected.
#[test]
fn quarter_dates_take_a_dash_and_a_day_of_the_quarter() {
    for (text, expected) in [
        ("2024-Q1", "2024-01-01"),
        ("2024Q1", "2024-01-01"),
        ("2024-Q1-01", "2024-01-01"),
        ("2024-Q1-1", "2024-01-01"),
        ("2024-Q1-91", "2024-03-31"),
        ("2023-Q1-90", "2023-03-31"),
        ("2024-Q2-91", "2024-06-30"),
        ("2024-Q3-92", "2024-09-30"),
        ("2024-Q4-92", "2024-12-31"),
        ("2024Q101", "2024-01-01"),
        ("2024Q191", "2024-03-31"),
        ("2024Q145", "2024-02-14"),
        ("1970-Q2-45", "1970-05-15"),
        ("2024Q1-01", "2024-01-01"),
        ("+2024-Q1-01", "2024-01-01"),
        ("-2024-Q1-01", "-2024-01-01"),
        ("+10000-Q1-01", "+10000-01-01"),
    ] {
        assert_eq!(
            parse_iso("date", text).unwrap().iso_string(),
            expected,
            "date({text})"
        );
    }
    for (kind, text, expected) in [
        ("localdatetime", "1000Q145", "1000-02-14T00:00"),
        ("datetime", "0000Q445", "0000-11-14T00:00Z"),
        ("datetime", "+9999-Q1-45", "9999-02-14T00:00Z"),
        ("datetime", "+2024-Q1-01", "2024-01-01T00:00Z"),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap().iso_string(),
            expected,
            "{kind}({text})"
        );
    }
    for text in [
        "2024-Q1-92",
        "2023-Q1-91",
        "2024-Q2-92",
        "2024-Q3-93",
        "2024-Q1-00",
        "2024-Q5",
        "2024-Q0",
        "2024-q1-01",
        "2024-Q101",
        "2024-Q1-001",
        "2024-Q10",
        "10000-Q1-01",
        "999-Q1-01",
        "2024-Q1-",
        "2024-Q1-+1",
        "2024Q1-",
        "2024-Q1x",
    ] {
        assert!(parse_iso("date", text).is_err(), "date({text})");
    }
}
