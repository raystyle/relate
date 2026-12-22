//! `db.ontology.apply` end to end through the facade (ADR-0226 §2/§3,
//! revised by ADR-0667, ADR-0826): the delta row the
//! call answers — the applied model's name else id, the constraints
//! created and dropped, the structured skip reports — the SET semantics
//! behind the counts, and the validate-first data check (ADR-0226 §3)
//! that fails a violating-data apply before any catalog redo. The rest
//! of the family is pinned in `ontology_procedures.rs`.

use crate::common;

use relate::Value;
use relate_ontology::PINNED_SCHEMA_URI as SCHEMA_URI;

use common::ontology::{
    apply_row, assert_graph_type_is_empty, report_with_message, set_doc, skip_element_and_property,
    skip_kind, skip_message, string_list, ApplyRow, MOVIES, SHOW_SPEC,
};
use common::rows::err_text;

/// (5) `apply` (ADR-0226 §2/§3, revised by ADR-0667): fails when no ontology
/// is stored; fails naming the constraint when existing data violates the
/// resulting graph type (ADR-0226 §3, before any catalog redo); applies
/// the movies fixture as 21 created constraints with the seven skip
/// reports; a second apply of the same document is 0/0; the delta of a
/// changed ontology is exactly the difference; and an empty-but-valid
/// ontology drops everything.
#[test]
fn apply_semantics() {
    let db = common::env_seam::open(":memory:", common::ontology::options());
    let mut conn = db.connect().unwrap();

    // No ontology set.
    let err = err_text(conn.query("CALL db.ontology.apply()"));
    assert!(
        err.contains("This database has no stored ontology."),
        "{err}"
    );

    // Violating data: an Actor without the key property `id`. The
    // validate-first scan fails before any catalog redo.
    conn.query("CREATE (:Actor {name: 'noid'})").unwrap();
    set_doc(&mut conn, MOVIES).unwrap();
    let err = err_text(conn.query("CALL db.ontology.apply()"));
    assert!(err.contains("ConstraintValidationFailed"), "{err}");
    assert!(err.contains("id_Actor_key"), "{err}");
    assert_graph_type_is_empty(&mut conn, "the failed apply changed nothing");

    // Fix the data; apply succeeds and answers the delta row.
    conn.query("MATCH (a:Actor) SET a.id = 'a0'").unwrap();
    let ApplyRow {
        ontology,
        created,
        dropped,
        skipped,
    } = apply_row(&mut conn);
    assert_eq!(ontology, "Movies");
    assert_eq!(created, 21, "the movies graph type derives 21 constraints");
    assert_eq!(dropped, 0);
    let messages: Vec<String> = skipped.iter().map(skip_message).collect();
    assert_eq!(
        messages,
        [
            "aliases on DIRECTED",
            "cardinality on ACTED_IN.to",
            "description on DIRECTED",
            "description on DIRECTED.score",
            "one_of on Movie.genre",
            "optional labels on Movie",
            "reference on DIRECTED",
        ]
    );
    // Every report is a structured map (ADR-0826): the property-level
    // one carries the property id, the element-level one a null.
    let genre = report_with_message(&skipped, "one_of on Movie.genre");
    assert_eq!(
        skip_element_and_property(genre),
        ("Movie".to_string(), Some("genre".to_string()))
    );
    assert_eq!(skip_kind(genre), "NO_EQUIVALENT");
    let optional_labels = report_with_message(&skipped, "optional labels on Movie");
    assert_eq!(
        skip_element_and_property(optional_labels),
        ("Movie".to_string(), None)
    );
    assert_eq!(skip_kind(optional_labels), "NO_EQUIVALENT");
    let graph_type = common::rows::text(&mut conn, SHOW_SPEC);
    assert!(graph_type.contains("Actor"), "{graph_type}");
    assert!(graph_type.contains("id_Actor_key"), "{graph_type}");
    // And the derived key constraint now gates writes.
    let err = err_text(conn.query("CREATE (:Actor)"));
    assert!(err.contains("ConstraintValidationFailed"), "{err}");

    // A second apply of the same document is 0/0.
    let ApplyRow {
        ontology,
        created,
        dropped,
        skipped,
    } = apply_row(&mut conn);
    assert_eq!(ontology, "Movies");
    assert_eq!(created, 0);
    assert_eq!(dropped, 0);
    assert_eq!(skipped.len(), 7);

    // The delta of a changed ontology: adding the Genre node adds exactly
    // its two constraints.
    set_doc(&mut conn, &movies_with_genre()).unwrap();
    let ApplyRow {
        ontology,
        created,
        dropped,
        ..
    } = apply_row(&mut conn);
    assert_eq!(ontology, "Movies");
    assert_eq!(created, 2, "Genre's property type and its key");
    assert_eq!(dropped, 0);

    // An empty-but-valid ontology drops every constraint and empties the
    // graph type.
    set_doc(
        &mut conn,
        &format!("{{\"schema\":\"{SCHEMA_URI}\",\"id\":\"empty\",\"version\":\"1\"}}"),
    )
    .unwrap();
    let ApplyRow {
        ontology,
        created,
        dropped,
        skipped,
    } = apply_row(&mut conn);
    assert_eq!(ontology, "empty", "the id answers when no name is set");
    assert_eq!(created, 0);
    assert_eq!(dropped, 23, "the 21 movies constraints and Genre's 2");
    assert!(skipped.is_empty());
    assert_graph_type_is_empty(
        &mut conn,
        "an empty-but-valid ontology leaves the graph type empty",
    );

    // apply inside an explicit transaction (ADR-0121 §3), then rollback
    // leaves the committed graph type alone.
    set_doc(&mut conn, MOVIES).unwrap();
    conn.begin().unwrap();
    let ApplyRow { created, .. } = apply_row(&mut conn);
    assert_eq!(created, 21);
    conn.rollback().unwrap();
    assert_graph_type_is_empty(&mut conn, "rollback discards the applied graph type");
    conn.begin().unwrap();
    apply_row(&mut conn);
    conn.commit().unwrap();
    assert!(
        common::rows::text(&mut conn, SHOW_SPEC).contains("Actor"),
        "the committed apply's graph type is current"
    );
}

/// (5b) `SET` semantics (ADR-0667): constraints not implied by the
/// ontology are dropped and counted, and an equivalent constraint under a
/// different name is refused up front with the remediation.
#[test]
fn apply_set_semantics_drops_and_refuses_renames() {
    let db = common::env_seam::open(":memory:", common::ontology::options());
    let mut conn = db.connect().unwrap();

    // An unrelated named constraint is dropped and counted beside the 21.
    conn.query("CREATE CONSTRAINT person_email_unique FOR (p:Person) REQUIRE p.email IS UNIQUE")
        .unwrap();
    set_doc(&mut conn, MOVIES).unwrap();
    let ApplyRow {
        created, dropped, ..
    } = apply_row(&mut conn);
    assert_eq!(created, 21);
    assert_eq!(dropped, 1);
    let names = string_list(&common::rows::scalar_one(
        &mut conn,
        "SHOW CONSTRAINTS YIELD name RETURN collect(name) AS names",
    ));
    assert_eq!(names.len(), 21);
    assert!(!names.contains(&"person_email_unique".to_string()));

    // An equivalent constraint under a different name: refused before any
    // schema change, naming both and the remediation.
    let db = common::env_seam::open(":memory:", common::ontology::options());
    let mut conn = db.connect().unwrap();
    conn.query("CREATE CONSTRAINT my_actor_id_key FOR (a:Actor) REQUIRE a.id IS KEY")
        .unwrap();
    set_doc(&mut conn, MOVIES).unwrap();
    let err = err_text(conn.query("CALL db.ontology.apply()"));
    assert!(err.contains("'id_Actor_key'"), "{err}");
    assert!(err.contains("'my_actor_id_key'"), "{err}");
    assert!(err.contains("DROP CONSTRAINT `my_actor_id_key`"), "{err}");
    let names = string_list(&common::rows::scalar_one(
        &mut conn,
        "SHOW CONSTRAINTS YIELD name RETURN collect(name) AS names",
    ));
    assert_eq!(names.len(), 1, "the refused apply changed nothing");
    assert_eq!(names[0], "my_actor_id_key");
}

/// (5c) Ontology parts without a graph-type equivalent are reported in
/// `skipped`, not failed (ADR-0667): untyped properties keep only their
/// existence requirement, a node left empty by the omissions is dropped
/// but keeps its key constraint's definition.
#[test]
fn apply_reports_unrepresentable_parts_in_skipped() {
    let unrepresentable = format!(
        "{{\"schema\":\"{SCHEMA_URI}\",\"id\":\"unrepresentable\",\"name\":\"Unrepresentable\",\
         \"version\":\"1\",\
         \"nodes\":{{\
         \"Untyped\":{{\"label\":\"Untyped\",\"properties\":{{\
         \"name\":{{\"type\":\"STRING\"}},\
         \"misc\":{{}},\
         \"tags\":{{\"type\":\"LIST<ANY>\"}},\
         \"ids\":{{\"type\":\"LIST<ANY>\",\"must_exist\":true}}}}}},\
         \"Blob\":{{\"label\":\"Blob\",\"properties\":{{\
         \"id\":{{\"type\":\"ANY\",\"key\":true}}}}}}}}}}"
    );
    let db = common::env_seam::open(":memory:", common::ontology::options());
    let mut conn = db.connect().unwrap();
    set_doc(&mut conn, &unrepresentable).unwrap();
    let ApplyRow {
        ontology,
        created,
        dropped,
        skipped,
    } = apply_row(&mut conn);
    assert_eq!(ontology, "Unrepresentable");
    // The property type on Untyped.name, the existence on Untyped.ids
    // (a required unrepresentable type keeps its existence requirement)
    // and Blob's named key.
    assert_eq!(created, 3);
    assert_eq!(dropped, 0);
    let messages: Vec<String> = skipped.iter().map(skip_message).collect();
    assert_eq!(
        messages,
        [
            "element type Blob has no representable content",
            "untyped list property Untyped.ids (not representable)",
            "untyped list property Untyped.tags (not representable)",
            "untyped property Blob.id (not representable)",
            "untyped property Untyped.misc (not representable)",
        ]
    );
    // The structured cells of one report (ADR-0826): the element and
    // property ids and the closed kind, beside the message.
    let tags = report_with_message(
        &skipped,
        "untyped list property Untyped.tags (not representable)",
    );
    assert_eq!(
        skip_element_and_property(tags),
        ("Untyped".to_string(), Some("tags".to_string()))
    );
    assert_eq!(skip_kind(tags), "NOT_REPRESENTABLE_TYPE");
    let blob = report_with_message(&skipped, "element type Blob has no representable content");
    assert_eq!(skip_element_and_property(blob), ("Blob".to_string(), None));
    assert_eq!(skip_kind(blob), "EMPTY_ELEMENT");
    let spec = common::rows::text(&mut conn, SHOW_SPEC);
    assert!(spec.contains("`name` :: STRING"), "{spec}");
    assert!(spec.contains("`ids` :: ANY NOT NULL"), "{spec}");
}

/// (5d) Main-valid documents the graph-type body cannot express are
/// stored and readable, but `apply` fails loudly naming the construct —
/// never a silent drop (ADR-0364 §3/§5.4, kept by ADR-0667).
#[test]
fn apply_rejects_main_valid_but_unconvertible_documents() {
    let header = |id: &str| {
        serde_json::json!({
            "schema": SCHEMA_URI,
            "id": id,
            "version": "1",
        })
    };
    let mut property_type = header("pt");
    property_type["nodes"] = serde_json::json!({
        "N": {
            "label": "N",
            "properties": {"p": {"type": "STRING"}},
            "constraints": {
                "c": {"type": "PROPERTY_TYPE", "properties": ["p"]},
            },
        },
    });
    let mut bare_endpoint = header("bare");
    bare_endpoint["nodes"] = serde_json::json!({"N": {"label": "N"}});
    bare_endpoint["relationships"] = serde_json::json!({
        "R": {"type": "R", "from": {}, "to": {"node": "N"}},
    });
    let mut no_label = header("nolabel");
    no_label["nodes"] = serde_json::json!({"N": {"properties": {"p": {"type": "STRING"}}}});
    let property_type = property_type.to_string();
    let bare_endpoint = bare_endpoint.to_string();
    let no_label = no_label.to_string();
    // A `PROPERTY_TYPE` constraint object, a node entry with no
    // identifying label and an endpoint with neither a node nor a
    // label: all spec-valid, none expressible (ADR-0364 §5.4, the
    // endpoint and label rules of ADR-0667).
    for (doc, needle) in [
        (property_type, "PROPERTY_TYPE"),
        (
            bare_endpoint,
            "has a 'from' target naming neither a node nor a label; a target names a node \
             or a label",
        ),
        (no_label, "has no identifying label."),
    ] {
        let db = common::env_seam::open(":memory:", common::ontology::options());
        let mut conn = db.connect().unwrap();
        // `set` accepts every one of these: they are main-valid.
        set_doc(&mut conn, &doc).unwrap();
        let err = err_text(conn.query("CALL db.ontology.apply()"));
        assert!(err.contains(needle), "{doc}: {err}");
        // The failed apply changed nothing.
        assert_graph_type_is_empty(
            &mut conn,
            &format!("the failed apply of {doc} changed nothing"),
        );
    }
}

/// The movies ontology with the `Genre` node spliced in — the delta
/// fixture, built from the committed fixture so the two cannot drift.
fn movies_with_genre() -> String {
    let mut doc: serde_json::Value = serde_json::from_str(MOVIES).unwrap();
    doc["nodes"]["Genre"] = serde_json::json!({
        "label": "Genre",
        "properties": { "id": { "type": "STRING", "key": true } }
    });
    doc.to_string()
}

/// A multi-pair document (REL8-2042's shape): `PART_OF` declared across
/// two endpoint pairs, `KNOWS` declared once as the enforcing control.
const MULTI_PAIR_JSON: &str = concat!(
    "{\"schema\":\"https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json\",",
    "\"id\":\"multi-pair\",\"version\":\"1\",",
    "\"nodes\":{",
    "\"LedgerRecord\":{\"label\":\"LedgerRecord\",\"properties\":{",
    "\"k\":{\"type\":\"STRING\",\"key\":true}}},",
    "\"Draft\":{\"label\":\"Draft\",\"properties\":{",
    "\"k\":{\"type\":\"STRING\",\"key\":true}}},",
    "\"Todo\":{\"label\":\"Todo\",\"properties\":{",
    "\"k\":{\"type\":\"STRING\",\"key\":true}}},",
    "\"Source\":{\"label\":\"Source\",\"properties\":{",
    "\"k\":{\"type\":\"STRING\",\"key\":true}}}},",
    "\"relationships\":{",
    "\"part_of_ledgerrecord_to_draft\":{\"type\":\"PART_OF\",",
    "\"from\":{\"node\":\"LedgerRecord\"},",
    "\"to\":{\"node\":\"Draft\"}},",
    "\"part_of_todo_to_source\":{\"type\":\"PART_OF\",",
    "\"from\":{\"node\":\"Todo\"},",
    "\"to\":{\"node\":\"Source\"}},",
    "\"knows\":{\"type\":\"KNOWS\",",
    "\"from\":{\"node\":\"Todo\"},",
    "\"to\":{\"node\":\"Source\"}}}}"
);

/// (5e) A relationship type declared across several endpoint pairs
/// defines no graph type (ADR-0668): `apply` accepts the document — the
/// pre-fix refusal (`duplicate identifying label`) is gone — no
/// endpoint rows derive for the type, its relationships stay writable
/// under any labels, and the singly-declared type beside it enforces as
/// before.
#[test]
fn apply_accepts_multi_pair_relationship_types_as_vocabulary_only() {
    let db = common::env_seam::open(":memory:", common::ontology::options());
    let mut conn = db.connect().unwrap();

    // Existing data already spanning the pairs — including an
    // undeclared cross pair — does not block the apply: the type
    // carries no constraints to violate.
    conn.query(
        "CREATE (:LedgerRecord {k: 'lr'}), (:Draft {k: 'd'}), \
         (:Todo {k: 't'}), (:Source {k: 's'}), (:Odd {k: 'o'}), \
         (:LedgerRecord {k: 'lr2'})-[:PART_OF]->(:Draft {k: 'd2'}), \
         (:Todo {k: 't2'})-[:PART_OF]->(:Source {k: 's2'})",
    )
    .unwrap();
    // The undeclared cross pair, onto an existing Draft.
    conn.query("MATCH (o:Odd), (d:Draft {k: 'd'}) CREATE (o)-[:PART_OF]->(d)")
        .unwrap();
    set_doc(&mut conn, MULTI_PAIR_JSON).unwrap();
    conn.query("CALL db.ontology.apply()").unwrap();

    // The type carries no endpoint rows and stays writable.
    assert_eq!(
        common::rows::scalar_one(
            &mut conn,
            "SHOW CONSTRAINTS YIELD labelsOrTypes, type WHERE labelsOrTypes = ['PART_OF'] RETURN count(*)"
        ),
        Value::Int(0)
    );
    conn.query("MATCH (a:Todo {k: 't'}), (b:Source {k: 's'}) CREATE (a)-[:PART_OF]->(b)")
        .unwrap();
    conn.query("MATCH (a:Todo {k: 't'}), (b:Draft {k: 'd'}) CREATE (a)-[:PART_OF]->(b)")
        .unwrap();

    // The singly-declared type beside it enforces both endpoints.
    let refused =
        err_text(conn.query("MATCH (o:Odd), (s:Source {k: 's'}) CREATE (o)-[:KNOWS]->(s)"));
    assert!(
        refused.starts_with("ConstraintValidationFailed: endpoint label presence verification"),
        "the singly-declared type still enforces: {refused}"
    );
}

/// (5f) Relationships targeting dropped nodes (property-less nodes or
/// nodes whose properties are all unrepresentable, with no implied
/// labels) apply cleanly: the dropped nodes are reported in `skipped`,
/// the relationships keep plain label-only endpoints (`(:Label)`
/// without `=>`), and both source and target endpoint label constraints
/// enforce at apply-time validation and on subsequent writes.
#[test]
fn apply_handles_relationships_with_dropped_node_endpoints() {
    let doc = serde_json::json!({
        "schema": SCHEMA_URI,
        "version": "1",
        "id": "empty-node-endpoints",
        "name": "EmptyNodeEndpoints",
        "nodes": {
            "item": {
                "label": "Item",
                "properties": { "name": { "type": "STRING" } }
            },
            "tag": { "label": "Tag" },
            "bucket": { "label": "Bucket" },
            "blob": {
                "label": "Blob",
                "properties": { "misc": { "type": "ANY" } }
            }
        },
        "relationships": {
            "tagged": {
                "type": "TAGGED",
                "from": { "node": "item" },
                "to": { "node": "tag" }
            },
            "in_bucket": {
                "type": "IN_BUCKET",
                "from": { "node": "tag" },
                "to": { "node": "bucket" }
            },
            "has_blob": {
                "type": "HAS_BLOB",
                "from": { "node": "item" },
                "to": { "node": "blob" }
            }
        }
    })
    .to_string();

    let db = common::env_seam::open(":memory:", common::ontology::options());
    let mut conn = db.connect().unwrap();
    set_doc(&mut conn, &doc).unwrap();
    let ApplyRow {
        ontology,
        created,
        dropped,
        skipped,
    } = apply_row(&mut conn);
    assert_eq!(ontology, "EmptyNodeEndpoints");
    // Item.name property type (1) + 2 endpoint label constraints per
    // relationship (6) = 7 constraints.
    assert_eq!(created, 7);
    assert_eq!(dropped, 0);
    let messages: Vec<String> = skipped.iter().map(skip_message).collect();
    assert_eq!(
        messages,
        [
            "element type blob has no representable content",
            "element type bucket has no representable content",
            "element type tag has no representable content",
            "untyped property blob.misc (not representable)",
        ]
    );

    let spec = common::rows::text(&mut conn, SHOW_SPEC);
    assert!(
        spec.contains("(:`Item` =>)-[:`TAGGED` =>]->(:`Tag`)"),
        "{spec}"
    );
    assert!(
        spec.contains("(:`Tag`)-[:`IN_BUCKET` =>]->(:`Bucket`)"),
        "{spec}"
    );
    assert!(
        spec.contains("(:`Item` =>)-[:`HAS_BLOB` =>]->(:`Blob`)"),
        "{spec}"
    );

    // Valid writes succeed.
    conn.query(
        "CREATE (i:Item {name: 'a'}), (t:Tag), (b:Bucket), (bl:Blob), (o:Other), \
         (i)-[:TAGGED]->(t), (t)-[:IN_BUCKET]->(b), (i)-[:HAS_BLOB]->(bl)",
    )
    .unwrap();

    // Endpoint constraints enforce on declared and dropped ends alike.
    for cypher in [
        "MATCH (i:Item {name: 'a'}), (o:Other) CREATE (i)-[:TAGGED]->(o)",
        "MATCH (o:Other), (t:Tag) CREATE (o)-[:TAGGED]->(t)",
        "MATCH (o:Other), (b:Bucket) CREATE (o)-[:IN_BUCKET]->(b)",
        "MATCH (t:Tag), (o:Other) CREATE (t)-[:IN_BUCKET]->(o)",
        "MATCH (i:Item {name: 'a'}), (o:Other) CREATE (i)-[:HAS_BLOB]->(o)",
    ] {
        let refused = err_text(conn.query(cypher));
        assert!(
            refused.starts_with("ConstraintValidationFailed: endpoint label presence verification"),
            "{cypher}: {refused}"
        );
    }

    // Existing violating data fails apply's validate-first check rather
    // than a syntax error.
    let db_bad = common::env_seam::open(":memory:", common::ontology::options());
    let mut conn_bad = db_bad.connect().unwrap();
    conn_bad
        .query("CREATE (:Item {name: 'x'})-[:TAGGED]->(:Other)")
        .unwrap();
    set_doc(&mut conn_bad, &doc).unwrap();
    let err = err_text(conn_bad.query("CALL db.ontology.apply()"));
    assert!(
        err.contains("ConstraintValidationFailed"),
        "expected data violation on existing bad relationship, got: {err}"
    );
    assert_graph_type_is_empty(&mut conn_bad, "the failed apply changed nothing");
}
