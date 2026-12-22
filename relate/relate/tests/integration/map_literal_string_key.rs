//! A map-literal *expression* takes name keys only: a quoted
//! string-literal key (`RETURN {'a': 1}`) is a syntax error, as in
//! Neo4j — a Cypher map key is a name (identifier, keyword, or
//! backticked), never a string literal. Identifier and backticked keys
//! keep parsing, and pattern property maps (a different production)
//! keep accepting string-literal keys.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, scalar_one};
use relate::Value;

#[test]
fn a_map_literal_expression_rejects_a_quoted_string_key() {
    let mut c = connection();
    for query in [
        "RETURN {'a': 1} AS m",
        "RETURN {'a': 1}.a AS v",
        "RETURN {\"a\": 1} AS m",
    ] {
        let error = err_text(c.query(query));
        assert!(
            error.contains("expected map key (identifier)"),
            "{query}\n  expected the string-key rejection, got: {error}"
        );
    }
}

#[test]
fn identifier_and_backticked_map_literal_keys_still_parse() {
    let mut c = connection();
    for query in ["RETURN {a: 1} AS m", "RETURN {`a`: 1} AS m"] {
        let Value::Map(m) = scalar_one(&mut c, query) else {
            panic!("{query}: expected a map, got the wrong column kind")
        };
        assert_eq!(m.len(), 1, "{query}");
        assert_eq!(m.get("a"), Some(&Value::Int(1)), "{query}");
    }
}

#[test]
fn pattern_property_maps_keep_accepting_string_keys() {
    let mut c = connection();
    for query in [
        "CREATE (n {'a': 1}) RETURN n.a",
        "CREATE (n {\"a\": 1}) RETURN n.a",
    ] {
        assert_eq!(scalar_one(&mut c, query), Value::Int(1), "{query}");
    }
}
