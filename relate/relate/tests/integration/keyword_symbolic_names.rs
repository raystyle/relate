//! LABS-183 / ADR-0191: cross-position coverage for keywords as symbolic
//! names. Each test binds a keyword spelling in one grammar position and
//! reads it back from another: a pattern variable read in RETURN, a FOREACH
//! loop variable read in its body, a list-comprehension variable read in its
//! body, and a map-literal key read back through a property access. The
//! recommendations walkthrough statements are pinned by
//! `keyword_aliases.rs`; this file is the cross-position companion.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::{rows, run};
use common::values::string;

/// `as` is bound as a node pattern variable and read as a RETURN item's
/// property base: binding position to reference position.
#[test]
fn keyword_pattern_variable_is_read_in_return() {
    let mut c = connection();
    run(&mut c, "CREATE (:Movie {title: 'Inception'})");

    assert_eq!(
        rows(&mut c, "MATCH (as:Movie) RETURN as.title"),
        vec![vec![string("Inception")]]
    );
}

/// `where` is bound as a FOREACH loop variable and read inside the loop
/// body: binding position to reference position, through a map key.
#[test]
fn keyword_foreach_variable_is_read_in_its_body() {
    let mut c = connection();
    run(&mut c, "FOREACH (where IN [1, 2] | CREATE (n {v: where}))");

    assert_eq!(
        rows(&mut c, "MATCH (n) RETURN n.v ORDER BY n.v"),
        vec![vec![Value::Int(1)], vec![Value::Int(2)]]
    );
}

/// `as` is bound as a list-comprehension variable and read in the
/// comprehension's WHERE predicate and map expression.
#[test]
fn keyword_list_comprehension_variable_is_read_in_its_body() {
    let mut c = connection();
    assert_eq!(
        rows(
            &mut c,
            "RETURN [as IN [1, 2, 3] WHERE as > 1 | as * 10] AS r"
        ),
        vec![vec![Value::List(
            vec![Value::Int(20), Value::Int(30)].into()
        )]]
    );
}

/// `union` is a map-literal key and is read back through a property access:
/// key position to reference position.
#[test]
fn keyword_map_key_is_read_back() {
    let mut c = connection();
    assert_eq!(
        rows(&mut c, "RETURN {union: 1}.union"),
        vec![vec![Value::Int(1)]]
    );
}

/// One statement crosses alias, binding and key positions: `as` is a WITH
/// alias and a map key/value, `where` is a pattern variable, and the
/// returned aliases `union`/`r` are keyword spellings too.
#[test]
fn keyword_names_cross_alias_binding_and_key_positions() {
    let mut c = connection();
    run(&mut c, "CREATE (:Movie {title: 'Inception'})");

    assert_eq!(
        rows(
            &mut c,
            "WITH 1 AS as MATCH (where:Movie) \
             RETURN where.title AS union, {as: as}.as AS r"
        ),
        vec![vec![string("Inception"), Value::Int(1)]]
    );
}

/// ADR-0792: `all` bound by `AS` and read back as a bare RETURN/WITH item,
/// through a constraint listing's `YIELD name AS all` too; `RETURN ALL 1`
/// keeps the modifier and `all(...)` the quantifier.
#[test]
fn all_is_a_variable_when_no_item_follows() {
    let mut c = connection();
    assert_eq!(
        rows(&mut c, "WITH 1 AS all WITH all RETURN all, 2 AS b"),
        vec![vec![Value::Int(1), Value::Int(2)]]
    );
    assert_eq!(
        rows(&mut c, "UNWIND [1, 2] AS all RETURN all ORDER BY all"),
        vec![vec![Value::Int(1)], vec![Value::Int(2)]]
    );
    run(
        &mut c,
        "CREATE CONSTRAINT my_constraint FOR (n:N) REQUIRE n.p IS UNIQUE",
    );
    assert_eq!(
        rows(
            &mut c,
            "SHOW CONSTRAINTS YIELD name AS all SHOW UNIQUENESS CONSTRAINTS \
             YIELD name AS unique RETURN all, unique"
        ),
        vec![vec![string("my_constraint"), string("my_constraint")]]
    );
    assert_eq!(rows(&mut c, "RETURN ALL 1 AS x"), vec![vec![Value::Int(1)]]);
    assert_eq!(
        rows(&mut c, "RETURN all(x IN [1] WHERE x = 1) AS a"),
        vec![vec![Value::Bool(true)]]
    );
}

/// ADR-1005: `not` and `distinct` are variables when no operand or return item
/// follows. `MATCH (NOT) RETURN NOT`, `MATCH (DISTINCT) RETURN DISTINCT`,
/// their EXPLAIN queries, and all retired reference shapes execute end-to-end.
#[test]
fn not_and_distinct_are_variables_when_no_item_follows() {
    let mut c = connection();

    // EXPLAIN statements
    assert!(c.query("EXPLAIN MATCH (NOT) RETURN NOT").is_ok());
    assert!(c.query("EXPLAIN MATCH (DISTINCT) RETURN DISTINCT").is_ok());

    // MATCH statements
    run(&mut c, "CREATE (:NotNode {p: 42}), (:DistinctNode {p: 99})");
    assert_eq!(
        rows(&mut c, "MATCH (not:NotNode) RETURN not.p"),
        vec![vec![Value::Int(42)]]
    );
    assert_eq!(
        rows(&mut c, "MATCH (distinct:DistinctNode) RETURN distinct.p"),
        vec![vec![Value::Int(99)]]
    );

    // WITH ... RETURN
    assert_eq!(
        rows(&mut c, "WITH 1 AS not RETURN not"),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(&mut c, "WITH 1 AS distinct RETURN distinct"),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(&mut c, "WITH 1 AS not WITH not RETURN not"),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(&mut c, "WITH 1 AS distinct WITH distinct RETURN distinct"),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(&mut c, "WITH 1 AS not, 2 AS x WITH x, not RETURN not"),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(&mut c, "WITH 1 AS distinct RETURN distinct < 2"),
        vec![vec![Value::Bool(true)]]
    );
    assert_eq!(
        rows(&mut c, "WITH 1 AS not RETURN not < 2"),
        vec![vec![Value::Bool(true)]]
    );
    assert_eq!(
        rows(&mut c, "WITH {p: 1} AS distinct RETURN distinct.p"),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(&mut c, "WITH {p: 1} AS not RETURN not.p"),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(&mut c, "WITH -1 AS not RETURN abs(not)"),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(&mut c, "WITH 1 AS not RETURN count(not)"),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(&mut c, "WITH 1 AS not WHERE not = 1 RETURN 1"),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(&mut c, "WITH 1 AS not RETURN 1 AS x ORDER BY not"),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(&mut c, "WITH 1 AS not RETURN [not, 2]"),
        vec![vec![Value::List(vec![Value::Int(1), Value::Int(2)].into())]]
    );

    // Operator and modifier meanings are preserved
    assert_eq!(
        rows(&mut c, "RETURN NOT true"),
        vec![vec![Value::Bool(false)]]
    );
    assert_eq!(
        rows(&mut c, "UNWIND [1, 1, 2] AS x RETURN DISTINCT x ORDER BY x"),
        vec![vec![Value::Int(1)], vec![Value::Int(2)]]
    );
}
