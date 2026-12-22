//! REL8-3182: `allReduce()`'s reduction step must have the accumulator's
//! type up to coercion; a statically decided mismatch is a compile-time
//! SyntaxError, even over an empty list.

use crate::common;

use common::fixtures::connection;
use common::rows::{assert_ce_rejection, scalar};

use relate::Value;

const SYNTAX: &str = "SyntaxError";

#[test]
fn a_mismatched_reduction_is_a_compile_time_syntax_error() {
    let mut conn = connection();
    for (query, suffix) in [
        (
            "RETURN allReduce(r = 'a', x IN [1] | 2, true) AS c",
            "Type mismatch: accumulator is String but reduction has type Integer",
        ),
        (
            "RETURN allReduce(r = 1, x IN [] | 1.5, false) AS c",
            "Type mismatch: accumulator is Integer but reduction has type Float",
        ),
    ] {
        assert_ce_rejection(&mut conn, query, suffix, SYNTAX);
    }
}

#[test]
fn a_coercible_reduction_and_a_runtime_typed_list_keep_answering() {
    let mut conn = connection();
    for query in [
        "RETURN allReduce(r = 1.5, x IN [] | 2, true) AS c",
        "WITH [1, 2] AS xs RETURN allReduce(r = 0, x IN xs | r + x, r < 5) AS c",
    ] {
        assert_eq!(scalar(&mut conn, query), Value::Bool(true), "{query}");
    }
}

#[test]
fn reduce_still_converts_between_numeric_kinds() {
    let mut conn = connection();
    assert_eq!(
        scalar(&mut conn, "RETURN reduce(r = 1, x IN [] | 1.5) AS c"),
        Value::Int(1)
    );
    assert_eq!(
        scalar(&mut conn, "RETURN reduce(r = 1, x IN [3.6] | r + x) AS c"),
        Value::Float(4.6)
    );
}

#[test]
fn a_cached_template_under_a_mismatched_list_still_rejects() {
    let mut conn = connection();
    assert_eq!(
        scalar(
            &mut conn,
            "RETURN allReduce(r = 1, x IN [1] | x, true) AS c"
        ),
        Value::Bool(true)
    );
    for (query, suffix) in [
        (
            "RETURN allReduce(r = 1, x IN [1.5] | x, true) AS c",
            "Type mismatch: accumulator is Integer but reduction has type Float",
        ),
        (
            "RETURN allReduce(r = 1, x IN ['s'] | x, true) AS c",
            "Type mismatch: accumulator is Integer but reduction has type String",
        ),
    ] {
        assert_ce_rejection(&mut conn, query, suffix, SYNTAX);
    }
}
