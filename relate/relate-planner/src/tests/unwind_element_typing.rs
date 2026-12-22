//! REL8-2618: UNWIND/FOR element typing — the planner pins.

use super::*;

/// REL8-2618: a property SET/REMOVE (or any property read) on an
/// UNWIND/FOR variable whose list literal's elements all spell one
/// non-map kind is the same compile-time mismatch a WITH-projected
/// literal carries — live Neo4j rejects it during semantic analysis,
/// whatever the row count.
#[test]
fn unwind_for_scalar_element_rejects_property_access_statically() {
    for src in [
        "MATCH (n:Person) WHERE false UNWIND [1] AS t SET t.x = 1",
        "MATCH (n:Person) WHERE false FOR t IN [1] SET t.x = 1",
        "UNWIND [42] AS x SET x.p = 1",
        "UNWIND [42] AS x REMOVE x.p",
        "UNWIND ['a', 'b'] AS t RETURN t.x",
        "UNWIND [[1]] AS t SET t.x = 1",
        "UNWIND [1, 'a'] AS t SET t.x = 1",
        "UNWIND [1] AS t WITH t AS u SET u.x = 1",
    ] {
        let err = rejection(src);
        assert!(
            err.contains("property access on a non-map value"),
            "{src}: {err}"
        );
    }
}

/// The element binding answers as its plain kind in every "statically
/// non-map" membership test, not only the property-access rule: DELETE,
/// `properties()` and `length()` reject the same way.
#[test]
fn unwind_element_kind_feeds_every_statically_non_map_rule() {
    for (src, expected) in [
        (
            "UNWIND [1] AS t DELETE t",
            "InvalidDelete: cannot delete a non-entity",
        ),
        (
            "UNWIND [1] AS t RETURN properties(t)",
            "properties() needs a node, relationship, or map",
        ),
        (
            "UNWIND ['a'] AS t RETURN length(t)",
            "length() needs a path",
        ),
    ] {
        let err = rejection(src);
        assert!(err.contains(expected), "{src}: {err}");
    }
}

/// The element typing only ever pins what is definitely known: a map
/// element (map SET stays the runtime's), a null element, an empty or
/// dynamic source, and a heterogeneous map-bearing list all keep the
/// unconstrained binding — and a pattern reuse of the alias keeps the
/// runtime's invalid-entity gate rather than a compile-time conflict.
#[test]
fn unwind_element_typing_only_pins_the_definitely_known() {
    for src in [
        "UNWIND [{a: 1}] AS t SET t.x = 1 RETURN t",
        "UNWIND [null] AS t SET t.x = 1",
        "UNWIND [1, null] AS t SET t.x = 1",
        "UNWIND [] AS t SET t.x = 1",
        "UNWIND [1, {a: 1}] AS t SET t.x = 1",
        "UNWIND $p AS t SET t.x = 1",
        "UNWIND range(1, 3) AS t SET t.x = 1",
        "UNWIND [1] AS m MATCH (a:A), (m)-[:R]->(b:B) RETURN count(*)",
    ] {
        plan_of(src);
    }
}
