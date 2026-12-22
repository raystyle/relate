//! A leading constant `WITH` carrying a structured constant must not freeze
//! the planning statement's literals into a cached plan. A map keeps its
//! scalar elements as plan-cache placeholders (ADR-0503), re-bound on every
//! execution; pre-building the map into one shared value at plan time served
//! the first statement's values to every later statement of the same
//! template (`10, 10, 10` for `k = 1, 2, 3`).

use crate::common;

#[test]
fn a_changed_map_literal_in_a_reduce_body_answers_its_own_value() {
    let mut conn = common::fixtures::connection();
    for k in [1_i64, 2, 3, 1] {
        let statement =
            format!("WITH {{k: {k}}} AS m RETURN reduce(t = 0, x IN range(1, 10) | t + m.k) AS s");
        assert_eq!(
            common::rows::scalar_one(&mut conn, &statement),
            relate::Value::Int(10 * k),
            "{statement}: the map's own value, not a cached statement's"
        );
    }
}

#[test]
fn a_changed_list_literal_in_a_reduce_body_answers_its_own_value() {
    let mut conn = common::fixtures::connection();
    for (xs, expected) in [("[1, 2, 3]", 60_i64), ("[4, 5, 6]", 150), ("[1, 2, 3]", 60)] {
        let statement = format!(
            "WITH {xs} AS l RETURN reduce(t = 0, x IN range(1, 10) | t + l[0] + l[1] + l[2]) AS s"
        );
        assert_eq!(
            common::rows::scalar_one(&mut conn, &statement),
            relate::Value::Int(expected),
            "{statement}: the list's own values, not a cached statement's"
        );
    }
}
