//! `duration.between` / `duration.inMonths` at a month end, through the
//! public query path: a month counts only once the end day of month has
//! covered the start's, so an end on the last day of a month shorter than
//! the start day is days, never the clamped month the overshoot probe
//! counted (`2024-01-31 → 2024-02-29` was `P1M`, the reference engine
//! answers `P29D`).

use crate::common;

use common::fixtures::connection;
use common::rows::text;

#[test]
fn month_end_between_answers_days_through_the_query_path() {
    let mut conn = connection();
    for (query, expected) in [
        (
            "RETURN toString(duration.between(date('2024-01-31'), date('2024-02-29'))) AS c",
            "P29D",
        ),
        (
            "RETURN toString(duration.inMonths(date('2024-01-30'), date('2024-02-29'))) AS c",
            "PT0S",
        ),
        (
            "RETURN toString(duration.inDays(date('2024-01-31'), date('2024-02-29'))) AS c",
            "P29D",
        ),
        // The covered-day controls: a start day the end covers still
        // counts its month, in both directions.
        (
            "RETURN toString(duration.inMonths(date('2024-01-29'), date('2024-02-29'))) AS c",
            "P1M",
        ),
        (
            "RETURN toString(duration.between(date('2024-03-31'), date('2024-02-29'))) AS c",
            "P-1M",
        ),
        // Datetimes with equal times of day decompose like their dates.
        (
            "RETURN toString(duration.between(datetime('2024-01-31T00:00'), datetime('2024-02-29T00:00'))) AS c",
            "P29D",
        ),
        // A time-of-day crossing at a month boundary: the month count
        // reads the end date at the crossing day, so no month counts.
        (
            "RETURN toString(duration.between(localdatetime('2024-01-15T12:00'), localdatetime('2024-02-15T06:00'))) AS c",
            "P30DT18H",
        ),
        (
            "RETURN toString(duration.inMonths(localdatetime('2024-01-29T12:00'), localdatetime('2024-02-29T06:00'))) AS c",
            "PT0S",
        ),
        // A civil year beyond chrono's range answers what the chrono range
        // answers for the same calendar positions (the raw day-of-month
        // difference used to shape this pair as `P1M-2D`). The nine-digit
        // bound the literal parse caps is the widest year a literal can
        // spell, and 999999996 keeps the leap-year Feb 29 end.
        (
            "RETURN toString(duration.between(date('+999999996-01-31'), date('+999999996-02-29'))) AS c",
            "P29D",
        ),
    ] {
        assert_eq!(text(&mut conn, query), expected, "{query}");
    }
}
