//! The year-field width rule's tests: the one rule
//! (`admissible_year` in `parse.rs`) that admits the dashed calendar's
//! year field — unsigned is exactly four digits, signed is ISO 8601's
//! expanded spelling at one to nine digits — probed from every side:
//! the unsigned run past 9999, the signed run past nine digits, and
//! the short unsigned run under four. The literal grammar's other
//! tests live in `tests_parse.rs`.

use super::*;
/// An unsigned year is at most four digits: a year past 9999 is ISO
/// 8601's expanded form, which carries its sign. `date('10000-01-01')`
/// answered `+10000-01-01` (the civil walk read any digit run as the
/// year), where the reference engine rejects the text; the far-year
/// datetime bodies share the walk, so an unsigned far year there is the
/// same rejection — where a five-digit one already was (chrono's `%Y` row
/// caps an unsigned year at four digits and the civil walk claims only
/// years outside chrono's range) and a nine-digit one was not.
#[test]
fn an_unsigned_year_past_four_digits_is_unparseable() {
    for (kind, text, rejection) in [
        (
            "date",
            "10000-01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "99999-12-31",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "010000-01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "999999999-01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "localdatetime",
            "10000-01-01T00:00:00",
            "type error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "localdatetime",
            "999999999-01-01T00:00:00",
            "type error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "datetime",
            "10000-01-01T00:00:00Z",
            "type error: Text cannot be parsed to a DateTime",
        ),
        (
            "datetime",
            "999999999-01-01T00:00:00Z",
            "type error: Text cannot be parsed to a DateTime",
        ),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap_err().to_string(),
            rejection,
            "{kind}('{text}')"
        );
    }
    // The signed expanded form keeps parsing on either side of chrono's
    // range, and the four-digit years keep their readings.
    for (kind, text, expected) in [
        ("date", "+10000-01-01", "+10000-01-01"),
        ("date", "-10000-01-01", "-10000-01-01"),
        ("date", "+999999999-01-01", "+999999999-01-01"),
        ("date", "9999-12-31", "9999-12-31"),
        ("date", "0001-01-01", "0001-01-01"),
        ("date", "+2024-01-01", "2024-01-01"),
        ("localdatetime", "+10000-01-01T00:00", "+10000-01-01T00:00"),
        (
            "localdatetime",
            "+999999999-01-01T00:00",
            "+999999999-01-01T00:00",
        ),
        (
            "datetime",
            "+999999999-01-01T00:00Z",
            "+999999999-01-01T00:00Z",
        ),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap().iso_string(),
            expected,
            "{kind}('{text}')"
        );
    }
}
/// A signed year is at most nine digits: the reference engine's
/// year-field bound (live-verified 2026.10.1 — `date('+999999999-01-01')`
/// parses there, `date('+1000000000-01-01')` answers 22007), and a width
/// rule, not a value rule: the zero-padded `+0999999999-01-01` (ten
/// digits, value in range) rejects beside the value-overflow
/// `+2147483647-01-01`, where this engine's civil walk read any `i64`
/// year the digits named. The cap holds the civil body inside ±999999999
/// — the range its far-year story was probed inside — on both signs, and
/// the datetime kinds share the dashed reader, so their bodies answer
/// with their own kind's text.
#[test]
fn a_signed_year_past_nine_digits_is_unparseable() {
    for (kind, text, rejection) in [
        (
            "date",
            "+1000000000-01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "+2000000000-01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "+2147483647-01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "+10000000000-01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "+0999999999-01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "-1000000000-01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "-0999999999-01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "localdatetime",
            "+1000000000-01-01T00:00:00",
            "type error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "datetime",
            "+1000000000-01-01T00:00:00Z",
            "type error: Text cannot be parsed to a DateTime",
        ),
        (
            "datetime",
            "+1000000000-01-01T00:00:00+01:00",
            "type error: Text cannot be parsed to a DateTime",
        ),
        (
            "datetime",
            "+1000000000-01-01T00:00:00[Europe/Stockholm]",
            "type error: Text cannot be parsed to a DateTime",
        ),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap_err().to_string(),
            rejection,
            "{kind}('{text}')"
        );
    }
    // The nine-digit years keep parsing on both signs — the civil
    // body's whole range — and a padded spelling inside the cap reads
    // its value, not its width.
    for (kind, text, expected) in [
        ("date", "+999999999-01-01", "+999999999-01-01"),
        ("date", "-999999999-01-01", "-999999999-01-01"),
        ("date", "+0010000-01-01", "+10000-01-01"),
        ("date", "+10000-01-01", "+10000-01-01"),
        ("date", "+999-01-01", "0999-01-01"),
        ("date", "9999-12-31", "9999-12-31"),
        (
            "localdatetime",
            "+999999999-01-01T00:00",
            "+999999999-01-01T00:00",
        ),
        (
            "datetime",
            "+999999999-01-01T00:00Z",
            "+999999999-01-01T00:00Z",
        ),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap().iso_string(),
            expected,
            "{kind}('{text}')"
        );
    }
}
/// An unsigned year is exactly four digits: the reference engine's
/// years 0000..=9999 carry four (live-verified 2026.10.1 — its manual's
/// year rule), so `999-01-01` answers 22007 there, where both this
/// engine's year-reading sites — the civil walk and the dashed
/// calendar row — read the short run as year 999. The year-alone and
/// year-month spellings already declined the short year; the datetime
/// bodies share the dashed row, so they answer with their own kind's
/// text. The signed short year — ISO 8601's expanded spelling, either
/// sign, one to nine digits — the zero-padded four-digit years, and the
/// one-digit month and day spellings the reference engine also accepts
/// keep parsing.
#[test]
fn an_unsigned_year_under_four_digits_is_unparseable() {
    for (kind, text, rejection) in [
        (
            "date",
            "999-01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "099-01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "9-01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "999-1-1",
            "type error: Text cannot be parsed to a Date",
        ),
        ("date", "999", "type error: Text cannot be parsed to a Date"),
        (
            "date",
            "999-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "999-001",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "localdatetime",
            "999-01-01T00:00:00",
            "type error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "localdatetime",
            "999-01-01T00:00",
            "type error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "datetime",
            "999-01-01T00:00:00Z",
            "type error: Text cannot be parsed to a DateTime",
        ),
        (
            "datetime",
            "999-01-01T00:00:00+01:00",
            "type error: Text cannot be parsed to a DateTime",
        ),
        (
            "datetime",
            "999-01-01T00:00:00[Europe/Berlin]",
            "type error: Text cannot be parsed to a DateTime",
        ),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap_err().to_string(),
            rejection,
            "{kind}('{text}')"
        );
    }
    // The controls: the signed short year on either sign and at one to
    // four digits, the zero-padded four-digit years at the range's
    // edges, and the one-digit month and day spelling.
    for (kind, text, expected) in [
        ("date", "+999-01-01", "0999-01-01"),
        ("date", "-999-01-01", "-0999-01-01"),
        ("date", "+99-01-01", "0099-01-01"),
        ("date", "+9-01-01", "0009-01-01"),
        ("date", "+0999-01-01", "0999-01-01"),
        ("date", "0999-01-01", "0999-01-01"),
        ("date", "0099-01-01", "0099-01-01"),
        ("date", "0000-01-01", "0000-01-01"),
        ("date", "9999-12-31", "9999-12-31"),
        ("date", "2024-1-1", "2024-01-01"),
        ("localdatetime", "+999-01-01T00:00", "0999-01-01T00:00"),
        ("localdatetime", "-999-01-01T00:00", "-0999-01-01T00:00"),
        ("datetime", "+999-01-01T00:00Z", "0999-01-01T00:00Z"),
        (
            "datetime",
            "+999-01-01T00:00:00+01:00",
            "0999-01-01T00:00+01:00",
        ),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap().iso_string(),
            expected,
            "{kind}('{text}')"
        );
    }
}

/// The week-date form reads its year through the same admission — the
/// one rule at every year-reading site (live-verified 2026.10.1: the
/// reference engine accepts the signed spellings `+2024-W01-1` and the
/// short `+999-W01-1` — the latter to 0998-12-31, week one of an ISO
/// year that begins the previous December — and rejects the ten-digit
/// `+0000002024-W01-1` and the unsigned short `999-W01`), where this
/// engine's week row read the year with a bare `i32` parse and accepted
/// every width.
#[test]
fn the_week_date_year_reads_the_same_admission() {
    for text in [
        "+0000002024-W01-1",
        "-0000002024-W01-1",
        "+1000000000-W01-1",
        "999-W01",
    ] {
        assert!(
            parse_iso("date", text).is_err(),
            "date('{text}') must be unparseable"
        );
    }
    for (text, expected) in [
        ("2024-W01-1", "2024-01-01"),
        ("+2024-W01-1", "2024-01-01"),
        // Week one of ISO year 999 begins in December 998 — the signed
        // short year is the expanded spelling, and its week arithmetic
        // crosses the year line.
        ("+999-W01-1", "0998-12-31"),
        ("2015W011", "2014-12-29"),
    ] {
        assert_eq!(
            parse_iso("date", text).unwrap().iso_string(),
            expected,
            "date('{text}')"
        );
    }
}

/// The stored-decode seam replays what a write seam already accepted:
/// the width cap is the literal's gate, not the stored model's bound —
/// the civil fields are `i64`, and an older engine parsed and
/// WAL-persisted years the cap now declines (the decode entry's own
/// documented contract, the zone-tail rule's twin). Every width class
/// replays: the signed year past nine digits, and the unsigned years
/// past and under four digits the earlier year rules capped — while
/// the sign-and-digits grammar still applies on decode, and the
/// literal seam keeps declining every one of them.
#[test]
fn the_stored_decode_replays_years_the_literal_declines() {
    for (kind, text, expected) in [
        ("date", "+1000000000-01-01", "+1000000000-01-01"),
        ("date", "-1000000000-01-01", "-1000000000-01-01"),
        // The pre-#1252 unsigned spelling, five digits.
        ("date", "10000-01-01", "+10000-01-01"),
        // The pre-#1266 unsigned spelling, three digits.
        ("date", "999-01-01", "0999-01-01"),
        (
            "localdatetime",
            "+1000000000-01-01T00:00",
            "+1000000000-01-01T00:00",
        ),
        (
            "datetime",
            "+1000000000-01-01T00:00Z",
            "+1000000000-01-01T00:00Z",
        ),
    ] {
        let kind = TemporalKind::from_name(kind).expect("the test's kind spellings are canonical");
        assert_eq!(
            parse_stored_iso(kind, text).unwrap().iso_string(),
            expected,
            "stored {kind:?}('{text}')"
        );
        assert!(
            parse_iso(kind.name(), text).is_err(),
            "the literal seam keeps declining {kind:?}('{text}')"
        );
    }
    // The sign-and-digits grammar is the decode's too: a second sign or
    // a non-digit year is not a stored value any engine wrote.
    for text in ["++2024-01-01", "+abc-01-01"] {
        let kind = TemporalKind::from_name("date").unwrap();
        assert!(
            parse_stored_iso(kind, text).is_err(),
            "stored decode must decline '{text}'"
        );
    }
}

/// A year outside 0000..=9999 needs its sign, and a zoned datetime must
/// keep it through the local-part parse (a five-digit year is still
/// inside chrono's range).
#[test]
fn a_zoned_datetime_keeps_its_signed_expanded_year() {
    assert_eq!(
        parse_iso("datetime", "+10000-01-01T00:00Z")
            .unwrap()
            .iso_string(),
        "+10000-01-01T00:00Z"
    );
}
