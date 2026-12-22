//! `duration.between` and its per-unit forms over an offset time paired
//! with a datetime, through the public query path: the time borrows the
//! datetime's date at its own offset and the pair compares instants
//! (`time('10:00Z')` against `datetime('1999-12-31T23:59:59-05:00')` was
//! `PT-5H-1S`, the reference engine answers `PT18H59M59S`).

use crate::common;

use common::fixtures::connection;
use common::rows::text;

#[test]
fn offset_time_against_datetime_compares_instants_through_the_query_path() {
    let mut conn = connection();
    for (query, expected) in [
        (
            "RETURN toString(duration.between(time('10:00Z'), datetime('1999-12-31T23:59:59-05:00'))) AS c",
            "PT18H59M59S",
        ),
        (
            "RETURN toString(duration.inSeconds(time('10:00Z'), datetime('1999-12-31T23:59:59-05:00'))) AS c",
            "PT18H59M59S",
        ),
        (
            "RETURN toString(duration.between(datetime('1999-12-31T23:59:59-05:00'), time('10:00Z'))) AS c",
            "PT-18H-59M-59S",
        ),
        (
            "RETURN toString(duration.between(time('02:00Z'), datetime('1999-12-31T23:59:59[America/New_York]'))) AS c",
            "PT26H59M59S",
        ),
        (
            "RETURN toString(duration.inDays(time('02:00Z'), datetime('1999-12-31T23:59:59-05:00'))) AS c",
            "P1D",
        ),
        (
            "RETURN toString(duration.inMonths(time('02:00Z'), datetime('1999-12-31T23:59:59-05:00'))) AS c",
            "PT0S",
        ),
        // Unchanged controls.
        (
            "RETURN toString(duration.inSeconds(localtime('10:00'), datetime('1999-12-31T23:59:59Z'))) AS c",
            "PT13H59M59S",
        ),
        (
            "RETURN toString(duration.between(time('10:00+02:00'), time('09:00Z'))) AS c",
            "PT1H",
        ),
    ] {
        assert_eq!(text(&mut conn, query), expected, "{query}");
    }
}
