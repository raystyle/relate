//! Generalized simple-CASE `WHEN` operands (CIP-143/CIP-190): a leading
//! comparison operator, a comma-separated `<when operand list>`, an
//! `IS [NOT] [<normal form>] NORMALIZED` predicate (CIP-133) and a bare
//! `:: <value type>` predicate — the forms the acceptance CaseExpression
//! suite exercises. Also pins a pattern predicate as a list comprehension's
//! WHERE filter, which a projection allows only in that position.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::rows;

#[test]
fn simple_case_comparison_when_operand_compares_the_case_operand() {
    // `CASE x WHEN < 1 THEN 1 ELSE 2.0 END` is `CASE WHEN x < 1 ...`.
    assert_eq!(
        rows(
            &mut connection(),
            "UNWIND [0.5, 1.5] AS x WITH (CASE x WHEN < 1 THEN 1 ELSE 2.0 END) AS x \
              RETURN x, x + 1 ORDER BY x"
        ),
        vec![
            vec![Value::Int(1), Value::Int(2)],
            vec![Value::Float(2.0), Value::Float(3.0)],
        ]
    );
}

#[test]
fn simple_case_comparison_when_operand_supports_all_operators() {
    assert_eq!(
        rows(
            &mut connection(),
            "UNWIND [0, 1, 2, 3] AS x \
              RETURN CASE x WHEN <= 0 THEN 'a' WHEN = 1 THEN 'b' WHEN >= 3 THEN 'd' \
              WHEN <> 2 THEN 'c' ELSE 'e' END AS r ORDER BY x"
        ),
        vec![
            vec![Value::String("a".into())],
            vec![Value::String("b".into())],
            vec![Value::String("e".into())],
            vec![Value::String("d".into())],
        ]
    );
}

#[test]
fn simple_case_when_operand_list_is_an_or_of_equalities() {
    assert_eq!(
        rows(
            &mut connection(),
            "UNWIND [1000, 1500, 2000, 2500, 3000, 3500] AS s \
              RETURN CASE s WHEN 1000, 1500 THEN 'low' WHEN 2000, 2500 THEN 'med' \
              WHEN 3000, 3500 THEN 'high' END AS res ORDER BY res"
        ),
        vec![
            vec![Value::String("high".into())],
            vec![Value::String("high".into())],
            vec![Value::String("low".into())],
            vec![Value::String("low".into())],
            vec![Value::String("med".into())],
            vec![Value::String("med".into())],
        ]
    );
}

#[test]
fn simple_case_when_operand_list_mixes_comparison_and_is_null() {
    assert_eq!(
        rows(
            &mut connection(),
            "UNWIND [1000, 2500, 3000] AS s \
              RETURN CASE s WHEN < 1500, IS NULL THEN 'low' WHEN <= 2500 THEN 'med' \
              ELSE 'high' END AS res ORDER BY res"
        ),
        vec![
            vec![Value::String("high".into())],
            vec![Value::String("low".into())],
            vec![Value::String("med".into())],
        ]
    );
}

#[test]
fn simple_case_normalized_when_operand() {
    assert_eq!(
        rows(
            &mut connection(),
            "RETURN CASE 'abc' WHEN IS NFC NORMALIZED THEN 'nfc' ELSE 'other' END AS r"
        ),
        vec![vec![Value::String("nfc".into())]]
    );
    // "é" as e + U+0301 is NFD, not NFC.
    let decomposed = "e\u{301}";
    assert_eq!(
        rows(
            &mut connection(),
            &format!(
            "RETURN CASE '{decomposed}' WHEN IS NOT NFC NORMALIZED THEN 'not' ELSE 'other' END AS r"
        )
        ),
        vec![vec![Value::String("not".into())]]
    );
}

#[test]
fn simple_case_bare_type_predicate_when_operand() {
    assert_eq!(
        rows(
            &mut connection(),
            "RETURN CASE 1 WHEN :: INTEGER THEN 'int' ELSE 'other' END AS r"
        ),
        vec![vec![Value::String("int".into())]]
    );
}

/// A simple CASE evaluates its test operand once, whatever the `WHEN`
/// form. Each query below has arms that partition the operand's value
/// (`< 0.5` / `>= 0.5`, `true` / `false`, ...), so a single draw always
/// selects an arm and an operand re-drawn per arm falls through to the
/// `'FAIL'` ELSE about a quarter of the time. 2000 rows per query make a
/// per-arm re-evaluation fail with probability 1 - 2^-1000 or so.
#[test]
fn simple_case_evaluates_a_nondeterministic_operand_once_for_every_when_form() {
    let queries = [
        // comparison operator
        "CASE rand() WHEN < 0.5 THEN 'ok' WHEN >= 0.5 THEN 'ok' ELSE 'FAIL' END",
        // plain value (equality) on a boolean operand
        "CASE rand() < 0.5 WHEN true THEN 'ok' WHEN false THEN 'ok' ELSE 'FAIL' END",
        // operand list
        "CASE rand() < 0.5 WHEN true, null THEN 'ok' WHEN false THEN 'ok' ELSE 'FAIL' END",
        // IN
        "CASE rand() < 0.5 WHEN IN [true] THEN 'ok' WHEN IN [false] THEN 'ok' ELSE 'FAIL' END",
        // string predicates
        "CASE toString(rand() < 0.5) WHEN STARTS WITH 't' THEN 'ok' \
         WHEN STARTS WITH 'f' THEN 'ok' ELSE 'FAIL' END",
        "CASE toString(rand() < 0.5) WHEN ENDS WITH 'e' THEN 'ok' ELSE 'FAIL' END",
        "CASE toString(rand() < 0.5) WHEN CONTAINS 'e' THEN 'ok' ELSE 'FAIL' END",
        // regular expression
        "CASE toString(rand() < 0.5) WHEN =~ 't.*' THEN 'ok' WHEN =~ 'f.*' THEN 'ok' \
         ELSE 'FAIL' END",
        // IS predicates
        "CASE rand() < 0.5 WHEN IS NULL THEN 'FAIL' WHEN IS NOT NULL THEN 'ok' END",
        "CASE rand() < 0.5 WHEN IS :: BOOLEAN THEN 'ok' ELSE 'FAIL' END",
    ];
    let mut conn = connection();
    for case in queries {
        let got = rows(
            &mut conn,
            &format!("UNWIND range(1, 2000) AS i RETURN {case} AS r"),
        );
        assert_eq!(got.len(), 2000, "{case}");
        assert!(
            got.iter()
                .all(|row| row == &vec![Value::String("ok".into())]),
            "an arm saw a different draw than the others: {case}"
        );
    }
}

/// The nondeterministic operand's arms read one draw in the aggregating
/// projection too: the operand holds an aggregate and `rand()`, and both
/// arm predicates read the group's `sum`.
#[test]
fn simple_case_evaluates_an_aggregating_nondeterministic_operand_once() {
    let got = rows(
        &mut connection(),
        "UNWIND range(1, 500) AS i WITH i AS k, i AS v \
         RETURN k, CASE rand() * 2 * sum(v) \
             WHEN < sum(v) THEN 'ok' WHEN >= sum(v) THEN 'ok' ELSE 'FAIL' END AS r",
    );
    assert_eq!(got.len(), 500);
    assert!(
        got.iter().all(|row| row[1] == Value::String("ok".into())),
        "{got:?}"
    );
}

/// An operand over an empty group still evaluates once and binds for the
/// arms: no rows reach the aggregation, `sum` is 0, so the operand is 0.0
/// whatever `rand()` drew and the `< 1.0` arm is the one that is true.
#[test]
fn simple_case_over_an_empty_aggregation_group_still_binds_its_operand() {
    let got = rows(
        &mut connection(),
        "MATCH (n:Nothing) RETURN CASE rand() * sum(1) WHEN < 1.0 THEN 'lt' ELSE 'else' END AS r",
    );
    assert_eq!(got, vec![vec![Value::String("lt".into())]]);
}

/// A nested simple CASE carries its own operand: the inner operand and
/// inner arms never see the outer's value, and the outer arm still reads
/// the outer draw after the inner CASE evaluated.
#[test]
fn nested_simple_cases_keep_their_own_operand() {
    let got = rows(
        &mut connection(),
        "UNWIND range(1, 200) AS i \
         RETURN CASE rand() * 0 + 1 \
             WHEN = (CASE rand() * 0 + 2 WHEN = 2.0 THEN 1.0 ELSE 0.0 END) THEN 'ok' \
             ELSE 'FAIL' END AS r",
    );
    assert_eq!(got.len(), 200);
    assert!(got
        .iter()
        .all(|row| row == &vec![Value::String("ok".into())]));
}

/// A stable operand (a property read here) keeps its one-lookup-per-arm
/// shape and the first-true-arm rule.
#[test]
fn simple_case_over_a_stable_operand_still_selects_the_first_true_arm() {
    let mut conn = connection();
    conn.query("CREATE (:T {v: 5})").unwrap();
    let got = rows(
        &mut conn,
        "MATCH (t:T) RETURN CASE t.v WHEN < 3 THEN 'low' WHEN < 9 THEN 'mid' \
         WHEN < 99 THEN 'high' ELSE 'none' END AS r",
    );
    assert_eq!(got, vec![vec![Value::String("mid".into())]]);
}

#[test]
fn pattern_predicate_is_a_legal_comprehension_where_filter_in_a_projection() {
    let mut conn = connection();
    conn.query("CREATE (:test)<-[:rel]-(:test_rel)").unwrap();
    let result = conn
        .query(
            "MATCH (t:test) WITH COLLECT(t) AS ts \
             WITH CASE 1 WHEN 0 THEN [] ELSE [t IN ts WHERE (t)<--()] END AS res \
             RETURN COUNT(res) AS count",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);
}
