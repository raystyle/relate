//! The Cypher 25 chronological comparison operators
//! (`IS [NOT] BEFORE | AFTER | SAME INSTANT | SAME REPRESENTATION`) and the
//! Cypher 25 underscore digit separators, end to end through the engine.
//! Default dialect since the graduation from the `chronological-comparisons`
//! preview row (ADR-0922) — no preview opt-in needed.

use crate::common;

use relate::{OpenOptions, PreviewFeatures, Value};

use common::rows::{row, scalar_one};

/// Assert the four positive chronological comparison answers (`[sameInstant,
/// sameRepresentation, before, after]`) for one pair of Cypher expressions.
fn assert_operator_row(c: &mut relate::Connection, a: &str, b: &str, want: [bool; 4]) {
    let q = format!(
        "WITH {a} AS a, {b} AS b \
         RETURN a IS SAME INSTANT b AS sameInstant, \
                a IS SAME REPRESENTATION b AS sameRepresentation, \
                a IS BEFORE b AS before, \
                a IS AFTER b AS after"
    );
    let vals = row(c, &q);
    assert_eq!(vals, want.map(Value::Bool).to_vec(), "{a} vs {b}");
}

/// The operator matrix: one query per row of the zoned-datetime examples,
/// asserting all four operator answers.
#[test]
fn zoned_datetime_operator_matrix() {
    let mut c = common::fixtures::connection();
    for (a, b, want) in [
        // (a, b, [same instant, same representation, before, after])
        (
            "datetime('2020-01-01T12:00+01:00')",
            "datetime('2020-01-01T11:00Z')",
            [true, false, false, false],
        ),
        (
            "datetime('2020-01-01T12:00+01:00')",
            "datetime('2020-01-01T12:00[Europe/Stockholm]')",
            [true, false, false, false],
        ),
        (
            "datetime('2020-01-01T12:00[Europe/Berlin]')",
            "datetime('2020-01-01T12:00[Europe/Stockholm]')",
            [true, false, false, false],
        ),
        (
            "datetime('2020-01-01T12:00[Europe/Kiev]')",
            "datetime('2020-01-01T12:00[Europe/Kyiv]')",
            [true, false, false, false],
        ),
        (
            "datetime('2020-10-25T02:30+02:00[Europe/Stockholm]')",
            "datetime('2020-10-25T02:30+01:00[Europe/Stockholm]')",
            [false, true, true, false],
        ),
        (
            "datetime('2000-01-01T00:30+01:00')",
            "datetime('1999-12-31T23:30Z')",
            [true, false, false, false],
        ),
        (
            "datetime('2020-01-01T12:00Z')",
            "datetime('2020-01-01T12:00+00:00')",
            [true, true, false, false],
        ),
        (
            "datetime('2020-01-01T12:00:00.000000001Z')",
            "datetime('2020-01-01T12:00Z')",
            [false, false, false, true],
        ),
        (
            "datetime('1969-12-31T23:59:59Z')",
            "datetime('1970-01-01T00:59:59+01:00')",
            [true, false, false, false],
        ),
        (
            "datetime('+999999999-12-31T23:59:59.999999999Z')",
            "datetime('+999999998-12-31T23:59:59.999999999Z')",
            [false, false, false, true],
        ),
        (
            "datetime('2020-03-29T02:30[Europe/Stockholm]')",
            "datetime('2020-03-29T03:30+02:00[Europe/Stockholm]')",
            [true, true, false, false],
        ),
    ] {
        assert_operator_row(&mut c, a, b, want);
    }
}

/// Zoned times order by their UTC instant, unwrapped at midnight.
#[test]
fn zoned_time_instant_ordering() {
    let mut c = common::fixtures::connection();
    for (a, b, want) in [
        (
            "time('02:30+02:00')",
            "time('00:30Z')",
            [true, false, false, false],
        ),
        (
            "time('00:30+02:00')",
            "time('22:30Z')",
            [false, false, true, false],
        ),
        (
            "time('00:30-01:00')",
            "time('01:30Z')",
            [true, false, false, false],
        ),
        (
            "time('23:30-02:00')",
            "time('01:30Z')",
            [false, false, false, true],
        ),
        (
            "time('12:00Z')",
            "time('12:00+00:00')",
            [true, true, false, false],
        ),
        (
            "time('12:00:00.000000001Z')",
            "time('12:00Z')",
            [false, false, false, true],
        ),
        (
            "time('12:00+18:00')",
            "time('12:00-18:00')",
            [false, false, true, false],
        ),
        (
            "time('12:00+02:00')",
            "time('12:00+01:00')",
            [false, false, true, false],
        ),
    ] {
        assert_operator_row(&mut c, a, b, want);
    }
}

/// Non-zoned temporals reduce to the ordinary comparison relations.
#[test]
fn non_zoned_temporals_reduce_to_ordinary_comparison() {
    let mut c = common::fixtures::connection();
    assert_operator_row(
        &mut c,
        "date('2020-01-01')",
        "date('2020-01-02')",
        [false, false, true, false],
    );
    assert_operator_row(
        &mut c,
        "localdatetime('2020-01-01T10:00')",
        "localdatetime('2020-01-01T10:00')",
        [true, true, false, false],
    );
}

/// Null operands stay null in every form, NOT included.
#[test]
fn null_operands_stay_null() {
    let mut c = common::fixtures::connection();
    let vals = row(
        &mut c,
        "RETURN null IS BEFORE date('2020-01-01') AS b1, \
                date('2020-01-01') IS BEFORE null AS b2, \
                null IS NOT BEFORE date('2020-01-01') AS b3, \
                null IS SAME INSTANT date('2020-01-01') AS b4, \
                null IS AFTER null AS b8",
    );
    assert_eq!(vals, vec![Value::Null; 5]);
}

/// Non-temporal, duration, and mixed-kind operands: ordering null, SAME
/// false — and the NOT forms flip exactly the false ones.
#[test]
fn non_temporal_and_mixed_operands() {
    let mut c = common::fixtures::connection();
    let vals = row(
        &mut c,
        "RETURN 1 IS BEFORE 2 AS beforeNonTemporal, \
                'x' IS AFTER time('12:00Z') AS afterNonTemporal, \
                time('12:00Z') IS SAME INSTANT 'x' AS sameInstantNonTemporal, \
                duration('PT1H') IS SAME REPRESENTATION date('2020-01-01') AS sameRepNonTemporal, \
                duration('PT1H') IS SAME REPRESENTATION duration('PT1H') AS sameRepDuration, \
                duration('PT1H') IS SAME INSTANT duration('PT1H') AS sameInstantDuration, \
                duration('PT1H') IS NOT SAME REPRESENTATION duration('PT1H') AS notSameRepDuration, \
                duration('PT1H') IS BEFORE duration('PT2H') AS beforeDuration, \
                duration('PT1H') IS NOT BEFORE duration('PT2H') AS notBeforeDuration, \
                date('2020-01-01') IS BEFORE datetime('2020-01-01T00:00Z') AS beforeMixed, \
                time('12:00Z') IS SAME INSTANT localtime('12:00') AS sameInstantMixed, \
                datetime('2020-01-01T00:00Z') IS SAME REPRESENTATION date('2020-01-01') AS sameRepMixed, \
                1 IS NOT SAME REPRESENTATION 1 AS notSameRepNonTemporal, \
                1 IS NOT BEFORE 2 AS notBeforeNonTemporal, \
                1 IS SAME REPRESENTATION 1 AS sameRepNonTemporalEqual, \
                1 IS SAME INSTANT 1 AS sameInstantNonTemporalEqual, \
                'a' IS SAME REPRESENTATION 'a' AS sameRepStringEqual",
    );
    assert_eq!(
        vals,
        vec![
            Value::Null,
            Value::Null,
            Value::Bool(false),
            Value::Bool(false),
            Value::Bool(false),
            Value::Bool(false),
            Value::Bool(true),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Bool(false),
            Value::Bool(false),
            Value::Bool(true),
            Value::Null,
            Value::Bool(false),
            Value::Bool(false),
            Value::Bool(false),
        ]
    );
}

/// The operator words stay usable as plain identifiers.
#[test]
fn operator_words_stay_non_reserved_identifiers() {
    let mut c = common::fixtures::connection();
    assert_eq!(
        scalar_one(
            &mut c,
            "WITH 1 AS before, 2 AS after, 3 AS same, 4 AS instant, 5 AS representation \
             RETURN before + after + same + instant + representation AS total"
        ),
        Value::Int(15)
    );
}

/// The simple-CASE prefix form applies the predicate to the operand.
#[test]
fn case_prefix_form() {
    let mut c = common::fixtures::connection();
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN CASE datetime('2020-01-01T00:00Z') \
                     WHEN IS BEFORE datetime('2020-01-02T00:00Z') THEN 'before' \
                     WHEN IS NOT SAME INSTANT datetime('2020-01-01T00:00Z') THEN 'different' \
                     ELSE 'same' END AS result"
        ),
        Value::String("before".into())
    );
}

/// The operator composes with AND/OR/NOT at the usual precedences.
#[test]
fn precedence_with_not_and_or() {
    let mut c = common::fixtures::connection();
    let vals = row(
        &mut c,
        "RETURN date('2020-01-01') IS BEFORE date('2020-01-02') AND \
                date('2020-01-03') IS AFTER date('2020-01-02') AS conjunction, \
                NOT date('2020-01-02') IS BEFORE date('2020-01-01') AND \
                (date('2020-01-01') IS SAME INSTANT date('2020-01-01') OR \
                 date('2020-01-01') IS SAME REPRESENTATION date('2020-01-02')) AS mixed",
    );
    assert_eq!(vals, vec![Value::Bool(true), Value::Bool(true)]);
}

/// The predicate filters rows from a property, scan-shaped.
#[test]
fn property_predicate_in_where() {
    let mut c = common::fixtures::connection();
    for q in [
        "CREATE (:Event {at: datetime('2020-01-01T10:00Z')})",
        "CREATE (:Event {at: datetime('2020-01-01T12:00+01:00')})",
        "CREATE (:Event {at: datetime('2020-01-01T11:00Z')})",
    ] {
        row(&mut c, &format!("{q} RETURN 1 AS ok"));
    }
    assert_eq!(
        scalar_one(
            &mut c,
            "MATCH (n:Event) WHERE n.at IS SAME INSTANT datetime('2020-01-01T11:00Z') \
             RETURN count(n) AS matches"
        ),
        Value::Int(2)
    );
    assert_eq!(
        scalar_one(
            &mut c,
            "MATCH (n:Event) WHERE n.at IS BEFORE datetime('2020-01-01T11:00Z') \
             RETURN count(n) AS matches"
        ),
        Value::Int(1)
    );
}

/// The Cypher 25 underscore digit separators, through the engine.
#[test]
fn underscore_digit_separators() {
    let mut c = common::fixtures::connection();
    for (q, want) in [
        ("RETURN 4_2 AS l", Value::Int(42)),
        ("RETURN -4_2 AS l", Value::Int(-42)),
        ("RETURN 1_0_0_0 AS l", Value::Int(1000)),
        ("RETURN 0x_2A_40_7F AS l", Value::Int(2769023)),
        ("RETURN -0x_2A_40_7F AS l", Value::Int(-2769023)),
        ("RETURN 0o_66_44_22 AS l", Value::Int(223506)),
        ("RETURN -0o_66_44_22 AS l", Value::Int(-223506)),
    ] {
        assert_eq!(scalar_one(&mut c, q), want, "{q}");
    }
    assert_eq!(
        scalar_one(&mut c, "RETURN 1_000.000_1 AS l"),
        Value::Float(1000.0001)
    );
}

/// Runtime type mismatches on node properties match literal semantics.
#[test]
fn runtime_property_type_mismatches() {
    for (value, expr, want) in [
        (
            "'not a temporal'",
            "n.v IS BEFORE date('2020-01-01')",
            Value::Null,
        ),
        (
            "'not a temporal'",
            "date('2020-01-01') IS BEFORE n.v",
            Value::Null,
        ),
        (
            "'not a temporal'",
            "n.v IS SAME INSTANT date('2020-01-01')",
            Value::Bool(false),
        ),
        (
            "'not a temporal'",
            "date('2020-01-01') IS SAME REPRESENTATION n.v",
            Value::Bool(false),
        ),
        (
            "date('2020-01-01')",
            "n.v IS BEFORE datetime('2020-01-01T00:00Z')",
            Value::Null,
        ),
        (
            "date('2020-01-01')",
            "datetime('2020-01-01T00:00Z') IS BEFORE n.v",
            Value::Null,
        ),
        (
            "date('2020-01-01')",
            "n.v IS SAME INSTANT datetime('2020-01-01T00:00Z')",
            Value::Bool(false),
        ),
        (
            "date('2020-01-01')",
            "datetime('2020-01-01T00:00Z') IS SAME REPRESENTATION n.v",
            Value::Bool(false),
        ),
    ] {
        let mut c = common::fixtures::connection();
        common::rows::run(&mut c, &format!("CREATE (:L {{v: {value}}})"));
        assert_eq!(
            scalar_one(&mut c, &format!("MATCH (n:L) RETURN {expr} AS result")),
            want,
            "{value} -> {expr}"
        );
    }
}

/// `NOT` binds less tightly than chronological comparisons, and parenthesized
/// comparisons compose cleanly with `AND`.
#[test]
fn not_binding_and_parenthesized_chaining() {
    let mut c = common::fixtures::connection();
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN NOT date('2020-01-01') IS BEFORE date('2020-01-02') AND \
                    date('2020-01-01') IS SAME INSTANT date('2020-01-02') AS result"
        ),
        Value::Bool(false)
    );
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN (datetime('2026-10-05T09:00:00Z') IS BEFORE datetime('2026-10-05T12:00:00+02:00')) \
                    AND (datetime('2026-10-05T12:00:00+02:00') IS BEFORE datetime('2026-10-05T11:00:00Z')) AS chained"
        ),
        Value::Bool(true)
    );
    // Arithmetic binds tighter than chronological comparisons; unparenthesized
    // chronological chaining is a syntax error.
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN datetime('2020-01-01T12:00Z') IS BEFORE datetime('2020-01-01T12:00Z') + duration('PT1H') AS r"
        ),
        Value::Bool(true)
    );
    common::rows::assert_syntax_error(&common::rows::refused_literal(
        &mut c,
        "RETURN date('2020-01-01') IS BEFORE date('2020-01-02') IS BEFORE date('2020-01-03')",
    ));
}

/// Chronological comparisons work inside grouping keys, aggregates, and ORDER BY.
#[test]
fn aggregation_and_order_by_with_chronological_comparisons() {
    let mut c = common::fixtures::connection();
    common::rows::run(
        &mut c,
        "CREATE (:Event {at: datetime('2020-01-01T10:00Z')}),
                (:Event {at: datetime('2020-01-01T12:00+01:00')}),
                (:Event {at: datetime('2020-01-01T11:00Z')})",
    );
    assert_eq!(
        common::rows::rows(
            &mut c,
            "MATCH (n:Event) \
             RETURN n.at IS BEFORE datetime('2020-01-01T11:00Z') AS early, count(*) AS c \
             ORDER BY early",
        ),
        vec![
            vec![Value::Bool(false), Value::Int(2)],
            vec![Value::Bool(true), Value::Int(1)],
        ]
    );

    assert_eq!(
        scalar_one(
            &mut c,
            "MATCH (n:Event) \
             RETURN min(n.at) IS BEFORE max(n.at) AS spanned"
        ),
        Value::Bool(true)
    );
}

/// The graduation's removed-name half (ADR-0922): the feature's former
/// scope name resolves through no preview source, and the store's
/// resolved preview surface carries no row for it.
#[test]
fn the_graduated_name_resolves_through_no_preview_source() {
    let parsed = PreviewFeatures::parse("chronological-comparisons");
    assert_eq!(parsed.features(), PreviewFeatures::none());
    assert_eq!(parsed.warnings().len(), 1);
    assert!(
        parsed.warnings()[0]
            .to_string()
            .contains("unknown preview feature 'chronological-comparisons'"),
        "{}",
        parsed.warnings()[0]
    );
    let db = common::env_seam::open(":memory:", OpenOptions::default());
    assert!(
        common::store::preview_rows(&db).is_empty(),
        "a graduated scope keeps a preview settings row"
    );
}
