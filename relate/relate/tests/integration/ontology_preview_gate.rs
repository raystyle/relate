//! The fail-closed `RELATE_PREVIEW` gate on the ontology feature's whole
//! dialect surface (ADR-0378, ADR-0741): with the opt-in absent,
//! every `db.ontology.*` call — `get` included — fails with ADR-0371's
//! authored preview error before arity/`YIELD` validation and before the
//! namespace gates, `SHOW PROCEDURES` omits the four rows in every
//! composed form, the `dbms.listCapabilities` listing carries no
//! `ontology.*` row (a content row, not a call gate — the procedure
//! itself stays callable). The `system_ontologies` namespace is hidden
//! here exactly as with the opt-in set (ADR-0830: the opt-in no longer
//! touches namespace visibility). Stored state is unaffected: a store
//! holding a document opens, checkpoints and reloads with the gate off.
//!
//! The enabled side (the calls succeed, the four rows are listed, the
//! capability listing carries the ontology row, and the namespace stays
//! hidden) lives in the ontology test crates, which opt in through
//! `common::ontology::preview_ontology`. This crate must never opt in — it exists
//! to pin the closed gate.

use crate::common;

use relate::test_opts::assert_preview_unset;
use relate::{Database, OpenOptions, PreviewFeatures, Value};

use common::namespace::assert_system_ontologies_hidden;
use common::ontology::{set_doc, ONTOLOGY_DOC};
use common::rows::err_text;

/// ADR-0371's authored disabled-feature text for the `ontology` row.
const DISABLED: &str = "semantic error: SemanticError: preview feature 'ontology' is not enabled: \
     set RELATE_PREVIEW=ontology";

/// A fresh in-memory store and connection, opened only after the shared
/// closed-gate precondition holds: a dev shell exporting `RELATE_PREVIEW`
/// must fail loudly instead of silently testing the enabled path.
fn open_closed() -> (Database, relate::Connection) {
    assert_preview_unset();
    let db = Database::open(":memory:").unwrap();
    let conn = db.connect().unwrap();
    (db, conn)
}

/// Assert every statement in `statements` is refused with exactly the
/// authored preview text; the statement text rides in the failure message
/// so a regression names the offending form.
fn assert_all_disabled(conn: &mut relate::Connection, statements: &[&str]) {
    for &cypher in statements {
        assert_eq!(err_text(conn.query(cypher)), DISABLED, "{cypher}");
    }
}

/// Every standalone call fails closed with exactly the authored text —
/// including the parameterized `set` form with a valid document, so the
/// refusal is the preview gate, not validation.
#[test]
fn every_standalone_procedure_fails_closed() {
    let (_db, mut conn) = open_closed();
    let err = err_text(set_doc(&mut conn, ONTOLOGY_DOC));
    assert_eq!(err, DISABLED, "CALL db.ontology.set($ontology)");
    assert_all_disabled(
        &mut conn,
        &[
            "CALL db.ontology.get()",
            "CALL db.ontology.drop()",
            "CALL db.ontology.apply()",
        ],
    );
}

/// The gate runs before anything is written: a refused `set` leaves the
/// store without a document (ADR-0378's placement above all later gates).
#[test]
fn failed_set_leaves_the_store_without_a_document() {
    let (db, mut conn) = open_closed();
    let err = err_text(set_doc(&mut conn, ONTOLOGY_DOC));
    assert_eq!(err, DISABLED, "CALL db.ontology.set($ontology)");
    assert_eq!(db.ontology_document(), Ok(None));
}

/// The preview error precedes arity validation, `YIELD` validation, the
/// `CALL { … }` body, and the EXPLAIN/PROFILE wrappers.
#[test]
fn preview_error_precedes_arity_yield_and_wrappers() {
    let (_db, mut conn) = open_closed();
    assert_all_disabled(
        &mut conn,
        &[
            "CALL db.ontology.set()",
            "CALL db.ontology.get() YIELD ontology RETURN ontology",
            "CALL { CALL db.ontology.get() YIELD ontology RETURN ontology } RETURN ontology",
            "EXPLAIN CALL db.ontology.get()",
            "PROFILE CALL db.ontology.drop()",
        ],
    );
}

/// The same full descent `validate_calls` uses: a `CALL { … }` body, an
/// expression subquery (ADR-0378's `EXISTS` position), a `WHEN`/`ELSE`
/// branch and a `NEXT` stage. (A `FOREACH` body admits only updating
/// clauses, so a procedure call cannot appear there — 42I01.)
#[test]
fn nested_calls_are_gated() {
    let (_db, mut conn) = open_closed();
    assert_all_disabled(
        &mut conn,
        &[
            "CALL { CALL db.ontology.get() YIELD ontology RETURN ontology } RETURN 1 AS x",
            "RETURN EXISTS { CALL db.ontology.get() } AS x",
            "WHEN true THEN { CALL db.ontology.apply() }",
            "CREATE (:L) RETURN 1 AS x NEXT CALL db.ontology.set('x')",
        ],
    );
}

/// The preview error precedes the namespace gates (`USE`-routed and via the
/// session namespace) and ADR-0121 §3's implicit-transaction-only rule for
/// `apply`/`set`/`drop`.
#[test]
fn preview_error_precedes_namespace_and_transaction_gates() {
    let (db, mut conn) = open_closed();
    // On `system` the preview error precedes ADR-0227 §1's
    // target-namespace text.
    assert_all_disabled(&mut conn, &["USE system CALL db.ontology.get()"]);
    let mut system = db.connect_namespace("system").unwrap();
    assert_eq!(err_text(system.query("CALL db.ontology.drop()")), DISABLED);
    // A hidden target is an unknown name, resolved at planning before any
    // gate — the same answer a name that never existed gets (ADR-0830),
    // never the preview error.
    for name in ["movies", "system_ontologies"] {
        let err = err_text(conn.query(&format!("USE {name} CALL db.ontology.get()")));
        assert!(err.ends_with(&format!("Graph not found: {name}")), "{err}");
    }
    // In an open explicit transaction the preview gate still wins over the
    // implicit-transaction-only rule.
    conn.begin().unwrap();
    assert_eq!(err_text(conn.query("CALL db.ontology.apply()")), DISABLED);
    conn.rollback().unwrap();
}

/// Discovery agrees with callability: no `db.ontology.*` row is listed in
/// any composed form, while the rest of the catalog is untouched.
#[test]
fn show_procedures_omits_the_ontology_family() {
    let (_db, mut conn) = open_closed();
    // Plain, WHERE and UNION-composed discovery all agree with
    // callability: no `db.ontology.*` row is visible.
    for cypher in [
        "SHOW PROCEDURES YIELD name WHERE name STARTS WITH 'db.ontology.' RETURN name",
        "SHOW PROCEDURES YIELD name WHERE name STARTS WITH 'db.ontology.' RETURN name \
         UNION SHOW PROCEDURES YIELD name WHERE name STARTS WITH 'db.ontology.' RETURN name",
    ] {
        let result = conn.query(cypher).unwrap();
        assert!(result.rows.is_empty(), "{cypher}: {:?}", result.rows);
    }
    // The aggregate form still answers, with the empty set's count.
    let result = conn
        .query(
            "SHOW PROCEDURES YIELD name WHERE name STARTS WITH 'db.ontology.' RETURN count(*) AS c",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(0)]]);
    // An `EXISTS` subquery sees the same filtered catalog.
    let result = conn
        .query(
            "RETURN EXISTS { SHOW PROCEDURES YIELD name \
             WHERE name STARTS WITH 'db.ontology.' } AS e",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Bool(false)]]);
    // Hiding the gated family leaves every other row listed.
    let result = conn
        .query("SHOW PROCEDURES YIELD name WHERE name = 'db.labels' RETURN count(*) AS c")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(1)]]);
}

/// ADR-0741: the capability listing agrees with the gate — with the
/// opt-in absent, `dbms.listCapabilities` stays callable and answers
/// ADR-0561's four always-on rows with no `ontology.*` name in any
/// composed form. The ontology row is a content row, not a call gate:
/// nothing fails while the gate is closed, the row is simply absent.
#[test]
fn list_capabilities_omits_the_ontology_row() {
    let (_db, mut conn) = open_closed();
    for cypher in [
        "CALL dbms.listCapabilities() YIELD name WHERE name STARTS WITH 'ontology.' RETURN name",
        "CALL dbms.listCapabilities() YIELD name WHERE name = 'ontology.supported_version' \
         RETURN name",
    ] {
        let result = conn.query(cypher).unwrap();
        assert!(result.rows.is_empty(), "{cypher}: {:?}", result.rows);
    }
    // An expression subquery sees the same row set.
    let result = conn
        .query(
            "RETURN EXISTS { CALL dbms.listCapabilities() YIELD name \
             WHERE name = 'ontology.supported_version' RETURN name } AS e",
        )
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Bool(false)]]);
    // The always-on rows are untouched: the four names ADR-0561 pins.
    let result = conn
        .query("CALL dbms.listCapabilities() YIELD name RETURN name")
        .unwrap();
    let mut names = common::rows::first_column_strings(&result);
    names.sort();
    assert_eq!(
        names,
        [
            "cypher.version",
            "fulltext.index",
            "pattern.engine",
            "vector.index"
        ]
    );
}

/// ADR-0830: `system_ontologies` is hidden with the opt-in absent — the
/// same contract the opted-in crates pin with it set (see
/// [`assert_system_ontologies_hidden`]).
#[test]
fn system_ontologies_is_hidden_with_the_gate_closed() {
    let (db, _conn) = open_closed();
    assert_system_ontologies_hidden(&db);
}

/// The typed opt-in (`OpenOptions.preview`, ADR-0719) — the process
/// environment stays untouched, so this closed-gate binary may run it —
/// leaves the namespace hidden too (ADR-0830).
#[test]
fn system_ontologies_is_hidden_under_the_typed_opt_in() {
    let opts = OpenOptions {
        preview: PreviewFeatures::parse_named("OpenOptions.preview", "ontology").features(),
        ..OpenOptions::default()
    };
    let db = Database::open_with(":memory:", opts).unwrap();
    assert_system_ontologies_hidden(&db);
}

/// Persistence is unaffected (ADR-0378): the hidden facade writes and
/// publishes a document, and a store that holds one opens, checkpoints and
/// reloads with the gate off — the bytes survive unchanged.
#[test]
fn stored_documents_survive_reopen_with_the_gate_closed() {
    assert_preview_unset();
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().to_str().unwrap();
    let db = Database::open(uri).unwrap();
    db.commit_ontology_set(ONTOLOGY_DOC.to_string()).unwrap();
    db.checkpoint().unwrap();
    drop(db);

    let db = Database::open(uri).expect("a store holding an ontology opens with the gate off");
    assert_eq!(
        db.ontology_document().unwrap().as_deref(),
        Some(ONTOLOGY_DOC)
    );
    drop(db);

    let db = Database::open(uri).expect("the second reopen still opens with the gate off");
    assert_eq!(
        db.ontology_document().unwrap().as_deref(),
        Some(ONTOLOGY_DOC),
        "the document survives the second reopen byte-for-byte"
    );
}
