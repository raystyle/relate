//! The letter-case rule of the temporal constructors' string argument:
//! the reference engine accepts the date-time separator and the zone
//! designator in either case (live-verified 2026.10.1 —
//! `localdatetime('2024-02-29t10:15')` answers `2024-02-29T10:15` there
//! and `datetime('2024-02-29T10:15z')` answers `2024-02-29T10:15Z`,
//! either case in either position, the compact bodies, and the numeric
//! offsets beside a lowercase body), where this engine rejected the
//! lowercase spellings. The values render in the canonical uppercase
//! spellings, and the shapes the reference rejects keep their
//! rejections: the space separator, a zone designator on the local
//! kinds, the lowercase week and quarter letters, and a trailing tail
//! after the zone designator.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};

/// The accepted spellings per kind: the lowercase separator (dashed and
/// compact bodies, with the zone designator and the numeric offsets
/// beside it, either case in either position) and the lowercase zone
/// designator on the `time` kind — each answers its value in the
/// canonical uppercase rendering.
#[test]
fn lower_case_separator_and_zone_designators_parse_per_kind() {
    let mut c = connection();
    for (query, expected) in [
        (
            "RETURN toString(localdatetime('2024-02-29t10:15')) AS c",
            "2024-02-29T10:15:00",
        ),
        (
            "RETURN toString(localdatetime('20240229t1015')) AS c",
            "2024-02-29T10:15:00",
        ),
        (
            "RETURN toString(datetime('2024-02-29t10:15z')) AS c",
            "2024-02-29T10:15:00Z",
        ),
        (
            "RETURN toString(datetime('2024-02-29T10:15z')) AS c",
            "2024-02-29T10:15:00Z",
        ),
        (
            "RETURN toString(datetime('2024-02-29t10:15Z')) AS c",
            "2024-02-29T10:15:00Z",
        ),
        (
            "RETURN toString(datetime('20240229t1015')) AS c",
            "2024-02-29T10:15:00Z",
        ),
        (
            "RETURN toString(datetime('2024-02-29t10:15-01:00')) AS c",
            "2024-02-29T10:15:00-01:00",
        ),
        (
            "RETURN toString(datetime('20240229t1015-0130')) AS c",
            "2024-02-29T10:15:00-01:30",
        ),
        ("RETURN toString(time('10:15z')) AS c", "10:15:00Z"),
        ("RETURN toString(time('1015z')) AS c", "10:15:00Z"),
        ("RETURN toString(time('T10:15z')) AS c", "10:15:00Z"),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}

/// A string the planner cannot fold — a stored property — reaches the
/// same parse at run time and answers the same value.
#[test]
fn a_lower_case_temporal_string_from_a_property_parses_at_run_time() {
    let mut c = connection();
    c.query("CREATE (:D {s: '2024-02-29t10:15z'})").unwrap();
    assert_eq!(
        text(&mut c, "MATCH (d:D) RETURN toString(datetime(d.s)) AS c"),
        "2024-02-29T10:15:00Z"
    );
}

/// The shapes the reference engine rejects keep their rejections: the
/// space separator, a zone designator on the local kinds, the lowercase
/// week and quarter letters (uppercase-only there), the `localtime`
/// kind's leading designator, and a trailing tail after the zone
/// designator — which the found spelling onward now hands to the offset
/// grammar as its typed rejection, where the uppercase designator's
/// tail was silently dropped before.
#[test]
fn reference_rejected_shapes_keep_their_rejections() {
    let mut c = connection();
    for (call, rejection) in [
        (
            "RETURN localdatetime('2024-02-29 10:15') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN datetime('2024-02-29 10:15') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
        (
            "RETURN localdatetime('2024-02-29T10:15z') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN date('2026-w01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('2024q1') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN localtime('t10:15') AS c",
            "syntax error: Text cannot be parsed to a LocalTime",
        ),
        (
            "RETURN time('10:15Zjunk') AS c",
            "semantic error: invalid timezone offset 'Zjunk'",
        ),
        (
            "RETURN time('10:15zjunk') AS c",
            "semantic error: invalid timezone offset 'zjunk'",
        ),
        (
            "RETURN datetime('2024-02-29T10:15Zjunk') AS c",
            "syntax error: unknown timezone 'Zjunk'",
        ),
    ] {
        let err = err_text(c.query(call));
        assert_eq!(err, rejection, "{call}: {err}");
    }
}
