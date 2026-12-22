//! Duration float scaling follows the reference engine's per-component
//! `double` chain (`DurationValue.approximate`): every stored component
//! scaled as one `double`, each tier's fraction cascaded into the next
//! smaller unit, whole parts truncated by the `long` cast. Scaling the
//! stored nanosecond total as one `double` rounded it above 2^53
//! nanoseconds (`duration('PT1H') * 1.0E15` answered
//! `PT999999999999999H57M7.932872704S`) and skipped the cascade's
//! last-nanosecond perturbations. Every expected string is live-pinned
//! against Neo4j 2026.11.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};

#[test]
fn duration_float_scaling_matches_the_reference() {
    let mut conn = connection();
    for (query, expected) in [
        // The month-fraction cascade perturbs the last nanosecond…
        (
            "RETURN toString(duration('P-54Y-1M-28DT-10H-15M-30.5S') * 1.5) AS d",
            "P-81Y-1M-57DT-20H-37M-48.750000001S",
        ),
        // …or lands exactly, by the same chain.
        (
            "RETURN toString(duration('P-81Y-1M-57DT-20H-37M-48.5S') * 1.5) AS d",
            "P-121Y-7M-100DT-48H-11M-15.75S",
        ),
        // Seconds scale in seconds: the exact 3.6e18, never a rounded
        // nanosecond total.
        (
            "RETURN toString(duration('PT1H') * 1.0E15) AS d",
            "PT1000000000000000H",
        ),
        (
            "RETURN toString(duration.between(time('10:15:30+02:00'), time('00:00Z')) * 10000000000.0) AS d",
            "PT-82583333333H-20M",
        ),
        // Shapes the engines already agreed on stay put.
        (
            "RETURN toString(duration('PT1S') * 3.5) AS d",
            "PT3.5S",
        ),
        (
            "RETURN toString(duration('PT1M') * 0.1) AS d",
            "PT6S",
        ),
        (
            "RETURN toString(duration('PT1H') * 10000000000.0) AS d",
            "PT10000000000H",
        ),
        // Reversed operand order takes the same arm.
        (
            "RETURN toString(1.5 * duration('P-54Y-1M-28DT-10H-15M-30.5S')) AS d",
            "P-81Y-1M-57DT-20H-37M-48.750000001S",
        ),
    ] {
        assert_eq!(text(&mut conn, query), expected, "{query}");
    }
}

/// Division divides each stored component (ADR-0788): `49 * (1 / 49)`
/// truncates below one where `49 / 49` is one. Live-pinned against Neo4j
/// 2026.10.1.
#[test]
fn duration_division_divides_each_component() {
    let mut conn = connection();
    for (query, expected) in [
        (
            "RETURN toString(duration('PT0.000000049S') / 49) AS d",
            "PT0.000000001S",
        ),
        ("RETURN toString(duration('P49D') / 49) AS d", "P1D"),
        ("RETURN toString(duration('P49M') / 49.0) AS d", "P1M"),
        (
            "RETURN toString(duration('P33D') / 1.1) AS d",
            "P29DT23H59M59.999999999S",
        ),
        ("RETURN toString(duration('PT2H') / 4) AS d", "PT30M"),
        ("RETURN toString(duration('P1M') / 2) AS d", "P15DT5H14M33S"),
    ] {
        assert_eq!(text(&mut conn, query), expected, "{query}");
    }
}

/// A scaled component out of the `long` range is the reference's
/// multiply sentence for an integer factor, and the invalid-duration
/// rejection naming the lane double for a float factor or a divisor
/// (ADR-0790); a float zero divisor is no division by zero of its own,
/// an integer zero is. Pinned against the reference engine's 2026.11
/// release.
#[test]
fn an_overflowing_scaled_component_names_the_operation() {
    let mut conn = connection();
    for (query, expected) in [
        (
            "RETURN duration('P1M') * (1.0 / 0.0) AS d",
            "Invalid value for duration, will cause overflow. Value was Infinity",
        ),
        (
            "RETURN duration('P1M') * (-1.0 / 0.0) AS d",
            "Invalid value for duration, will cause overflow. Value was -Infinity",
        ),
        (
            "RETURN 1.0E300 * duration('P1D') AS d",
            "Invalid value for duration, will cause overflow. Value was 1.0E300",
        ),
        (
            "RETURN duration('P3M') * 4611686018427387904 AS d",
            "Can not multiply duration P3M with Long(4611686018427387904) without causing overflow.",
        ),
        (
            "RETURN duration('P1M') / 0.0 AS d",
            "Invalid value for duration, will cause overflow. Value was Infinity",
        ),
        (
            "RETURN duration('-P1M') / -0.0 AS d",
            "Invalid value for duration, will cause overflow. Value was Infinity",
        ),
        ("RETURN duration('P1D') / 0 AS d", "/ by zero"),
    ] {
        let error = err_text(conn.query(query));
        assert!(error.contains(expected), "{query}: {error}");
    }
}
