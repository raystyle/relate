//! The named-constructor suite: `construct_named`'s arity and
//! `(value, pattern)` operand contract, and the component-map construction
//! tests. Split out of `tests.rs` by the file-size gate; the map *policy*
//! stays in `tests_fields.rs`.

use super::test_support::{component_map, EPOCH_REF_MILLIS, EPOCH_REF_SECONDS};
use super::*;

/// A constructor call with more than the two grammar arguments is a typed
/// arity error instead of a construction over the first argument; the
/// zero-, one- and two-argument forms keep constructing.
#[test]
fn construct_named_rejects_more_than_two_arguments() {
    let value = Value::String("2024-06-27".into());
    let pattern = Value::String("yyyy-MM-dd".into());
    let extra = Value::String("extra".into());
    for name in ["date", "LOCAL_TIME", "zoned_datetime", "duration"] {
        let err = construct_named(name, &[value.clone(), pattern.clone(), extra.clone()])
            .expect_err("three arguments must be rejected");
        assert!(
            err.to_string().contains("InvalidNumberOfArguments"),
            "{name}: {err}"
        );
    }
    assert!(construct_named("date", &[]).is_ok(), "the clock form");
    assert!(construct_named("date", std::slice::from_ref(&value)).is_ok());
    assert!(construct_named("date", &[value, pattern]).is_ok());
}

/// The CIP-228 `(value, pattern)` operand faults split by side, as live
/// does (probed 2026-11-20 on 2026.10.1): a non-STRING value is the call's
/// own failure — the `ProcedureCallFailed` class, 42001 — while a
/// non-STRING pattern stays the runtime Type mismatch.
#[test]
fn pattern_form_operand_faults_split_by_side() {
    let err = construct_named(
        "duration",
        &[Value::Int(123), Value::String("s 'seconds'".into())],
    )
    .expect_err("a non-string value must fail the call");
    assert!(matches!(err, Error::ProcedureCall(_)), "{err}");
    let err = construct_named("date", &[Value::String("20150721".into()), Value::Int(42)])
        .expect_err("a non-string pattern must fail the call");
    assert!(matches!(err, Error::InvalidArgumentType(_)), "{err}");
}

/// The whole runtime `Invalid call signature` family reports the call's own
/// failure — live's `ProcedureCallFailed` class under 42001 (each shape
/// live-probed 2026-11-20 on 2026.10.1): the one-argument constructors'
/// non-temporal and duration operands, and `duration()`'s unconstructible
/// argument.
#[test]
fn call_signature_faults_report_the_procedure_class() {
    let duration = construct_named("duration", &[Value::String("P1D".into())])
        .expect("duration('P1D') must construct");
    let cases: [(&str, Vec<Value>); 4] = [
        ("duration", vec![Value::Int(123)]),
        ("date", vec![Value::Int(123)]),
        ("localdatetime", vec![Value::Int(123)]),
        ("date", vec![duration]),
    ];
    for (name, vals) in cases {
        let err = construct_named(name, &vals).expect_err("the call must fail");
        assert!(matches!(err, Error::ProcedureCall(_)), "{name}: {err}");
    }
}

/// The direct constructors reject `null` uniformly — every clock kind's one
/// shared `Invalid call signature` rejection, the family enumerated from the
/// canonical kind table with its spelling from `ClockKind::name`. The
/// executor's `temporal_construct` short-circuits a null argument to `null`
/// before any constructor runs, so `date(null)` stays null at the Cypher
/// level.
#[test]
fn every_clock_constructor_rejects_null() {
    for kind in ClockKind::all() {
        assert_eq!(
            super::construct::construct(kind, Some(&Value::Null)),
            Err(Error::procedure_call(format!(
                "Invalid call signature: {}()",
                kind.name()
            )))
        );
    }
}

/// LABS-711: a temporal component map's fields are integer-typed. A present
/// non-integer (string/bool/list/integral float) is Neo4j's non-assignable
/// component error — the `ArgumentError` class (22G06), naming the field —
/// never a silently absent field (`date({year: 2000, month: 'x'})` used to
/// answer 2000-01-01).
#[test]
fn temporal_map_non_integer_components_are_typed_errors() {
    let string = || Value::String("x".into());
    let list = || Value::List(vec![Value::Int(1), Value::Int(2)].into());
    let cases: Vec<(&str, Result<Temporal, Error>, &str)> = vec![
        (
            "date month",
            construct_date(Some(&component_map(&[
                ("year", Value::Int(2000)),
                ("month", string()),
            ]))),
            "cannot assign 'month' of a STRING",
        ),
        (
            "date week",
            construct_date(Some(&component_map(&[
                ("year", Value::Int(2000)),
                ("week", string()),
            ]))),
            "cannot assign 'week' of a STRING",
        ),
        (
            "date float year",
            construct_date(Some(&component_map(&[("year", Value::Float(2000.0))]))),
            "cannot assign 'year' of a FLOAT",
        ),
        (
            "localtime minute",
            construct_localtime(Some(&component_map(&[
                ("hour", Value::Int(12)),
                ("minute", list()),
            ]))),
            "cannot assign 'minute' of a LIST",
        ),
        (
            "datetime hour",
            construct_datetime(Some(&component_map(&[
                ("year", Value::Int(2000)),
                ("month", Value::Int(1)),
                ("day", Value::Int(1)),
                ("hour", Value::Bool(true)),
            ]))),
            "cannot assign 'hour' of a BOOLEAN",
        ),
        (
            "localdatetime nanosecond",
            construct_localdatetime(Some(&component_map(&[
                ("year", Value::Int(2000)),
                ("month", Value::Int(1)),
                ("day", Value::Int(1)),
                ("hour", Value::Int(12)),
                ("minute", Value::Int(0)),
                ("second", Value::Int(0)),
                ("nanosecond", Value::Bool(true)),
            ]))),
            "cannot assign 'nanosecond' of a BOOLEAN",
        ),
    ];
    for (case, outcome, expected) in cases {
        let err = outcome.expect_err("a non-integer component must be rejected");
        assert!(
            matches!(err, Error::ArgumentError(_)),
            "{case}: the class must be ArgumentError (22G06), got {err:?}"
        );
        assert!(err.to_string().contains(expected), "{case}: {err}");
    }
}

/// LABS-711: sub-second fields are range-checked per field, and the finer
/// fields' bounds narrow when a coarser sibling is present (`validNano`):
/// millisecond 0..999; microsecond 0..999 beside milliseconds else
/// 0..999_999; nanosecond 0..999 beside microseconds, 0..999_999 beside
/// milliseconds, else 0..999_999_999.
#[test]
fn temporal_map_subsecond_fields_are_range_checked() {
    let time = |entries: &[(&str, Value)]| {
        let mut all = vec![
            ("hour", Value::Int(1)),
            ("minute", Value::Int(1)),
            ("second", Value::Int(1)),
        ];
        all.extend_from_slice(entries);
        construct_time(Some(&component_map(&all)))
    };
    for entries in [
        vec![("millisecond", Value::Int(-1))],
        vec![("millisecond", Value::Int(1000))],
        vec![
            ("millisecond", Value::Int(0)),
            ("microsecond", Value::Int(1000)),
        ],
        vec![
            ("millisecond", Value::Int(0)),
            ("nanosecond", Value::Int(1_000_000)),
        ],
        vec![
            ("microsecond", Value::Int(0)),
            ("nanosecond", Value::Int(1000)),
        ],
        vec![("microsecond", Value::Int(1_000_000))],
        vec![("nanosecond", Value::Int(1_000_000_000))],
    ] {
        assert!(time(&entries).is_err(), "{entries:?}");
    }
    assert!(time(&[
        ("millisecond", Value::Int(999)),
        ("microsecond", Value::Int(999)),
        ("nanosecond", Value::Int(999)),
    ])
    .is_ok());
}

/// LABS-711 review: a quarter outside 1..=4 (including `quarter: 0`) reaches
/// the typed `invalid date` error instead of being clamped to January, and a
/// negative `dayOfQuarter` is rejected before the `u64` conversion can lose
/// its sign.
#[test]
fn temporal_map_quarter_components_are_validated() {
    assert!(construct_date(Some(&component_map(&[
        ("year", Value::Int(2020)),
        ("quarter", Value::Int(0)),
    ])))
    .is_err());
    assert!(construct_date(Some(&component_map(&[
        ("year", Value::Int(2020)),
        ("quarter", Value::Int(1)),
        ("dayOfQuarter", Value::Int(-1)),
    ])))
    .is_err());
}

/// A null-valued component beside a `date` source overrides the source's
/// component with the unit's default, as the reference engine reads it
/// (live-verified on 2026.11.0: `date({date: 2024-05-06, day: null})` is
/// `2024-05-01`). The old null-is-absent rule answered the source's own day.
#[test]
fn a_null_component_beside_a_date_source_resets_to_its_default() {
    let date = Value::temporal(parse_iso("date", "2024-05-06").unwrap());
    let reset = construct_date(Some(&component_map(&[
        ("date", date),
        ("day", Value::Null),
    ])))
    .unwrap();
    assert_eq!(reset.iso_string(), "2024-05-01");
}

/// A `datetime`/`localdatetime` needs a time-bearing source; a date (or a
/// bare time) cannot be widened into one — the `cannot convert to …`
/// typed rejection.
#[test]
fn datetime_kinds_need_a_time_bearing_source() {
    let date = Value::temporal(parse_iso("date", "1984-02-11").unwrap());
    let time = Value::temporal(parse_iso("localtime", "12:00").unwrap());
    for rejected in [
        construct_datetime(Some(&date)),
        construct_localdatetime(Some(&date)),
        construct_datetime(Some(&time)),
        construct_localdatetime(Some(&time)),
    ] {
        let err = rejected.expect_err("a time-incompatible source must be rejected");
        assert!(matches!(err, Error::Type(_)), "{err}");
    }
    let local = Value::temporal(parse_iso("localdatetime", "1984-02-11T12:00").unwrap());
    assert!(construct_datetime(Some(&local)).is_ok());
}

/// LABS-785: `datetime({datetime: x})` keeps `x`'s instant and offset even
/// when its wall clock is the ambiguous half of a fall-back overlap; an
/// explicit `timezone` converts that same instant, and changing a date field
/// re-resolves the new wall clock in the zone.
#[test]
fn datetime_from_a_datetime_source_keeps_its_offset() {
    let x = parse_iso("datetime", "2025-10-26T02:30:00+01:00[Europe/Stockholm]").unwrap();
    let source = || Value::temporal(x.clone());
    assert_eq!(
        construct_datetime(Some(&component_map(&[("datetime", source())])))
            .unwrap()
            .iso_string(),
        "2025-10-26T02:30+01:00[Europe/Stockholm]"
    );
    assert_eq!(
        construct_datetime(Some(&component_map(&[
            ("datetime", source()),
            ("timezone", Value::String("UTC".into())),
        ])))
        .unwrap()
        .iso_string(),
        "2025-10-26T01:30Z[UTC]"
    );
    // An override that moves the wall clock off the overlap resolves the
    // zone's own offset for that date.
    assert_eq!(
        construct_datetime(Some(&component_map(&[
            ("datetime", source()),
            ("year", Value::Int(2024)),
        ])))
        .unwrap()
        .iso_string(),
        "2024-10-26T02:30+02:00[Europe/Stockholm]"
    );
}

/// F-1-27: a `timezone` map field that is not a string is a typed error, not
/// a silent UTC default; the field's absence stays the documented UTC
/// default.
#[test]
fn datetime_map_timezone_must_be_a_string() {
    assert_eq!(
        construct_datetime(Some(&component_map(&[
            ("year", Value::Int(1984)),
            ("month", Value::Int(11)),
            ("day", Value::Int(11)),
            ("hour", Value::Int(12)),
            ("timezone", Value::Int(42)),
        ]))),
        Err(Error::argument_error("timezone must be STRING"))
    );
    let d = construct_datetime(Some(&component_map(&[
        ("year", Value::Int(1984)),
        ("month", Value::Int(11)),
        ("day", Value::Int(11)),
        ("hour", Value::Int(12)),
    ])))
    .unwrap();
    // One zero-offset rule: both accessors spell a zero offset `Z`, like the
    // ISO suffix (verified against Neo4j 2026.09).
    assert_eq!(d.component("timezone"), Ok(Value::String("Z".into())));
    assert_eq!(d.component("offset"), Ok(Value::String("Z".into())));
}

/// LABS-261: `epochMillis`/`epochSeconds` map fields construct the temporal
/// value from the instant they name — the shared reference instant, so
/// constructor and accessor round-trip each other.
#[test]
fn datetime_from_epoch_millis_and_epoch_seconds_map_fields() {
    let cases: [(&str, i64, &str); 2] = [
        ("epochMillis", EPOCH_REF_MILLIS, "1984-11-11T11:31:14.645Z"),
        ("epochSeconds", EPOCH_REF_SECONDS, "1984-11-11T11:31:14Z"),
    ];
    for (field, value, iso) in cases {
        let built =
            construct_datetime(Some(&component_map(&[(field, Value::Int(value))]))).unwrap();
        // Compare on the ISO rendering: the constructor records the UTC zone
        // spelling explicitly, `parse_iso` leaves it unset, but both
        // render "Z".
        assert_eq!(built.iso_string(), iso, "{field}");
        assert_eq!(built.component(field), Ok(Value::Int(value)), "{field}");
    }
}

/// An explicit `timezone` converts the named instant into that zone.
#[test]
fn datetime_from_epoch_millis_with_timezone() {
    let dt = construct_datetime(Some(&component_map(&[
        ("epochMillis", Value::Int(EPOCH_REF_MILLIS)),
        ("timezone", Value::String("Europe/Stockholm".into())),
    ])))
    .unwrap();
    assert_eq!(dt.component("offset"), Ok(Value::String("+01:00".into())));
    assert_eq!(
        dt.component("epochMillis"),
        Ok(Value::Int(EPOCH_REF_MILLIS))
    );
}

/// REL8-2573: a present sub-second field names the whole sub-second part —
/// the groups replace the base's part, they do not add to it. The
/// reference engine assigns all sub-second groups in one step with an
/// absent group reading as zero, so an `epochMillis` instant contributes
/// only its whole seconds once a group is named (live Neo4j 2026.11:
/// `datetime({epochMillis: 3, nanosecond: 2})` is `.000000002`, never the
/// milliseconds-plus-nanoseconds `.003000002`). With no sub-second field
/// the instant's own part carries, and an `epochSeconds` instant — no
/// sub-second part of its own — is unchanged either way.
#[test]
fn subsecond_fields_replace_the_epoch_subsecond_part() {
    let epoch_millis = |entries: &[(&str, Value)]| {
        let mut all = vec![("epochMillis", Value::Int(3))];
        all.extend_from_slice(entries);
        construct_datetime(Some(&component_map(&all)))
            .unwrap()
            .iso_string()
    };
    assert_eq!(
        epoch_millis(&[("nanosecond", Value::Int(2))]),
        "1970-01-01T00:00:00.000000002Z"
    );
    assert_eq!(
        epoch_millis(&[("microsecond", Value::Int(2))]),
        "1970-01-01T00:00:00.000002Z"
    );
    assert_eq!(
        epoch_millis(&[("millisecond", Value::Int(5))]),
        "1970-01-01T00:00:00.005Z"
    );
    // All three groups sum as the whole part.
    assert_eq!(
        epoch_millis(&[
            ("millisecond", Value::Int(1)),
            ("microsecond", Value::Int(2)),
            ("nanosecond", Value::Int(3)),
        ]),
        "1970-01-01T00:00:00.001002003Z"
    );
    // No sub-second field: the instant's own part carries.
    assert_eq!(epoch_millis(&[]), "1970-01-01T00:00:00.003Z");
    // The epochSeconds control: no sub-second part of its own, so the
    // field's contribution is the same under either rule.
    assert_eq!(
        construct_datetime(Some(&component_map(&[
            ("epochSeconds", Value::Int(1)),
            ("nanosecond", Value::Int(5)),
        ])))
        .unwrap()
        .iso_string(),
        "1970-01-01T00:00:01.000000005Z"
    );
    // The replace rule holds on the converted wall clock of a named zone.
    assert_eq!(
        construct_datetime(Some(&component_map(&[
            ("epochMillis", Value::Int(EPOCH_REF_MILLIS)),
            ("nanosecond", Value::Int(2)),
            ("timezone", Value::String("Europe/Stockholm".into())),
        ])))
        .unwrap()
        .iso_string(),
        "1984-11-11T12:31:14.000000002+01:00[Europe/Stockholm]"
    );
}

/// The replace rule is the one sub-second policy, so it holds over an
/// embedded source exactly as over an epoch instant (the epoch form's
/// instant is only that form's source): the groups name the source's
/// whole sub-second part, never an increment on it.
#[test]
fn subsecond_fields_replace_a_source_subsecond_part() {
    let source = || Value::temporal(parse_iso("localdatetime", "2020-01-01T12:30:30.5").unwrap());
    assert_eq!(
        construct_localdatetime(Some(&component_map(&[
            ("datetime", source()),
            ("nanosecond", Value::Int(2)),
        ])))
        .unwrap()
        .iso_string(),
        "2020-01-01T12:30:30.000000002"
    );
    // No sub-second field: the source's part carries.
    assert_eq!(
        construct_localdatetime(Some(&component_map(&[("datetime", source())])))
            .unwrap()
            .iso_string(),
        "2020-01-01T12:30:30.5"
    );
}

/// Only `datetime` has the epoch-map form: every other constructor rejects
/// an epoch field the way the reference engine does (`Not supported:
/// epochMillis`), instead of reading the same instant at a coarser kind.
#[test]
fn non_datetime_kinds_reject_epoch_millis() {
    let ms = component_map(&[("epochMillis", Value::Int(EPOCH_REF_MILLIS))]);
    for rejected in [
        construct_date(Some(&ms)),
        construct_localdatetime(Some(&ms)),
        construct_time(Some(&ms)),
        construct_localtime(Some(&ms)),
    ] {
        let err = rejected.expect_err("an epoch map is datetime-only");
        assert!(
            matches!(err, Error::Type(_)),
            "the 22G05 Not-supported rejection, got {err:?}"
        );
    }
}

/// An epoch instant outside chrono's timestamp range but inside the
/// civil family's (TCK ±999999999) constructs the far-year value
/// (ADR-0683; live 2026.10.1 accepts it too); one past the civil range —
/// reachable through `epochSeconds`, whose i64 seconds span ~292 billion
/// years — is the typed out-of-range rejection, not a panic.
#[test]
fn epoch_fields_out_of_range_error() {
    let far = construct_datetime(Some(&component_map(&[(
        "epochMillis",
        Value::Int(i64::MAX),
    )])))
    .expect("i64 millis stay inside the civil year range");
    assert!(matches!(far, Temporal::CivilZoned(_)), "{far:?}");
    let secs = component_map(&[("epochSeconds", Value::Int(i64::MAX))]);
    let err = construct_datetime(Some(&secs)).expect_err("an epoch past the civil range must fail");
    assert!(matches!(err, Error::ArgumentError(_)), "{err}");
}

/// Non-integer epoch values are a typed error, not a silent default.
#[test]
fn epoch_fields_must_be_integers() {
    let ms = component_map(&[("epochMillis", Value::Float(469020674.645))]);
    let err = construct_datetime(Some(&ms)).expect_err("a non-integer epoch must be rejected");
    assert!(
        matches!(err, Error::ArgumentError(_)),
        "the 22G06 integer rejection, got {err:?}"
    );
}

/// A `time` key holding null on the `datetime` component map is the time
/// source the reference engine cannot construct — the `ArgumentError`
/// `Cannot construct time from: NO_VALUE` — never a silently absent field
/// defaulting to midnight or reading the clock. Every map route carries it:
/// the component fields, the epoch form (the far civil instant included) and
/// the clock reading.
#[test]
fn datetime_rejects_a_null_time_source() {
    let date = Value::temporal(parse_iso("date", "2024-02-29").unwrap());
    for entries in [
        vec![("date", date.clone()), ("time", Value::Null)],
        vec![("year", Value::Int(2024)), ("time", Value::Null)],
        vec![
            ("date", date),
            ("time", Value::Null),
            ("timezone", Value::String("+01:00".into())),
        ],
        vec![("epochSeconds", Value::Int(0)), ("time", Value::Null)],
        // A far epoch instant takes the civil route, which reads no
        // validator of its own.
        vec![("epochMillis", Value::Int(i64::MAX)), ("time", Value::Null)],
        // The only non-null sibling is the zone: the clock-reading form.
        vec![
            ("time", Value::Null),
            ("timezone", Value::String("+01:00".into())),
        ],
    ] {
        assert_eq!(
            construct_datetime(Some(&component_map(&entries))),
            Err(Error::argument_error(
                "Cannot construct time from: NO_VALUE"
            )),
            "{entries:?}"
        );
    }
}

/// The `datetime` null-time rejection is strictly a present key holding null: the
/// absent `time` key keeps the midnight default, a non-null source keeps
/// its own reading, and the other null components keep the null-is-absent
/// rule.
#[test]
fn datetime_null_time_rejection_is_present_key_only() {
    let date = Value::temporal(parse_iso("date", "2024-02-29").unwrap());
    let absent = construct_datetime(Some(&component_map(&[("date", date.clone())]))).unwrap();
    assert_eq!(absent.iso_string(), "2024-02-29T00:00Z");
    let timed = construct_datetime(Some(&component_map(&[
        ("date", date),
        (
            "time",
            Value::temporal(parse_iso("localtime", "12:30").unwrap()),
        ),
    ])))
    .unwrap();
    assert_eq!(timed.iso_string(), "2024-02-29T12:30Z");
    let null_month = construct_datetime(Some(&component_map(&[
        ("year", Value::Int(2024)),
        ("month", Value::Null),
    ])))
    .unwrap();
    assert_eq!(null_month.iso_string(), "2024-01-01T00:00Z");
    // A null source key is the source rejection even alone: Neo4j selects
    // the source by the key (`datetime({date: null})` is 22N25).
    assert_eq!(
        construct_datetime(Some(&component_map(&[("time", Value::Null)]))),
        Err(Error::argument_error(
            "Cannot construct time from: NO_VALUE"
        ))
    );
}

/// `localdatetime` shares the datetime builder's rule: a `time` key holding
/// null is the time source the reference engine cannot construct — the
/// `ArgumentError` `Cannot construct local time from: NO_VALUE` — on every
/// route, including beside a component field.
#[test]
fn localdatetime_rejects_a_null_time_source() {
    let date = Value::temporal(parse_iso("date", "1999-12-31").unwrap());
    for entries in [
        vec![("date", date.clone()), ("time", Value::Null)],
        vec![("year", Value::Int(1999)), ("time", Value::Null)],
        vec![
            ("date", date.clone()),
            ("time", Value::Null),
            ("hour", Value::Int(10)),
        ],
    ] {
        assert_eq!(
            construct_localdatetime(Some(&component_map(&entries))),
            Err(Error::argument_error(
                "Cannot construct local time from: NO_VALUE"
            )),
            "{entries:?}"
        );
    }
}

/// The `localdatetime` rejection stays strictly a present key holding null,
/// and the vocabulary and zone rules the reference engine reports first keep
/// their own answers.
#[test]
fn localdatetime_null_time_rejection_is_present_key_only() {
    let date = Value::temporal(parse_iso("date", "1999-12-31").unwrap());
    let ok = |entries: &[(&str, Value)]| {
        construct_localdatetime(Some(&component_map(entries)))
            .unwrap()
            .iso_string()
    };
    assert_eq!(ok(&[("date", date.clone())]), "1999-12-31T00:00");
    let noon = Value::temporal(parse_iso("localtime", "12:30").unwrap());
    assert_eq!(
        ok(&[("date", date.clone()), ("time", noon)]),
        "1999-12-31T12:30"
    );
    let ymd = [
        ("year", Value::Int(1999)),
        ("month", Value::Int(12)),
        ("day", Value::Int(31)),
    ];
    let null_hour: Vec<_> = ymd.iter().cloned().chain([("hour", Value::Null)]).collect();
    assert_eq!(ok(&null_hour), "1999-12-31T00:00");
    // Rejections the reference engine reports before the null time source.
    let zone = ("timezone", Value::String("+01:00".into()));
    for (entries, expected) in [
        (
            vec![("time", Value::Null)],
            Error::argument_error("Cannot construct local time from: NO_VALUE"),
        ),
        (
            vec![("date", date.clone()), ("time", Value::Null), zone],
            Error::ty("Cannot assign time zone if also assigning other fields."),
        ),
        (
            vec![("foo", Value::Int(1)), ("time", Value::Null)],
            Error::ty("Not supported: foo"),
        ),
    ] {
        assert_eq!(
            construct_localdatetime(Some(&component_map(&entries))),
            Err(expected),
            "{entries:?}"
        );
    }
}

/// The `time` and `localtime` kinds reject a null `time` key beside a
/// component field too (live-verified on 2026.11.0: `time({hour: 1, time:
/// null})` and `localtime({hour: 1, time: null})` are 22N25), and
/// `duration({days: null})` keeps naming no unit: the duration map ignores
/// a null field.
#[test]
fn time_kinds_reject_a_null_time_source_and_duration_ignores_null_fields() {
    let hour = [("hour", Value::Int(1)), ("time", Value::Null)];
    let rejection = Error::argument_error("Cannot construct time from: NO_VALUE");
    assert_eq!(
        construct_time(Some(&component_map(&hour))),
        Err(rejection.clone())
    );
    assert_eq!(
        construct_localtime(Some(&component_map(&hour))),
        Err(rejection)
    );
    assert_eq!(
        construct_duration(Some(&component_map(&[("days", Value::Null)]))),
        Err(field_rules::at_least_one_unit())
    );
}

/// The shared map head keeps the clock-reading form's own answers: a null
/// `timezone` beside only nulls is rejected as a timezone (never as an empty
/// map), and an unknown null key beside the zone is an unsupported key.
#[test]
fn the_map_head_keeps_the_clock_form_answers() {
    for kind in [ClockKind::DateTime, ClockKind::Time] {
        assert_eq!(
            super::construct::construct(kind, Some(&component_map(&[("timezone", Value::Null)]))),
            Err(Error::argument_error("timezone must be STRING")),
            "{kind:?}"
        );
        assert_eq!(
            super::construct::construct(
                kind,
                Some(&component_map(&[
                    ("foo", Value::Null),
                    ("timezone", Value::String("UTC".into())),
                ]))
            ),
            Err(Error::ty("Not supported: foo")),
            "{kind:?}"
        );
    }
}

/// A null-valued key of a date/time constructor map counts as specified and
/// takes the unit's default: it joins the presence and dependency rules and
/// the one-unit rule, and its value is the default (year 0, month/day/week/
/// quarter/ordinal/day-of-week/day-of-quarter 1, time fields 0). Every row
/// is a spelling probed on Neo4j 2026.11.0 Enterprise with its own answer
/// (`ERR` is a rejection; the code differs by case and is the error-code
/// decision's, not this rule's). The G3 null-in-clause differential found
/// 166 divergences here. The duration map is not in the table: it ignores a
/// null field, as before.
#[test]
fn a_null_component_counts_as_specified_and_takes_its_default() {
    use ClockKind::{Date, DateTime, LocalDateTime, LocalTime, Time};
    const ERR: &str = "ERR";
    /// One probed spelling: the kind, its keys (`None` is a null value) and the answer.
    type Row<'a> = (ClockKind, &'a [(&'a str, Option<i64>)], &'a str);
    let rows: &[Row<'_>] = &[
        (Date, &[("year", None)], "0000-01-01"),
        (Date, &[("year", None), ("month", None)], "0000-01-01"),
        (Date, &[("year", None), ("month", Some(5))], "0000-05-01"),
        (Date, &[("year", Some(2024)), ("month", None)], "2024-01-01"),
        (
            Date,
            &[("year", Some(2024)), ("month", None), ("day", Some(5))],
            "2024-01-05",
        ),
        (
            Date,
            &[("year", Some(2024)), ("month", Some(2)), ("day", None)],
            "2024-02-01",
        ),
        (Date, &[("year", Some(2024)), ("week", None)], "2024-01-01"),
        (
            Date,
            &[("year", Some(2024)), ("ordinalDay", None)],
            "2024-01-01",
        ),
        (
            Date,
            &[("year", Some(2024)), ("quarter", None)],
            "2024-01-01",
        ),
        (
            Date,
            &[("year", Some(2024)), ("week", Some(3)), ("dayOfWeek", None)],
            "2024-01-15",
        ),
        (
            Date,
            &[("year", Some(2024)), ("week", None), ("dayOfWeek", Some(3))],
            "2024-01-03",
        ),
        (
            Date,
            &[
                ("year", Some(2024)),
                ("quarter", Some(2)),
                ("dayOfQuarter", None),
            ],
            "2024-04-01",
        ),
        (
            Date,
            &[
                ("year", Some(2024)),
                ("quarter", None),
                ("dayOfQuarter", Some(3)),
            ],
            "2024-01-03",
        ),
        // The dependency rules see the null key: its prerequisite is missing.
        (Date, &[("year", Some(2024)), ("day", None)], ERR),
        (Date, &[("year", Some(2024)), ("dayOfWeek", None)], ERR),
        (Date, &[("year", Some(2024)), ("dayOfQuarter", None)], ERR),
        // Two date forms mixed, one of them a null key.
        (
            Date,
            &[("year", Some(2024)), ("week", Some(5)), ("quarter", None)],
            ERR,
        ),
        (Date, &[], ERR),
        (LocalTime, &[("hour", None)], "00:00"),
        (LocalTime, &[("hour", Some(1)), ("minute", None)], "01:00"),
        (LocalTime, &[("hour", None), ("minute", Some(5))], "00:05"),
        (
            LocalTime,
            &[("hour", Some(1)), ("minute", Some(2)), ("second", None)],
            "01:02",
        ),
        (LocalTime, &[("hour", Some(1)), ("second", None)], ERR),
        (LocalTime, &[("hour", Some(1)), ("millisecond", None)], ERR),
        (LocalTime, &[("hour", Some(1)), ("microsecond", None)], ERR),
        (LocalTime, &[("hour", Some(1)), ("nanosecond", None)], ERR),
        (Time, &[("hour", None)], "00:00Z"),
        (Time, &[("hour", Some(1)), ("minute", None)], "01:00Z"),
        (Time, &[("hour", Some(1)), ("second", None)], ERR),
        (LocalDateTime, &[("year", None)], "0000-01-01T00:00"),
        (
            LocalDateTime,
            &[("year", Some(2024)), ("month", None)],
            "2024-01-01T00:00",
        ),
        (
            LocalDateTime,
            &[
                ("year", Some(2024)),
                ("month", Some(1)),
                ("day", Some(1)),
                ("hour", None),
                ("minute", Some(5)),
            ],
            "2024-01-01T00:05",
        ),
        (LocalDateTime, &[("year", Some(2024)), ("day", None)], ERR),
        (LocalDateTime, &[("year", Some(2024)), ("hour", None)], ERR),
        (
            LocalDateTime,
            &[("year", Some(2024)), ("minute", None)],
            ERR,
        ),
        (
            LocalDateTime,
            &[("year", Some(2024)), ("second", None)],
            ERR,
        ),
        (
            LocalDateTime,
            &[("year", Some(2024)), ("nanosecond", None)],
            ERR,
        ),
        (DateTime, &[("year", None)], "0000-01-01T00:00Z"),
        (
            DateTime,
            &[("year", Some(2024)), ("month", None)],
            "2024-01-01T00:00Z",
        ),
        (DateTime, &[("year", Some(2024)), ("day", None)], ERR),
        (DateTime, &[("year", Some(2024)), ("hour", None)], ERR),
    ];
    for (kind, entries, expected) in rows {
        let fields: Vec<(&str, Value)> = entries
            .iter()
            .map(|(key, value)| (*key, value.map_or(Value::Null, Value::Int)))
            .collect();
        let map = component_map(&fields);
        let got = super::construct::construct(*kind, Some(&map));
        match (*expected, got) {
            (ERR, Err(_)) => {}
            (ERR, Ok(value)) => panic!(
                "{kind:?} {entries:?}: expected a rejection, got {}",
                value.iso_string()
            ),
            (iso, Ok(value)) => assert_eq!(value.iso_string(), iso, "{kind:?} {entries:?}"),
            (iso, Err(error)) => panic!("{kind:?} {entries:?}: expected {iso}, got {error:?}"),
        }
    }
}

/// A null source key is rejected on every kind that carries it, beside other
/// fields or alone (Neo4j 2026.11.0: 22N25).
#[test]
fn a_null_source_key_is_rejected_beside_other_fields() {
    for (kind, entries) in [
        (
            ClockKind::Date,
            vec![("year", Value::Int(2024)), ("date", Value::Null)],
        ),
        (
            ClockKind::DateTime,
            vec![("year", Value::Int(2024)), ("date", Value::Null)],
        ),
        (
            ClockKind::DateTime,
            vec![("year", Value::Int(2024)), ("datetime", Value::Null)],
        ),
        (
            ClockKind::LocalDateTime,
            vec![("year", Value::Int(2024)), ("datetime", Value::Null)],
        ),
        (
            ClockKind::DateTime,
            vec![("year", Value::Int(2024)), ("epochMillis", Value::Null)],
        ),
        (ClockKind::DateTime, vec![("epochSeconds", Value::Null)]),
        (ClockKind::Date, vec![("date", Value::Null)]),
        (
            ClockKind::Time,
            vec![("hour", Value::Int(1)), ("time", Value::Null)],
        ),
        (ClockKind::LocalTime, vec![("time", Value::Null)]),
    ] {
        let result = super::construct::construct(kind, Some(&component_map(&entries)));
        assert!(result.is_err(), "{kind:?} {entries:?}: {result:?}");
    }
}
