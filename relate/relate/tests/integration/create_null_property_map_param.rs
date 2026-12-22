//! `CREATE (n:L $p)` and `CREATE ()-[:T $p]->()` with `$p` bound to null:
//! live Neo4j 2026.11.0 rejects the statement (22N01, "Expected the value
//! NO_VALUE to be of type MAP, but was of type NULL"); the engine used to
//! read the null as the empty map and create an element from data that was
//! never a map. A map and an empty map still create. The G3 null-in-clause
//! differential found it.

use crate::common;

use common::fixtures::connection;
use common::rows::{assert_rejected_with_params, run, run_with_params, scalar_one};
use common::values::{map, params};
use relate::Value;

const NOT_A_MAP: &str = "pattern properties must be a map";

#[test]
fn a_null_property_map_parameter_is_a_type_error_and_creates_nothing() {
    let mut conn = connection();
    for query in [
        "CREATE (c:L $p) RETURN properties(c) AS r",
        "CREATE (a:L)-[r:T $p]->(b:L) RETURN properties(r) AS r",
    ] {
        let error =
            assert_rejected_with_params(&mut conn, query, params(&[("p", Value::Null)]), NOT_A_MAP);
        common::rows::assert_error_class(&error, "TypeError", query);
    }
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n) RETURN count(n) AS c"),
        Value::Int(0)
    );
}

#[test]
fn a_map_parameter_still_creates_and_a_literal_null_entry_is_dropped() {
    let mut conn = connection();
    run_with_params(
        &mut conn,
        "CREATE (c:L $p)",
        params(&[("p", map(&[("a", Value::Int(1))]))]),
    );
    run_with_params(&mut conn, "CREATE (c:L $p)", params(&[("p", map(&[]))]));
    run(&mut conn, "CREATE (:L {a: null})");
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:L) RETURN count(n) AS c"),
        Value::Int(3)
    );
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:L) WHERE n.a = 1 RETURN count(n) AS c"),
        Value::Int(1)
    );
}

/// The case this file must not break: a map holding null *values* still
/// creates the node and skips the null properties, whether the map is a
/// literal or a parameter, and `SET n += {age: null}` still removes the
/// property. Only a map that is itself null is the type error above.
#[test]
fn null_values_inside_a_map_are_skipped_and_the_node_is_created() {
    let mut conn = connection();
    run(&mut conn, "CREATE (:Foo {name: 'joe', age: null})");
    run_with_params(
        &mut conn,
        "CREATE (:Foo $p)",
        params(&[(
            "p",
            map(&[("name", Value::String("joe".into())), ("age", Value::Null)]),
        )]),
    );
    // Both nodes exist, each with the one non-null property.
    assert_eq!(
        scalar_one(
            &mut conn,
            "MATCH (n:Foo) WHERE n.name = 'joe' AND keys(n) = ['name'] RETURN count(n) AS c"
        ),
        Value::Int(2)
    );
    run(&mut conn, "MATCH (n:Foo) SET n.age = 3");
    run(&mut conn, "MATCH (n:Foo) SET n += {age: null}");
    assert_eq!(
        scalar_one(
            &mut conn,
            "MATCH (n:Foo) WHERE keys(n) = ['name'] RETURN count(n) AS c"
        ),
        Value::Int(2)
    );
}
