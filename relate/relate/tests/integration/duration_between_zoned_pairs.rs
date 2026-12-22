//! `duration.between` and its per-unit forms over zoned `datetime` pairs,
//! through the public query path: the calendar units decompose the
//! start's local timeline — the naive pair [the start's own wall clock,
//! the end's instant read at the start's frame] — and the sub-day
//! remainder measures the instant distance from the stepped start
//! re-resolved there. `Sep 25 12:00+02:00 → Nov 25 12:00+01:00`, both
//! `[Europe/Stockholm]`, was `P2MT1H` — the UTC instants' calendar — the
//! reference engine answers `P2M`.

use crate::common;

use common::fixtures::connection;
use common::rows::text;

#[test]
fn zoned_datetime_pairs_decompose_on_the_starts_local_timeline() {
    let mut conn = connection();
    for (query, expected) in [
        // A DST-crossing pair answers its local calendar, not the UTC
        // instants'.
        (
            "RETURN toString(duration.between(datetime('2026-09-25T12:00:00+02:00[Europe/Stockholm]'), datetime('2026-11-25T12:00:00+01:00[Europe/Stockholm]'))) AS c",
            "P2M",
        ),
        (
            "RETURN toString(duration.between(datetime('2026-03-28T01:00:00+01:00[Europe/Stockholm]'), datetime('2026-03-30T04:00:00.500+02:00[Europe/Stockholm]'))) AS c",
            "P2DT3H0.5S",
        ),
        // A transition day still answers its elapsed hours, and a pair
        // of instants that differ only in zone answers zero.
        (
            "RETURN toString(duration.between(datetime('2026-03-29T01:00:00+01:00[Europe/Stockholm]'), datetime('2026-03-29T04:00:00+02:00[Europe/Stockholm]'))) AS c",
            "PT2H",
        ),
        (
            "RETURN toString(duration.between(datetime('2026-06-15T12:00:00+02:00[Europe/Stockholm]'), datetime('2026-06-15T06:00:00-04:00[America/New_York]'))) AS c",
            "PT0S",
        ),
        // Different zones: the end reaches the pair as its instant, read
        // at the start's frame.
        (
            "RETURN toString(duration.between(datetime('2026-09-25T12:00:00[Europe/Stockholm]'), datetime('2026-11-25T07:00:00[America/New_York]'))) AS c",
            "P2MT1H",
        ),
        // A zoned month edge the UTC timeline cannot see.
        (
            "RETURN toString(duration.between(datetime('2026-01-31T00:30:00[Europe/Stockholm]'), datetime('2026-03-01T00:30:00[Europe/Stockholm]'))) AS c",
            "P1M1D",
        ),
        // The per-unit forms: the local pair's months and days, the
        // instant span's seconds.
        (
            "RETURN toString(duration.inMonths(datetime('2026-01-31T00:30:00[Europe/Stockholm]'), datetime('2026-03-01T00:30:00[Europe/Stockholm]'))) AS c",
            "P1M",
        ),
        (
            "RETURN toString(duration.inDays(datetime('2026-03-29T01:00:00[Europe/Stockholm]'), datetime('2026-03-30T01:00:00[Europe/Stockholm]'))) AS c",
            "P1D",
        ),
        (
            "RETURN toString(duration.inSeconds(datetime('2026-03-29T01:00:00[Europe/Stockholm]'), datetime('2026-03-29T04:00:00[Europe/Stockholm]'))) AS c",
            "PT2H",
        ),
        // An offset-only pair counts the wall calendar at the start's
        // fixed offset.
        (
            "RETURN toString(duration.between(datetime('2026-09-01T00:30:00+02:00'), datetime('2026-10-01T00:30:00+02:00'))) AS c",
            "P1M",
        ),
        // A single-word tz-database zone name frames at its calendar.
        (
            "RETURN toString(duration.between(datetime('2026-09-25T12:00:00[CET]'), datetime('2026-11-25T12:00:00[CET]'))) AS c",
            "P2M",
        ),
        // Unchanged controls: no transition inside the span.
        (
            "RETURN toString(duration.between(datetime('2026-06-15T12:00:00+02:00[Europe/Stockholm]'), datetime('2026-06-15T15:00:00+02:00[Europe/Stockholm]'))) AS c",
            "PT3H",
        ),
    ] {
        assert_eq!(text(&mut conn, query), expected, "{query}");
    }
}
