//! A vector metric keyword is syntax, not a value: under `GROUP BY` or an
//! aggregating projection it stays the literal `vector_distance` /
//! `vector_norm` read, never an enclosing child bound and evaluated alone.

use crate::common;

use relate::Value;

use common::fixtures::connection;

fn int_float_rows(result: relate::QueryResult) -> Vec<(i64, f64)> {
    let mut rows: Vec<(i64, f64)> = result
        .rows
        .into_iter()
        .map(|row| match row.as_slice() {
            [Value::Int(x), Value::Float(d)] => (*x, *d),
            other => panic!("unexpected row {other:?}"),
        })
        .collect();
    rows.sort_by_key(|r| r.0);
    rows
}

#[test]
fn group_by_keeps_vector_distance_metric_in_order_by() {
    let mut connection = connection();
    for (metric, _) in relate_ir::VectorMetric::ALL {
        let result = connection
            .query(&format!(
                "UNWIND [1, 2] AS x RETURN sum(x) AS c GROUP BY x \
                 ORDER BY vector_distance(vector([1, 2, 3], 3, INTEGER), \
                 vector([1, -2, 127], 3, INTEGER8), {metric})"
            ))
            .unwrap_or_else(|e| panic!("{metric}: {e}"));
        let mut cs: Vec<Value> = result.rows.into_iter().map(|r| r[0].clone()).collect();
        cs.sort_by_key(|v| match v {
            Value::Int(i) => *i,
            other => panic!("{other:?}"),
        });
        assert_eq!(cs, vec![Value::Int(1), Value::Int(2)], "{metric}");
    }
}

#[test]
fn group_by_keeps_vector_norm_metric_in_order_by() {
    let mut connection = connection();
    for metric in ["EUCLIDEAN", "MANHATTAN"] {
        let result = connection
            .query(&format!(
                "UNWIND [1, 2] AS x RETURN sum(x) AS c GROUP BY x \
                 ORDER BY vector_norm(vector([1, 2, 3], 3, INTEGER), {metric})"
            ))
            .unwrap_or_else(|e| panic!("{metric}: {e}"));
        assert_eq!(result.rows.len(), 2, "{metric}");
    }
}

#[test]
fn aggregate_projection_with_vector_metric_arguments_evaluates() {
    let mut connection = connection();
    let result = connection
        .query(
            "UNWIND [1, 2] AS x RETURN x, \
             sum(x) + vector_distance(vector([3, 4], 2, INTEGER), \
             vector([0, 0], 2, INTEGER), EUCLIDEAN) AS d",
        )
        .unwrap();
    assert_eq!(int_float_rows(result), vec![(1, 6.0), (2, 7.0)]);

    let result = connection
        .query(
            "UNWIND [1, 2] AS x WITH x, sum(x) AS s \
             RETURN x, vector_norm(vector([3, 4], 2, INTEGER), EUCLIDEAN) \
             + s AS n",
        )
        .unwrap();
    assert_eq!(int_float_rows(result), vec![(1, 6.0), (2, 7.0)]);
}
