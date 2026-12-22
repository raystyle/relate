//! REL8-2699: `reduce(s = [], x IN xs | s + [x])` extends the accumulator in
//! place; the fold used to copy the whole list on every element.

use crate::common;

use common::fixtures::connection;
use common::rows::run;
use common::values::list;

use relate::Value;
use std::time::{Duration, Instant};

/// Elements appended by the budgeted run. The copying fold took ~27 s at 80k
/// and grows quadratically (minutes here); the in-place fold takes well
/// under a second.
const APPENDS: usize = 200_000;
const BUDGET: Duration = Duration::from_secs(20);

fn ints(v: &Value) -> Vec<i64> {
    let Value::List(xs) = v else {
        panic!("expected a list, got {v:?}");
    };
    xs.iter()
        .map(|x| match x {
            Value::Int(i) => *i,
            other => panic!("expected an integer, got {other:?}"),
        })
        .collect()
}

#[test]
fn list_append_in_reduce_is_linear_in_the_element_count() {
    let mut c = connection();
    let statement =
        format!("RETURN size(reduce(s = [], i IN range(1, {APPENDS}) | s + ['x'])) AS n");
    let started = Instant::now();
    let r = run(&mut c, &statement);
    let elapsed = started.elapsed();
    assert_eq!(r.rows[0][0], Value::Int(APPENDS as i64));
    assert!(
        elapsed < BUDGET,
        "{APPENDS} appends took {elapsed:?}: the accumulator is being copied per element"
    );
}

#[test]
fn a_non_list_start_and_a_null_operand_keep_plus_semantics() {
    let mut c = connection();
    let r = run(
        &mut c,
        "RETURN reduce(s = 0, i IN [1, 2] | s + [i]) AS a, \
                reduce(s = [], i IN [1, 2] | s + null) AS b",
    );
    // `0 + [1]` prepends the scalar, so the list starts as [0] and grows.
    assert_eq!(ints(&r.rows[0][0]), vec![0, 1, 2]);
    assert_eq!(r.rows[0][1], Value::Null);
}

#[test]
fn appending_a_list_of_lists_splices_its_elements() {
    let mut c = connection();
    let r = run(
        &mut c,
        "RETURN reduce(s = [], i IN [1, 2] | s + [[i]]) AS r",
    );
    assert_eq!(
        r.rows[0][0],
        list(vec![list(vec![Value::Int(1)]), list(vec![Value::Int(2)])])
    );
}

#[test]
fn list_append_keeps_the_accumulator_value_semantics() {
    let mut c = connection();
    let r = run(
        &mut c,
        "WITH [1] AS base \
         RETURN reduce(s = base, i IN [2, 3] | s + [i]) AS r, base AS b",
    );
    assert_eq!(ints(&r.rows[0][0]), vec![1, 2, 3]);
    assert_eq!(
        ints(&r.rows[0][1]),
        vec![1],
        "the shared source is untouched"
    );
}

/// `s + [s]` nests the accumulator one level deeper per element, so the fold
/// must refuse it with the typed depth-cap error rather than build the value.
#[test]
fn a_reduce_append_nesting_past_the_depth_cap_is_refused() {
    let mut c = connection();
    let err = c
        .query("RETURN reduce(s = [], i IN range(1, 600) | s + [s]) AS r")
        .expect_err("600 nested levels must exceed the depth cap");
    assert!(
        matches!(&err, relate::Error::Execution(msg) if msg.starts_with("ValueDepthExceeded:")),
        "typed depth-cap refusal, got {err:?}"
    );
}
