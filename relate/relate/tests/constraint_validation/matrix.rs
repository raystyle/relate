//! The constraint-kind x trigger-operation matrix: one row per violation of
//! ADR-0172's section-2 table, each asserting today's exact error text and an
//! unchanged graph, plus the error-selection order.

use crate::common::values::{creation_failure, requires, uniqueness};
use crate::support::*;

// `unique`, node form.
violations! {
    unique_create_node: [PERSON_EMAIL, "CREATE (:Person {email: 'a@x'})"]
        => "CREATE (:Person {email: 'a@x'})", uniqueness("person_email", "Person", &["email"]);
    unique_merge_create_branch: [UNIQUE, "CREATE (:P {id: 1})"]
        => "MERGE (:P {id: 1, tag: 'new'})", uniqueness("p_id", "P", &["id"]);
    unique_set_property:
        [PERSON_EMAIL, "CREATE (:Person {email: 'a@x'}), (:Person {email: 'b@x'})"]
        => "MATCH (n:Person {email: 'b@x'}) SET n.email = 'a@x'", uniqueness("person_email", "Person", &["email"]);
    unique_set_map: [UNIQUE, "CREATE (:P {id: 1}), (:P {id: 2})"]
        => "MATCH (n:P {id: 2}) SET n = {id: 1}", uniqueness("p_id", "P", &["id"]);
    unique_set_map_plus: [UNIQUE, "CREATE (:P {id: 1}), (:P {id: 2})"]
        => "MATCH (n:P {id: 2}) SET n += {id: 1}", uniqueness("p_id", "P", &["id"]);
    unique_set_label: [PERSON_EMAIL, "CREATE (:Person {email: 'a@x'}), ({email: 'a@x'})"]
        => "MATCH (n) WHERE NOT n:Person SET n:Person", uniqueness("person_email", "Person", &["email"]);
    unique_set_dynamic_label: [UNIQUE, "CREATE (:P {id: 1}), (:X {id: 1})"]
        => "MATCH (n:X) SET n:$('P')", uniqueness("p_id", "P", &["id"]);
    unique_on_create_set: [UNIQUE, "CREATE (:P {id: 1})"]
        => "MERGE (n:P {id: 3}) ON CREATE SET n.id = 1", uniqueness("p_id", "P", &["id"]);
    unique_on_match_set: [UNIQUE, "CREATE (:P {id: 1}), (:P {id: 2})"]
        => "MERGE (n:P {id: 2}) ON MATCH SET n.id = 1", uniqueness("p_id", "P", &["id"]);
    unique_recheck_create_constraint: ["CREATE (:P {id: 1}), (:P {id: 1.0})"]
        => UNIQUE, creation_failure(uniqueness("p_id", "P", &["id"]));
    unique_recheck_alter_graph_type: ["CREATE (:P {id: 1}), (:P {id: 1})"]
        => "ALTER CURRENT GRAPH TYPE SET { CONSTRAINT p_id FOR (n:P) REQUIRE n.id IS UNIQUE }",
           creation_failure(uniqueness("p_id", "P", &["id"]));
}

// `unique`, relationship form. `SET n:L` has no relationship form in any
// row: a relationship's type is fixed at creation, so only `CREATE
// relationship` and the property writes bring one under a constraint.
violations! {
    unique_create_relationship: [REL_UNIQUE, "CREATE ()-[:R {id: 1}]->()"]
        => "CREATE ()-[:R {id: 1}]->()", uniqueness("r_id", "R", &["id"]);
    unique_rel_merge_create_branch: [REL_UNIQUE, "CREATE ()-[:R {id: 1}]->()"]
        => "MERGE (:A)-[:R {id: 1}]->(:B)", uniqueness("r_id", "R", &["id"]);
    unique_rel_set_property: [REL_UNIQUE, "CREATE ()-[:R {id: 1}]->(), ()-[:R {id: 2}]->()"]
        => "MATCH ()-[r:R {id: 2}]->() SET r.id = 1", uniqueness("r_id", "R", &["id"]);
    unique_rel_set_map: [REL_UNIQUE, "CREATE ()-[:R {id: 1}]->(), ()-[:R {id: 2}]->()"]
        => "MATCH ()-[r:R {id: 2}]->() SET r = {id: 1}", uniqueness("r_id", "R", &["id"]);
    unique_rel_set_map_plus: [REL_UNIQUE, "CREATE ()-[:R {id: 1}]->(), ()-[:R {id: 2}]->()"]
        => "MATCH ()-[r:R {id: 2}]->() SET r += {id: 1}", uniqueness("r_id", "R", &["id"]);
    unique_rel_on_create_set: [REL_UNIQUE, "CREATE ()-[:R {id: 1}]->()"]
        => "MERGE (:A)-[r:R {id: 3}]->(:B) ON CREATE SET r.id = 1", uniqueness("r_id", "R", &["id"]);
    unique_rel_on_match_set: [REL_UNIQUE, "CREATE ()-[:R {id: 1}]->(), (:A)-[:R {id: 2}]->(:B)"]
        => "MATCH (a:A), (b:B) MERGE (a)-[r:R {id: 2}]->(b) ON MATCH SET r.id = 1",
           uniqueness("r_id", "R", &["id"]);
    unique_rel_recheck_create_constraint: ["CREATE ()-[:R {id: 1}]->(), ()-[:R {id: 1}]->()"]
        => REL_UNIQUE, creation_failure(uniqueness("r_id", "R", &["id"]));
    unique_rel_recheck_alter_graph_type: ["CREATE ()-[:R {id: 1}]->(), ()-[:R {id: 1}]->()"]
        => "ALTER CURRENT GRAPH TYPE SET { CONSTRAINT r_id FOR ()-[r:R]->() REQUIRE r.id IS UNIQUE }",
           creation_failure(uniqueness("r_id", "R", &["id"]));
}

// `key`, node form.
violations! {
    key_create_node_missing: [KEY]
        => "CREATE (:P)", requires("p_key");
    key_create_node_duplicate: [KEY, "CREATE (:P {k: 1})"]
        => "CREATE (:P {k: 1})", uniqueness("p_key", "P", &["k"]);
    key_merge_create_branch: [KEY, "CREATE (:P {k: 1})"]
        => "MERGE (:P {k: 1, tag: 'new'})", uniqueness("p_key", "P", &["k"]);
    key_set_property: [KEY, "CREATE (:P {k: 1}), (:P {k: 2})"]
        => "MATCH (n:P {k: 2}) SET n.k = 1", uniqueness("p_key", "P", &["k"]);
    key_set_property_null: [KEY, "CREATE (:P {k: 1})"]
        => "MATCH (n:P) SET n.k = null", requires("p_key");
    key_remove_property: [KEY, "CREATE (:P {k: 1})"]
        => "MATCH (n:P) REMOVE n.k", requires("p_key");
    key_set_map: [KEY, "CREATE (:P {k: 1})"]
        => "MATCH (n:P) SET n = {other: 1}", requires("p_key");
    key_set_map_plus: [KEY, "CREATE (:P {k: 1}), (:P {k: 2})"]
        => "MATCH (n:P {k: 2}) SET n += {k: 1}", uniqueness("p_key", "P", &["k"]);
    key_set_label: [KEY, "CREATE (:X {other: 1})"]
        => "MATCH (n:X) SET n:P", requires("p_key");
    key_on_create_set: [KEY]
        => "MERGE (n:P {k: 1}) ON CREATE SET n.k = null", requires("p_key");
    key_on_match_set: [KEY, "CREATE (:P {k: 1})"]
        => "MERGE (n:P {k: 1}) ON MATCH SET n.k = null", requires("p_key");
    key_recheck_create_constraint: ["CREATE (:P {k: 1}), (:P)"]
        => KEY, creation_failure(requires("p_key"));
    key_recheck_alter_graph_type: ["CREATE (:P {k: 1}), (:P {k: 1})"]
        => "ALTER CURRENT GRAPH TYPE SET { CONSTRAINT p_key FOR (n:P) REQUIRE n.k IS KEY }",
           creation_failure(uniqueness("p_key", "P", &["k"]));
}

// `key`, relationship form.
violations! {
    key_create_relationship_missing: [REL_KEY]
        => "CREATE ()-[:R]->()", requires("r_key");
    key_create_relationship_duplicate: [REL_KEY, "CREATE ()-[:R {k: 1}]->()"]
        => "CREATE ()-[:R {k: 1}]->()", uniqueness("r_key", "R", &["k"]);
    key_rel_merge_create_branch: [REL_KEY, "CREATE ()-[:R {k: 1}]->()"]
        => "MERGE (:A)-[:R {k: 1}]->(:B)", uniqueness("r_key", "R", &["k"]);
    key_rel_set_property: [REL_KEY, "CREATE ()-[:R {k: 1}]->(), ()-[:R {k: 2}]->()"]
        => "MATCH ()-[r:R {k: 2}]->() SET r.k = 1", uniqueness("r_key", "R", &["k"]);
    key_rel_set_property_null: [REL_KEY, "CREATE ()-[:R {k: 1}]->()"]
        => "MATCH ()-[r:R]->() SET r.k = null", requires("r_key");
    key_rel_remove_property: [REL_KEY, "CREATE ()-[:R {k: 1}]->()"]
        => "MATCH ()-[r:R]->() REMOVE r.k", requires("r_key");
    key_rel_set_map: [REL_KEY, "CREATE ()-[:R {k: 1}]->()"]
        => "MATCH ()-[r:R]->() SET r = {other: 1}", requires("r_key");
    key_rel_set_map_plus: [REL_KEY, "CREATE ()-[:R {k: 1}]->(), ()-[:R {k: 2}]->()"]
        => "MATCH ()-[r:R {k: 2}]->() SET r += {k: 1}", uniqueness("r_key", "R", &["k"]);
    key_rel_on_create_set: [REL_KEY]
        => "MERGE (:A)-[r:R {k: 1}]->(:B) ON CREATE SET r.k = null", requires("r_key");
    key_rel_on_match_set: [REL_KEY, "CREATE (:A)-[:R {k: 1}]->(:B)"]
        => "MATCH (a:A), (b:B) MERGE (a)-[r:R {k: 1}]->(b) ON MATCH SET r.k = null",
           requires("r_key");
    key_rel_recheck_create_constraint: ["CREATE ()-[:R {k: 1}]->(), ()-[:R]->()"]
        => REL_KEY, creation_failure(requires("r_key"));
    key_rel_recheck_alter_graph_type: ["CREATE ()-[:R {k: 1}]->(), ()-[:R {k: 1}]->()"]
        => "ALTER CURRENT GRAPH TYPE SET { CONSTRAINT r_key FOR ()-[r:R]->() REQUIRE r.k IS KEY }",
           creation_failure(uniqueness("r_key", "R", &["k"]));
}

// `exists`, node form.
violations! {
    exists_create_node: [EXISTS]
        => "CREATE (:P)", requires("p_name");
    exists_merge_create_branch: [EXISTS]
        => "MERGE (:P {other: 1})", requires("p_name");
    exists_set_property_null: [EXISTS, "CREATE (:P {name: 'a'})"]
        => "MATCH (n:P) SET n.name = null", requires("p_name");
    exists_remove_property: [PERSON_NAME, "CREATE (:Person {name: 'Ada'})"]
        => "MATCH (n:Person) REMOVE n.name", requires("person_name");
    exists_set_map: [EXISTS, "CREATE (:P {name: 'a'})"]
        => "MATCH (n:P) SET n = {other: 1}", requires("p_name");
    exists_set_map_plus: [EXISTS, "CREATE (:P {name: 'a'})"]
        => "MATCH (n:P) SET n += {name: null}", requires("p_name");
    exists_set_label: [EXISTS, "CREATE (:X)"]
        => "MATCH (n:X) SET n:P", requires("p_name");
    exists_on_create_set: [EXISTS]
        => "MERGE (n:P {name: 'a'}) ON CREATE SET n.name = null", requires("p_name");
    exists_on_match_set: [EXISTS, "CREATE (:P {name: 'a'})"]
        => "MERGE (n:P {name: 'a'}) ON MATCH SET n.name = null", requires("p_name");
    exists_recheck_create_constraint: ["CREATE (:P)"]
        => EXISTS, creation_failure(requires("p_name"));
    exists_recheck_alter_graph_type: ["CREATE (:P)"]
        => "ALTER CURRENT GRAPH TYPE SET { CONSTRAINT p_name FOR (n:P) REQUIRE n.name IS NOT NULL }",
           creation_failure(requires("p_name"));
}

// `exists`, relationship form.
violations! {
    exists_create_relationship: [REL_EXISTS]
        => "CREATE ()-[:R]->()", requires("r_w");
    exists_rel_merge_create_branch: [REL_EXISTS]
        => "MERGE (:A)-[:R {other: 1}]->(:B)", requires("r_w");
    exists_rel_set_property_null: [REL_EXISTS, "CREATE ()-[:R {w: 1}]->()"]
        => "MATCH ()-[r:R]->() SET r.w = null", requires("r_w");
    exists_rel_remove_property: [REL_EXISTS, "CREATE ()-[:R {w: 1}]->()"]
        => "MATCH ()-[r:R]->() REMOVE r.w", requires("r_w");
    exists_rel_set_map: [REL_EXISTS, "CREATE ()-[:R {w: 1}]->()"]
        => "MATCH ()-[r:R]->() SET r = {other: 1}", requires("r_w");
    exists_rel_set_map_plus: [REL_EXISTS, "CREATE ()-[:R {w: 1}]->()"]
        => "MATCH ()-[r:R]->() SET r += {w: null}", requires("r_w");
    exists_rel_on_create_set: [REL_EXISTS]
        => "MERGE (:A)-[r:R {w: 1}]->(:B) ON CREATE SET r.w = null", requires("r_w");
    exists_rel_on_match_set: [REL_EXISTS, "CREATE (:A)-[:R {w: 1}]->(:B)"]
        => "MATCH (a:A), (b:B) MERGE (a)-[r:R {w: 1}]->(b) ON MATCH SET r.w = null",
           requires("r_w");
    exists_rel_recheck_create_constraint: ["CREATE ()-[:R]->()"]
        => REL_EXISTS, creation_failure(requires("r_w"));
    exists_rel_recheck_alter_graph_type: ["CREATE ()-[:R]->()"]
        => "ALTER CURRENT GRAPH TYPE SET { CONSTRAINT r_w FOR ()-[r:R]->() REQUIRE r.w IS NOT NULL }",
           creation_failure(requires("r_w"));
}

// `propertyType`, node form.
violations! {
    type_create_node: [TYPED]
        => "CREATE (:P {age: 'old'})", p_age(0);
    type_merge_create_branch: [TYPED]
        => "MERGE (:P {age: 'old'})", p_age(0);
    type_set_property: [TYPED, "CREATE (:P {age: 1})"]
        => "MATCH (n:P) SET n.age = 'old'", p_age(0);
    type_set_property_null: [TYPED_NOT_NULL, "CREATE (:P {age: 1})"]
        => "MATCH (n:P) SET n.age = null", requires("constraint_b5e9ef3b");
    type_remove_property: [TYPED_NOT_NULL, "CREATE (:P {age: 1})"]
        => "MATCH (n:P) REMOVE n.age", requires("constraint_b5e9ef3b");
    type_set_map: [TYPED, "CREATE (:P {age: 1})"]
        => "MATCH (n:P) SET n = {age: 'old'}", p_age(0);
    type_set_map_plus: [TYPED, "CREATE (:P {age: 1})"]
        => "MATCH (n:P) SET n += {age: 'old'}", p_age(0);
    type_set_label: [TYPED, "CREATE (:X {age: 'old'})"]
        => "MATCH (n:X) SET n:P", p_age(0);
    type_on_create_set: [TYPED]
        => "MERGE (n:P {age: 1}) ON CREATE SET n.age = 'old'", p_age(0);
    type_on_match_set: [TYPED, "CREATE (:P {age: 1})"]
        => "MERGE (n:P {age: 1}) ON MATCH SET n.age = 'old'", p_age(0);
    type_recheck_create_constraint: ["CREATE (:P {age: 'old'})"]
        => TYPED, creation_failure(p_age(0));
    type_recheck_alter_graph_type: ["CREATE (:P {age: 'old'})"]
        => "ALTER CURRENT GRAPH TYPE SET { (:P => {age :: INTEGER}) }",
           creation_failure(typed_node("constraint_c71317ba", 0));
}

// `propertyType`, relationship form.
violations! {
    type_create_relationship: [REL_TYPED]
        => "CREATE ()-[:R {t: 'x'}]->()", r_t(0);
    type_rel_merge_create_branch: [REL_TYPED]
        => "MERGE (:A)-[:R {t: 'x'}]->(:B)", r_t(0);
    type_rel_set_property: [REL_TYPED, "CREATE ()-[:R {t: 1}]->()"]
        => "MATCH ()-[r:R]->() SET r.t = 'x'", r_t(0);
    type_rel_set_property_null: [REL_TYPED_NOT_NULL, "CREATE ()-[:R {t: 1}]->()"]
        => "MATCH ()-[r:R]->() SET r.t = null", requires("constraint_329f3922");
    type_rel_remove_property: [REL_TYPED_NOT_NULL, "CREATE ()-[:R {t: 1}]->()"]
        => "MATCH ()-[r:R]->() REMOVE r.t", requires("constraint_329f3922");
    type_rel_set_map: [REL_TYPED, "CREATE ()-[:R {t: 1}]->()"]
        => "MATCH ()-[r:R]->() SET r = {t: 'x'}", r_t(0);
    type_rel_set_map_plus: [REL_TYPED, "CREATE ()-[:R {t: 1}]->()"]
        => "MATCH ()-[r:R]->() SET r += {t: 'x'}", r_t(0);
    type_rel_on_create_set: [REL_TYPED]
        => "MERGE (:A)-[r:R {t: 1}]->(:B) ON CREATE SET r.t = 'x'", r_t(0);
    type_rel_on_match_set: [REL_TYPED, "CREATE (:A)-[:R {t: 1}]->(:B)"]
        => "MATCH (a:A), (b:B) MERGE (a)-[r:R {t: 1}]->(b) ON MATCH SET r.t = 'x'",
           r_t(0);
    type_rel_recheck_create_constraint: ["CREATE ()-[:R {t: 'x'}]->()"]
        => REL_TYPED, creation_failure(r_t(0));
    type_rel_recheck_alter_graph_type: ["CREATE ()-[:R {t: 'x'}]->()"]
        => "ALTER CURRENT GRAPH TYPE SET { ()-[:R => {t :: INTEGER}]->() }",
           creation_failure(typed_rel("constraint_79d3a6ae", 0));
}

// `labelExistence` (graph type) and `nodeLabelExistence` (CREATE CONSTRAINT).
violations! {
    label_existence_create_node: [LABEL_EXISTENCE]
        => "CREATE (:P)", node_label("P", "Q");
    label_existence_merge_create_branch: [LABEL_EXISTENCE]
        => "MERGE (:P {x: 1})", node_label("P", "Q");
    label_existence_set_label: [LABEL_EXISTENCE, "CREATE (:X)"]
        => "MATCH (n:X) SET n:P", node_label("P", "Q");
    label_existence_remove_label: [LABEL_EXISTENCE, "CREATE (:P:Q)"]
        => "MATCH (n:P) REMOVE n:Q", node_label("P", "Q");
    label_existence_recheck_alter_graph_type: ["CREATE (:P)"]
        => LABEL_EXISTENCE, creation_failure(node_label("P", "Q"));
    node_label_existence_create_node: [NODE_LABEL_EXISTENCE]
        => "CREATE (:P)", node_label("P", "Q");
    node_label_existence_merge_create_branch: [NODE_LABEL_EXISTENCE]
        => "MERGE (:P {x: 1})", node_label("P", "Q");
    node_label_existence_set_label: [NODE_LABEL_EXISTENCE, "CREATE (:X)"]
        => "MATCH (n:X) SET n:P", node_label("P", "Q");
    node_label_existence_remove_label: [NODE_LABEL_EXISTENCE, "CREATE (:P:Q)"]
        => "MATCH (n:P) REMOVE n:Q", node_label("P", "Q");
    node_label_existence_remove_dynamic_label: [NODE_LABEL_EXISTENCE, "CREATE (:P:Q)"]
        => "MATCH (n:P) REMOVE n:$('Q')", node_label("P", "Q");
    node_label_existence_recheck_create_constraint: ["CREATE (:P)"]
        => NODE_LABEL_EXISTENCE, creation_failure(node_label("P", "Q"));
}

// `sourceLabel` (graph type) and `sourceLabelExistence` (CREATE CONSTRAINT).
violations! {
    source_label_create_relationship: [SOURCE_LABEL]
        => "CREATE (:X)-[:R]->()", endpoint("start", "A", "labels X");
    source_label_merge_create_branch: [SOURCE_LABEL]
        => "MERGE (:X)-[:R]->(:Y)", endpoint("start", "A", "labels X");
    source_label_remove_start_label: [SOURCE_LABEL, "CREATE (:A)-[:R]->()"]
        => "MATCH (n:A) REMOVE n:A", endpoint("start", "A", "no labels");
    source_label_recheck_alter_graph_type: ["CREATE (:X)-[:R]->()"]
        => SOURCE_LABEL, creation_failure(endpoint("start", "A", "labels X"));
    source_label_existence_create_relationship: [SOURCE_LABEL_EXISTENCE]
        => "CREATE (:X)-[:R]->()", endpoint("start", "A", "labels X");
    source_label_existence_merge_create_branch: [SOURCE_LABEL_EXISTENCE]
        => "MERGE (:X)-[:R]->(:Y)", endpoint("start", "A", "labels X");
    source_label_existence_remove_start_label: [SOURCE_LABEL_EXISTENCE, "CREATE (:A)-[:R]->()"]
        => "MATCH (n:A) REMOVE n:A", endpoint("start", "A", "no labels");
    source_label_existence_recheck_create_constraint: ["CREATE (:X)-[:R]->()"]
        => SOURCE_LABEL_EXISTENCE, creation_failure(endpoint("start", "A", "labels X"));
}

// `targetLabel` (graph type) and `targetLabelExistence` (CREATE CONSTRAINT).
violations! {
    target_label_create_relationship: [TARGET_LABEL]
        => "CREATE ()-[:R]->(:X)", endpoint("end", "B", "labels X");
    target_label_merge_create_branch: [TARGET_LABEL]
        => "MERGE (:Y)-[:R]->(:X)", endpoint("end", "B", "labels X");
    target_label_remove_end_label: [TARGET_LABEL, "CREATE ()-[:R]->(:B)"]
        => "MATCH (n:B) REMOVE n:B", endpoint("end", "B", "no labels");
    target_label_recheck_alter_graph_type: ["CREATE ()-[:R]->(:X)"]
        => TARGET_LABEL, creation_failure(endpoint("end", "B", "labels X"));
    target_label_existence_create_relationship: [TARGET_LABEL_EXISTENCE]
        => "CREATE ()-[:R]->(:X)", endpoint("end", "B", "labels X");
    target_label_existence_merge_create_branch: [TARGET_LABEL_EXISTENCE]
        => "MERGE (:Y)-[:R]->(:X)", endpoint("end", "B", "labels X");
    target_label_existence_remove_end_label: [TARGET_LABEL_EXISTENCE, "CREATE ()-[:R]->(:B)"]
        => "MATCH (n:B) REMOVE n:B", endpoint("end", "B", "no labels");
    target_label_existence_recheck_create_constraint: ["CREATE ()-[:R]->(:X)"]
        => TARGET_LABEL_EXISTENCE, creation_failure(endpoint("end", "B", "labels X"));
}

// Error selection: a uniqueness violation is raised at the write that
// introduced the duplicate (ADR-0765), ahead of every check the statement
// boundary runs; among the boundary's checks the first failure of the full
// scan wins (constraints in name order, ids ascending, per-entity checks
// before uniqueness).
violations! {
    key_reports_the_duplicate_at_its_write_before_a_missing_property:
        ["CREATE CONSTRAINT k FOR (n:K) REQUIRE n.x IS NODE KEY"]
        => "CREATE (:K {x: 5}), (:K), (:K {x: 5})", uniqueness("k", "K", &["x"]);
    key_reports_a_missing_property_without_a_duplicate:
        ["CREATE CONSTRAINT k FOR (n:K) REQUIRE n.x IS NODE KEY"]
        => "CREATE (:K {x: 5}), (:K), (:K {x: 6})", requires("k");
    a_write_time_duplicate_outranks_an_earlier_named_constraint:
        ["CREATE CONSTRAINT b_unique FOR (n:P) REQUIRE n.id IS UNIQUE",
         "CREATE CONSTRAINT a_exists FOR (n:P) REQUIRE n.name IS NOT NULL",
         "CREATE (:P {id: 1, name: 'x'})"]
        => "CREATE (:P {id: 1})", uniqueness("b_unique", "P", &["id"]);
    first_constraint_in_name_order_wins:
        ["CREATE CONSTRAINT b_exists FOR (n:P) REQUIRE n.id IS NOT NULL",
         "CREATE CONSTRAINT a_exists FOR (n:P) REQUIRE n.name IS NOT NULL"]
        => "CREATE (:P)", requires("a_exists");
    // The first node's SET duplicates the third when it lands; the second
    // node's later REMOVE cannot outrank it.
    uniqueness_is_raised_at_the_write_before_a_later_missing_property:
        ["CREATE CONSTRAINT k FOR (n:K) REQUIRE n.x IS NODE KEY",
         "CREATE (:K {x: 1}), (:K {x: 2}), (:K {x: 3})"]
        => "MATCH (a:K {x: 1}) SET a.x = 3 WITH count(*) AS c \
            MATCH (b:K {x: 2}) REMOVE b.x",
           uniqueness("k", "K", &["x"]);
    uniqueness_before_a_later_missing_property:
        ["CREATE CONSTRAINT k FOR (n:K) REQUIRE n.x IS NODE KEY",
         "CREATE (:K {x: 1}), (:K {x: 2}), (:K {x: 3})"]
        => "MATCH (a:K {x: 1}) SET a.x = 2 WITH count(*) AS c \
            MATCH (b:K {x: 3}) REMOVE b.x",
           uniqueness("k", "K", &["x"]);
    // Two values swapped in one SET: the first write duplicates the second
    // node's value when it lands (ADR-0765).
    swapping_two_values_in_one_set_fails_at_the_first_write:
        ["CREATE CONSTRAINT person_email FOR (n:Person) REQUIRE n.email IS UNIQUE",
         "CREATE (:Person {email: 'a'}), (:Person {email: 'b'})"]
        => "MATCH (x:Person {email: 'a'}), (y:Person {email: 'b'}) SET x.email = 'b', y.email = 'a'",
           uniqueness("person_email", "Person", &["email"]);
}
