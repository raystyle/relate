//! `duration.between` over pairs with a zoned `datetime` side — two
//! `datetime` values, or one beside a `date` or `localdatetime`: the
//! local-timeline stepper the [`PairDomain::ZonedPair`] domain answers,
//! beside the functions it covers (the naive and civil domains stay in
//! `tests_between.rs`, the additive/scaling family in `tests_arith.rs`,
//! and the out-of-range sweep in `tests_ranges.rs`).

use super::test_support::assert_between_table;
use crate::temporal::parse_iso;

use super::*;

/// A `Temporal::DateTime` fixture: the zoned-pair suite's shared operand
/// shape (the naive domains' local fixtures stay in `tests_between`).
fn datetime(iso: &str) -> Temporal {
    parse_iso("datetime", iso).unwrap()
}

/// A `Temporal::LocalDateTime` fixture: the naive side of a mixed pair.
fn local_datetime(iso: &str) -> Temporal {
    parse_iso("localdatetime", iso).unwrap()
}

/// A `Temporal::Date` fixture: the naive side of a mixed pair, read at
/// midnight.
fn date(iso: &str) -> Temporal {
    parse_iso("date", iso).unwrap()
}

/// A `datetime` pair over a zone-transition day answers its elapsed
/// time, never its wall clock — the calendar units are zero and the
/// sub-day remainder is the instant distance (`01:00+01:00 →
/// 04:00+02:00` is `PT2H`, not the wall `PT3H`; the fall-back twin
/// likewise). The same instant in two zones answers zero however
/// spelled, and a same-zone span away from a transition is unchanged.
#[test]
fn zoned_pairs_over_a_transition_day_answer_elapsed_time() {
    use BetweenUnit::*;
    assert_between_table(&[
        // Spring-forward, named and explicit, and reversed.
        (
            datetime("2026-03-29T01:00:00+01:00[Europe/Stockholm]"),
            datetime("2026-03-29T04:00:00+02:00[Europe/Stockholm]"),
            Full,
            "PT2H",
        ),
        (
            datetime("2026-03-29T01:00:00[Europe/Stockholm]"),
            datetime("2026-03-29T04:00:00[Europe/Stockholm]"),
            Full,
            "PT2H",
        ),
        (
            datetime("2026-03-29T04:00:00+02:00[Europe/Stockholm]"),
            datetime("2026-03-29T01:00:00+01:00[Europe/Stockholm]"),
            Full,
            "PT-2H",
        ),
        // Fall-back.
        (
            datetime("2026-10-25T01:30:00+02:00[Europe/Stockholm]"),
            datetime("2026-10-25T02:30:00+01:00[Europe/Stockholm]"),
            Full,
            "PT2H",
        ),
        // The same instant, different zones: zero, however spelled.
        (
            datetime("2026-06-15T12:00:00+02:00[Europe/Stockholm]"),
            datetime("2026-06-15T06:00:00-04:00[America/New_York]"),
            Full,
            "PT0S",
        ),
        (
            datetime("2026-06-15T12:00:00[Europe/Stockholm]"),
            datetime("2026-06-15T06:00:00[America/New_York]"),
            Full,
            "PT0S",
        ),
        (
            datetime("2026-06-15T12:00:00+02:00[Europe/Stockholm]"),
            datetime("2026-06-15T10:00:00Z"),
            Full,
            "PT0S",
        ),
        // An unchanged control: no transition inside the span.
        (
            datetime("2026-06-15T12:00:00+02:00[Europe/Stockholm]"),
            datetime("2026-06-15T15:00:00+02:00[Europe/Stockholm]"),
            Full,
            "PT3H",
        ),
    ]);
}

/// A `datetime` pair spanning a transition counts the wall calendar's
/// months and days, not the UTC instants' — `Sep 25 12:00+02:00 →
/// Nov 25 12:00+01:00`, both `[Europe/Stockholm]`, is `P2M`, where the
/// UTC decomposition answered `P2MT1H` — in both directions, the
/// sub-second riding the instant remainder after the re-resolved step.
#[test]
fn zoned_pairs_count_the_wall_calendar_across_a_transition() {
    use BetweenUnit::*;
    assert_between_table(&[
        (
            datetime("2026-09-25T12:00:00+02:00[Europe/Stockholm]"),
            datetime("2026-11-25T12:00:00+01:00[Europe/Stockholm]"),
            Full,
            "P2M",
        ),
        (
            datetime("2026-09-25T12:00:00+02:00[Europe/Stockholm]"),
            datetime("2026-11-25T12:00:00+01:00[Europe/Stockholm]"),
            Months,
            "P2M",
        ),
        (
            datetime("2026-11-25T12:00:00+01:00[Europe/Stockholm]"),
            datetime("2026-09-25T12:00:00+02:00[Europe/Stockholm]"),
            Full,
            "P-2M",
        ),
        // Days across the spring-forward: the wall days, then the
        // instant remainder, sub-second included, and its reverse.
        (
            datetime("2026-03-28T01:00:00+01:00[Europe/Stockholm]"),
            datetime("2026-03-30T04:00:00.500+02:00[Europe/Stockholm]"),
            Full,
            "P2DT3H0.5S",
        ),
        (
            datetime("2026-03-30T04:00:00.500+02:00[Europe/Stockholm]"),
            datetime("2026-03-28T01:00:00+01:00[Europe/Stockholm]"),
            Full,
            "P-2DT-3H-0.5S",
        ),
    ]);
}

/// A zoned month edge the UTC timeline cannot see: the wall pair
/// `Jan 31 00:30 → Mar 1 00:30` crosses the month edge, the UTC locals
/// (an hour earlier) sit on Jan 30 and Feb 28 — the wall pair answers
/// `P1M1D`, the instants' `P29D`. The per-unit readings split the same
/// way, and the reverse direction keeps the wall months.
#[test]
fn zoned_month_edges_read_the_wall_pair() {
    use BetweenUnit::*;
    assert_between_table(&[
        (
            datetime("2026-01-31T00:30:00[Europe/Stockholm]"),
            datetime("2026-03-01T00:30:00[Europe/Stockholm]"),
            Full,
            "P1M1D",
        ),
        (
            datetime("2026-01-31T00:30:00[Europe/Stockholm]"),
            datetime("2026-03-01T00:30:00[Europe/Stockholm]"),
            Months,
            "P1M",
        ),
        (
            datetime("2026-01-31T00:30:00[Europe/Stockholm]"),
            datetime("2026-03-01T00:30:00[Europe/Stockholm]"),
            Days,
            "P29D",
        ),
        (
            datetime("2026-03-01T00:30:00[Europe/Stockholm]"),
            datetime("2026-01-31T00:30:00[Europe/Stockholm]"),
            Full,
            "P-1M-1D",
        ),
    ]);
}

/// A different-zone pair reads the end as its instant, at the start's
/// frame — the end's own zone never frames the decomposition — and a
/// fixed-rules named zone (the `UTC` family) frames at its constant
/// offset.
#[test]
fn cross_zone_pairs_read_the_end_at_the_starts_frame() {
    use BetweenUnit::*;
    assert_between_table(&[
        (
            datetime("2026-03-28T01:00:00[Europe/Stockholm]"),
            datetime("2026-03-30T04:00:00[America/New_York]"),
            Full,
            "P2DT9H",
        ),
        (
            datetime("2026-09-25T12:00:00[Europe/Stockholm]"),
            datetime("2026-11-25T07:00:00[America/New_York]"),
            Full,
            "P2MT1H",
        ),
        (
            datetime("2026-03-28T01:00:00[UTC]"),
            datetime("2026-03-30T04:00:00[Europe/Stockholm]"),
            Full,
            "P2DT1H",
        ),
    ]);
}

/// An offset-only start frames the pair at its own fixed offset — never
/// the end's named zone — and an offset-only pair counts the wall
/// calendar at that offset (`Sep 1 00:30+02:00 → Oct 1 00:30+02:00` is
/// `P1M`, the UTC locals' `P30D`). A no-zone `datetime` is the offset-0
/// frame and answers as before.
#[test]
fn offset_only_pairs_frame_at_the_starts_own_offset() {
    use BetweenUnit::*;
    assert_between_table(&[
        (
            datetime("2026-03-28T01:00:00[Europe/Stockholm]"),
            datetime("2026-03-30T04:00:00+02:00"),
            Full,
            "P2DT3H",
        ),
        (
            datetime("2026-03-28T01:00:00+01:00"),
            datetime("2026-03-30T04:00:00[Europe/Stockholm]"),
            Full,
            "P2DT2H",
        ),
        (
            datetime("2026-03-28T01:00:00+01:00"),
            datetime("2026-03-30T04:00:00+02:00"),
            Full,
            "P2DT2H",
        ),
        (
            datetime("2026-09-01T00:30:00+02:00"),
            datetime("2026-10-01T00:30:00+02:00"),
            Full,
            "P1M",
        ),
        // The no-zone frame: an offset-0 pair, and a no-zone end against
        // a zoned start.
        (
            datetime("2026-09-01T00:30:00"),
            datetime("2026-10-01T00:30:00"),
            Full,
            "P1M",
        ),
        (
            datetime("2026-03-29T01:00:00+01:00[Europe/Stockholm]"),
            datetime("2026-03-29T04:00:00"),
            Full,
            "PT4H",
        ),
    ]);
}

/// The stepped start re-resolves through the engine's construction
/// rules: a DST gap shifts the stepped clock forward by the gap, an
/// overlap keeps the start's own offset while it stays valid — and an
/// end instant whose frame wall would sit inside a gap still
/// re-expresses, an instant never resolving a wall clock.
#[test]
fn a_stepped_start_resolves_through_the_construction_rules() {
    use BetweenUnit::*;
    assert_between_table(&[
        // The stepped wall lands in the spring-forward gap.
        (
            datetime("2026-03-28T02:30:00[Europe/Stockholm]"),
            datetime("2026-03-29T04:30:00[Europe/Stockholm]"),
            Full,
            "P1DT1H",
        ),
        // The stepped wall lands on the fall-back overlap, from the
        // earlier side and past it.
        (
            datetime("2026-10-24T02:30:00[Europe/Stockholm]"),
            datetime("2026-10-25T04:30:00[Europe/Stockholm]"),
            Full,
            "P1DT3H",
        ),
        (
            datetime("2026-10-24T02:30:00[Europe/Stockholm]"),
            datetime("2026-10-26T04:30:00[Europe/Stockholm]"),
            Full,
            "P2DT2H",
        ),
        (
            datetime("2026-10-26T02:30:00[Europe/Stockholm]"),
            datetime("2026-10-25T02:30:00[Europe/Stockholm]"),
            Full,
            "P-1DT-1H",
        ),
        // The end's instant re-expressed at the frame never resolves a
        // wall clock, gap or not.
        (
            datetime("2026-03-29T01:00:00[Europe/Stockholm]"),
            datetime("2026-03-29T01:30:00Z"),
            Full,
            "PT1H30M",
        ),
    ]);
}

/// The per-unit forms read two timelines: `Months` and `Days` the local
/// pair's calendar (`P1D` across a spring-forward day where the instant
/// span is 23 hours), `Seconds` the whole instant span (`PT2H` on the
/// transition day, never the wall `PT3H`).
#[test]
fn the_zoned_pair_units_read_two_timelines() {
    use BetweenUnit::*;
    assert_between_table(&[
        (
            datetime("2026-03-29T01:00:00[Europe/Stockholm]"),
            datetime("2026-03-30T01:00:00[Europe/Stockholm]"),
            Days,
            "P1D",
        ),
        (
            datetime("2026-02-15T12:00:00[Europe/Stockholm]"),
            datetime("2026-04-15T12:00:00[Europe/Stockholm]"),
            Days,
            "P59D",
        ),
        (
            datetime("2026-02-15T12:00:00[Europe/Stockholm]"),
            datetime("2026-04-15T12:00:00[Europe/Stockholm]"),
            Months,
            "P2M",
        ),
        (
            datetime("2026-03-29T01:00:00[Europe/Stockholm]"),
            datetime("2026-03-29T04:00:00[Europe/Stockholm]"),
            Seconds,
            "PT2H",
        ),
        (
            datetime("2026-02-15T12:00:00[Europe/Stockholm]"),
            datetime("2026-04-15T12:00:00[Europe/Stockholm]"),
            Seconds,
            "PT1415H",
        ),
    ]);
}

/// A single-word tz-database zone name frames at its calendar: the
/// transport keeps such spellings offset-only (ADR-0325), so the frame
/// selection reads the resolution set — a DST-observing single-word name
/// (`CET`, the EU rules) decomposes at its calendar across a transition
/// (`Sep 25 12:00 → Nov 25 12:00`, both `[CET]`, is `P2M`, where the
/// start's stored offset as the frame answered `P2MT1H`), and the
/// per-unit forms follow. A fixed-rules single-word name (`Iran`, fixed
/// +03:30) agrees under either frame — the class boundary.
#[test]
fn single_word_zone_names_frame_at_their_calendar() {
    use BetweenUnit::*;
    assert_between_table(&[
        // DST-observing single-word names: the calendar frame.
        (
            datetime("2026-09-25T12:00:00[CET]"),
            datetime("2026-11-25T12:00:00[CET]"),
            Full,
            "P2M",
        ),
        (
            datetime("2026-09-25T12:00:00[EET]"),
            datetime("2026-11-25T12:00:00[EET]"),
            Full,
            "P2M",
        ),
        (
            datetime("2026-03-28T01:00:00[CET]"),
            datetime("2026-03-30T04:00:00.500[CET]"),
            Full,
            "P2DT3H0.5S",
        ),
        (
            datetime("2026-03-29T01:00:00[CET]"),
            datetime("2026-03-30T01:00:00[CET]"),
            Days,
            "P1D",
        ),
        // Controls: a transition day answers its elapsed hours, a US
        // single-word name follows its own rules, and a fixed-rules
        // single-word name agrees under either frame.
        (
            datetime("2026-03-29T01:00:00[CET]"),
            datetime("2026-03-29T04:00:00[CET]"),
            Full,
            "PT2H",
        ),
        (
            datetime("2026-03-08T01:00:00[EST5EDT]"),
            datetime("2026-03-08T04:00:00[EST5EDT]"),
            Full,
            "PT2H",
        ),
        (
            datetime("2026-09-25T12:00:00[Iran]"),
            datetime("2026-11-25T12:00:00[Iran]"),
            Full,
            "P2M",
        ),
    ]);
}

/// A `date` or `localdatetime` beside a `datetime` attaches to the zoned
/// side's zone and steps that zone's local timeline, in either argument
/// order: `localdatetime('2026-03-28T01:00') → Mar 30 04:00`
/// `[Europe/Stockholm]` is `P2DT3H` (the UTC calendar answered `P2DT2H`),
/// `date('2026-03-28') → Mar 29 04:00[CET]` is `P1DT3H` (the wall pair
/// answered `P1DT4H`), and a fall-back pair keeps its wall months. A
/// single-word zone name (`CET`) frames at its calendar like a region;
/// the per-unit forms read the local months and days and the instant
/// span.
#[test]
fn naive_sides_step_the_zoned_sides_local_timeline() {
    use BetweenUnit::*;
    assert_between_table(&[
        (
            local_datetime("2026-03-28T01:00"),
            datetime("2026-03-30T04:00[Europe/Stockholm]"),
            Full,
            "P2DT3H",
        ),
        (
            datetime("2026-03-30T04:00[Europe/Stockholm]"),
            local_datetime("2026-03-28T01:00"),
            Full,
            "P-2DT-3H",
        ),
        (
            datetime("2026-03-28T01:00[Europe/Stockholm]"),
            local_datetime("2026-03-30T04:00"),
            Full,
            "P2DT3H",
        ),
        (
            local_datetime("2026-03-30T04:00"),
            datetime("2026-03-28T01:00[Europe/Stockholm]"),
            Full,
            "P-2DT-3H",
        ),
        (
            local_datetime("2026-03-28T01:00:00.25"),
            datetime("2026-03-30T04:00:00.5[Europe/Stockholm]"),
            Full,
            "P2DT3H0.25S",
        ),
        (
            local_datetime("2026-03-07T01:00"),
            datetime("2026-03-09T04:00[America/New_York]"),
            Full,
            "P2DT3H",
        ),
        (
            local_datetime("2026-09-25T12:00"),
            datetime("2026-11-25T12:00[Europe/Stockholm]"),
            Full,
            "P2M",
        ),
        (
            datetime("2026-09-25T12:00[Europe/Stockholm]"),
            local_datetime("2026-11-25T12:00"),
            Full,
            "P2M",
        ),
        (
            datetime("2026-03-29T03:00[Europe/Stockholm]"),
            local_datetime("2026-03-28T02:30"),
            Full,
            "P-1DT-30M",
        ),
        (
            local_datetime("2026-10-24T12:00"),
            datetime("2026-10-25T03:00[CET]"),
            Full,
            "PT16H",
        ),
        // A date reads at midnight on the zoned side's timeline.
        (
            date("2026-03-28"),
            datetime("2026-03-29T04:00[CET]"),
            Full,
            "P1DT3H",
        ),
        (
            date("2026-10-24"),
            datetime("2026-10-25T03:00[CET]"),
            Full,
            "P1DT4H",
        ),
        (
            date("2026-10-24"),
            datetime("2026-10-26T00:00[Europe/Stockholm]"),
            Full,
            "P2D",
        ),
        (
            datetime("2026-10-24T05:00[Europe/Stockholm]"),
            date("2026-10-26"),
            Full,
            "P1DT19H",
        ),
        // The per-unit forms.
        (
            date("2026-03-28"),
            datetime("2026-03-29T04:00[CET]"),
            Seconds,
            "PT27H",
        ),
        (
            local_datetime("2026-03-28T01:00"),
            datetime("2026-03-30T04:00[Europe/Stockholm]"),
            Days,
            "P2D",
        ),
        (
            local_datetime("2026-09-25T12:00"),
            datetime("2026-11-25T12:00[Europe/Stockholm]"),
            Months,
            "P2M",
        ),
    ]);
}

/// A naive side inside a DST gap or overlap attaches the way the
/// construction rule reads it (ADR-0178) — a gap shifts the clock
/// forward, an overlap takes the earliest occurrence — afresh at every
/// step, so a naive start keeps its own wall clock between steps:
/// `localdatetime('2026-03-29T02:30') → Mar 30 04:00` steps one day to
/// `Mar 30 02:30` (`P1DT1H30M`), while against `Mar 30 03:00` the
/// shifted `03:30` has not been covered (`PT23H30M`). A zoned start
/// against a gap end reads the end shifted, and a midnight gap (`date`
/// in `America/Santiago`) shifts the same way. The values answered the
/// `duration.between` no-reading error before.
#[test]
fn naive_sides_attach_across_a_gap_or_overlap() {
    use BetweenUnit::*;
    assert_between_table(&[
        (
            local_datetime("2026-03-29T02:30"),
            datetime("2026-03-30T04:00[Europe/Stockholm]"),
            Full,
            "P1DT1H30M",
        ),
        (
            local_datetime("2026-03-29T02:30"),
            datetime("2026-03-30T03:00[Europe/Stockholm]"),
            Full,
            "PT23H30M",
        ),
        (
            local_datetime("2026-03-29T02:30"),
            datetime("2026-03-30T03:00[Europe/Stockholm]"),
            Days,
            "PT0S",
        ),
        (
            local_datetime("2026-03-29T02:30"),
            datetime("2026-03-30T03:00[Europe/Stockholm]"),
            Seconds,
            "PT23H30M",
        ),
        (
            local_datetime("2026-03-29T02:30"),
            datetime("2026-03-29T05:00[Europe/Stockholm]"),
            Full,
            "PT1H30M",
        ),
        (
            datetime("2026-03-28T02:30[Europe/Stockholm]"),
            local_datetime("2026-03-29T02:30"),
            Full,
            "P1D",
        ),
        // An overlap: the earliest occurrence (`02:30+02:00`).
        (
            local_datetime("2026-10-25T02:30"),
            datetime("2026-10-26T02:00[Europe/Stockholm]"),
            Full,
            "PT24H30M",
        ),
        (
            local_datetime("2026-10-25T02:30"),
            datetime("2026-10-25T02:30+01:00[Europe/Stockholm]"),
            Full,
            "PT1H",
        ),
        // A gap start against an end before it, on the same day.
        (
            local_datetime("2021-03-28T02:30"),
            datetime("2021-03-28T01:00[Europe/Stockholm]"),
            Full,
            "PT-1H-30M",
        ),
        // A midnight gap: the date reads at the shifted `01:00`.
        (
            date("2026-09-06"),
            datetime("2026-09-07T00:30[America/Santiago]"),
            Full,
            "PT23H30M",
        ),
        (
            datetime("2026-09-05T00:30[America/Santiago]"),
            date("2026-09-06"),
            Full,
            "P1DT-30M",
        ),
    ]);
}

/// Every unit step reads the stepped start afresh: a zoned start whose
/// month step lands in a DST gap is shifted forward before the day count
/// (`Jan 29 02:30 → Mar 30 03:00`, both `[Europe/Stockholm]`: two
/// months land on `Mar 29 03:30`, which `Mar 30 03:00` has not covered —
/// `P2MT23H30M`, where one month-and-day count over the original clock
/// answered `P2M1DT30M`). A naive start steps its own wall clock and
/// re-attaches, to the same answer here; the per-unit `Days` reads the
/// unstepped pair.
#[test]
fn a_month_step_into_a_gap_counts_days_from_the_shifted_clock() {
    use BetweenUnit::*;
    assert_between_table(&[
        (
            datetime("2026-01-29T02:30[Europe/Stockholm]"),
            datetime("2026-03-30T03:00[Europe/Stockholm]"),
            Full,
            "P2MT23H30M",
        ),
        (
            local_datetime("2026-01-29T02:30"),
            datetime("2026-03-30T03:00[Europe/Stockholm]"),
            Full,
            "P2MT23H30M",
        ),
        (
            datetime("2026-01-29T02:30[Europe/Stockholm]"),
            local_datetime("2026-03-30T03:00"),
            Full,
            "P2MT23H30M",
        ),
        (
            datetime("2026-01-29T02:30[Europe/Stockholm]"),
            datetime("2026-03-30T03:00[Europe/Stockholm]"),
            Days,
            "P60D",
        ),
        // Controls: the gap step's elapsed tail, and a reverse span.
        (
            datetime("2026-01-29T02:30[Europe/Stockholm]"),
            datetime("2026-03-29T05:00[Europe/Stockholm]"),
            Full,
            "P2MT1H30M",
        ),
        (
            local_datetime("2026-03-29T02:30"),
            datetime("2026-01-28T02:00[Europe/Stockholm]"),
            Full,
            "P-2M-1DT-30M",
        ),
    ]);
}

/// Controls a mixed pair already answered: a fixed-offset or UTC zoned
/// side reads the wall pair at that offset, a span away from a
/// transition is unchanged, and a local time beside a zoned datetime
/// keeps its own domain.
#[test]
fn mixed_pair_controls_stay_unchanged() {
    use BetweenUnit::*;
    assert_between_table(&[
        (
            local_datetime("2026-03-28T01:00"),
            datetime("2026-03-30T04:00+02:00"),
            Full,
            "P2DT3H",
        ),
        (
            datetime("2026-03-28T01:00-05:00"),
            local_datetime("2026-03-30T04:00"),
            Full,
            "P2DT3H",
        ),
        (
            local_datetime("2026-03-28T01:00"),
            datetime("2026-03-30T04:00Z"),
            Full,
            "P2DT3H",
        ),
        (
            local_datetime("2026-03-28T01:00"),
            datetime("2026-03-30T04:00[UTC]"),
            Full,
            "P2DT3H",
        ),
        (
            local_datetime("2026-06-01T12:00"),
            datetime("2026-06-03T15:00[Europe/Stockholm]"),
            Full,
            "P2DT3H",
        ),
        (
            local_datetime("2015-01-01T00:00"),
            datetime("2015-01-01T00:00[Europe/Stockholm]"),
            Full,
            "PT0S",
        ),
        (
            date("2026-09-01"),
            datetime("2026-11-01T00:00[CET]"),
            Full,
            "P2M",
        ),
        (
            date("2026-01-31"),
            datetime("2026-02-28T12:00[CET]"),
            Full,
            "P28DT12H",
        ),
        (
            parse_iso("localtime", "01:00").unwrap(),
            datetime("2026-03-29T04:00[Europe/Stockholm]"),
            Full,
            "PT2H",
        ),
    ]);
}
