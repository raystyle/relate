//! The vault-committed ontology's open tail (ADR-0649), end to end
//! through the facade: the reserved file's document becomes the
//! store's ontology state (`db.ontology.get` serves it, set/drop
//! refuse), its extension-envelope indexes install through the
//! replay path (`SHOW INDEXES` lists them, kinds and options
//! included), its graph type becomes the current one, and the whole
//! application is idempotent and drift-free across file edits — the
//! schema text mirror's open-time verification never reads a
//! committed change as drift. Under ADR-0719's re-cut the document
//! half installs only with the `ontology` feature enabled; the
//! `relate.yaml`-driven cases (a config-declared surface, the locator)
//! live with the config file's suite (`store_config`).

use std::collections::BTreeMap;

use crate::common;
use common::rows::{err_text, rows, scalar_one};
use common::store::opts as store_opts;
use common::values::{list, string};
use common::vault::{committed_vault, vault_note, ONTOLOGY};
use relate::{Database, OpenOptions, PreviewFeatures, SnapshotCodecKind, Value};

/// The no-opt-in vault open: the shared test-store policy for the
/// markdown codec — the shape ADR-0719's re-cut of ADR-0649 decision 5
/// pins.
fn plain_opts() -> OpenOptions {
    store_opts(SnapshotCodecKind::Markdown)
}

/// The file's opens carry the `ontology` opt-in through the typed field
/// (ADR-0719) — never the process environment, so the file shares the
/// integration binary's process with its siblings.
fn opts() -> OpenOptions {
    OpenOptions {
        preview: PreviewFeatures::parse_named("test", "ontology").features(),
        ..plain_opts()
    }
}

fn open(dir: &std::path::Path) -> Database {
    common::env_seam::open(dir.to_str().unwrap(), opts())
}

#[test]
fn the_committed_document_is_the_store_state_and_set_refuses() {
    let dir = tempfile::tempdir().unwrap();
    committed_vault(dir.path(), "ontology.yaml");

    let db = open(dir.path());
    // `db.ontology.get` serves the committed document: canonical YAML
    // by the no-argument default (ADR-0227 §3), the canonical JSON on
    // request — the file's document either way.
    let mut conn = db.connect().unwrap();
    for (call, needle) in [
        (
            "CALL db.ontology.get() YIELD ontology RETURN ontology",
            "id: vault-schema",
        ),
        (
            "CALL db.ontology.get('json') YIELD ontology RETURN ontology",
            "\"id\":\"vault-schema\"",
        ),
    ] {
        let row = conn.query(call).unwrap();
        let document = row.rows[0][0].as_string().expect("the document");
        assert!(
            document.contains(needle),
            "{call}: the served document is the file's, got {document}"
        );
    }

    // Set and drop refuse: the file is the document's source. The set
    // carries a valid document — the refusal is the committed-source
    // gate, not a validation error.
    let valid = concat!(
        "{\"schema\":\"https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json\",",
        "\"id\":\"other\",\"version\":\"1\"}"
    );
    for call in [
        format!("CALL db.ontology.set('{valid}')"),
        "CALL db.ontology.drop()".to_string(),
    ] {
        let refused = conn
            .query(&call)
            .expect_err("a file-backed store refuses document swaps")
            .to_string();
        assert!(
            refused.contains("committed ontology file"),
            "{call}: the refusal names the source, got {refused}"
        );
    }

    // The document survives the clean close (the no-op checkpoint
    // skip writes nothing) and the reopen re-applies it.
    drop(conn);
    drop(db);
    let db = open(dir.path());
    let row = db
        .connect()
        .unwrap()
        .query("CALL db.ontology.get('json') YIELD ontology RETURN ontology")
        .unwrap();
    assert!(row.rows[0][0].as_string().unwrap().contains("vault-schema"));
}

#[test]
fn the_committed_indexes_install_with_kinds_and_options() {
    let dir = tempfile::tempdir().unwrap();
    committed_vault(dir.path(), "ontology.yaml");

    let db = open(dir.path());
    let mut conn = db.connect().unwrap();
    let rows = conn
        .query(
            "SHOW INDEXES YIELD name, type, options \
             WHERE name IN ['title_range', 'embedding_vec'] \
             RETURN name, type, options",
        )
        .unwrap();
    let by_name: BTreeMap<String, Vec<Value>> = rows
        .rows
        .into_iter()
        .map(|mut row| {
            let name = row.remove(0).as_string().unwrap().to_string();
            (name, row)
        })
        .collect();
    let range = by_name
        .get("title_range")
        .expect("the file's RANGE index is installed");
    assert_eq!(range[0].as_string(), Some("RANGE"));
    let vector = by_name
        .get("embedding_vec")
        .expect("the file's VECTOR index is installed");
    assert_eq!(vector[0].as_string(), Some("VECTOR"));
    let options = vector[1].to_string();
    assert!(
        options.contains("3"),
        "the declared vector dimensions ride the options: {options}"
    );

    // The vector index is live AND its declared config is enforced:
    // an exact-dimension insert indexes and a search finds it...
    let hit = conn
        .query(
            "CREATE (p:Person {title: 'Grace', embedding: [0.1, 0.2, 0.3]}) \
             WITH p CALL db.index.vector.queryNodes('embedding_vec', 1, [0.1, 0.2, 0.3]) \
             YIELD node RETURN node.title AS title",
        )
        .unwrap();
    assert_eq!(hit.rows[0][0].as_string(), Some("Grace"));
    // ...and a mismatched-dimension query is refused with the engine's
    // own dimensionality guard — the file's `vector.dimensions: 3`
    // rides the stored indexConfig, not just the display.
    let refused = conn
        .query(
            "CALL db.index.vector.queryNodes('embedding_vec', 1, [0.1, 0.2]) YIELD node \
             RETURN node",
        )
        .expect_err("a mismatched dimension must be refused")
        .to_string();
    assert!(
        refused.contains("configured dimensionality of 3, but the provided vector has dimension 2"),
        "the declared dimensions are enforced, got {refused}"
    );

    // Idempotence and convergence: reopen (the tail re-applies over
    // whatever the sidecar now carries) and the index is still there,
    // exactly once.
    drop(conn);
    drop(db);
    let db = open(dir.path());
    let rows = db
        .connect()
        .unwrap()
        .query("SHOW INDEXES YIELD name WHERE name = 'embedding_vec' RETURN count(*) AS n")
        .unwrap();
    assert_eq!(rows.rows[0][0], Value::Int(1));
}

#[test]
fn the_committed_graph_type_is_current() {
    let dir = tempfile::tempdir().unwrap();
    committed_vault(dir.path(), "ontology.yaml");

    let db = open(dir.path());
    let rows = db
        .connect()
        .unwrap()
        .query("SHOW CURRENT GRAPH TYPE YIELD specification RETURN specification")
        .unwrap();
    assert!(
        rows.rows[0][0]
            .as_string()
            .is_some_and(|spec| spec.contains("KNOWS")),
        "the file's converted graph type is the store's current one, \
         carrying the declared relationship type"
    );
}

#[test]
fn the_declared_key_pin_installs_enforces_and_checkpoints() {
    // The open tail carries no `CreateConstraint` rows — the graph type's
    // derived constraints reach the catalog through the bare
    // `SetCurrentGraphType` record itself. Without them the enforced-label
    // endpoint records hit the checkpoint write's identity checks with no
    // catalog row, and the first write checkpoint refused (REL8-2022).
    // `drop(db)` runs its exit checkpoint on a background thread that
    // cannot surface the refusal, so this test checkpoints explicitly.
    let dir = tempfile::tempdir().unwrap();
    committed_vault(dir.path(), "ontology.yaml");

    let db = open(dir.path());
    let mut conn = db.connect().unwrap();

    // The pin is the schema: the declared key constraint and the KNOWS
    // endpoint records are catalog rows (an endpoint row's empty property
    // list renders Null, the SHOW row's own authored spelling).
    assert_eq!(
        rows(
            &mut conn,
            "SHOW CONSTRAINTS YIELD type, labelsOrTypes, properties \
             WHERE type IN ['NODE_KEY', 'RELATIONSHIP_SOURCE_LABEL', 'RELATIONSHIP_TARGET_LABEL'] \
             RETURN type, labelsOrTypes, properties ORDER BY type"
        ),
        vec![
            vec![
                string("NODE_KEY"),
                list(vec![string("Person")]),
                list(vec![string("title")]),
            ],
            vec![
                string("RELATIONSHIP_SOURCE_LABEL"),
                list(vec![string("KNOWS")]),
                Value::Null,
            ],
            vec![
                string("RELATIONSHIP_TARGET_LABEL"),
                list(vec![string("KNOWS")]),
                Value::Null,
            ],
        ]
    );
    // The three declared property types are rows too.
    assert_eq!(
        scalar_one(
            &mut conn,
            "SHOW CONSTRAINTS YIELD type WHERE type = 'NODE_PROPERTY_TYPE' RETURN count(*)"
        ),
        Value::Int(3)
    );

    // The declared key enforces: a second Person with Ada's title
    // refuses at commit.
    let refused = err_text(conn.query("CREATE (:Person {title: 'Ada'})"));
    assert!(
        refused.contains("ConstraintValidationFailed"),
        "the duplicate key refuses: {refused}"
    );

    // A write session checkpoints cleanly — the explicit checkpoint the
    // background exit thread cannot refuse loudly.
    conn.query("CREATE (:Person {title: 'Grace'})").unwrap();
    db.checkpoint()
        .expect("the derived rows pass the checkpoint's identity checks");

    // Reopen: the pin survives the round-trip and still enforces.
    drop(conn);
    drop(db);
    let db = open(dir.path());
    let mut conn = db.connect().unwrap();
    assert_eq!(
        scalar_one(&mut conn, "MATCH (p:Person) RETURN count(p)"),
        Value::Int(2)
    );
    // The key's backing index survives the reopen: the committed file
    // index on the same (Person, title) pair retires pair-keyed rows
    // (ADR-0649 §6), so the open tail's install decision must treat the
    // row pair as held only when both halves are and heal the backing
    // half (REL8-2022's rust-review round).
    let owned = scalar_one(
        &mut conn,
        "SHOW CONSTRAINTS YIELD type, ownedIndex WHERE type = 'NODE_KEY' RETURN ownedIndex",
    );
    let Value::String(owned) = owned else {
        panic!("the key constraint owns its backing index: {owned:?}")
    };
    assert_eq!(
        scalar_one(
            &mut conn,
            &format!("SHOW INDEXES YIELD name WHERE name = '{owned}' RETURN count(*)")
        ),
        Value::Int(1),
        "the key's backing index row survives the reopen"
    );
    let refused = err_text(conn.query("CREATE (:Person {title: 'Ada'})"));
    assert!(
        refused.contains("ConstraintValidationFailed"),
        "the reopened pin refuses: {refused}"
    );
}

#[test]
fn a_file_edit_never_reads_as_mirror_drift() {
    // The regression the open tail exists for: the schema text
    // mirror's open-time verification compares the checkpointed
    // state, so a committed change applied inside the codec's load
    // would refuse the next open. Edit the file — add an index —
    // between a checkpointed session and the next open, and prove
    // the vault still opens and the new index is live beside the old.
    let dir = tempfile::tempdir().unwrap();
    committed_vault(dir.path(), "ontology.yaml");
    let db = open(dir.path());
    // A write makes the exit checkpoint publish: the sidecar and the
    // schema mirror now carry the committed state as of this file.
    db.connect()
        .unwrap()
        .query("CREATE (:Person {title: 'Grace'})")
        .unwrap();
    drop(db);

    // The edit: a TEXT index on the `summary` property the document
    // declares (a different property from every existing index — the
    // engine's equivalent-schema rule refuses two single-property
    // indexes over the same pair).
    let edited = ONTOLOGY.replace(
        "        embedding_vec:",
        "        summary_text:\n          type: TEXT\n          labels: [Person]\n          properties: [summary]\n        embedding_vec:",
    );
    std::fs::write(dir.path().join("ontology.yaml"), edited).unwrap();

    let db = open(dir.path());
    let rows = db
        .connect()
        .unwrap()
        .query(
            "SHOW INDEXES YIELD name WHERE name IN ['summary_text', 'title_range'] \
             RETURN count(*) AS n",
        )
        .unwrap();
    assert_eq!(
        rows.rows[0][0],
        Value::Int(2),
        "the edited file's index is live beside the old one, and the open did not refuse"
    );
}

#[test]
fn a_file_edit_retargets_and_renames_held_indexes() {
    // The rust-review High: the committed application must override,
    // not collide — a machine whose sidecar holds the file's old index
    // (every machine that checkpointed before the edit) reopens over a
    // retargeted definition (same name, new property) and a renamed
    // one (new name, same pair) without the catalog's duplicate rules
    // failing the open. The file is the source and wins.
    let dir = tempfile::tempdir().unwrap();
    committed_vault(dir.path(), "ontology.yaml");
    let db = open(dir.path());
    db.connect()
        .unwrap()
        .query("CREATE (:Person {title: 'Grace'})")
        .unwrap();
    drop(db); // the exit checkpoint publishes: the sidecar now holds the old rows

    // Retarget title_range onto `summary`; rename embedding_vec (the
    // old name's row stays in the sidecar — the add-and-override
    // reach — while the new name takes the same indexed pair).
    let edited = ONTOLOGY
        .replace("properties: [title]", "properties: [summary]")
        .replace("embedding_vec:", "embedding_search:");
    std::fs::write(dir.path().join("ontology.yaml"), edited).unwrap();

    let db = open(dir.path());
    let rows = db
        .connect()
        .unwrap()
        .query(
            "SHOW INDEXES YIELD name, properties \
             WHERE name IN ['title_range', 'embedding_vec', 'embedding_search'] \
             RETURN name, properties ORDER BY name",
        )
        .unwrap();
    let rows = named_index_rows(rows.rows);
    assert_eq!(
        rows,
        vec![
            ("embedding_search".to_string(), "['embedding']".to_string()),
            ("title_range".to_string(), "['summary']".to_string()),
        ],
        "the retargeted definition is live, the stale name is gone, \
         and the open did not refuse: {rows:?}"
    );
}

#[test]
fn a_ddl_created_row_retires_through_its_encoded_pair() {
    // The round-4 pin: the catalog records `IndexDef.property` in the
    // legacy-encoded form every DDL create writes — the committed
    // override's pair comparison decodes the held row, and the
    // committed row records the same encoding, so a file index that
    // takes a DDL-created pair retires that row (a raw string
    // comparison would never match it) and the two producers install
    // byte-identical rows.
    let dir = tempfile::tempdir().unwrap();
    committed_vault(dir.path(), "ontology.yaml");
    let db = open(dir.path());
    db.connect()
        .unwrap()
        .query("CREATE (:Person {title: 'Grace'})")
        .unwrap();
    // A DDL-created row over (Person, summary) — the pair the file
    // edit below moves title_range onto.
    db.connect()
        .unwrap()
        .query("CREATE INDEX ddl_title FOR (p:Person) ON (p.summary)")
        .unwrap();
    drop(db); // the exit checkpoint publishes: the sidecar holds all rows

    // Retarget title_range onto `summary` — the DDL row's pair.
    let edited = ONTOLOGY.replace("properties: [title]", "properties: [summary]");
    std::fs::write(dir.path().join("ontology.yaml"), edited).unwrap();

    let db = open(dir.path());
    let rows = db
        .connect()
        .unwrap()
        .query(
            "SHOW INDEXES YIELD name, properties \
             WHERE name IN ['title_range', 'ddl_title'] RETURN name, properties ORDER BY name",
        )
        .unwrap();
    let rows = named_index_rows(rows.rows);
    assert_eq!(
        rows,
        vec![("title_range".to_string(), "['summary']".to_string())],
        "the DDL-created row retired through its encoded pair and the \
         retargeted definition is live: {rows:?}"
    );
}

#[test]
fn a_read_only_open_serves_the_committed_schema() {
    let dir = tempfile::tempdir().unwrap();
    committed_vault(dir.path(), "ontology.yaml");
    // A read-only open never creates a store: bootstrap once
    // (writable), then serve read-only.
    drop(open(dir.path()));
    let db = Database::open_read_only(dir.path().to_str().unwrap()).unwrap();
    let rows = db
        .connect()
        .unwrap()
        .query("SHOW INDEXES YIELD name WHERE name = 'title_range' RETURN count(*) AS n")
        .unwrap();
    assert_eq!(rows.rows[0][0], Value::Int(1));
}

/// The SHOW INDEXES rows as `(name, rendered properties)` pairs, in
/// the query's order — the shape every override test compares
/// against, mapped once.
fn named_index_rows(rows: Vec<Vec<Value>>) -> Vec<(String, String)> {
    rows.into_iter()
        .map(|mut row| {
            (
                row.remove(0).as_string().unwrap().to_string(),
                row.remove(0).to_string(),
            )
        })
        .collect()
}

#[test]
fn a_case_variant_root_label_round_trips_the_loads_identity() {
    // The round-6 blocker pin: a `:vault` (case-variant) node replacing
    // a root file's node plans through the root path — its vault key
    // must be the canonical reserved spelling the load derives
    // (`Vault/…`), never the node's observed case (`vault/…`), or the
    // next open's sidecar lookup misses, the node takes a fresh id,
    // and restored rel ids drift.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("Ada.md"),
        "---\nname: Ada\n---\nroot note\n",
    )
    .unwrap();
    let db = open(dir.path());
    db.connect()
        .unwrap()
        .query("MATCH (n:Vault {name: 'Ada'}) DELETE n CREATE (:vault {name: 'Ada'})")
        .unwrap();
    // The id the replacement node carries at the end of the session —
    // fresh by construction (the original was deleted). The invariant
    // is that the reopen preserves it: the checkpoint plans the root
    // file under the load's canonical key (`Vault/Ada`), so the next
    // open's sidecar lookup restores this id — under the observed-case
    // spelling the lookup misses and the node takes another fresh id.
    let session_id: i64 = db
        .connect()
        .unwrap()
        .query("MATCH (n) WHERE n.name = 'Ada' RETURN id(n) AS id")
        .unwrap()
        .rows
        .remove(0)
        .remove(0)
        .as_int()
        .unwrap();
    drop(db); // the exit checkpoint publishes the round-trip
    let db = open(dir.path());
    let after: i64 = db
        .connect()
        .unwrap()
        .query("MATCH (n) WHERE n.name = 'Ada' RETURN id(n) AS id")
        .unwrap()
        .rows
        .remove(0)
        .remove(0)
        .as_int()
        .unwrap();
    assert_eq!(
        session_id, after,
        "the root node's id survived the case-variant round-trip"
    );
}

#[test]
fn a_label_that_sanitizes_into_the_reserved_root_directory_refuses() {
    // The round-10 pin: a non-root label whose *sanitized* directory
    // folds to the reserved root label (backticked `` `Vault ` `` —
    // sanitize trims the trailing space) would render into a `Vault/`
    // directory the next open refuses — a checkpoint-to-unopenable
    // loop. The plan refuses it instead, naming the label.
    let dir = tempfile::tempdir().unwrap();
    vault_note(dir.path(), "Person", "Ada");
    let db = open(dir.path());
    db.connect()
        .unwrap()
        .query("CREATE (:`Vault ` {name: 'Trapped'})")
        .unwrap();
    // The explicit checkpoint names the refusal; nothing was written
    // (the plan refuses before any render or publish).
    let refused = db.checkpoint().unwrap_err().to_string();
    assert!(
        refused.contains("sanitizes to the reserved root directory"),
        "the sanitizing label refuses the checkpoint: {refused}"
    );
    drop(db);
    // The vault is untouched and the open still works — the node is
    // still queryable, never silently rendered into the reserved root.
    let db = open(dir.path());
    let count = db
        .connect()
        .unwrap()
        .query("MATCH (n:`Vault `) RETURN count(*) AS n")
        .unwrap()
        .rows
        .remove(0)
        .remove(0)
        .as_int()
        .unwrap();
    assert_eq!(count, 1, "the node is still live after the refusal");
}

/// The committed ontology of the multi-pair fixture: `PART_OF` declared
/// across two endpoint pairs (REL8-2042's shape) and `KNOWS`, a type
/// declared once, as the enforcing control.
const MULTI_PAIR_ONTOLOGY: &str = r#"schema: https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json
id: multi-pair
version: "1"
nodes:
  ledgerrecord:
    label: LedgerRecord
    properties:
      title: { type: STRING, key: true }
  draft:
    label: Draft
    properties:
      title: { type: STRING, key: true }
  todo:
    label: Todo
    properties:
      title: { type: STRING, key: true }
  source:
    label: Source
    properties:
      title: { type: STRING, key: true }
relationships:
  part_of_ledgerrecord_to_draft:
    type: PART_OF
    from: { node: ledgerrecord }
    to: { node: draft }
  part_of_todo_to_source:
    type: PART_OF
    from: { node: todo }
    to: { node: source }
  knows:
    type: KNOWS
    from: { node: todo }
    to: { node: source }
"#;

/// One vault carrying the multi-pair fixture's four label directories,
/// one file each.
fn multi_pair_vault(dir: &std::path::Path) {
    for (label, title) in [
        ("LedgerRecord", "lr1"),
        ("Draft", "d1"),
        ("Todo", "t1"),
        ("Source", "s1"),
    ] {
        vault_note(dir, label, title);
    }
}

/// A relationship type declared across several endpoint pairs defines
/// no graph type (ADR-0668): the vault opens, every PART_OF write —
/// declared pair or cross pair — succeeds, no PART_OF endpoint rows
/// sit in the catalog, the type still seeds the vocabulary, and the
/// singly-declared type beside it enforces as before. The report's
/// exact repro (REL8-2042) is the second write.
#[test]
fn a_multi_pair_relationship_type_defines_no_graph_type() {
    let dir = tempfile::tempdir().unwrap();
    multi_pair_vault(dir.path());
    std::fs::write(dir.path().join("ontology.yaml"), MULTI_PAIR_ONTOLOGY).unwrap();

    let db = open(dir.path());
    let mut conn = db.connect().unwrap();
    // Every PART_OF write succeeds: the report's two declared pairs...
    conn.query(
        "MATCH (a:LedgerRecord {title: 'lr1'}), (b:Draft {title: 'd1'}) CREATE (a)-[:PART_OF]->(b)",
    )
    .unwrap();
    conn.query("MATCH (a:Todo {title: 't1'}), (b:Source {title: 's1'}) CREATE (a)-[:PART_OF]->(b)")
        .unwrap();
    // ...and a cross pair no entry declared.
    conn.query("MATCH (a:Todo {title: 't1'}), (b:Draft {title: 'd1'}) CREATE (a)-[:PART_OF]->(b)")
        .unwrap();

    // No PART_OF endpoint rows: the type carries no graph type.
    assert_eq!(
        scalar_one(
            &mut conn,
            "SHOW CONSTRAINTS YIELD labelsOrTypes, type WHERE labelsOrTypes = ['PART_OF'] RETURN count(*)"
        ),
        Value::Int(0)
    );
    // The singly-declared type beside it still enforces both endpoints.
    let refused = err_text(conn.query("CREATE (:Odd)-[:KNOWS]->(:Source {title: 's2'})"));
    assert!(
        refused.starts_with("ConstraintValidationFailed: endpoint label presence verification"),
        "the singly-declared type still enforces: {refused}"
    );

    // The declared pair count survives the checkpoint and reopen: the
    // vocabulary is committed, the enforcement absent, both stably.
    db.checkpoint().unwrap();
    drop(conn);
    drop(db);
    let db = open(dir.path());
    let mut conn = db.connect().unwrap();
    assert_eq!(
        scalar_one(&mut conn, "MATCH ()-[r:PART_OF]->() RETURN count(r)"),
        Value::Int(3)
    );
    conn.query("MATCH (a:Todo {title: 't1'}), (b:Draft {title: 'd1'}) CREATE (a)-[:PART_OF]->(b)")
        .unwrap();
}

/// ADR-0719's re-cut of ADR-0649 decision 5: the ontology file's
/// presence implies nothing. Without any preview source, the mapping
/// half stands alone — the file's indexes install, its graph type is
/// current — while the document state does not install (the facade
/// answers none, `db.ontology.get` stays gated) and the set/drop
/// refusal still keys off the file's presence, so the facade cannot
/// swap a document in beside it. The next open with a source flips
/// the document half on; the mapping half never notices.
#[test]
fn without_a_preview_source_the_mapping_stands_alone() {
    let dir = tempfile::tempdir().unwrap();
    committed_vault(dir.path(), "ontology.yaml");

    let db = common::env_seam::open(dir.path().to_str().unwrap(), plain_opts());
    // No document state: the store holds nothing its dialect cannot name.
    assert_eq!(db.ontology_document().unwrap(), None);
    // The mapping half applied: the file's index installs and the
    // graph type is current — the schema travels regardless.
    let mut conn = db.connect().unwrap();
    assert_eq!(
        scalar_one(
            &mut conn,
            "SHOW INDEXES YIELD name WHERE name = 'title_range' RETURN count(*)"
        ),
        Value::Int(1)
    );
    // The procedure surface stays gated with the authored error.
    let gated = err_text(conn.query("CALL db.ontology.get() YIELD ontology RETURN ontology"));
    assert!(
        gated.contains("preview feature 'ontology' is not enabled"),
        "the surface stays gated, got {gated}"
    );
    // The facade's set refuses beside the file — the source gate keys
    // off the file's presence, opt-in or not.
    let valid = concat!(
        "{\"schema\":\"https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json\",",
        "\"id\":\"other\",\"version\":\"1\"}"
    );
    let refused = db
        .commit_ontology_set(valid.to_string())
        .expect_err("the file is the schema's source, opt-in or not")
        .to_string();
    assert!(
        refused.contains("committed ontology file"),
        "the refusal names the source, got {refused}"
    );

    // The flip: the next open with a preview source installs the
    // document half — the mapping half re-applies idempotently beside.
    drop(conn);
    drop(db);
    let db = open(dir.path());
    let document = db
        .ontology_document()
        .unwrap()
        .expect("the file's document");
    assert!(document.contains("vault-schema"), "{document}");
}

/// ADR-0719's re-cut survives a checkpoint: an opted-in open publishes
/// the committed document into the vault's sidecar, and a later open with
/// no preview source still installs no document state — the committed
/// file is the document's one source, so its decided state (off) wins
/// over the checkpointed copy, and the WAL keeps the no-document magic.
#[test]
fn a_checkpointed_document_does_not_outlive_the_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    committed_vault(dir.path(), "ontology.yaml");
    let db = open(dir.path());
    assert!(db.ontology_document().unwrap().is_some());
    // A write makes the exit checkpoint publish the sidecar, document
    // included.
    db.connect()
        .unwrap()
        .execute("CREATE (:Person {title: 'Grace'})")
        .unwrap();
    db.checkpoint().unwrap();
    drop(db);

    let db = common::env_seam::open(dir.path().to_str().unwrap(), plain_opts());
    assert_eq!(
        db.ontology_document().unwrap(),
        None,
        "no preview source, no document state"
    );
}
