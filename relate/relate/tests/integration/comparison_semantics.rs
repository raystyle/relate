//! Comparison-operator semantics from the 2026 corpus that the engine
//! answered differently: `=~` is a whole-string match, maps order (size,
//! then keys, then values), durations and UUIDs have equality but no
//! ordering (so `<=`/`>=` still hold for equal values), and temporal
//! equality and ordering are offset/zone-sensitive. Each block pins the
//! exact expected/actual pair from the diagnosis.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::{assert_comparison_cases, row};

// `=~` matches the whole string (Neo4j's `Pattern.matches`), which is what
// the index and non-index predicate paths both read.
#[test]
fn regex_matches_the_whole_string() {
    let mut c = connection();
    let r = row(
        &mut c,
        "RETURN '21_val' =~ '1_.*' AS m, '1_val' =~ '1_.*' AS hit, \
                'ab' =~ 'a|b' AS alt, 'a' =~ 'a|b' AS altHit",
    );
    assert_eq!(
        r,
        vec![
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true)
        ]
    );

    // The same predicate over stored rows: only the two full matches.
    c.query("UNWIND range(1, 100) AS x CREATE (:User {prop: x + '_val'})")
        .unwrap();
    let matched = row(
        &mut c,
        "MATCH (u:User) WHERE u.prop =~ '1_.*' RETURN count(u) AS n",
    );
    assert_eq!(matched, vec![Value::Int(1)]);
}

// `=~` is an advanced comparison operator, the class of the string
// predicates — one optional suffix, never a chain link. Chaining it with
// itself or a string predicate is the ordinary parse error (live Neo4j
// 2026.11: `Invalid input '=~': expected an expression, ',' ...`), the
// same rejection `CONTAINS CONTAINS` already reports, instead of the
// silently AND-chained comparison the engine used to answer.
#[test]
fn regex_match_does_not_chain() {
    let mut c = connection();
    for query in [
        "RETURN 'abc' =~ 'a' =~ 'b' AS x",
        "RETURN false ENDS WITH 0 =~ 'a' AS x",
        "RETURN 'abc' CONTAINS 'b' =~ 'c' AS x",
    ] {
        let text = common::rows::err_text(c.execute(query));
        assert!(
            text.contains("parse error") && text.contains("unexpected token \"=~\""),
            "{query}: {text}"
        );
    }
    // The single forms are untouched: the regex match and the string
    // predicate both still answer.
    assert_eq!(
        row(
            &mut c,
            "RETURN 'abc' =~ 'a.c' AS m, 'abc' CONTAINS 'b' AS s"
        ),
        vec![Value::Bool(true), Value::Bool(true)]
    );
}

// The Java regular-expression dialect's lookaround, backreference,
// `\R` and `\Q…\E` constructs (ADR-0763): every value below is the
// reference engine's, through the whole statement path — parse, plan,
// evaluate — not just the compile cache.
#[test]
fn regex_match_accepts_javas_lookaround_backrefs_r_and_q() {
    let mut c = connection();
    // The finding's own five scenarios.
    let r = row(
        &mut c,
        "RETURN 'a' =~ '(?=a)a' AS c1, 'a' =~ 'a(?!b)' AS c2, \
                'aa' =~ '(a)\\1' AS c3, 'a' =~ '\\R' AS c4, \
                '.*' =~ '\\Q.*\\E' AS c5",
    );
    assert_eq!(
        r,
        vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true)
        ]
    );
    // The near variants, also the reference engine's answers: negative
    // lookahead fails, lookbehind at position 0 has nothing behind it,
    // a consumed character first makes it hold, and a named
    // backreference matches.
    let r = row(
        &mut c,
        "RETURN 'ab' =~ 'a(?!b)' AS n1, 'ab' =~ '(?<=a)b' AS n2, \
                'ab' =~ 'a(?<=a)b' AS n3, 'aa' =~ '(?<n>a)\\k<n>' AS n4, \
                'ab' =~ '(a)\\1' AS n5, 'a\\nb' =~ 'a\\Rb' AS n6",
    );
    assert_eq!(
        r,
        vec![
            Value::Bool(false),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true)
        ]
    );
    // The controls the finding reports as already agreeing still agree.
    let r = row(
        &mut c,
        "RETURN 'a' =~ '(?i)A' AS k1, 'ab' =~ 'a|b' AS k2, \
                'a' =~ '(?<n>a)' AS k3",
    );
    assert_eq!(
        r,
        vec![Value::Bool(true), Value::Bool(false), Value::Bool(true)]
    );
    // A stored predicate runs the same constructs over rows: the
    // pattern compiles once for the statement and matches every row.
    c.query("UNWIND ['aa', 'ab', 'ba'] AS w CREATE (:W {s: w})")
        .unwrap();
    let matched = row(
        &mut c,
        "MATCH (w:W) WHERE w.s =~ '(a)\\1' RETURN w.s AS s ORDER BY s",
    );
    assert_eq!(matched, vec![Value::String("aa".into())]);
    // The escapes Java refuses inside a character class are errors
    // here too, and a malformed lookaround is the ordinary invalid
    // pattern.
    for query in [
        "RETURN 'a' =~ '[\\R]' AS c",
        "RETURN 'a' =~ '[a\\1]' AS c",
        "RETURN 'a' =~ '(?=a' AS c",
    ] {
        let text = common::rows::err_text(c.execute(query));
        assert!(
            text.contains("invalid regular expression"),
            "{query}: {text}"
        );
    }
}

// Maps compare by size, then sorted keys, then values; a null value under a
// shared key makes the whole comparison null.
#[test]
fn map_comparison_is_a_total_order() {
    let mut c = connection();
    let r = row(
        &mut c,
        "RETURN {k: 42} < {k: 42} AS a, {k: 42} <= {k: 42} AS b, \
                {k: 42} < {k: 43} AS c, {k: 42} <= {k: 43} AS d, \
                {k: 42} > {k: 43} AS e, {k: 42} >= {k: 43} AS f",
    );
    assert_eq!(
        r,
        vec![
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(false)
        ]
    );

    // A differing key decides the order without inspecting values; a null
    // under a shared key propagates.
    assert_eq!(
        row(
            &mut c,
            "RETURN {k1: 42} < {k2: 42} AS a, {k1: 42} < {k2: null} AS b",
        ),
        vec![Value::Bool(true), Value::Bool(true)]
    );
    assert_eq!(
        row(&mut c, "RETURN {k: 42} < {k: null} AS a"),
        vec![Value::Null]
    );
    // A map against a non-map stays incomparable.
    assert_eq!(row(&mut c, "RETURN {k1: 42} < 42 AS a"), vec![Value::Null]);
}

// Durations are equality-only: `<`/`>` are null while `<=`/`>=` hold for
// equal durations.
#[test]
fn duration_comparison_is_equality_only() {
    let mut c = connection();
    c.query(
        "CREATE (n:L {d: duration({years: 12, months: 5, days: 14}), \
                      d2: duration({years: 12, months: 7, days: 14})})",
    )
    .unwrap();
    assert_eq!(
        row(
            &mut c,
            "MATCH (n:L) RETURN n.d < n.d AS lt, n.d <= n.d AS lte, \
                            n.d > n.d AS gt, n.d >= n.d AS gte",
        ),
        vec![
            Value::Null,
            Value::Bool(true),
            Value::Null,
            Value::Bool(true)
        ]
    );
    assert_eq!(
        row(
            &mut c,
            "MATCH (n:L) RETURN n.d < n.d2 AS lt, n.d <= n.d2 AS lte, \
                            n.d > n.d2 AS gt, n.d >= n.d2 AS gte",
        ),
        vec![Value::Null, Value::Null, Value::Null, Value::Null]
    );
}

// An indexed range predicate answers exactly like the residual one, including
// for durations, whose `<=`/`>=` hold through the equality fallback even
// though `<`/`>` are null.
#[test]
fn indexed_range_predicate_agrees_with_the_residual() {
    let mut c = connection();
    c.query(
        "CREATE (:L {d: duration({days: 1})}), (:L {d: duration({days: 2})}), \
                (:L {d: duration({days: 3})})",
    )
    .unwrap();
    let residual = row(
        &mut c,
        "MATCH (n:L) WHERE n.d <= duration({days: 2}) RETURN count(n) AS c",
    );
    c.query("CREATE INDEX FOR (n:L) ON (n.d)").unwrap();
    assert_eq!(
        row(
            &mut c,
            "MATCH (n:L) WHERE n.d <= duration({days: 2}) RETURN count(n) AS c",
        ),
        residual
    );
    assert_eq!(residual, vec![Value::Int(1)]);
    assert_eq!(
        row(
            &mut c,
            "MATCH (n:L) WHERE n.d >= duration({days: 3}) RETURN count(n) AS c",
        ),
        vec![Value::Int(1)]
    );
    assert_eq!(
        row(
            &mut c,
            "MATCH (n:L) WHERE n.d < duration({days: 3}) RETURN count(n) AS c",
        ),
        vec![Value::Int(0)]
    );
}

// UUIDs are equality-only for comparison operators; ORDER BY still sorts
// them by their numeric value.
#[test]
fn uuid_comparison_is_equality_only() {
    let mut c = connection();
    assert_eq!(
        row(
            &mut c,
            "RETURN UUID(1, 2) > UUID(3, 4) AS gt, UUID(1, 2) < UUID(3, 4) AS lt, \
                    UUID(1, 2) >= UUID(1, 2) AS gte, UUID(1, 2) <= UUID(1, 2) AS lte, \
                    UUID(1, 2) > 'a' AS cross",
        ),
        vec![
            Value::Null,
            Value::Null,
            Value::Bool(true),
            Value::Bool(true),
            Value::Null
        ]
    );
    // The string-spelling constructor behaves identically: an unequal pair
    // is incomparable, an equal pair still satisfies `>=`/`<=`.
    assert_eq!(
        row(
            &mut c,
            "RETURN UUID('f066ecfc-5151-4121-8a36-b35e00d72918') > \
                    UUID('cb967eb4-4baa-4128-ae82-fe15dd8a994c') AS gt, \
                    UUID('cb967eb4-4baa-4128-ae82-fe15dd8a994c') < \
                    UUID('f066ecfc-5151-4121-8a36-b35e00d72918') AS lt, \
                    UUID('f066ecfc-5151-4121-8a36-b35e00d72918') >= \
                    UUID('f066ecfc-5151-4121-8a36-b35e00d72918') AS ge, \
                    UUID('f066ecfc-5151-4121-8a36-b35e00d72918') <= \
                    UUID('f066ecfc-5151-4121-8a36-b35e00d72918') AS le",
        ),
        vec![
            Value::Null,
            Value::Null,
            Value::Bool(true),
            Value::Bool(true)
        ]
    );

    // An equal pair is unordered too: `<`/`>` are null, `<=`/`>=`/`=` hold.
    assert_eq!(
        row(
            &mut c,
            "WITH uuid('123e4567-e89b-12d3-a456-426614174000') AS u \
             RETURN u < u AS lt, u > u AS gt, u <= u AS le, u >= u AS ge, \
                    u = u AS eq, u <> u AS ne, \
                    [u] < [u] AS list_lt, [u] <= [u] AS list_le, \
                    {k: u} < {k: u} AS map_lt, {k: u} >= {k: u} AS map_ge",
        ),
        vec![
            Value::Null,
            Value::Null,
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
            Value::Null,
            Value::Bool(true),
            Value::Null,
            Value::Bool(true),
        ]
    );

    // The stored-property and indexed-range paths answer like the scalar one.
    c.query("CREATE INDEX FOR (n:U) ON (n.id)").unwrap();
    c.query("UNWIND [UUID(1, 2), UUID(3, 4)] AS u CREATE (:U {id: u})")
        .unwrap();
    assert_eq!(
        row(
            &mut c,
            "MATCH (n:U) WHERE n.id < UUID(1, 2) OR n.id > UUID(1, 2) RETURN count(n) AS c",
        ),
        vec![Value::Int(0)]
    );
    assert_eq!(
        row(
            &mut c,
            "MATCH (n:U) WHERE n.id <= UUID(1, 2) AND n.id >= UUID(1, 2) RETURN count(n) AS c",
        ),
        vec![Value::Int(1)]
    );

    // ORDER BY keeps the numeric order for both input spellings: one probe
    // per spelling, each with the values that spelling denotes.
    for (low, high, low_value, high_value) in [
        (
            "UUID(1, 2)",
            "UUID(3, 4)",
            u128::from(1u64) << 64 | 2,
            u128::from(3u64) << 64 | 4,
        ),
        (
            "UUID('00000000-0000-0000-0000-00000000000a')",
            "UUID('00000000-0000-0000-0000-00000000000b')",
            10,
            11,
        ),
    ] {
        let ordered = c
            .query(&format!("UNWIND [{high}, {low}] AS u RETURN u ORDER BY u"))
            .unwrap()
            .rows;
        assert_eq!(
            ordered,
            vec![vec![Value::Uuid(low_value)], vec![Value::Uuid(high_value)]],
            "{low} < {high}",
        );
    }
}

// Times: equality is local time + offset, ordering is UTC nanos then offset,
// so same-instant values are ordered and counted separately.
#[test]
fn time_equality_and_ordering_are_offset_sensitive() {
    let mut c = connection();
    let cases = [
        // (a, b, eq, lt, gt, distinct)
        (
            "time('12:00+01:00')",
            "time('12:00+01:00')",
            true,
            false,
            false,
            1,
        ),
        (
            "time('12:00+01:00')",
            "time('11:00Z')",
            false,
            false,
            true,
            2,
        ),
        // Same UTC clock time away from midnight: the order falls to the
        // offset.
        (
            "time('02:30+02:00')",
            "time('00:30Z')",
            false,
            false,
            true,
            2,
        ),
        // ... while across midnight the un-wrapped UTC nanos decide.
        (
            "time('00:30+02:00')",
            "time('22:30Z')",
            false,
            true,
            false,
            2,
        ),
        (
            "time('00:30-01:00')",
            "time('01:30Z')",
            false,
            true,
            false,
            2,
        ),
        (
            "time('12:00Z')",
            "time('12:00+00:00')",
            true,
            false,
            false,
            1,
        ),
    ];
    assert_comparison_cases(&mut c, &cases);
}

// Datetimes: equality is local date-time + zone identity (a DST fall-back
// overlap is equal yet ordered), ordering breaks instant ties on the offset
// and then the zone.
#[test]
fn datetime_equality_and_ordering_are_zone_sensitive() {
    let mut c = connection();
    let cases = [
        // (a, b, eq, lt, gt, distinct)
        (
            "datetime('2020-01-01T12:00+01:00')",
            "datetime('2020-01-01T11:00Z')",
            false,
            false,
            true,
            2,
        ),
        (
            "datetime('2020-01-01T12:00+01:00')",
            "datetime('2020-01-01T12:00[Europe/Stockholm]')",
            false,
            true,
            false,
            2,
        ),
        (
            "datetime('2020-01-01T12:00[Europe/Berlin]')",
            "datetime('2020-01-01T12:00[Europe/Stockholm]')",
            false,
            true,
            false,
            2,
        ),
        (
            "datetime('2020-01-01T12:00[Europe/Kiev]')",
            "datetime('2020-01-01T12:00[Europe/Kyiv]')",
            false,
            true,
            false,
            2,
        ),
        (
            "datetime('2020-10-25T02:30+02:00[Europe/Stockholm]')",
            "datetime('2020-10-25T02:30+01:00[Europe/Stockholm]')",
            true,
            true,
            false,
            2,
        ),
        (
            "datetime('2020-01-01T12:00Z')",
            "datetime('2020-01-01T12:00+00:00')",
            true,
            false,
            false,
            1,
        ),
    ];
    assert_comparison_cases(&mut c, &cases);
}

/// `coll.sort` orders across every value kind, the temporal kinds included
/// (ZONED DATETIME < LOCAL DATETIME < DATE < ZONED TIME < LOCAL TIME <
/// DURATION), and propagates null (live Neo4j 2026.10.1).
#[test]
fn coll_sort_orders_across_types_and_propagates_null() {
    let mut c = connection();
    let got = row(
        &mut c,
        "WITH {prop: 42} AS mapVal, ['hello'] AS listVal, \
              vector([1, 2, 3], 3, FLOAT32) AS vectorVal, \
              point({x: 0.5, y: 0.5}) AS pointVal, \
              datetime('2023-05-24T00:02:03.456789Z') AS dateTimeVal, \
              localdatetime('2023-05-24T00:02:03.456789') AS localDateTimeVal, \
              date('2023-05-24') AS dateVal, \
              time('02:02:02.000000002+00:00') AS timeVal, \
              localtime('00:02:03.456789') AS localTimeVal, \
              duration({hours: 3}) AS durationVal, \
              'hello' AS stringVal, true AS booleanVal, 1.5 AS floatVal, 7 AS intVal \
         RETURN coll.sort([intVal, floatVal, booleanVal, stringVal, durationVal, \
                           localTimeVal, timeVal, dateVal, localDateTimeVal, dateTimeVal, \
                           pointVal, vectorVal, listVal, mapVal]) \
                  = [mapVal, listVal, vectorVal, pointVal, dateTimeVal, localDateTimeVal, \
                     dateVal, timeVal, localTimeVal, durationVal, stringVal, booleanVal, \
                     floatVal, intVal] AS inTypeOrder, \
                coll.sort([]) AS emptyList, \
                coll.sort(null) AS nullInput",
    );
    assert_eq!(
        got,
        vec![
            Value::Bool(true),
            Value::List(Vec::new().into()),
            Value::Null
        ]
    );
}
