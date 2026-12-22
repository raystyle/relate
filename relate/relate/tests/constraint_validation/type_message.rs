//! A property type violation names the entity and both types, in the shape
//! Neo4j reports, on every path that can raise it (ADR-0172 §6: the
//! incremental write check, the constraint-creation recheck and the
//! graph-type-derived constraint raise one message).

use crate::common::values::{creation_failure, property_type};
use crate::support::*;

const VECTOR4: &str =
    "CREATE CONSTRAINT n FOR (s:Sensor) REQUIRE s.embedding IS :: VECTOR<FLOAT32>(4)";
const REL_VECTOR4: &str =
    "CREATE CONSTRAINT rv FOR ()-[r:SEES]-() REQUIRE r.embedding IS :: VECTOR<FLOAT32>(4)";

fn sensor(name: &str, id: i64, actual: &str) -> String {
    property_type(
        name,
        &format!("Node({id}) with label `Sensor`"),
        "embedding",
        "VECTOR<FLOAT32 NOT NULL>(4)",
        actual,
    )
}

violations! {
    vector_dimension_mismatch_create: [VECTOR4]
        => "CREATE (:Sensor {embedding: vector([1.0, 2.0, 3.0], 3, FLOAT32)})",
           sensor("n", 0, "VECTOR<FLOAT32 NOT NULL>(3)");
    vector_coordinate_type_mismatch_create: [VECTOR4]
        => "CREATE (:Sensor {embedding: vector([1.0, 2.0, 3.0, 4.0], 4, FLOAT64)})",
           sensor("n", 0, "VECTOR<FLOAT NOT NULL>(4)");
    vector_dimension_mismatch_set_names_the_entity:
        [VECTOR4, "CREATE (:Sensor {embedding: vector([1.0, 2.0, 3.0, 4.0], 4, FLOAT32)}), (:Sensor {embedding: vector([1.0, 2.0, 3.0, 4.0], 4, FLOAT32)})"]
        => "MATCH (s:Sensor) WHERE id(s) = 1 SET s.embedding = vector([1.0], 1, FLOAT32)",
           sensor("n", 1, "VECTOR<FLOAT32 NOT NULL>(1)");
    plain_mismatch_set_names_the_entity:
        [TYPED, "CREATE (:P {age: 1}), (:P {age: 2})"]
        => "MATCH (n:P) WHERE id(n) = 1 SET n.age = 'old'", p_age(1);
    relationship_vector_mismatch: [REL_VECTOR4]
        => "CREATE ()-[:SEES {embedding: vector([1.0, 2.0], 2, FLOAT32)}]->()",
           property_type(
               "rv",
               "Relationship(0) with type `SEES`",
               "embedding",
               "VECTOR<FLOAT32 NOT NULL>(4)",
               "VECTOR<FLOAT32 NOT NULL>(2)",
           );
    relationship_plain_mismatch_set_names_the_entity:
        [REL_TYPED, "CREATE ()-[:R {t: 1}]->(), ()-[:R {t: 2}]->()"]
        => "MATCH ()-[r:R]->() WHERE id(r) = 1 SET r.t = 'x'", r_t(1);
    // The recheck over existing bad data names the first violating entity
    // (ascending id), whatever else violates after it.
    creation_over_bad_data_names_the_first_entity:
        ["CREATE (:P {age: 1}), (:P {age: 'a'}), (:P {age: true})"]
        => TYPED, creation_failure(p_age(1));
    creation_over_bad_vectors_names_the_first_entity:
        ["CREATE (:Sensor {embedding: vector([1.0, 2.0, 3.0, 4.0], 4, FLOAT32)}), (:Sensor {embedding: vector([1.0, 2.0, 3.0], 3, FLOAT32)})"]
        => VECTOR4, creation_failure(sensor("n", 1, "VECTOR<FLOAT32 NOT NULL>(3)"));
    // A graph-type-derived constraint raises the same message under its
    // generated name.
    graph_type_derived_names_the_entity: [
        "ALTER CURRENT GRAPH TYPE SET { (:P => {age :: INTEGER}) }",
        "CREATE (:P {age: 1})"
    ]
        => "CREATE (:P {age: 'old'})", typed_node("constraint_c71317ba", 1);
}

/// The creation recheck (full scan) and the incremental write check raise
/// the same text for the same violation: the same entity, constraint and
/// types, differing only by the creation condition's prefix.
#[test]
fn full_scan_text_equals_incremental_text_for_the_same_violation() {
    let mut incremental = setup(&[TYPED, "CREATE (:P {age: 1}), (:P {age: 2})"]);
    let write = incremental
        .query("MATCH (n:P) WHERE id(n) = 1 SET n.age = 'old'")
        .err()
        .unwrap_or_else(|| panic!("the write violates the constraint"))
        .to_string();

    let mut scanned = setup(&["CREATE (:P {age: 1}), (:P {age: 'old'})"]);
    let creation = scanned
        .query(TYPED)
        .err()
        .unwrap_or_else(|| panic!("the recheck finds the existing violation"))
        .to_string();

    assert_eq!(creation, creation_failure(write));
}
