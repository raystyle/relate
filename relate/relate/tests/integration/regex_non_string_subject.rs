//! `=~` over a subject that is not a string when the row is evaluated
//! (its type is unknown at plan time) is null for that row, like the
//! string predicates — never a query error, whatever the pattern is. A
//! non-string pattern under a string subject stays a type error, and a
//! non-string literal operand is still refused at plan time.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::connection;
use common::plan::assert_batched_label_scan;
use common::rows::{assert_rejected, rows, run};
use relate::Value;

const NO_PATTERN: &str = "the regex operator requires string operands";

#[test]
fn a_non_string_property_subject_is_null() {
    let mut c = connection();
    run(&mut c, "CREATE (:Person {name: 'Frank', age: 25})");
    assert_eq!(
        rows(&mut c, "MATCH (n:Person) RETURN n.age =~ 'a.*' AS r"),
        vec![vec![Value::Null]]
    );
    // The same row with a string subject still answers a boolean.
    assert_eq!(
        rows(&mut c, "MATCH (n:Person) RETURN n.name =~ 'F.*' AS r"),
        vec![vec![Value::Bool(true)]]
    );
}

#[test]
fn a_mixed_stream_is_null_per_row_not_an_error() {
    let mut c = connection();
    assert_eq!(
        rows(&mut c, "UNWIND [1, 'abc'] AS x RETURN x =~ 'a.*' AS r"),
        vec![vec![Value::Null], vec![Value::Bool(true)]]
    );
    // The control the ticket names: the string predicates already agree.
    assert_eq!(
        rows(
            &mut c,
            "UNWIND [1, 'abc'] AS x RETURN x STARTS WITH 'a' AS r"
        ),
        vec![vec![Value::Null], vec![Value::Bool(true)]]
    );
}

#[test]
fn the_subject_decides_before_the_pattern_compiles() {
    let mut c = connection();
    // A non-string subject never compiles the pattern, so an invalid one
    // is still null; a string subject over it is the argument error.
    assert_eq!(
        rows(
            &mut c,
            "UNWIND [1, 2.5, true, [1]] AS x RETURN x =~ '[' AS r"
        ),
        vec![vec![Value::Null]; 4]
    );
    assert_rejected(
        &mut c,
        "UNWIND ['a'] AS x RETURN x =~ '[' AS r",
        "invalid regular expression",
    );
}

#[test]
fn null_propagates_ahead_of_the_operand_types() {
    let mut c = connection();
    assert_eq!(
        rows(
            &mut c,
            "UNWIND [[1, null], [null, 1], [null, null], [1, 'a'], ['a', null]] AS p \
             RETURN p[0] =~ p[1] AS r"
        ),
        vec![vec![Value::Null]; 5]
    );
}

#[test]
fn a_non_string_pattern_under_a_string_subject_is_a_type_error() {
    let mut c = connection();
    for query in [
        "UNWIND ['abc'] AS x UNWIND [1] AS y RETURN x =~ y AS r",
        "UNWIND ['abc'] AS x WITH x, 1 AS y RETURN x =~ y AS r",
    ] {
        assert_rejected(&mut c, query, NO_PATTERN);
    }
}

#[test]
fn a_non_string_subject_is_null_whatever_the_pattern_is() {
    let mut c = connection();
    assert_eq!(
        rows(
            &mut c,
            "UNWIND [[1, 2], [null, 2], [1, null], [1, '[']] AS p RETURN p[0] =~ p[1] AS r"
        ),
        vec![vec![Value::Null]; 4]
    );
    assert_eq!(
        rows(&mut c, "UNWIND [1] AS x UNWIND [2] AS y RETURN x =~ y AS r"),
        vec![vec![Value::Null]]
    );
}

#[test]
fn a_statically_known_non_string_operand_is_refused_at_plan_time() {
    let mut c = connection();
    for query in [
        "RETURN 1 =~ 'a.*' AS r",
        "RETURN 'abc' =~ 1 AS r",
        "MATCH (n) WHERE n.age =~ 13 RETURN n",
    ] {
        let error = assert_rejected(
            &mut c,
            query,
            "Type mismatch: expected String but was Integer",
        );
        assert!(
            !error.to_string().contains(NO_PATTERN),
            "{query}: the plan-time refusal, not the runtime one: {error}"
        );
    }
}

#[test]
fn a_where_filter_over_a_non_string_property_drops_the_row() {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:Person {name: 'Frank', age: 25}), (:Person {name: 'Alice'}), \
                (:Person {name: 'Bob', age: 'abc'})",
    );
    assert_eq!(
        rows(
            &mut c,
            "MATCH (n:Person) WHERE n.age =~ 'a.*' RETURN n.name AS name"
        ),
        vec![vec![Value::String("Bob".into())]]
    );
    assert!(rows(
        &mut c,
        "MATCH (n:Person) WHERE n.age =~ 'z.*' RETURN n.name AS name"
    )
    .is_empty());
    // NOT of null is null: the non-string row is dropped, not kept.
    assert!(rows(
        &mut c,
        "MATCH (n:Person {name: 'Frank'}) WHERE NOT n.age =~ 'a.*' RETURN n.name AS name"
    )
    .is_empty());
}

/// The non-string subject's filter stays on the batched `NodeBytecode`
/// scan chain, with no decline to the walker, like the string subject's.
#[test]
fn the_scan_filter_stays_batched_whatever_the_subject_type() {
    let mut c = seeded();
    let no_params = BTreeMap::new();
    for subject in ["n.name", "n.age"] {
        assert_batched_label_scan(
            &mut c,
            &format!("MATCH (n:Person) WHERE {subject} =~ 'n1.*' RETURN count(n) AS c"),
            &no_params,
        );
    }
}

#[test]
fn the_scan_filter_answers_per_row_whatever_the_subject_type() {
    let mut c = seeded();
    for (subject, expected) in [("n.name", 1111), ("n.age", 0)] {
        assert_eq!(
            rows(
                &mut c,
                &format!("MATCH (n:Person) WHERE {subject} =~ 'n1.*' RETURN count(n) AS c")
            ),
            vec![vec![Value::Int(expected)]],
            "{subject}"
        );
    }
}

fn seeded() -> relate::Connection {
    let mut c = connection();
    run(
        &mut c,
        "UNWIND range(1, 2000) AS i CREATE (:Person {name: 'n' + toString(i), age: i})",
    );
    c
}
