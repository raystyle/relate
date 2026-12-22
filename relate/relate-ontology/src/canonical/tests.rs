//! Unit tests for the canonicalize path (ADR-0667, the engine swap of
//! ADR-0744 §4): the canonical form — the published library's own
//! compact encode — and the three user-facing envelopes.

use crate::canonicalize_ontology_document;
use crate::parse_stored_ontology_document;
use crate::spec::{PINNED_SCHEMA_URI, RELEASED_SPEC_VERSIONS, SCHEMA_BASE};
use crate::to_graph_type_body;
use crate::OntologyError;

/// One library document, in both syntaxes — the same logical document.
const LIBRARY_JSON: &str = r#"{
  "schema": "https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json",
  "version": "1",
  "id": "library",
  "name": "Library",
  "description": "A small library model",
  "nodes": {
    "book": {
      "label": "Book",
      "properties": {
        "isbn": { "type": "STRING", "must_exist": true, "key": true }
      }
    },
    "author": {
      "labels": { "identifier": "Author", "implied": [ "Person" ] },
      "properties": { "name": { "type": "STRING", "must_exist": true } }
    }
  },
  "relationships": {
    "wrote": {
      "type": "WROTE",
      "from": { "node": "author" },
      "to": { "node": "book" }
    }
  }
}"#;

const LIBRARY_YAML: &str = r#"schema: "https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json"
version: "1"
id: library
name: Library
description: "A small library model"
nodes:
  book:
    label: Book
    properties:
      isbn:
        type: STRING
        must_exist: true
        key: true
  author:
    labels:
      identifier: Author
      implied:
        - Person
    properties:
      name:
        type: STRING
        must_exist: true
relationships:
  wrote:
    type: WROTE
    from:
      node: author
    to:
      node: book
"#;

/// The library document's canonical form: the published library's own
/// compact encode — the model as it stands, keys in the schema's member
/// order, the `label` shorthand expanded into `labels`, the flags
/// expanded into named constraint entries (ids `<kind>_<element>_<name>`,
/// names `<name>_<label>_<kind>`, the library's spellings), and nothing
/// else.
const LIBRARY_CANONICAL: &str = concat!(
    r#"{"schema":"https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json","#,
    r#""version":"1","id":"library","name":"Library","description":"A small library model","#,
    r#""nodes":{"book":{"labels":{"identifier":"Book"},"properties":{"isbn":{"type":"STRING"}},"#,
    r#""constraints":{"key_book_isbn":{"type":"KEY","properties":["isbn"],"name":"isbn_Book_key"},"#,
    r#""exists_book_isbn":{"type":"EXISTS","properties":["isbn"],"name":"isbn_Book_exists"}}},"#,
    r#""author":{"labels":{"identifier":"Author","implied":["Person"]},"#,
    r#""properties":{"name":{"type":"STRING"}},"#,
    r#""constraints":{"exists_author_name":{"type":"EXISTS","properties":["name"],"#,
    r#""name":"name_Author_exists"}}}},"#,
    r#""relationships":{"wrote":{"type":"WROTE","from":{"node":"author"},"to":{"node":"book"}}}}"#
);

/// A minimal document canonicalizes to the header alone: the required
/// members in the schema's order, no optional member written empty.
#[test]
fn a_minimal_document_canonicalizes_to_the_header() {
    let minimal = crate::tests::document("t", "");
    let canonical = canonicalize_ontology_document(minimal.as_bytes())
        .expect("the minimal document canonicalizes");
    assert_eq!(
        canonical,
        format!(r#"{{"schema":"{PINNED_SCHEMA_URI}","version":"1","id":"t"}}"#)
    );
}

/// Equivalent JSON and YAML submissions of one document derive
/// byte-identical canonical output, and the canonical form is a fixed
/// point: canonicalizing it again returns the same bytes.
#[test]
fn equivalent_inputs_canonicalize_identically_and_the_form_is_a_fixed_point() {
    let from_json = canonicalize_ontology_document(LIBRARY_JSON.as_bytes())
        .expect("the JSON twin canonicalizes");
    let from_yaml = canonicalize_ontology_document(LIBRARY_YAML.as_bytes())
        .expect("the YAML twin canonicalizes");
    assert_eq!(from_json, LIBRARY_CANONICAL);
    assert_eq!(from_json, from_yaml);
    let again = canonicalize_ontology_document(from_json.as_bytes())
        .expect("the canonical form re-canonicalizes");
    assert_eq!(again, LIBRARY_CANONICAL);
}

/// The shorthand is expanded: the `label` shorthand folds into the
/// `labels` object, and the `must_exist`/`key`/`unique` flags become
/// named constraint entries — no flag and no shorthand member survives.
#[test]
fn shorthand_is_expanded() {
    let canonical = canonicalize_ontology_document(LIBRARY_JSON.as_bytes()).unwrap();
    assert!(canonical.contains("\"labels\""), "{canonical}");
    assert!(!canonical.contains("\"label\":"), "{canonical}");
    assert!(canonical.contains("\"constraints\""), "{canonical}");
    assert!(!canonical.contains("must_exist"), "{canonical}");
    assert!(!canonical.contains("\"unique\""), "{canonical}");
    assert!(!canonical.contains("\"key\":"), "{canonical}");
    // The generated entries carry the library's ids and names.
    assert!(
        canonical.contains(
            "\"key_book_isbn\":{\"type\":\"KEY\",\"properties\":[\"isbn\"],\"name\":\"isbn_Book_key\"}"
        ),
        "{canonical}"
    );
    assert!(
        canonical.contains(
            "\"exists_book_isbn\":{\"type\":\"EXISTS\",\"properties\":[\"isbn\"],\
             \"name\":\"isbn_Book_exists\"}"
        ),
        "{canonical}"
    );
}

/// The released version the older-released twin names: the first entry
/// of the released set below the pin — the one fact both the twin and
/// the tolerant-spelling row of the re-stamp test substitute.
fn older_released_version() -> &'static str {
    RELEASED_SPEC_VERSIONS
        .iter()
        .find(|version| **version != crate::spec::MAX_SUPPORTED_SPEC_VERSION)
        .expect("the released set carries a version below the pin")
}

/// The older-released-URI twin of a fixture document (ADR-0744 §1/§2):
/// the same bytes with the schema URI's version segment naming a
/// released version below the pin, derived from the crate's own
/// version facts and asserting the substitution happened.
fn older_released(doc: &str) -> String {
    let latest = crate::spec::MAX_SUPPORTED_SPEC_VERSION;
    let older = older_released_version();
    let twin = doc.replace(&format!("/{latest}/"), &format!("/{older}/"));
    assert_ne!(
        twin, doc,
        "the fixture names the latest URI, so the older twin differs"
    );
    twin
}

/// An accepted older released version is re-stamped: the same document
/// naming the 1.0.0 canonical URI — or a tolerant spelling of it —
/// canonicalizes to the exact bytes the latest submission does, and the
/// form stays a fixed point. Every spelling is composed from the
/// version facts, the same facts the canonical form writes.
#[test]
fn an_older_released_version_is_re_stamped_to_the_latest() {
    let from_latest = canonicalize_ontology_document(LIBRARY_JSON.as_bytes())
        .expect("the latest-stamped document canonicalizes");
    let latest_quoted = format!("\"{PINNED_SCHEMA_URI}\"");
    for older in [
        older_released(LIBRARY_JSON),
        // A tolerant spelling of the older released version's URI: the
        // file name dropped.
        LIBRARY_JSON.replace(
            &latest_quoted,
            &format!("\"{SCHEMA_BASE}{}\"", older_released_version()),
        ),
        older_released(LIBRARY_YAML),
    ] {
        let canonical = canonicalize_ontology_document(older.as_bytes())
            .unwrap_or_else(|e| panic!("the older released version canonicalizes: {e}"));
        assert_eq!(canonical, from_latest, "{older}");
    }
    // The re-stamped form is the latest canonical URI.
    assert!(
        from_latest.contains(&format!("\"schema\":{latest_quoted}")),
        "{from_latest}"
    );
    // And re-canonicalizing the stored form is still a fixed point —
    // the latest-URI document canonicalizes to itself.
    let again = canonicalize_ontology_document(from_latest.as_bytes()).unwrap();
    assert_eq!(again, from_latest);
}

/// Unknown members are dropped, not refused: the canonical form carries
/// only the schema's members, at the root, on elements, on properties
/// and inside the closed extension envelopes alike.
#[test]
fn unknown_fields_are_dropped() {
    let typoed = crate::tests::document(
        "clean",
        concat!(
            r#","noods":{},"#,
            r#""nodes":{"book":{"label":"Book","bogus":1,"properties":{"#,
            r#""isbn":{"type":"STRING","typo":true}}}},"#,
            r#""extensions":{"custom":{"note":"kept"},"typo_member":1}"#
        ),
    );
    let canonical = canonicalize_ontology_document(typoed.as_bytes())
        .expect("a document with unknown members canonicalizes");
    assert!(!canonical.contains("noods"), "{canonical}");
    assert!(!canonical.contains("bogus"), "{canonical}");
    assert!(!canonical.contains("typo"), "{canonical}");
    assert!(canonical.contains("\"id\":\"clean\""), "{canonical}");
    assert!(
        canonical.contains("\"isbn\":{\"type\":\"STRING\"}"),
        "{canonical}"
    );
    // The envelope's known member survives; its unknown one does not.
    assert!(
        canonical.contains("\"extensions\":{\"custom\":{\"note\":\"kept\"}}"),
        "{canonical}"
    );
}

/// The codec path's answer to a removed member (ADR-0874 §2, context
/// item 1): `db.ontology.set`'s decode drops the 2.0.0-removed property
/// display `name` exactly as it drops any unknown member — the stored
/// canonical form carries none — while the typed parse path's
/// structural gate refuses it (the acceptance suite's closed-envelope
/// row). The two depths differ by design; this pins the codec's side.
#[test]
fn the_codec_drops_the_removed_property_name_member() {
    let carrying = crate::tests::document(
        "dropped",
        r#","nodes":{"N":{"label":"N","properties":{"p":{"type":"STRING","name":"display"}}}}"#,
    );
    let clean = crate::tests::document(
        "dropped",
        r#","nodes":{"N":{"label":"N","properties":{"p":{"type":"STRING"}}}}"#,
    );
    assert_eq!(
        canonicalize_ontology_document(carrying.as_bytes()).unwrap(),
        canonicalize_ontology_document(clean.as_bytes()).unwrap(),
        "a removed member drops like any unknown member on the codec path"
    );
}

/// The Drop policy's parity (ADR-0744 §4): the library's lenient decode
/// drops exactly what the hand-rolled walk dropped — for every shape the
/// old policy covered, the typo'd document and its clean twin
/// canonicalize to the same bytes.
#[test]
fn decode_drops_exactly_what_the_drop_policy_dropped() {
    let clean = serde_json::json!({
        "schema": PINNED_SCHEMA_URI,
        "version": "1",
        "id": "parity",
        "nodes": {
            "book": {"label": "Book", "properties": {"isbn": {"type": "STRING"}}},
            "person": {"label": "Person", "properties": {"ssn": {"type": "STRING"}},
                       "extensions": {"custom": {"keep": "yes"}}},
        },
        "relationships": {"wrote": {"type": "WROTE", "from": {"node": "person"},
                                    "to": {"node": "book"}}},
        "extensions": {"custom": {"note": "kept"}},
    })
    .to_string();
    let typoed = serde_json::json!({
        "schema": PINNED_SCHEMA_URI,
        "version": "1",
        "id": "parity",
        "noods": {},
        "nodes": {
            "book": {"label": "Book", "bogus": 1,
                     "properties": {"isbn": {"type": "STRING", "typo": true}}},
            "person": {"label": "Person", "properties": {"ssn": {"type": "STRING"}},
                       "extensions": {"custom": {"keep": "yes"}, "stray": 1}},
        },
        "relationships": {"wrote": {"type": "WROTE", "from": {"node": "person"},
                                    "to": {"node": "book"}}},
        "extensions": {"custom": {"note": "kept"}, "typo_member": 2},
    })
    .to_string();
    let from_clean = canonicalize_ontology_document(clean.as_bytes()).unwrap();
    let from_typoed = canonicalize_ontology_document(typoed.as_bytes())
        .unwrap_or_else(|e| panic!("the typo'd document drops, not refuses: {e}\n{typoed}"));
    assert_eq!(from_typoed, from_clean);
}

/// The drop rule's deliberate edge (ADR-0667): a legacy or typo'd
/// optional member — the pinned draft's `mustExist` spelling — never
/// enters the model. The canonical form carries no trace of it: the
/// drop is recorded behavior, not an accident, and `must_exist` is the
/// only existence spelling. (The converter's half of the agreement —
/// the property declares without `NOT NULL` and no constraint is
/// derived from it — is pinned in the graph-type tests, where the
/// conversion's assertions belong.)
#[test]
fn a_dropped_legacy_member_derives_nothing() {
    let document = crate::tests::document(
        "legacy",
        r#","nodes":{"n":{"label":"N","properties":{"id":{"type":"STRING","mustExist":true}}}}"#,
    );
    let canonical = canonicalize_ontology_document(document.as_bytes())
        .expect("the unknown member is dropped, not refused");
    assert!(!canonical.contains("mustExist"), "{canonical}");
    assert!(
        canonical.contains("\"id\":{\"type\":\"STRING\"}"),
        "{canonical}"
    );
    assert!(!canonical.contains("EXISTS"), "{canonical}");

    // The stored-document reader drops it too: the stored bytes decode
    // to the same memberless model.
    let doc = parse_stored_ontology_document(document.as_bytes())
        .expect("the stored-document reader drops it too");
    assert!(doc.nodes["n"].constraints.is_empty());
}

/// The library's explicit-false rule (ADR-0744 §4): a shorthand flag
/// written `false` is data, not an unset default — it survives the
/// decode and rides the canonical form, while the set flags expand.
#[test]
fn explicit_false_flags_are_preserved() {
    let document = serde_json::json!({
        "schema": PINNED_SCHEMA_URI,
        "version": "1",
        "id": "flags",
        "nodes": {"n": {"label": "N", "properties": {
            "a": {"type": "STRING", "key": false, "unique": false, "must_exist": false},
            "id": {"type": "STRING", "key": true},
        }}},
    })
    .to_string();
    let canonical = canonicalize_ontology_document(document.as_bytes()).unwrap();
    // The set flag expanded: no `key: true` and one KEY entry; the
    // false flags stayed exactly as written.
    assert!(
        canonical.contains(
            "\"a\":{\"type\":\"STRING\",\"must_exist\":false,\"unique\":false,\"key\":false}"
        ),
        "{canonical}"
    );
    assert!(canonical.contains("\"key_n_id\""), "{canonical}");
    assert!(!canonical.contains("\"key\":true"), "{canonical}");
    // No constraint was derived from a false flag.
    assert_eq!(
        canonical.matches("\"type\":\"KEY\"").count(),
        1,
        "{canonical}"
    );
    assert!(!canonical.contains("UNIQUE"), "{canonical}");
    assert!(!canonical.contains("\"type\":\"EXISTS\""), "{canonical}");
}

/// The library's empty-`labels` rule (ADR-0744 §4): an all-default
/// `labels` object is omitted from the canonical form — empty and
/// absent are the same state — where the hand-rolled form always wrote
/// `labels: {}`.
#[test]
fn an_all_default_labels_object_is_omitted() {
    let document = crate::tests::document(
        "labels",
        r#","nodes":{"empty":{"labels":{}},"arrays":{"labels":{"identifier":"I","implied":[],"optional":[]}}}"#,
    );
    let canonical = canonicalize_ontology_document(document.as_bytes()).unwrap();
    assert!(
        canonical.contains("\"empty\":{}"),
        "an all-default labels object is omitted: {canonical}"
    );
    assert!(
        canonical.contains("\"arrays\":{\"labels\":{\"identifier\":\"I\"}}"),
        "empty arrays are omitted too: {canonical}"
    );
}

/// The library's conflicting-label rule (ADR-0744 §4): a `label`
/// shorthand naming a different label than `labels.identifier` is not
/// an ambiguity to refuse — both are carried, and the canonical form
/// round-trips them (the old ConflictingMembers rejection is gone).
#[test]
fn a_conflicting_label_pair_is_carried() {
    let document = crate::tests::document(
        "conflict",
        r#","nodes":{"n":{"label":"Alias","labels":{"identifier":"Real"}}}"#,
    );
    let canonical = canonicalize_ontology_document(document.as_bytes())
        .expect("a conflicting label pair is carried, not refused");
    assert!(
        canonical.contains("\"label\":\"Alias\",\"labels\":{\"identifier\":\"Real\"}"),
        "{canonical}"
    );
    // The typed path agrees, and the round trip is a fixed point.
    let doc = parse_stored_ontology_document(canonical.as_bytes()).unwrap();
    assert_eq!(doc.nodes["n"].label.as_deref(), Some("Alias"));
    assert_eq!(doc.nodes["n"].labels.identifier.as_deref(), Some("Real"));
    assert_eq!(
        canonicalize_ontology_document(canonical.as_bytes()).unwrap(),
        canonical
    );
}

/// A `custom` payload is the library's one closed value domain (ADR-0744
/// §4): booleans, integers, floats, strings, lists and maps with string
/// keys — nulls are refused by the decode, where the hand-rolled walk
/// carried them.
#[test]
fn nulls_inside_custom_payloads_are_refused() {
    let document = crate::tests::document(
        "custom",
        r#","extensions":{"custom":{"anything":[1,{"nested":true}],"null":null}}"#,
    );
    let text = crate::tests::refused(&document);
    assert!(
        text.starts_with("The ontology document failed validation. "),
        "{text}"
    );
    assert!(text.contains("[decode]"), "{text}");
    assert!(text.contains("Custom values cannot be null"), "{text}");
}

/// A document whose root is not an object is refused before the decode
/// mis-reads it (the library's serde accepts a JSON sequence as the
/// struct's positional form; Relate's value model gates the shape):
/// the root-shape row rides the validation envelope.
#[test]
fn a_non_object_root_renders_the_root_shape_row() {
    for (document, found) in [("[1, 2, 3]", "an array"), ("not a document", "a string")] {
        let err = canonicalize_ontology_document(document.as_bytes())
            .expect_err("a non-object root is not a document");
        let text = err.to_string();
        assert!(
            text.contains("The ontology document failed validation."),
            "{document}: {text}"
        );
        assert!(
            text.contains(&format!(
                "[invalid_type] the document root must be an object, found {found} (/)"
            )),
            "{document}: {text}"
        );
    }
}

/// Extension payloads ride the canonical form verbatim: each known
/// envelope member is re-encoded from the submitted document as-is.
#[test]
fn extension_payloads_are_carried_verbatim() {
    let document = format!(
        concat!(
            r#"{{"schema":"{}","version":"1","id":"ext","#,
            r#""nodes":{{"book":{{"label":"Book","extensions":{{"custom":{{"owner":"relate"}}}}}}}},"#,
            r#""extensions":{{"custom":{{"note":"kept"}}}}}}"#
        ),
        PINNED_SCHEMA_URI
    );
    let canonical = canonicalize_ontology_document(document.as_bytes())
        .expect("extension payloads canonicalize");
    assert!(
        canonical.contains("\"extensions\":{\"custom\":{\"owner\":\"relate\"}}"),
        "{canonical}"
    );
    assert!(
        canonical.contains("\"custom\":{\"note\":\"kept\"}"),
        "{canonical}"
    );
}

/// Input that parses as neither JSON nor YAML is refused with the
/// parse envelope: each attempt's message under its syntax label.
#[test]
fn unparsable_input_renders_the_parse_envelope() {
    for document in ["{ \"schema\": ", "[not json"] {
        let text = crate::tests::refused(document);
        assert!(
            text.starts_with(
                "The ontology document could not be parsed as a graph-spec JSON or YAML \
                 document.\nJSON: "
            ),
            "{document}: {text}"
        );
        assert!(text.contains("\nYAML: "), "{document}: {text}");
    }
}

/// A `schema` member naming an unsupported version is refused with the
/// version envelope, naming the offered document and the supported one.
#[test]
fn an_unsupported_version_renders_the_version_envelope() {
    let older_segment = format!("/{}/", older_released_version());
    let future = older_released(LIBRARY_JSON).replace(&older_segment, "/9.9.9/");
    let text = crate::tests::refused(&future);
    assert!(
        text.starts_with("The ontology document uses an unsupported graph-spec version. "),
        "{text}"
    );
    assert!(text.contains("9.9.9"), "{text}");
    assert!(!text.contains("could not be parsed"), "{text}");
    // The same refusal for the YAML twin: the JSON parse of a YAML
    // document fails first, the YAML parse reaches the gate.
    let yaml_twin = older_released(LIBRARY_YAML).replace(&older_segment, "/9.9.9/");
    assert!(
        crate::tests::refused(&yaml_twin)
            .contains("The ontology document uses an unsupported graph-spec version."),
        "{yaml_twin}"
    );
}

/// A document with six core-invalid relationships renders the
/// validation envelope: the first five issues as
/// `[<code>] <message> (<path>)` rows, semicolon-joined, then the
/// ellipsis-and-count suffix — the sixth issue stays behind the cap.
/// The rows are the library's own texts.
#[test]
fn validation_issues_render_the_capped_envelope() {
    let document = issues_document(6);
    let text = crate::tests::refused(&document);
    assert!(
        text.starts_with("The ontology document failed validation. "),
        "{text}"
    );
    for i in 0..5 {
        assert!(
            text.contains(&format!(
                "[missing_relationship_to_node] Missing node with id 'nope' for relationship \
                 'r{i}' (/relationships/r{i}/to/node)"
            )),
            "{text}"
        );
    }
    assert!(text.contains(" … and 1 more"), "{text}");
    assert!(!text.contains("r5"), "{text}");
    // Up to five issues, every issue renders and no suffix appears.
    assert_eq!(
        crate::tests::refused(&issues_document(3)),
        concat!(
            "The ontology document failed validation. ",
            "[missing_relationship_to_node] Missing node with id 'nope' for relationship 'r0' ",
            "(/relationships/r0/to/node); ",
            "[missing_relationship_to_node] Missing node with id 'nope' for relationship 'r1' ",
            "(/relationships/r1/to/node); ",
            "[missing_relationship_to_node] Missing node with id 'nope' for relationship 'r2' ",
            "(/relationships/r2/to/node)"
        )
    );
}

/// A document whose every relationship names an unknown `to` node: one
/// core issue per entry, in entry order.
fn issues_document(count: usize) -> String {
    let relationships = (0..count)
        .map(|i| {
            format!("\"r{i}\":{{\"type\":\"R{i}\",\"from\":{{}},\"to\":{{\"node\":\"nope\"}}}}")
        })
        .collect::<Vec<_>>()
        .join(",");
    crate::tests::document(
        "issues",
        &format!(r#","relationships":{{{relationships}}}"#),
    )
}

/// A decode failure renders the validation envelope too: the library's
/// own message under the `decode` code — an unknown enum token is
/// serde's refusal, and the whole envelope is one row.
#[test]
fn a_decode_failure_renders_the_library_message() {
    let document = crate::tests::document(
        "bad-token",
        r#","nodes":{"n":{"label":"N","properties":{"p":{"type":"STRIN0"}}}}"#,
    );
    let text = crate::tests::refused(&document);
    assert!(
        text.starts_with("The ontology document failed validation. [decode] "),
        "{text}"
    );
    assert!(text.contains("unknown variant `STRIN0`"), "{text}");
}

/// A property flag's generated constraint id colliding with an
/// explicit entry's id is resolved the library's way (ADR-0744 §4):
/// the decode inserts the derived entry under its deterministic id, so
/// the derived entry replaces the explicit one under that id — the
/// hand-rolled refusal is gone. The canonical form carries one entry,
/// the flag-derived one with its generated name, and re-canonicalizing
/// is a fixed point.
#[test]
fn a_flag_generated_constraint_id_colliding_with_an_explicit_one_is_resolved_by_the_library() {
    let document = format!(
        r#"{{"schema":"{PINNED_SCHEMA_URI}","version":"1","id":"t","nodes":{{"person":{{"label":"Person","properties":{{"ssn":{{"type":"STRING","key":true}}}},"constraints":{{"key_person_ssn":{{"type":"KEY","properties":["ssn"],"name":"explicit_name"}}}}}}}}}}"#
    );
    let canonical = canonicalize_ontology_document(document.as_bytes())
        .expect("the colliding document canonicalizes under the library's resolution");
    // One entry under the colliding id: the derived one, its generated
    // name replacing the explicit's.
    assert!(
        canonical.contains(
            "\"key_person_ssn\":{\"type\":\"KEY\",\"properties\":[\"ssn\"],\"name\":\"ssn_Person_key\"}"
        ),
        "{canonical}"
    );
    assert!(!canonical.contains("explicit_name"), "{canonical}");
    assert_eq!(
        canonical.matches("\"type\":\"KEY\"").count(),
        1,
        "{canonical}"
    );
    // The fixed point holds for the resolved form.
    assert_eq!(
        canonicalize_ontology_document(canonical.as_bytes()).unwrap(),
        canonical
    );
    // And the conversion compiles the one surviving entry: a single KEY
    // definition under the generated name.
    let doc = parse_stored_ontology_document(canonical.as_bytes()).unwrap();
    let mapping = to_graph_type_body(&doc).unwrap();
    assert_eq!(mapping.body.constraints.len(), 1);
    assert_eq!(
        mapping.body.constraints[0]
            .name
            .as_ref()
            .map(|n| n.to_string()),
        Some("ssn_Person_key".to_owned())
    );
}

/// The stored-document envelope renders the same issues whole, never
/// elided (ADR-0667): every row, newline-joined.
#[test]
fn the_stored_envelope_renders_every_issue_whole() {
    let err = crate::parse_stored_ontology_document(issues_document(6).as_bytes()).unwrap_err();
    let text = err.to_string();
    assert!(
        text.starts_with("The stored ontology is invalid:\n"),
        "{text}"
    );
    for i in 0..6 {
        assert!(
            text.contains(&format!(
                "missing_relationship_to_node: Missing node with id 'nope' for relationship \
                 'r{i}' (/relationships/r{i}/to/node)"
            )),
            "{text}"
        );
    }
    assert!(!text.contains("…"), "{text}");
    let OntologyError::StoredInvalid { .. } = err else {
        panic!("the stored path renders the stored envelope");
    };
}
