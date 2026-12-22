//! The component-field map policy's boundary inputs (W4b): the epoch
//! spelling families, the presence notion the validator and the reader share,
//! an unreadable source field, the zero-offset rendering, the DST fall-back
//! literal resolution, the temporal fixes round 2's short-zone/epoch/
//! civil-source cases, and the literal-rejection cluster (the REL8-2577
//! offset/zone refusal and the REL8-2575 leap second — temporal string
//! literals the reference engine refuses). Each expected value
//! was verified against live
//! Neo4j 2026.09 where the reference engine defines one; the two deliberate
//! divergences (a null form/epoch sibling is ignored rather than selected)
//! are the engine's documented "a null field is ignored by every reader"
//! rule and are stated on the tests that pin them.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::{assert_ce_rejection, err_text, scalar_one, text};

/// B3: the lowercase epoch spelling is the same field as the camelCase one —
/// it selects the epoch form and takes part in the exclusion. (Neo4j agrees:
/// `datetime({epochseconds: 1})` constructs, and mixing the two spellings is
/// 22N14.)
#[test]
fn epoch_field_spellings_are_case_insensitive() {
    let mut c = connection();
    assert_eq!(
        text(&mut c, "RETURN toString(datetime({epochseconds: 1})) AS x"),
        "1970-01-01T00:00:01Z"
    );
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime({epochmillis: 2000})) AS x"
        ),
        "1970-01-01T00:00:02Z"
    );
    let err = err_text(c.query("RETURN datetime({epochSeconds: 1, epochmillis: 2}) AS x"));
    assert!(
        err.contains("epochSeconds cannot be selected together with epochMillis"),
        "{err}"
    );
}

/// B4: a source field holding a non-temporal value is the typed
/// unreadable-source rejection, never a silently absent field the
/// constructor defaults over (which answered `0000-01-01`).
#[test]
fn a_non_temporal_source_field_is_rejected() {
    let mut c = connection();
    for (query, expected) in [
        ("RETURN date({date: 42}) AS x", "Cannot get the date of: 42"),
        (
            "RETURN localdatetime({time: 42}) AS x",
            "Cannot get the time of: 42",
        ),
        (
            "RETURN datetime({year: 2020, month: 1, day: 1, time: 42}) AS x",
            "Cannot get the time of: 42",
        ),
    ] {
        let err = err_text(c.query(query));
        assert!(err.contains(expected), "{query}: {err}");
    }
}

/// B5: a null-valued form field counts as specified and takes its default, so
/// `week: null` selects the week form at week 1 (the source date's ISO
/// week-year); the same field with a value selects it at that week.
#[test]
fn a_null_form_field_selects_its_form_at_the_default() {
    let mut c = connection();
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(date({date: date('2021-01-01'), week: null})) AS x"
        ),
        "2020-01-03"
    );
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(date({date: date('2021-01-01'), week: 5})) AS x"
        ),
        "2020-01-31"
    );
}

/// B6: the validator answers which epoch field is present and the reader
/// reads exactly that one. A null-valued epoch key is a source the engine
/// cannot construct, so it fails beside a valued sibling.
#[test]
fn the_selected_epoch_field_is_the_one_read() {
    let mut c = connection();
    assert_ce_rejection(
        &mut c,
        "RETURN datetime({epochMillis: null, epochSeconds: 5}) AS x",
        "Cannot construct epochMillis from: NO_VALUE",
        "ArgumentError",
    );
    assert_eq!(
        text(&mut c, "RETURN toString(datetime({epochseconds: 5})) AS x"),
        "1970-01-01T00:00:05Z"
    );
}

/// B8: one zero-offset rule — the accessors spell a zero offset `Z`, the same
/// spelling the ISO suffix uses, while a non-zero offset keeps its numeric
/// form (verified against Neo4j 2026.09).
#[test]
fn the_timezone_accessor_renders_a_zero_offset_as_z() {
    let mut c = connection();
    for query in [
        "time('12:00Z').timezone",
        "time('12:00+00:00').timezone",
        "time('12:00').timezone",
    ] {
        assert_eq!(
            scalar_one(&mut c, &format!("RETURN {query} AS x")),
            Value::String("Z".into()),
            "{query}"
        );
    }
    assert_eq!(
        scalar_one(&mut c, "RETURN time('12:00+01:00').timezone AS x"),
        Value::String("+01:00".into())
    );
    assert_eq!(
        scalar_one(&mut c, "RETURN time('12:00Z').offset AS x"),
        Value::String("Z".into())
    );
}

/// RB1: a short zone name (`CET`) is a tz-database name on every map form.
/// The component-field path used to parse it as a numeric offset, so the
/// calendar-fields form failed `invalid timezone offset 'CET'` while the
/// clock form constructed — one typed variant, two meanings. Both forms now
/// construct through the one zone seam (Neo4j 2026.09 answers
/// `time({hour: 12, timezone: 'CET'})` as `12:00:00+01:00`).
#[test]
fn a_short_zone_name_resolves_on_every_map_form() {
    let mut c = connection();
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(time({hour: 12, timezone: 'CET'})) AS x"
        ),
        "12:00:00+01:00"
    );
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime({year: 2020, month: 1, day: 1, timezone: 'CET'})) AS x"
        ),
        // A named zone keeps its id (ADR-0856): `CET` brackets like any region.
        "2020-01-01T00:00:00+01:00[CET]"
    );
}

/// RB2: a proleptic civil datetime supplies its own time of day as a
/// `time`/`datetime` source; it used to fall through the reader's missing
/// civil arm and silently default to midnight. Its date half stays
/// unrepresentable as a `NaiveDate`, so the date reader answers the authored
/// unreadable-source rejection. The nine-digit bound the literal parse caps
/// is the widest civil year a literal can spell (REL8-2831); any year past
/// chrono's range carries the same civil arm, so the bound's own edge
/// exercises it.
#[test]
fn a_civil_datetime_source_supplies_its_time_but_not_a_date() {
    let mut c = connection();
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN time(localdatetime('+999999999-01-01T12:30')).hour AS x",
        ),
        Value::Int(12)
    );
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(localtime({time: localdatetime('+999999999-01-01T12:30')})) AS x"
        ),
        "12:30:00"
    );
    let err =
        err_text(c.query("RETURN date({date: localdatetime('+999999999-01-01T12:30')}) AS x"));
    assert!(err.contains("Cannot get the date of: +999999999"), "{err}");
}

/// RB3: a null-valued epoch spelling is a source key the engine rejects, like
/// Neo4j, whatever component fields sit beside it.
#[test]
fn a_null_epoch_field_is_rejected_beside_component_fields() {
    let mut c = connection();
    assert_ce_rejection(
        &mut c,
        "RETURN datetime({epochMillis: null, year: 2020, month: 1, day: 1}) AS x",
        "Cannot construct epochMillis from: NO_VALUE",
        "ArgumentError",
    );
}

/// RB4: a `localtime` literal never carries an offset; its own parser says
/// so with the local kind's unparseable-text rejection, instead of the
/// kind falling through a shared guard into `unknown temporal kind
/// localtime`.
#[test]
fn localtime_rejects_an_offset_with_its_own_parse_error() {
    let mut c = connection();
    let err = err_text(c.query("RETURN localtime('12:00+01:00') AS x"));
    assert!(
        err == "syntax error: Text cannot be parsed to a LocalTime",
        "{err}"
    );
    assert!(!err.contains("unknown temporal kind"), "{err}");
    // The offset-carrying `time` literal still parses.
    assert_eq!(
        text(&mut c, "RETURN toString(time('12:00+01:00')) AS x"),
        "12:00:00+01:00"
    );
}

/// A `localdatetime` literal carrying an offset or a zone is a parse
/// error, never the wall clock with the zone silently dropped (the
/// reference engine refuses the text). The offset-free literal parses,
/// and the zoned kinds keep the offsets the local kind refuses.
#[test]
fn a_localdatetime_literal_rejects_an_offset_or_zone() {
    let mut c = connection();
    for literal in [
        "localdatetime('2024-02-29T10:15+02:00')",
        "localdatetime('2024-02-29T10:15-02:00')",
        "localdatetime('2024-02-29T10:15-02')",
        "localdatetime('2024-02-29T10:15Z')",
        "localdatetime('2024-02-29T10:15+01:00[Europe/Stockholm]')",
    ] {
        let err = err_text(c.query(&format!("RETURN {literal} AS x")));
        assert!(
            err == "syntax error: Text cannot be parsed to a LocalDateTime",
            "{literal}: {err}"
        );
    }
    // The offset-free literal parses; the zoned kinds keep the offset.
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(localdatetime('2024-02-29T10:15')) AS x"
        ),
        "2024-02-29T10:15:00"
    );
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime('2024-02-29T10:15+02:00')) AS x"
        ),
        "2024-02-29T10:15:00+02:00"
    );
    assert_eq!(
        text(&mut c, "RETURN toString(time('10:15+02:00')) AS x"),
        "10:15:00+02:00"
    );
}

/// RB5: a user-controlled offset field can saturate the signed total to
/// `i64::MIN`, whose `abs()` panics in debug builds. The magnitude check is a
/// typed rejection, never an engine panic.
#[test]
fn an_extreme_offset_is_a_typed_rejection_not_a_panic() {
    let mut c = connection();
    let err = err_text(c.query("RETURN datetime('2020-01-01T00:00-9223372036854775807:01') AS x"));
    assert!(err.contains("invalid timezone offset"), "{err}");
}

/// RB7: the epoch arm applies its component overrides over the instant's wall
/// clock in the resolved zone — the behavior `validate_epoch` documents and
/// Neo4j 2026.09 answers (`{epochSeconds: 0, year: 2020}` is
/// `2020-01-01T00:00Z`; `{epochMillis: 0, minute: 5, timezone: '+02:00'}` is
/// `1970-01-01T02:05+02:00`).
#[test]
fn epoch_component_fields_override_the_instant() {
    let mut c = connection();
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime({epochSeconds: 0, year: 2020})) AS x"
        ),
        "2020-01-01T00:00:00Z"
    );
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime({epochMillis: 0, minute: 5, timezone: '+02:00'})) AS x"
        ),
        "1970-01-01T02:05:00+02:00"
    );
}

/// C5: one stored zero offset has one spelling — a winter IANA wall clock
/// renders `Z[Europe/London]` (Neo4j 2026.09), a zero fixed offset answers
/// `Z` through the `timezone` accessor, and a `GMT` spelling keeps its own
/// text (Neo4j answers `GMT`).
#[test]
fn a_zero_offset_has_one_spelling() {
    let mut c = connection();
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime('2020-01-01T00:00[Europe/London]')) AS x"
        ),
        "2020-01-01T00:00:00Z[Europe/London]"
    );
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN datetime({year: 2020, month: 1, day: 1, timezone: '+00:00'}).timezone AS x",
        ),
        Value::String("Z".into())
    );
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN datetime({year: 2020, month: 1, day: 1, timezone: 'GMT'}).timezone AS x",
        ),
        Value::String("GMT".into())
    );
}

/// LABS-871: the offset grammar `parse_offset` owns carries at most one
/// leading sign; a second leading sign is the typed `invalid timezone
/// offset` rejection, never a sign silently folded away: `--01:00` used
/// to construct `-01:00` and `+-01:00` used to construct `+01:00`, on
/// the map form and the `UTC`/`GMT`-prefixed form alike. A `+-` literal
/// tail rejects through the same offset grammar; a `--` literal tail
/// never reaches it — the literal split declines a dash not preceded by
/// a digit, so the naive-body parse answers first.
#[test]
fn a_second_leading_sign_in_an_offset_is_a_typed_rejection() {
    let mut c = connection();
    for expr in [
        "datetime({year: 2020, month: 1, day: 1, timezone: '--01:00'})",
        "datetime({year: 2020, month: 1, day: 1, timezone: '+-01:00'})",
        "datetime({year: 2020, month: 1, day: 1, timezone: '++01:00'})",
        "datetime({year: 2020, month: 1, day: 1, timezone: '-+01:00'})",
        "datetime({year: 2020, month: 1, day: 1, timezone: 'UTC+-01:00'})",
        "datetime('2020-01-01T00:00:00+-01:00')",
        "time('12:00:00+-01:00')",
    ] {
        let err = err_text(c.query(&format!("RETURN {expr} AS x")));
        assert!(err.contains("invalid timezone offset"), "{expr}: {err}");
    }
    // A `--` literal tail never reaches the offset grammar: the literal
    // split declines it, so the body parse's own error answers.
    let err = err_text(c.query("RETURN datetime('2020-01-01T00:00:00--01:00') AS x"));
    assert!(
        err == "syntax error: Text cannot be parsed to a DateTime",
        "{err}"
    );
    // The single-sign forms still construct on both the map and literal
    // spellings.
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime({year: 2020, month: 1, day: 1, timezone: '-01:00'})) AS x"
        ),
        "2020-01-01T00:00:00-01:00"
    );
    assert_eq!(
        text(&mut c, "RETURN toString(time('12:00:00-01:00')) AS x"),
        "12:00:00-01:00"
    );
}

/// A zoned datetime literal whose wall clock occurs twice on a DST
/// fall-back night resolves at the earlier, pre-transition occurrence
/// when the literal writes no offset — the java.time rule the reference
/// engine answers (`2024-10-27T01:30[Europe/London]` is the `+01:00`
/// half, `2024-11-03T01:30[America/New_York]` the `-04:00` half); the
/// offset naming the later occurrence still selects it, a spring-forward
/// gap keeps its forward shift, and an unambiguous wall clock on the same
/// night keeps its single offset.
#[test]
fn a_dst_fall_back_literal_resolves_the_earlier_occurrence() {
    let mut c = connection();
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime('2024-10-27T01:30[Europe/London]')) AS x"
        ),
        "2024-10-27T01:30:00+01:00[Europe/London]"
    );
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime('2024-11-03T01:30[America/New_York]')) AS x"
        ),
        "2024-11-03T01:30:00-04:00[America/New_York]"
    );
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime('2024-10-27T01:30+00:00[Europe/London]')) AS x"
        ),
        "2024-10-27T01:30:00Z[Europe/London]"
    );
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime('2024-03-31T02:30[Europe/Stockholm]')) AS x"
        ),
        "2024-03-31T03:30:00+02:00[Europe/Stockholm]"
    );
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime('2024-10-27T00:30[Europe/London]')) AS x"
        ),
        "2024-10-27T00:30:00+01:00[Europe/London]"
    );
}

/// REL8-2575: a leap second — second-of-minute 60 — is rejected in every
/// temporal literal kind with the reference engine's message (its
/// `SecondOfMinute` range is 0 - 59; the engine used to decode the text
/// and keep the invalid `:60` time, printing `00:00:60`). A static
/// literal carries the compile-time syntax-error class — the reference
/// engine's own class for the fault — and a value-time spelling rejects
/// at run time with the same detail. The `:59` control keeps its value.
#[test]
fn a_leap_second_literal_is_rejected_with_the_reference_message() {
    let mut c = connection();
    for expr in [
        "localtime('00:00:60')",
        "time('00:00:60')",
        "localdatetime('2024-02-29T23:59:60')",
        "datetime('2024-02-29T23:59:60')",
    ] {
        let err = err_text(c.query(&format!("RETURN {expr} AS x")));
        assert!(
            err.contains("Invalid value for SecondOfMinute (valid values 0 - 59): 60"),
            "{expr}: {err}"
        );
    }
    // The static literal fails the front end's class: the compile-time
    // syntax error the reference engine reports for the same fault.
    let err = err_text(c.query("RETURN localtime('00:00:60') AS x"));
    assert!(err.starts_with("syntax error"), "{err}");
    // A run-time spelling — the text arriving by a variable — still
    // rejects, with the same detail.
    let err = err_text(c.query("WITH '00:00:60' AS s RETURN localtime(s) AS x"));
    assert!(
        err.contains("Invalid value for SecondOfMinute (valid values 0 - 59): 60"),
        "{err}"
    );
    // The in-range control keeps its value.
    assert_eq!(
        text(&mut c, "RETURN toString(localtime('00:00:59')) AS x"),
        "00:00:59"
    );
}

/// REL8-2573: a present sub-second field replaces — never adds to — the
/// sub-second part of the base a temporal map constructs over, because the
/// reference engine assigns all sub-second groups in one step with an
/// absent group reading as zero. An `epochMillis` instant therefore
/// contributes only its whole seconds once a group is named (live Neo4j
/// 2026.11: `datetime({epochMillis: 3, nanosecond: 2})` is
/// `.000000002`, `datetime({epochMillis: 3, microsecond: 2})` is
/// `.000002`); with no sub-second field the instant's own part carries
/// (`.003`), and an `epochSeconds` instant has no sub-second part to
/// lose. The same replace rule answers a truncation: the unit keeps the
/// groups at its own granularity while a finer extras field refines
/// below them (Neo4j: `{truncate: 'millisecond', microsecond: 5}` over
/// `.123456789` is `.123005`), and a group at or above the unit replaces
/// the whole part (Neo4j: `{truncate: 'microsecond', millisecond: 5}` is
/// `.005`).
#[test]
fn subsecond_map_fields_replace_the_base_subsecond_part() {
    let mut c = connection();
    // The epoch instant contributes only its whole seconds.
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime({epochMillis: 3, nanosecond: 2})) AS x"
        ),
        "1970-01-01T00:00:00.000000002Z"
    );
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime({epochMillis: 3, microsecond: 2})) AS x"
        ),
        "1970-01-01T00:00:00.000002Z"
    );
    // Controls: no sub-second field carries the instant's own part, and
    // an epochSeconds instant is unchanged either way.
    assert_eq!(
        text(&mut c, "RETURN toString(datetime({epochMillis: 3})) AS x"),
        "1970-01-01T00:00:00.003Z"
    );
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(datetime({epochSeconds: 1, nanosecond: 5})) AS x"
        ),
        "1970-01-01T00:00:01.000000005Z"
    );
    // The replace rule holds over an embedded source's part, too.
    assert_eq!(
        text(
            &mut c,
            "RETURN toString(localtime({time: localtime('12:30:30.5'), nanosecond: 2})) AS x"
        ),
        "12:30:30.000000002"
    );
    // A truncation keeps the groups its unit names; a finer field
    // refines below them, a field at or above the unit replaces the
    // whole part.
    let dt = "datetime('2020-01-01T12:30:30.123456789+01:00')";
    assert_eq!(
        text(
            &mut c,
            &format!(
                "RETURN toString(datetime.truncate('millisecond', {dt}, {{microsecond: 5}})) AS x"
            )
        ),
        "2020-01-01T12:30:30.123005+01:00"
    );
    assert_eq!(
        text(
            &mut c,
            &format!(
                "RETURN toString(datetime.truncate('microsecond', {dt}, {{millisecond: 5}})) AS x"
            )
        ),
        "2020-01-01T12:30:30.005+01:00"
    );
}
