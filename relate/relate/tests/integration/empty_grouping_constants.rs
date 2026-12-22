//! An explicit empty grouping (`GROUP BY ()`) over no input rows answers
//! its one global group; a row-independent projection item beside the
//! aggregate answers its constant value, not null.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::{row, row_with_params, rows};
use common::values::{ints, params, string};

#[test]
fn a_literal_beside_an_empty_grouping_aggregate_answers_the_literal() {
    let mut c = connection();
    assert_eq!(
        row(
            &mut c,
            "UNWIND [] AS u RETURN 1 AS x, count(*) AS m GROUP BY ()"
        ),
        vec![Value::Int(1), Value::Int(0)]
    );
    assert_eq!(
        row(
            &mut c,
            "UNWIND [] AS u RETURN 'a' AS s, true AS b, count(*) AS m GROUP BY ()"
        ),
        vec![string("a"), Value::Bool(true), Value::Int(0)]
    );
}

#[test]
fn compound_constants_beside_an_empty_grouping_aggregate_answer_their_values() {
    let mut c = connection();
    assert_eq!(
        row(
            &mut c,
            "UNWIND [] AS u RETURN 1 + 2 AS x, [1, 2] AS l, toUpper('a') AS s, count(*) AS m GROUP BY ()"
        ),
        vec![
            Value::Int(3),
            ints(&[1, 2]),
            string("A"),
            Value::Int(0)
        ]
    );
}

#[test]
fn a_parameter_beside_an_empty_grouping_aggregate_answers_its_value() {
    let mut c = connection();
    assert_eq!(
        row_with_params(
            &mut c,
            "UNWIND [] AS u RETURN $p AS x, $p + 1 AS y, count(*) AS m GROUP BY ()",
            params(&[("p", Value::Int(7))])
        ),
        vec![Value::Int(7), Value::Int(8), Value::Int(0)]
    );
}

#[test]
fn the_with_projection_and_the_non_empty_input_answer_the_same_constant() {
    let mut c = connection();
    assert_eq!(
        row(
            &mut c,
            "UNWIND [] AS u WITH 1 AS x, count(*) AS m GROUP BY () RETURN x, m"
        ),
        vec![Value::Int(1), Value::Int(0)]
    );
    assert_eq!(
        row(
            &mut c,
            "UNWIND [4, 9] AS u RETURN 1 AS x, count(*) AS m GROUP BY ()"
        ),
        vec![Value::Int(1), Value::Int(2)]
    );
}

#[test]
fn an_empty_non_empty_grouping_still_yields_no_row() {
    let mut c = connection();
    assert!(rows(
        &mut c,
        "UNWIND [] AS u RETURN u AS k, 1 AS x, count(*) AS m GROUP BY u"
    )
    .is_empty());
}
