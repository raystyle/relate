//! `duration.between` and its per-unit forms over a `date` or
//! `localdatetime` beside a zoned `datetime`, through the public query
//! path: the naive side attaches to the zoned side's zone (a DST gap
//! shifts it forward, an overlap takes the earliest occurrence) and the
//! pair steps that zone's local timeline, every unit step reading the
//! stepped start afresh.
//! `duration.between(localdatetime('2026-03-28T01:00'),
//! datetime('2026-03-30T04:00[Europe/Stockholm]'))` was `P2DT2H` — the
//! UTC instants' calendar — and `duration.between(date('2026-03-28'),
//! datetime('2026-03-29T04:00[CET]'))` was `P1DT4H` — the wall pair; the
//! reference engine answers `P2DT3H` and `P1DT3H`.

use crate::common;

use common::fixtures::connection;
use common::rows::text;

#[test]
fn mixed_naive_and_zoned_pairs_step_the_zoned_sides_local_timeline() {
    let mut conn = connection();
    for (query, expected) in [
        // A spring-forward span, both argument orders.
        (
            "RETURN toString(duration.between(localdatetime('2026-03-28T01:00'), datetime('2026-03-30T04:00[Europe/Stockholm]'))) AS c",
            "P2DT3H",
        ),
        (
            "RETURN toString(duration.between(datetime('2026-03-30T04:00[Europe/Stockholm]'), localdatetime('2026-03-28T01:00'))) AS c",
            "P-2DT-3H",
        ),
        (
            "RETURN toString(duration.between(datetime('2026-03-28T01:00[Europe/Stockholm]'), localdatetime('2026-03-30T04:00'))) AS c",
            "P2DT3H",
        ),
        // A fall-back span keeps its wall months.
        (
            "RETURN toString(duration.between(localdatetime('2026-09-25T12:00'), datetime('2026-11-25T12:00[Europe/Stockholm]'))) AS c",
            "P2M",
        ),
        // A single-word zone name frames at its calendar; a date reads at
        // midnight.
        (
            "RETURN toString(duration.between(date('2026-03-28'), datetime('2026-03-29T04:00[CET]'))) AS c",
            "P1DT3H",
        ),
        (
            "RETURN toString(duration.between(date('2026-10-24'), datetime('2026-10-25T03:00[CET]'))) AS c",
            "P1DT4H",
        ),
        (
            "RETURN toString(duration.between(datetime('2026-10-24T05:00[Europe/Stockholm]'), date('2026-10-26'))) AS c",
            "P1DT19H",
        ),
        // A naive side in a DST gap or overlap.
        (
            "RETURN toString(duration.between(localdatetime('2026-03-29T02:30'), datetime('2026-03-30T04:00[Europe/Stockholm]'))) AS c",
            "P1DT1H30M",
        ),
        (
            "RETURN toString(duration.between(localdatetime('2026-03-29T02:30'), datetime('2026-03-30T03:00[Europe/Stockholm]'))) AS c",
            "PT23H30M",
        ),
        (
            "RETURN toString(duration.between(localdatetime('2026-10-25T02:30'), datetime('2026-10-26T02:00[Europe/Stockholm]'))) AS c",
            "PT24H30M",
        ),
        // A month step into a gap counts its days from the shifted clock.
        (
            "RETURN toString(duration.between(datetime('2026-01-29T02:30[Europe/Stockholm]'), datetime('2026-03-30T03:00[Europe/Stockholm]'))) AS c",
            "P2MT23H30M",
        ),
        // The per-unit forms: local months and days, the instant span.
        (
            "RETURN toString(duration.inSeconds(date('2026-03-28'), datetime('2026-03-29T04:00[CET]'))) AS c",
            "PT27H",
        ),
        (
            "RETURN toString(duration.inDays(localdatetime('2026-03-29T02:30'), datetime('2026-03-30T03:00[Europe/Stockholm]'))) AS c",
            "PT0S",
        ),
        (
            "RETURN toString(duration.inMonths(localdatetime('2026-09-25T12:00'), datetime('2026-11-25T12:00[Europe/Stockholm]'))) AS c",
            "P2M",
        ),
        // Unchanged controls: a fixed-offset zoned side, a span away from
        // a transition.
        (
            "RETURN toString(duration.between(localdatetime('2026-03-28T01:00'), datetime('2026-03-30T04:00+02:00'))) AS c",
            "P2DT3H",
        ),
        (
            "RETURN toString(duration.between(localdatetime('2026-06-01T12:00'), datetime('2026-06-03T15:00[Europe/Stockholm]'))) AS c",
            "P2DT3H",
        ),
        (
            "RETURN toString(duration.between(date('2026-09-01'), datetime('2026-11-01T00:00[CET]'))) AS c",
            "P2M",
        ),
    ] {
        assert_eq!(text(&mut conn, query), expected, "{query}");
    }
}
