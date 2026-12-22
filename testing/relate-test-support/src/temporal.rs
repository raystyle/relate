//! Shared temporal fixtures: the DST fall-back overlap pair every
//! distinct/equality test pins (TCK TemporalCompare; ADR-0446), as a
//! [`Value`] constructor for in-engine tests and as Cypher literals for
//! end-to-end ones, and the shared case tables both test layers derive
//! their rows from (the week-form controls, the designator-edge
//! and field-interior rejections) so the vocabularies cannot drift between the crates.

use relate_core::{Temporal, Value};

/// The Cypher literal of the first half of the overlap (`+02:00`).
pub const DST_OVERLAP_FIRST: &str = "datetime('2025-10-26T02:30:00+02:00[Europe/Stockholm]')";

/// The Cypher literal of the second half of the overlap (`+01:00`).
pub const DST_OVERLAP_SECOND: &str = "datetime('2025-10-26T02:30:00+01:00[Europe/Stockholm]')";

/// The week-form spellings' date-value control rows (the year-width
/// rule's live-verified answers, 2026.10.1): the week literal's date
/// part and the date it names. One table both test layers derive
/// their date rows from — the parse-level unit layer
/// (`parse_iso`'s `iso_string`, identical to the rendered date) and
/// the end-to-end layer (`toString(date(…))`) — so the case
/// vocabulary cannot drift between the crates; the clock-bearing
/// kinds stay layer-local, their renderings differing by layer. The
/// signed rows are the reference engine's own split grammar: the
/// dashed spelling and the compact week-alone one keep the expanded
/// and the negative year, where the compact week-date spelling (a day
/// digit present) rejects the sign — its rejection vocabulary is
/// [`WEEK_FORM_SIGNED_COMPACT_DATE_REJECTIONS`] beside this table.
pub const WEEK_FORM_DATE_CONTROLS: &[(&str, &str)] = &[
    // The four-digit years, every week spelling.
    ("2026-W01", "2025-12-29"),
    ("2026-W01-1", "2025-12-29"),
    ("2026W01", "2025-12-29"),
    ("2026W011", "2025-12-29"),
    ("0999-W01", "0998-12-31"),
    // The signed spellings the reference engine accepts — the dashed
    // form on either sign, and the compact week-alone form: the
    // expanded year, the negative year, the in-range spelling, and
    // the padded/short pair on both signs.
    ("+2024-W01-1", "2024-01-01"),
    ("+999-W01-1", "0998-12-31"),
    ("+10000-W01", "+10000-01-03"),
    ("+0999-W01", "0998-12-31"),
    ("+999-W01", "0998-12-31"),
    ("+2022W01", "2022-01-03"),
    ("+0999W01", "0998-12-31"),
    ("+999W01", "0998-12-31"),
    ("+10000W01", "+10000-01-03"),
    ("-0001-W01", "-0001-01-04"),
    ("-999-W01", "-1000-12-29"),
    ("-0001W01", "-0001-01-04"),
    ("-999W01", "-1000-12-29"),
    ("-0999W01", "-1000-12-29"),
];

/// The designator- and zone-cut-edge rejection rows: the constructor
/// kind and the temporal literal spelling — whitespace against the
/// date-time designator (either side, either case, both datetime
/// kinds) or against the offset/bracket cut, the reference engine's
/// answers (2026.10.1). One table both test layers derive their rows
/// from — the parse-level unit layer (`type error:` class) and the
/// end-to-end layer (`syntax error:` class) — so the case vocabulary
/// cannot drift between the crates; the acceptance controls stay
/// layer-local, their renderings differing by layer.
pub const DESIGNATOR_EDGE_REJECTIONS: &[(&str, &str)] = &[
    // The designator's sides, either case, both datetime kinds.
    ("localdatetime", "2024-02-29 T10:15"),
    ("localdatetime", "2024-02-29T 10:15"),
    ("localdatetime", "2024-W09 T12:00"),
    ("datetime", "2024-02-29 T10:15Z"),
    ("datetime", "2024-02-29T 10:15Z"),
    ("datetime", "2024-02-29t 10:15z"),
    ("datetime", "2024-02-29\tT10:15Z"),
    // The zone cut's sides: a date-only body's end …
    ("datetime", "2024-02-29 Z"),
    ("datetime", "2024-02-29 +01:00"),
    ("datetime", "2024-02-29 [Europe/Stockholm]"),
    // … and the time part's end, already the time ladder's own
    // too-long rejection before the rule.
    ("datetime", "2024-02-29T10:15 Z"),
    ("datetime", "2024-02-29T10:15 +01:00"),
    ("datetime", "2024-02-29T10:15 [Europe/Stockholm]"),
];

/// The field-interior rejection rows: the constructor kind and the
/// temporal literal spelling — whitespace after a `-`/`:` field
/// separator, after a time kind's leading `T` (either case, any glyph),
/// inside an offset or a fraction, across every string-taking temporal
/// kind and the week/ordinal/compact forms — the reference engine's
/// cannot-parse answers (2026.10.2). Shared by both test layers like
/// [`DESIGNATOR_EDGE_REJECTIONS`].
pub const FIELD_INTERIOR_REJECTIONS: &[(&str, &str)] = &[
    // After a time kind's leading designator.
    ("time", "T 12:00"),
    ("localtime", "T 12:00"),
    ("time", "T\t12:00"),
    ("time", "t 12:00"),
    ("time", "T 12:00Z"),
    ("time", "T 12:00:30"),
    ("time", "T\u{a0}12:00"),
    // After a time field separator, offset and fraction included.
    ("time", "12: 00"),
    ("time", "T12: 00"),
    ("time", "12:00: 30"),
    ("localtime", "12: 00"),
    ("localtime", "12:\u{a0}00"),
    ("localtime", "12:\u{2009}00"),
    ("time", "12:00:30. 5"),
    ("time", "12:00+02: 00"),
    ("time", "12:00+ 02:00"),
    ("time", "12:00+02:0 0"),
    // After a date field separator, calendar, week, ordinal and quarter
    // spellings.
    ("date", "2024- 02-29"),
    ("date", "2024-02- 29"),
    ("date", "2024- 2-29"),
    ("date", "2024-W 09-1"),
    ("date", "2024-W09- 1"),
    ("date", "2024- 060"),
    ("date", "2024-Q1- 1"),
    ("date", "2024- 02"),
    // The date-time kinds, on either side of the designator's fields.
    ("localdatetime", "2024-02-29T12: 00"),
    ("localdatetime", "2024-02-29T12:00: 30"),
    ("localdatetime", "2024-02- 29T12:00"),
    ("localdatetime", "2024-W 09-1T12:00"),
    ("datetime", "2024-02-29T12:00: 30"),
    ("datetime", "2024-02-29T12:00+02: 00"),
    ("datetime", "2024-02-29T12:00+ 02:00"),
    ("datetime", "2024-02-29T12:00:30.5+0 2:00"),
    ("datetime", "2024-02- 29T12:00Z"),
];

/// The compact week-date spellings (a day digit present) carrying a
/// signed year, with the kind whose literal answers the rejection —
/// the reference engine rejects the sign on that spelling entirely
/// (live-verified 2026.10.1 and 2026.10.2: `+2026W011`, `+2015W011`,
/// the far `+10000W011` and the negative `-0001W011` all answer its
/// unparseable text there), where the dashed and week-alone
/// spellings the control table carries keep it. One table both test
/// layers derive their rejection rows from, each wording the class
/// its own surface answers: the parse-level unit layer its
/// `type error:` text, the query boundary's folded literal its
/// `syntax error:` one.
pub const WEEK_FORM_SIGNED_COMPACT_DATE_REJECTIONS: &[(&str, &str)] = &[
    ("date", "+2026W011"),
    ("date", "+2015W011"),
    ("date", "-0001W011"),
    ("date", "+10000W011"),
    ("date", "+0999W011"),
    ("date", "-999W011"),
    ("localdatetime", "+2026W011T12:00"),
    ("localdatetime", "-0001W011T12:00"),
    ("datetime", "+2026W011T12:00Z"),
    ("datetime", "-0001W011T12:00+01:00"),
    ("datetime", "+10000W011T12:00[UTC]"),
];

/// The unparseable-text message a rejection-table row
/// ([`WEEK_FORM_SIGNED_COMPACT_DATE_REJECTIONS`], [`DESIGNATOR_EDGE_REJECTIONS`],
/// [`FIELD_INTERIOR_REJECTIONS`]) answers with, in
/// the engine's own wording — the one sentence builder itself
/// (`TemporalKind::text_cannot_be_parsed_to`, reached through the
/// constructor vocabulary's own classifier, the same one `parse_iso`
/// reads), so the layers reading the table (the unit layer inside the
/// engine, the end-to-end one here) cannot drift from the engine's
/// own message.
pub fn week_form_rejection_text(kind: &str) -> String {
    relate_core::temporal::constructor_kind(kind)
        .expect("the table's kind spellings are canonical")
        .text_cannot_be_parsed_to()
}

/// One half of the Europe/Stockholm DST fall-back overlap at 2025-10-26
/// 02:30 local: `=` holds between the halves (equal wall clock and zone),
/// yet their UTC instants differ, so they are two grouping keys.
pub fn dst_overlap_half(second: bool) -> Value {
    let local = chrono::NaiveDate::from_ymd_opt(2025, 10, 26)
        .and_then(|d| d.and_hms_opt(2, 30, 0))
        .expect("a valid wall clock");
    let offset = if second { 3600 } else { 7200 };
    Value::temporal(Temporal::DateTime {
        utc: local - chrono::Duration::seconds(i64::from(offset)),
        offset,
        zone: Some("Europe/Stockholm".to_string()),
    })
}

/// The expanded-year spellings' date-value rows (the widened grammar's
/// live-verified answers, 2026.10.2, 2026-12-05): the date literal's
/// spelling and the date it names. One table both test layers derive
/// their date rows from — the parse-level unit layer (`parse_iso`'s
/// `iso_string`, identical to the rendered date) and the end-to-end
/// layer (`toString(date(…))`) — so the case vocabulary cannot drift
/// between the crates; the clock-bearing kinds stay layer-local, their
/// renderings differing by layer. Every spelling's year slot reads
/// ISO 8601's expanded year through the one admission — a sign plus
/// one to nine digits, an unsigned year exactly four — the quarter,
/// year-month and dashed ordinal slots at any width, the year-alone
/// row the signed digit run no other row claims (the compact spellings
/// take no sign: `+202401` and `+2016366` are the year-alone years
/// 202401 and 2016366, never the compact year-month 2024-01 and the
/// ordinal day 2016-12-31), a year past chrono's range answering
/// through the civil fields.
pub const EXPANDED_YEAR_DATE_VALUES: &[(&str, &str)] = &[
    // The year-month slot at the admission's every width, both signs.
    ("+10000-01", "+10000-01-01"),
    ("-0123-01", "-0123-01-01"),
    ("+1-01", "0001-01-01"),
    ("-1-01", "-0001-01-01"),
    ("+12-01", "0012-01-01"),
    ("+12345-01", "+12345-01-01"),
    ("+123456789-01", "+123456789-01-01"),
    ("-12345-01", "-12345-01-01"),
    ("-123456789-01", "-123456789-01-01"),
    ("-0001-01", "-0001-01-01"),
    ("+0001-01", "0001-01-01"),
    ("+999999999-01", "+999999999-01-01"),
    ("-999999999-01", "-999999999-01-01"),
    // The dashed ordinal slot at every width, the far civil leap
    // years included.
    ("+10000-366", "+10000-12-31"),
    ("-216-366", "-0216-12-31"),
    ("+12-366", "0012-12-31"),
    ("-12-366", "-0012-12-31"),
    ("+123456-366", "+123456-12-31"),
    ("+0010000-366", "+10000-12-31"),
    ("+300000-366", "+300000-12-31"),
    ("-300000-366", "-300000-12-31"),
    ("+999999996-366", "+999999996-12-31"),
    ("-999999996-366", "-999999996-12-31"),
    ("+2016-366", "2016-12-31"),
    // The quarter slot, either sign at any width.
    ("+123Q2", "0123-04-01"),
    ("-123Q2", "-0123-04-01"),
    ("-2024Q1", "-2024-01-01"),
    ("+10000Q1", "+10000-01-01"),
    ("-10000Q4", "-10000-10-01"),
    ("+999999999Q1", "+999999999-01-01"),
    ("-999999999Q4", "-999999999-10-01"),
    // The year-alone row: the signed digit runs no other row claims.
    ("+123", "0123-01-01"),
    ("-123", "-0123-01-01"),
    ("+0999", "0999-01-01"),
    ("-0999", "-0999-01-01"),
    ("+0001", "0001-01-01"),
    ("-0001", "-0001-01-01"),
    ("+000000999", "0999-01-01"),
    ("+10000", "+10000-01-01"),
    ("-10000", "-10000-01-01"),
    ("+1234567", "+1234567-01-01"),
    ("+999999999", "+999999999-01-01"),
    // The compact spellings take no sign: the year-alone reads.
    ("+202401", "+202401-01-01"),
    ("-202401", "-202401-01-01"),
    ("+20240", "+20240-01-01"),
    ("+202436", "+202436-01-01"),
    ("+20240101", "+20240101-01-01"),
    ("-20240101", "-20240101-01-01"),
    ("+2016366", "+2016366-01-01"),
    ("-2016366", "-2016366-01-01"),
    ("+10000366", "+10000366-01-01"),
    ("+1366", "1366-01-01"),
    ("+9999366", "+9999366-01-01"),
    // The unsigned compact controls: their own reads.
    ("202401", "2024-01-01"),
    ("20240101", "2024-01-01"),
    ("2024366", "2024-12-31"),
    ("1366", "1366-01-01"),
    // The ordinal row's three-digit day slot, where a wider month
    // slot never has one.
    ("2024-001", "2024-01-01"),
    ("2024-012", "2024-01-12"),
    ("-0123-001", "-0123-01-01"),
    ("+10000-001", "+10000-01-01"),
    ("+10000-013", "+10000-01-13"),
    // The dashed far negative years render at their own width, never
    // padded (live: `date('-300000-01-01')` answers -300000-01-01 and
    // `date('-99999-01-01')` -99999-01-01 there).
    ("-300000-01-01", "-300000-01-01"),
    ("-99999-01-01", "-99999-01-01"),
];

/// The expanded-year spellings' date rejections: every width and slot
/// rule the widened grammar declines (live-verified 2026.10.2 — the
/// reference engine's 22N36/22007 invalid-date-format family on every
/// row but the day-of-year and month-value ones, which answer its
/// 22N11/22000 invalid-argument class there, a class divergence both
/// engines reject in and this table does not separate). One table both
/// test layers derive their rejection rows from, each wording the
/// class its own surface answers: the parse-level unit layer its
/// `type error:` text, the query boundary's folded literal its
/// `syntax error:` one.
pub const EXPANDED_YEAR_DATE_REJECTIONS: &[&str] = &[
    // The admission's ten-digit bound.
    "+1234567890-01",
    "+1234567890",
    "-1234567890",
    "+1234567890Q1",
    // The unsigned year keeps its four digits.
    "12345-01",
    "12345-366",
    "10000",
    // The month slot is its two digits, the day slot its three.
    "2024-1",
    "2024-0001",
    "2024-36",
    "2024-0366",
    "+10000-36",
    // The day's own value and the month's — the reference engine's
    // invalid-argument class there, this engine's unparseable text:
    // both reject, the class the recorded divergence.
    "+999999999-366",
    "+1234-366",
    "+999999996-367",
    "2024-13",
    "2024-99",
    "2024-00",
    "2024-000",
    "2024-367",
    "+10000-13",
    "+10000-000",
    // The quarter's own slots.
    "2024q1",
    "2024Q12",
    "2024Q",
    "999Q1",
    // The compact spellings' widths.
    "1234366",
    "9999366",
    "202436",
    "20243666",
    "+999999999366",
    "+1234567366",
];
