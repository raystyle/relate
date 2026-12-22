//! The temporal truncation unit vocabulary: the five truncate builtins
//! accept exactly the reference engine's fourteen unit names, spelled
//! case-sensitively, and reject every other name — `nanosecond` included —
//! with the reference engine's execution failure (`50N00`, `Unsupported
//! unit: <name>`), ahead of the per-kind granularity check. A unit the
//! builtin's kind cannot truncate to is refused with the reference
//! engine's per-condition rejections: the too-small family (`22G05`,
//! `Unit too small for truncation: <Unit>`, `Cannot truncate <value> to
//! date time with a time based unit.`) and the too-large one (`22000`,
//! `Unit is too large to be used for truncation`). Every expectation is
//! the live Neo4j answer (Enterprise 2026.10.2 over Bolt, probed
//! 2026-12-03, every unit on every builtin, with a value argument and in
//! the one-argument form; the granularity rejections re-probed on
//! Enterprise 2026.10.1, 2026-12-04).

use crate::common;

use common::fixtures::connection;
use common::rows::{refused_literal, text};

/// What a builtin's value carries, and so which units it takes and how its
/// truncation renders.
#[derive(Clone, Copy)]
enum Shape {
    /// A date: date-granularity units and `day`, rendered as the date.
    Date,
    /// A date and a clock: every unit, rendered `<date>T<clock><suffix>`.
    DateTime(&'static str),
    /// A clock: time-granularity units and `day`, rendered
    /// `<clock><suffix>`.
    Time(&'static str),
}

/// Each builtin, a nanosecond-precise argument for it, and its shape.
const BUILTINS: [(&str, &str, Shape); 5] = [
    ("date", "date('2017-11-11')", Shape::Date),
    (
        "localdatetime",
        "localdatetime('2017-11-11T12:31:14.645876123')",
        Shape::DateTime(""),
    ),
    (
        "datetime",
        "datetime('2017-11-11T12:31:14.645876123+01:00')",
        Shape::DateTime("+01:00"),
    ),
    (
        "localtime",
        "localtime('12:31:14.645876123')",
        Shape::Time(""),
    ),
    (
        "time",
        "time('12:31:14.645876123+01:00')",
        Shape::Time("+01:00"),
    ),
];

/// Which side of the date/time split a unit truncates on; `day` is on both.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Granularity {
    Date,
    Day,
    Time,
}

/// Every supported unit with the date and clock parts of
/// `2017-11-11T12:31:14.645876123` truncated to it.
const SUPPORTED: [(&str, &str, &str, Granularity); 14] = [
    ("millennium", "2000-01-01", "00:00:00", Granularity::Date),
    ("century", "2000-01-01", "00:00:00", Granularity::Date),
    ("decade", "2010-01-01", "00:00:00", Granularity::Date),
    ("year", "2017-01-01", "00:00:00", Granularity::Date),
    ("weekYear", "2017-01-02", "00:00:00", Granularity::Date),
    ("quarter", "2017-10-01", "00:00:00", Granularity::Date),
    ("month", "2017-11-01", "00:00:00", Granularity::Date),
    ("week", "2017-11-06", "00:00:00", Granularity::Date),
    ("day", "2017-11-11", "00:00:00", Granularity::Day),
    ("hour", "2017-11-11", "12:00:00", Granularity::Time),
    ("minute", "2017-11-11", "12:31:00", Granularity::Time),
    ("second", "2017-11-11", "12:31:14", Granularity::Time),
    (
        "millisecond",
        "2017-11-11",
        "12:31:14.645",
        Granularity::Time,
    ),
    (
        "microsecond",
        "2017-11-11",
        "12:31:14.645876",
        Granularity::Time,
    ),
];

/// Names outside the vocabulary: the dropped `nanosecond`, case variants of
/// supported names, plurals, an unknown word, and the empty name.
const UNSUPPORTED: [&str; 10] = [
    "nanosecond",
    "NANOSECOND",
    "Nanosecond",
    "weekyear",
    "Year",
    "YEAR",
    "nanoseconds",
    "years",
    "foo",
    "",
];

/// The five time-granularity units with the display name the reference
/// engine's too-small rejection spells for each (live 2026.10.1:
/// `Unit too small for truncation: Hours|Minutes|Seconds|Millis|Micros`).
const TOO_SMALL: [(&str, &str); 5] = [
    ("hour", "Hours"),
    ("minute", "Minutes"),
    ("second", "Seconds"),
    ("millisecond", "Millis"),
    ("microsecond", "Micros"),
];

impl Shape {
    /// Whether the shape takes a unit of `granularity`: a date takes the
    /// date-side units and `day`, a time the time-side units and `day`, a
    /// datetime every unit.
    fn admits(self, granularity: Granularity) -> bool {
        match self {
            Shape::Date => matches!(granularity, Granularity::Date | Granularity::Day),
            Shape::DateTime(_) => true,
            Shape::Time(_) => matches!(granularity, Granularity::Day | Granularity::Time),
        }
    }

    /// The rendering of this shape's argument truncated to the given date
    /// and clock parts.
    fn render(self, date: &str, clock: &str) -> String {
        match self {
            Shape::Date => date.to_string(),
            Shape::DateTime(suffix) => format!("{date}T{clock}{suffix}"),
            Shape::Time(suffix) => format!("{clock}{suffix}"),
        }
    }
}

fn assert_unsupported(c: &mut relate::Connection, query: &str, unit: &str) {
    let error = c
        .query(query)
        .err()
        .unwrap_or_else(|| panic!("{query}: expected the unsupported-unit failure"));
    assert_eq!(
        error.to_string(),
        format!("UnsupportedTemporalUnit: Unsupported unit: {unit}"),
        "{query}"
    );
    let info = relate::error_info(&error);
    assert_eq!(info.gql_status, "50N00", "{query}: {error}");
}

/// The reference engine's granularity refusal for one builtin × unit
/// pairing the kind does not take (live 2026.10.1, probed 2026-12-04):
/// live's per-condition rejection under the TypeError class — the
/// too-small family (`22G05`) for a time-granularity unit on a date
/// kind or a date-only value, the too-large one (`22000`) for a
/// date-granularity unit on a time-of-day kind.
fn assert_granularity_refusal(
    c: &mut relate::Connection,
    query: &str,
    expected: &str,
    gql_status: &str,
) {
    let error = c
        .query(query)
        .err()
        .unwrap_or_else(|| panic!("{query}: expected the granularity refusal"));
    assert_eq!(error.to_string(), expected, "{query}");
    let info = relate::error_info(&error);
    assert_eq!(
        info.neo4j_code, "Neo.ClientError.Statement.TypeError",
        "{query}: {error}"
    );
    assert_eq!(info.gql_status, gql_status, "{query}: {error}");
}

/// Every unsupported name fails the same way on every builtin, with a value
/// and in the one-argument (current-value) form — the unit is refused
/// before the per-kind granularity check, so `date.truncate('nanosecond',
/// …)` is the unsupported-unit failure, not the too-small-unit one.
#[test]
fn unsupported_units_are_the_execution_failure_on_every_builtin() {
    let mut c = connection();
    for (builtin, arg, _) in BUILTINS {
        for unit in UNSUPPORTED {
            assert_unsupported(
                &mut c,
                &format!("RETURN {builtin}.truncate('{unit}', {arg}) AS r"),
                unit,
            );
            assert_unsupported(
                &mut c,
                &format!("RETURN {builtin}.truncate('{unit}') AS r"),
                unit,
            );
        }
    }
    // A fields map does not rescue the unit, and a date-only value under
    // `datetime` reports the unit before the time-based-unit refusal.
    assert_unsupported(
        &mut c,
        "RETURN datetime.truncate('nanosecond', datetime('2017-11-11T12:31:14.645876123Z'), {millisecond: 5}) AS r",
        "nanosecond",
    );
    assert_unsupported(
        &mut c,
        "RETURN datetime.truncate('nanosecond', date('2017-11-11')) AS r",
        "nanosecond",
    );
}

/// The null-value call failure: the reference engine's `Truncate`
/// signature rejection, message and `ProcedureCallFailed`/`42001`
/// classification pinned.
fn assert_truncate_call_failure(c: &mut relate::Connection, query: &str) {
    let error = refused_literal(c, query);
    assert_eq!(
        error.to_string(),
        "ProcedureError: Invalid call signature for Truncate",
        "{query}"
    );
    let info = relate::error_info(&error);
    assert_eq!(
        info.neo4j_code, "Neo.ClientError.Procedure.ProcedureCallFailed",
        "{query}: {error}"
    );
    assert_eq!(info.gql_status, "42001", "{query}: {error}");
}

/// A null value argument is the reference engine's call failure on every
/// builtin — `ProcedureCallFailed` under GQLSTATUS `42001`, the `Truncate`
/// signature name (live Neo4j Enterprise 2026.10.2, probed 2026-12-03) —
/// never a null propagation; a fields map does not rescue it. The
/// signature failure is raised before the procedure body runs, so it
/// precedes unit validation: an unknown unit beside a null value is the
/// same call failure, never the unsupported-unit one.
#[test]
fn null_value_argument_is_the_procedure_call_failure_on_every_builtin() {
    let mut c = connection();
    for (builtin, _, _) in BUILTINS {
        for query in [
            format!("RETURN {builtin}.truncate('day', null) AS r"),
            format!("RETURN {builtin}.truncate('day', null, {{millisecond: 5}}) AS r"),
            format!("RETURN {builtin}.truncate('bogus', null) AS r"),
        ] {
            assert_truncate_call_failure(&mut c, &query);
        }
    }
}

/// The supported units keep truncating exactly as before on every builtin
/// that takes them, and every unit a builtin does not take is refused
/// with live's per-condition TypeError — the too-small family
/// (`22G05`, per-unit display name) for a time-granularity unit on a
/// date kind, the too-large one (`22000`) for a date-granularity unit
/// on a time-of-day kind — so every builtin × unit pairing is
/// accounted for.
#[test]
fn supported_units_truncate_on_every_builtin() {
    let mut c = connection();
    for (builtin, arg, shape) in BUILTINS {
        for (unit, date, clock, granularity) in SUPPORTED {
            let query = format!("RETURN toString({builtin}.truncate('{unit}', {arg})) AS r");
            if shape.admits(granularity) {
                assert_eq!(text(&mut c, &query), shape.render(date, clock), "{query}");
            } else {
                match (shape, granularity) {
                    // A date kind refuses a time-granularity unit with
                    // the too-small rejection, the unit's display name
                    // in the message.
                    (Shape::Date, Granularity::Time) => {
                        let display = TOO_SMALL
                            .iter()
                            .find(|&&(name, _)| name == unit)
                            .map(|&(_, display)| display)
                            .expect("a time-granularity unit has a display name");
                        assert_granularity_refusal(
                            &mut c,
                            &query,
                            &format!(
                                "type error: TruncationUnitTooSmall: Unit too small for \
                                 truncation: {display}"
                            ),
                            "22G05",
                        );
                    }
                    // A time-of-day kind refuses a date-granularity unit
                    // (`day` is admitted above) with the too-large one.
                    (Shape::Time(_), Granularity::Date) => assert_granularity_refusal(
                        &mut c,
                        &query,
                        "type error: TruncationUnitTooLarge: Unit is too large to be used for \
                         truncation",
                        "22000",
                    ),
                    // Every other pairing is admitted above.
                    _ => panic!("{query}: unexpected refusal"),
                }
            }
        }
    }
}

/// The unit-vs-kind rejections in the one-argument (current-value) form
/// and on a date-only value under the datetime kinds carry the same
/// reference families (live 2026.10.1, probed 2026-12-04): the current
/// date has no time-of-day for a time-granularity unit (`22G05`, the
/// unit's display name), the current time-of-day no date field for a
/// date-granularity one (`22000`), and a date-only value under
/// `datetime`/`localdatetime` is refused with live's value-and-kind
/// message (`22G05`) — never the engine's former one-message type error.
#[test]
fn unit_kind_mismatches_carry_the_reference_error_families() {
    let mut c = connection();
    for (unit, display) in TOO_SMALL {
        assert_granularity_refusal(
            &mut c,
            &format!("RETURN date.truncate('{unit}') AS r"),
            &format!(
                "type error: TruncationUnitTooSmall: Unit too small for truncation: {display}"
            ),
            "22G05",
        );
        for (builtin, to) in [
            ("datetime", "date time"),
            ("localdatetime", "local date time"),
        ] {
            assert_granularity_refusal(
                &mut c,
                &format!("RETURN {builtin}.truncate('{unit}', date('2024-05-06')) AS r"),
                &format!(
                    "type error: TruncationUnitTooSmall: Cannot truncate 2024-05-06 \
                     to {to} with a time based unit."
                ),
                "22G05",
            );
        }
    }
    // The too-large units, derived from the one SUPPORTED table: its
    // date-side names other than `day`, which a time-of-day admits.
    let too_large: Vec<&str> = SUPPORTED
        .iter()
        .filter(|&&(_, _, _, granularity)| granularity == Granularity::Date)
        .map(|&(unit, ..)| unit)
        .collect();
    for unit in too_large {
        for builtin in ["time", "localtime"] {
            assert_granularity_refusal(
                &mut c,
                &format!("RETURN {builtin}.truncate('{unit}') AS r"),
                "type error: TruncationUnitTooLarge: Unit is too large to be used for truncation",
                "22000",
            );
        }
    }
}
