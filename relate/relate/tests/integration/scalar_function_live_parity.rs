//! Scalar-function behavior parity with live Neo4j, each expectation
//! probed against the pinned oracle (2026.10.1, bolt://localhost:7687)
//! before it was pinned: `^`'s Java `Math.pow` corners, `toInteger`'s
//! boolean conversion, `valueType`'s nested list union subsumption,
//! `split`'s empty-input single empty part, and `randomUUID`'s RFC 9562
//! version-4 output.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::{row, rows};

/// Java's `Math.pow` (Neo4j) answers NaN when the base's absolute value is
/// exactly 1 and the exponent is not finite; IEEE `pow` (Rust's `powf`)
/// answers 1 there. The other NaN/infinity corners already agree.
#[test]
fn power_nan_and_infinity_corners_match_live() {
    let mut c = connection();
    let got = row(
        &mut c,
        "RETURN (0/0.0) ^ 1 AS a, 1 ^ (0/0.0) AS b, (-8) ^ (1/3.0) AS c, \
                0 ^ -1 AS d, 2 ^ (1/0.0) AS e, 0.5 ^ (1/0.0) AS f, \
                2 ^ (-1/0.0) AS g, (1/0.0) ^ 0 AS h, (1/0.0) ^ 1 AS i, \
                (1/0.0) ^ -1 AS j, 0 ^ 0 AS k, 0 ^ 2 AS l, \
                1 ^ (1/0.0) AS m, (-1) ^ (1/0.0) AS n, 1 ^ (-1/0.0) AS o, \
                (-1) ^ (-1/0.0) AS p",
    );
    let inf = f64::INFINITY;
    let want = [
        f64::NAN,
        f64::NAN,
        f64::NAN,
        inf,
        inf,
        0.0,
        0.0,
        1.0,
        inf,
        0.0,
        1.0,
        0.0,
        f64::NAN,
        f64::NAN,
        f64::NAN,
        f64::NAN,
    ];
    assert_eq!(got.len(), want.len());
    for (index, want) in want.into_iter().enumerate() {
        match got[index] {
            Value::Float(f) if want.is_nan() => assert!(f.is_nan(), "column {index}: {f}"),
            Value::Float(f) => assert_eq!(f, want, "column {index}"),
            ref other => panic!("column {index}: expected a float, got {other:?}"),
        }
    }
}

/// `toIntegerOrNull` (and `toInteger`) convert a boolean to 1/0; a value
/// with no conversion still yields null under the `OrNull` form.
#[test]
fn to_integer_or_null_converts_booleans() {
    let mut c = connection();
    assert_eq!(
        row(
            &mut c,
            "RETURN toIntegerOrNull(true) AS a, toIntegerOrNull(false) AS b, \
                    toInteger(true) AS c, toIntegerOrNull('three') AS d, \
                    toIntegerOrNull({}) AS e, toIntegerOrNull(null) AS f",
        ),
        vec![
            Value::Int(1),
            Value::Int(0),
            Value::Int(1),
            Value::Null,
            Value::Null,
            Value::Null,
        ]
    );
}

/// An empty input is one empty part, whatever the separator shape:
/// Neo4j's split carries an explicit branch for the empty input, answered
/// before the separators are decoded — so `split('', '')` is `['']` (not
/// `[]`), the list shape agrees, and only a null separator stays null.
/// The non-empty agree-cases are pinned in the same row.
#[test]
fn split_on_the_empty_input_is_one_empty_part() {
    let mut c = connection();
    let empty = || Value::List(vec![Value::String("".into())].into());
    assert_eq!(
        row(
            &mut c,
            "RETURN split('', '') AS a, split('', 'a') AS b, split('', ['']) AS c, \
                    split('', null) AS d, split('abc', '') AS e, split('a,b', ',') AS f",
        ),
        vec![
            empty(),
            empty(),
            empty(),
            Value::Null,
            Value::List(
                vec![
                    Value::String("a".into()),
                    Value::String("b".into()),
                    Value::String("c".into()),
                ]
                .into()
            ),
            Value::List(vec![Value::String("a".into()), Value::String("b".into())].into()),
        ]
    );
}

/// A nested list's element types merge by subtype subsumption: the
/// FLOAT-bearing list absorbs the INTEGER one, so the union renders as one
/// `LIST<INTEGER | FLOAT>` element type; a nullable-element list subsumes
/// the non-null list of the same members.
#[test]
fn value_type_merges_nested_list_unions() {
    let mut c = connection();
    assert_eq!(
        row(
            &mut c,
            "WITH [[1, 2], null, [1.0, 1, null]] AS val RETURN valueType(val) AS result",
        ),
        vec![Value::String("LIST<LIST<INTEGER | FLOAT>> NOT NULL".into())]
    );
    assert_eq!(
        row(&mut c, "RETURN valueType([[1, null], [2]]) AS result",),
        vec![Value::String(
            "LIST<LIST<INTEGER> NOT NULL> NOT NULL".into()
        )]
    );
}

/// `randomUUID()` returns a 36-character lowercase hyphenated version-4 UUID
/// string with RFC 9562 variant nibble (`8`–`b`) and distinct values per call,
/// matching Neo4j.
#[test]
fn random_uuid_returns_distinct_v4_strings() {
    use std::collections::HashSet;

    let mut c = connection();
    assert_eq!(
        rows(
            &mut c,
            "UNWIND range(1, 3) AS i \
             RETURN substring(toString(randomUUID()), 14, 1) AS v",
        ),
        vec![
            vec![Value::String("4".into())],
            vec![Value::String("4".into())],
            vec![Value::String("4".into())],
        ]
    );

    assert_eq!(
        row(&mut c, "RETURN valueType(randomUUID()) AS t"),
        vec![Value::String("STRING NOT NULL".into())]
    );

    // `uuid()` stays on UUIDv7 and returns the native UUID value type.
    assert_eq!(
        row(
            &mut c,
            "RETURN valueType(uuid()) AS t, substring(toString(uuid()), 14, 1) AS v"
        ),
        vec![
            Value::String("UUID NOT NULL".into()),
            Value::String("7".into()),
        ]
    );

    let drawn = rows(&mut c, "UNWIND range(1, 50) AS i RETURN randomUUID() AS u");
    assert_eq!(drawn.len(), 50);
    let mut seen = HashSet::with_capacity(50);
    for r in drawn {
        let [Value::String(s)] = r.as_slice() else {
            panic!("expected a single STRING column, got {r:?}");
        };
        let parsed = relate_test_support::values::assert_uuid_v4_string(s);
        assert!(seen.insert(parsed), "randomUUID() repeated {s}");
    }
}
