//! The week and week-date spelling tests: the ISO week forms' year-width
//! rule — the four-digit unsigned year and the signed expanded spelling —
//! and tail grammar — a week of one or two digits, a day-of-week of
//! exactly one — per date-bearing kind (the literal-grammar tests'
//! week-forms home; the calendar spellings' tests live in
//! `tests_parse.rs`). The signed compact week-date spelling carries no
//! sign at all — the reference engine's split grammar, its own dedicated
//! test below. Both vocabularies are shared with the end-to-end layer
//! through `relate_test_support::temporal`'s two tables.

use super::*;
use relate_test_support::temporal::{
    week_form_rejection_text, WEEK_FORM_DATE_CONTROLS, WEEK_FORM_SIGNED_COMPACT_DATE_REJECTIONS,
};

/// The week and week-date spellings read the year under the same width
/// rule as the calendar ones: the reference engine's years 0000..=9999
/// carry exactly four digits (live-verified 2026.10.1 — `date('10000-W01')`
/// and `date('999-W01')` answer its unparseable text there, `0999-W01`
/// and the signed spellings `+10000-W01` and `-0001-W01` parse), where
/// this engine's week reader took the unsigned run at any width —
/// `date('10000-W01')` answered `+10000-01-03`, `date('999-W01')`
/// answered `0998-12-31` — and dropped a leading `-` with its split, so
/// every negative week year was unparseable. Every week spelling —
/// dashed and compact, week alone and week-date, on every date-bearing
/// kind — declines the unsigned year that is not four digits; the
/// four-digit years and the signed spellings on either sign — the ones
/// the reference engine also accepts — keep parsing, their date rows
/// read from the one table the end-to-end layer shares.
#[test]
fn an_unsigned_week_year_outside_four_digits_is_unparseable() {
    for (kind, text, rejection) in [
        (
            "date",
            "10000-W01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "10000-W01-1",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "10000W01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "10000W011",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "99999-W01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "999999999W01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "999-W01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "999W01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "99-W01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "localdatetime",
            "10000-W01T00:00",
            "type error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "localdatetime",
            "10000W011T00:00",
            "type error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "localdatetime",
            "999-W01T00:00",
            "type error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "datetime",
            "10000-W01T00:00Z",
            "type error: Text cannot be parsed to a DateTime",
        ),
        (
            "datetime",
            "10000W011T00:00[UTC]",
            "type error: Text cannot be parsed to a DateTime",
        ),
        (
            "datetime",
            "999-W01T00:00+01:00",
            "type error: Text cannot be parsed to a DateTime",
        ),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap_err().to_string(),
            rejection,
            "{kind}('{text}')"
        );
    }
    // The date-value controls: the one shared table (the same rows the
    // end-to-end layer derives its date controls from). The signed
    // compact week-date spellings the reference engine rejects carry
    // no control row — they are the dedicated signed-compact test's
    // rejection vocabulary, the second shared table.
    for (text, expected) in WEEK_FORM_DATE_CONTROLS {
        assert_eq!(
            parse_iso("date", text).unwrap().iso_string(),
            *expected,
            "date('{text}')"
        );
    }
    // The clock-bearing kinds stay unit-local: their `iso_string`
    // renderings trim the zero clock, where the end-to-end layer's
    // `toString` carries it.
    for (kind, text, expected) in [
        ("localdatetime", "+10000-W01T00:00", "+10000-01-03T00:00"),
        ("localdatetime", "-0001-W01T00:00", "-0001-01-04T00:00"),
        ("datetime", "+10000-W01T00:00Z", "+10000-01-03T00:00Z"),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap().iso_string(),
            expected,
            "{kind}('{text}')"
        );
    }
}

/// The week tail's one grammar (live-verified 2026.10.1 — every row the
/// reference engine's own answer): a week of one or two digits —
/// `2026W1` parses as week 1 — plus an optional day-of-week of exactly
/// one digit, the day absent meaning Monday. A three-digit
/// week on the dashed form, a two-digit or unparsable day, a dangling
/// separator and a third field are unparseable there, where this
/// engine's reader misread the undashed three-digit tail as a
/// two-digit week — `date('2026-W011')` answered week 11, and a signed
/// compact week-date read the same way (`date('-999W011')` answered
/// week 11) because the sign doubled as the dashed-separator marker —
/// and silently substituted Monday for every malformed day. The day
/// digit's own range (`0`, `8`, `9`) is the reference engine's value
/// rejection, not an unparseable text (`tests_parse.rs` pins it). A
/// signed week field (`2026W+1`, which `u32`'s own parse would admit)
/// is unparseable on both engines.
#[test]
fn the_week_tail_is_one_week_and_at_most_one_day_digit() {
    for (kind, text, rejection) in [
        (
            "date",
            "2026-W011",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "2026-W001",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "2026-W01-01",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "2026W0101",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "2026-W01-",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "2026-W01-x",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "2026-W01-1-2",
            "type error: Text cannot be parsed to a Date",
        ),
        // The signed week field: `u32`'s own from_str admits a leading
        // `+`, where the reference engine's grammar reads digit runs
        // only (live 22N36/22007 on both rows).
        (
            "date",
            "2026W+1",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "date",
            "2026W+12",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "localdatetime",
            "2026-W011T00:00",
            "type error: Text cannot be parsed to a LocalDateTime",
        ),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap_err().to_string(),
            rejection,
            "{kind}('{text}')"
        );
    }
    // The controls, each the reference engine's own answer: the
    // one-digit week on both spellings and alone or with its day, the
    // two-digit week, and the day range's upper edge.
    for (text, expected) in [
        ("2026W1", "2025-12-29"),
        ("2026W2", "2026-01-05"),
        ("2026W12", "2026-03-16"),
        ("2026-W1", "2025-12-29"),
        ("2026-W1-1", "2025-12-29"),
        ("2026-W1-7", "2026-01-04"),
        ("2026-W53-7", "2027-01-03"),
    ] {
        assert_eq!(
            parse_iso("date", text).unwrap().iso_string(),
            expected,
            "date('{text}')"
        );
    }
}

/// The compact week-date spelling (a day digit present) carries no
/// sign: the reference engine rejects the sign on that spelling
/// entirely (live-verified 2026.10.1 and 2026.10.2 — `+2026W011`,
/// `+2015W011`, the far `+10000W011` and the negative `-0001W011`
/// all answer its unparseable text there), where its two sibling
/// spellings keep the sign — the dashed form and the compact
/// week-alone one, ISO 8601's expanded year (`+0999W01`,
/// `-0001W01` parsing there). Every rejection row answers the kind's
/// own unparseable-text rejection, the vocabulary the one shared
/// rejection table carries (the same rows the end-to-end layer reads,
/// each layer wording its own class); the controls — the sibling
/// spellings' sign readings and the unsigned forms — come from the
/// shared date-value table beside it, plus the clock-bearing
/// renderings that stay unit-local. Pre-fix, every divergence row
/// parsed: the compact row read the sign through the same admission
/// the dashed spelling's year uses, and the flexible ladder's
/// `+`-stripped twin re-read the `+` spellings as their unsigned
/// selves.
#[test]
fn a_signed_compact_week_date_spelling_is_unparseable() {
    for (kind, text) in WEEK_FORM_SIGNED_COMPACT_DATE_REJECTIONS {
        // The one derivation of the rejection sentence, the same
        // helper the end-to-end layer reads — the unit layer adds only
        // its own `type error:` class prefix.
        let rejection = format!("type error: {}", week_form_rejection_text(kind));
        assert_eq!(
            parse_iso(kind, text).unwrap_err().to_string(),
            rejection,
            "{kind}('{text}')"
        );
    }
    for (text, expected) in WEEK_FORM_DATE_CONTROLS {
        assert_eq!(
            parse_iso("date", text).unwrap().iso_string(),
            *expected,
            "date('{text}')"
        );
    }
    // The clock-bearing controls: the sibling spellings keep the sign
    // through the datetime bodies too — the week-alone one and the
    // dashed one — where the with-day bodies above reject it.
    for (kind, text, expected) in [
        ("localdatetime", "+0999W01T12:00", "0998-12-31T12:00"),
        ("localdatetime", "-0001W01T12:00", "-0001-01-04T12:00"),
        ("localdatetime", "+999-W01-1T12:00", "0998-12-31T12:00"),
        ("datetime", "+2024-W01-1T12:00Z", "2024-01-01T12:00Z"),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap().iso_string(),
            expected,
            "{kind}('{text}')"
        );
    }
}

/// The week-date forms' day of week is 1..=7: a day outside it on a valid
/// week is the map constructors' `DayOfWeek` rejection, on the text
/// family's parse-fault class (a literal re-classes to `SyntaxError` at
/// compile time), in every spelling and kind, where the weekday
/// selector used to wrap it (`2026W010` read as Sunday).
#[test]
fn a_week_date_day_of_week_outside_one_to_seven_is_rejected() {
    for (kind, text, day) in [
        ("date", "2026W010", "0"),
        ("date", "2026W018", "8"),
        ("date", "2026W019", "9"),
        ("date", "2026-W01-0", "0"),
        ("date", "2026-W01-8", "8"),
        ("date", "2026-W01-9", "9"),
        ("date", "2026-W1-0", "0"),
        ("date", "2026-W1-8", "8"),
        ("localdatetime", "2026W010T10:00", "0"),
        ("localdatetime", "2026-W01-8T10:00", "8"),
        ("datetime", "2026W010T10:00Z", "0"),
        ("datetime", "2026-W01-0T10:00+01:00", "0"),
        ("datetime", "2026-W01-8T10:00[Europe/Stockholm]", "8"),
    ] {
        let err = parse_iso(kind, text).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("type error: Invalid value for DayOfWeek (valid values 1 - 7): {day}"),
            "{kind}('{text}')"
        );
    }
}

/// The week is read before the day, as the reference engine reads it: an
/// invalid week declines to the kind's unparseable text whatever the
/// day, never the day's range rejection.
#[test]
fn a_week_date_reads_the_week_before_the_day() {
    for text in ["2026W540", "2026-W54-8", "2025W530"] {
        let err = parse_iso("date", text).unwrap_err();
        assert!(
            err.to_string().contains("Text cannot be parsed to a Date"),
            "date('{text}'): {err}"
        );
    }
}
