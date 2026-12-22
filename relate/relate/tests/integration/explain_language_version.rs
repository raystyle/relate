//! The wire plan's language version (ADR-0882): the root `version` arg
//! and the representation header name Cypher 25, the one language the
//! engine runs, under the default and an explicit `CYPHER 25` preamble.
//! The `CYPHER 5` refusal is pinned in `cypher_version_preamble`.

use crate::common;

use common::fixtures::connection;
use common::plan::{neo4j_wire_arg, plan};

/// The root `version` arg and the first line of `string-representation`
/// of `statement`'s wire plan.
fn wire_language(statement: &str) -> (relate::Value, String) {
    let result = connection().query(statement).unwrap();
    let root = plan(&result);
    let version = neo4j_wire_arg(root, "version").expect("the root args carry version");
    let Some(relate::Value::String(representation)) = neo4j_wire_arg(root, "string-representation")
    else {
        panic!("the root args carry a string-representation");
    };
    let header = representation
        .lines()
        .next()
        .expect("the representation has a header line");
    (version, header.to_string())
}

#[test]
fn the_default_and_an_explicit_cypher_25_preamble_report_25() {
    for statement in [
        "EXPLAIN RETURN 1",
        "CYPHER 25 EXPLAIN RETURN 1",
        "PROFILE RETURN 1",
        "CYPHER 25 PROFILE RETURN 1",
    ] {
        assert_eq!(
            wire_language(statement),
            (relate::Value::String("25".into()), "Cypher 25".to_string()),
            "{statement}"
        );
    }
}

/// The wire constant is the parser's one admitted language version, not a
/// second copy that could drift from it.
#[test]
fn the_wire_version_is_the_version_the_parser_admits() {
    assert_eq!(
        relate_model::wire::CYPHER_VERSION,
        relate_parser::error::SUPPORTED_CYPHER_VERSION.to_string()
    );
}
