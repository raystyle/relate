//! ADR-0120 store integration roundtrips (LABS-102): the facade keeps the
//! ontology document as store state and commits `OntologySet`/
//! `OntologyDrop` through the WAL pipeline (ADR-0229 §3: the document is
//! the sole stored source of truth — no graph is derived from it), and
//! publishes the document at checkpoint — on Native directories, a
//! shared `MemoryVfs`, and `.rl` bundles, with both snapshot codecs.

use crate::common;

use std::sync::Arc;

use relate::{Database, Value};
use relate_storage::{MemoryVfs, SnapshotCodecKind, Vfs};

use common::checkpoint::{assert_checkpoint_format, ExpectedOntology};
use common::namespace::assert_system_ontologies_hidden;
use common::ontology::{assert_graph_type_is_empty, get_doc, set_doc, SHOW_SPEC};
use common::rows::err_text;
use common::store::{magics, opts, plant_ontology_record, seed_store};

/// A small main-shape document (the gate URI, one node entry with two
/// properties, one relationship entry).
const DOC: &str = concat!(
    "{\"schema\":\"https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json\",",
    "\"id\":\"twin\",\"version\":\"1\",\"name\":\"Twin\",",
    "\"nodes\":{\"Person\":{\"label\":\"Person\",\"properties\":{",
    "\"id\":{\"type\":\"STRING\",\"key\":true},",
    "\"tags\":{\"type\":\"LIST<STRING>\"}}}},",
    "\"relationships\":{\"KNOWS\":{\"type\":\"KNOWS\",",
    "\"from\":{\"node\":\"Person\"},",
    "\"to\":{\"node\":\"Person\",\"max_count\":5}}}}"
);

fn roundtrip_set_reopen(reopen: impl Fn() -> Database, db: Database) {
    assert_eq!(db.ontology_document().unwrap(), None);
    db.commit_ontology_set(DOC.to_string()).unwrap();
    assert_eq!(db.ontology_document().unwrap().as_deref(), Some(DOC));
    db.checkpoint().unwrap();
    drop(db);

    let db = reopen();
    assert_eq!(db.ontology_document().unwrap().as_deref(), Some(DOC));
}

fn roundtrip_drop_reopen(reopen: impl Fn() -> Database, db: Database) {
    db.commit_ontology_set(DOC.to_string()).unwrap();
    db.checkpoint().unwrap();
    db.commit_ontology_drop().unwrap();
    assert_eq!(db.ontology_document().unwrap(), None);
    db.checkpoint().unwrap();
    drop(db);

    let db = reopen();
    assert_eq!(db.ontology_document().unwrap(), None);
}

/// The roundtrip matrix every store backend runs — the one loop body,
/// over whichever codec set the backend can host: each codec with the set
/// and the drop scenario. `open` is the backend's only contribution — its
/// storage setup, returning the closure that reopens the store it created
/// (the closure owns the store location, so a temp dir or `MemoryVfs`
/// outlives the reopens).
fn roundtrip_each<R>(
    open: impl Fn(SnapshotCodecKind) -> R,
    codecs: impl Iterator<Item = SnapshotCodecKind>,
) where
    R: Fn() -> Database,
{
    for codec in codecs {
        let reopen = open(codec);
        roundtrip_set_reopen(&reopen, reopen());
        roundtrip_drop_reopen(&reopen, reopen());
    }
}

/// Every compiled codec this build has.
fn roundtrips_compiled_codecs<R>(open: impl Fn(SnapshotCodecKind) -> R)
where
    R: Fn() -> Database,
{
    roundtrip_each(open, SnapshotCodecKind::compiled().iter().copied());
}

#[test]
fn native_dir_roundtrips_compiled_codecs() {
    roundtrips_compiled_codecs(|codec| {
        let dir = tempfile::tempdir().unwrap();
        move || {
            common::env_seam::open(
                dir.path().to_str().unwrap(),
                common::ontology::with_ontology(opts(codec)),
            )
        }
    });
}

#[test]
fn memory_vfs_roundtrips_compiled_codecs() {
    roundtrips_compiled_codecs(|codec| {
        let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
        move || {
            common::env_seam::open_vfs(
                Arc::clone(&vfs),
                common::ontology::with_ontology(opts(codec)),
            )
        }
    });
}

#[test]
fn bundle_roundtrips_compiled_codecs() {
    roundtrips_compiled_codecs(|codec| {
        let dir = tempfile::tempdir().unwrap();
        let uri = dir.path().join("graph.rl");
        move || {
            // The closure owns the directory so it outlives every reopen.
            let _tempdir = &dir;
            common::env_seam::open(
                uri.to_str().unwrap(),
                common::ontology::with_ontology(opts(codec)),
            )
        }
    });
}

/// A set that no checkpoint covered yet is WAL-pending: the reopen folds
/// the replayed `OntologySet` into the store state (ADR-0120 §3). On a
/// shared `MemoryVfs` automatic checkpoints never dump, so the document
/// reaches the reopen only through the WAL — on a native store the set's
/// force-rotation leaves a closed segment, which schedules a background
/// checkpoint and makes the same scenario racy.
#[test]
fn set_without_checkpoint_survives_reopen_via_wal() {
    for &codec in SnapshotCodecKind::compiled() {
        let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
        {
            let db = common::env_seam::open_vfs(
                Arc::clone(&vfs),
                common::ontology::with_ontology(opts(codec)),
            );
            db.commit_ontology_set(DOC.to_string()).unwrap();
            // No checkpoint: the document lives only in the WAL.
            db.leak_without_checkpoint();
        }
        let db = common::env_seam::open_vfs(
            Arc::clone(&vfs),
            common::ontology::with_ontology(opts(codec)),
        );
        assert_eq!(db.ontology_document().unwrap().as_deref(), Some(DOC));
    }
}

/// Segment magic follows the ontology state (ADR-0120 §4/§8): the set
/// rotates to `MDBWAL04`; after the drop, a checkpoint and the WAL recycle
/// the store is back at manifest v7 / `value_encoding` 4 with `MDBWAL03`
/// segments only.
#[test]
fn drop_checkpoint_and_recycle_returns_the_store_to_the_plain_format() {
    for &codec in SnapshotCodecKind::compiled() {
        let dir = tempfile::tempdir().unwrap();
        let uri = dir.path().to_str().unwrap().to_string();

        let db = common::env_seam::open(&uri, common::ontology::with_ontology(opts(codec)));
        db.commit_ontology_set(DOC.to_string()).unwrap();
        // The set's force-rotation leaves a closed segment, which schedules
        // a background checkpoint; this explicit checkpoint drains it, so
        // everything below is deterministic. The store now publishes the
        // document and every remaining segment is MDBWAL04.
        db.checkpoint().unwrap();
        assert_checkpoint_format(dir.path(), codec, ExpectedOntology::Document(DOC));
        assert!(magics(dir.path(), codec).iter().all(|m| m == b"MDBWAL04"));

        db.commit_ontology_drop().unwrap();
        db.checkpoint().unwrap();
        assert_checkpoint_format(dir.path(), codec, ExpectedOntology::Absent);
        assert_eq!(magics(dir.path(), codec), vec![*b"MDBWAL03"]);

        drop(db);
        let db = common::env_seam::open(&uri, common::ontology::with_ontology(opts(codec)));
        assert_eq!(db.ontology_document().unwrap(), None);
    }
}

/// A clone publishes the source's ontology document into the destination
/// (ADR-0120 §7 through `publish_cut`).
#[test]
fn clone_carries_the_ontology_document() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source").to_str().unwrap().to_string();
    let dest = dir.path().join("dest").to_str().unwrap().to_string();
    {
        let db = common::env_seam::open(&source, common::ontology::options());
        db.commit_ontology_set(DOC.to_string()).unwrap();
        db.checkpoint().unwrap();
    }
    Database::clone(&source, &dest, Default::default()).unwrap();
    let db = common::env_seam::open(&dest, common::ontology::options());
    assert_eq!(db.ontology_document().unwrap().as_deref(), Some(DOC));
}

/// An invalid document is refused before any WAL write, and the store
/// state is untouched. ADR-0229 §3: validation is ADR-0227 §4–§7's parse,
/// structural validation and version gate; only the derived-graph build
/// check is gone with the derived graph.
#[test]
fn invalid_document_is_refused() {
    let db = common::env_seam::open(":memory:", common::ontology::options());
    let err = err_text(
        db.commit_ontology_set("{\"schema\":\"wrong\",\"id\":\"x\",\"version\":\"1\"}".to_string()),
    );
    assert!(err.contains("Unsupported ontology spec version"), "{err}");
    // A bare scalar is valid YAML but not a document: the library's
    // schema message.
    let err = err_text(db.commit_ontology_set("not a document".to_string()));
    assert!(err.contains("is not of type \"object\""), "{err}");
    assert_eq!(db.ontology_document().unwrap(), None);
}

/// ADR-0229 §3, ADR-0830: no graph is derived from the stored document —
/// the user graph stays empty and `system_ontologies` stays hidden — so
/// the document is reachable only through the `db.ontology.*` procedures.
#[test]
fn stored_document_derives_no_queryable_graph() {
    let db = common::env_seam::open(":memory:", common::ontology::options());
    db.commit_ontology_set(DOC.to_string()).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        common::rows::count(&mut conn, "MATCH (n) RETURN count(n) AS c"),
        0
    );
    assert_system_ontologies_hidden(&db);
    // The procedures on `neo4j` still reach it.
    assert_eq!(
        get_doc(
            &mut conn,
            "CALL db.ontology.get('json') YIELD ontology RETURN ontology"
        ),
        Value::String(DOC.into())
    );
}

/// A pre-bump document: the draft's old URI, an integer `version` and the
/// renamed `mustExist` flag — every one rejected by today's `set` gate and
/// shape (ADR-0364 §1/§2), but all of them valid syntax in the value model.
const PRE_BUMP_DOC: &str = concat!(
    "{\"schema\":\"https://neo4j.com/ontology-graph-spec/1.0.0/schema.json\",",
    "\"id\":\"legacy\",\"version\":1,",
    "\"nodes\":{\"Person\":{\"label\":\"Person\",\"properties\":{",
    "\"id\":{\"type\":\"STRING\",\"mustExist\":true}}}}}"
);

/// ADR-0364 §4 and ADR-0667: the gate and validation are set-time
/// policy, not a property of stored documents. A store written by a
/// pre-bump binary (seeded through a raw `OntologySet` WAL record rather
/// than the public `set`, which refuses it) opens with only the syntax
/// screen — and its readers fail their own gates: `get` at the codec's
/// version gate (the stored document no longer decodes), `apply` at the
/// same gate wrapped as an undecodable stored document, and `set` still
/// rejects the document.
#[test]
fn pre_bump_stored_document_opens_and_fails_its_readers() {
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().join("db");
    seed_store(&uri, SnapshotCodecKind::Json);

    // Plant the pre-bump document as the next WAL commit: the seeded
    // commits are lsn 1 (checkpointed) and lsn 2 (tailed), so the plant
    // writes lsn 3 — and an ontology op is only ever written to an
    // `MDBWAL04` segment (ADR-0120 §4), which the plant stamps.
    plant_ontology_record(&uri, PRE_BUMP_DOC);

    // The open path screens syntax only: the pre-bump document is expected
    // at rest and must not be refused.
    let db = common::env_seam::try_open(uri.to_str().unwrap(), common::ontology::options())
        .expect("a pre-bump stored document opens");
    assert_eq!(
        db.ontology_document().unwrap().as_deref(),
        Some(PRE_BUMP_DOC)
    );
    let mut conn = db.connect().unwrap();

    // `get` runs the codec's parse and version gate: the old URI fails
    // there, with the version envelope.
    let err = err_text(conn.query("CALL db.ontology.get() YIELD ontology RETURN ontology"));
    assert!(
        err.contains("The ontology document uses an unsupported graph-spec version."),
        "{err}"
    );
    assert!(
        err.contains("https://neo4j.com/ontology-graph-spec/1.0.0/schema.json"),
        "{err}"
    );

    // `apply` must interpret the document, so the same gate failure is
    // wrapped as an undecodable stored document — a procedure-call
    // failure, not an `internal error`.
    let err = err_text(conn.query("CALL db.ontology.apply()"));
    assert!(
        err.contains("The stored ontology is not a valid ontology document:"),
        "{err}"
    );
    assert!(
        err.contains("The ontology document uses an unsupported graph-spec version."),
        "{err}"
    );
    assert!(!err.contains("internal error"), "{err}");
    // The failed apply changed nothing.
    assert_graph_type_is_empty(&mut conn, "the failed apply changed nothing");

    // `set` still gates the same document: the hard cutover has no
    // migration and no alias, and the stored bytes are untouched.
    let err = err_text(set_doc(&mut conn, PRE_BUMP_DOC));
    assert!(
        err.contains("The ontology document uses an unsupported graph-spec version."),
        "{err}"
    );
    assert!(
        err.contains("https://neo4j.com/ontology-graph-spec/1.0.0/schema.json"),
        "{err}"
    );
    assert_eq!(
        db.ontology_document().unwrap().as_deref(),
        Some(PRE_BUMP_DOC)
    );
}

/// The read-range gate's store-level leg: a document naming the
/// canonical URI of an older released version — seeded through a raw
/// `OntologySet` WAL record like the pre-bump one, but conforming to
/// the latest shapes — opens, renders in `get` as stored, and applies
/// like a latest-submission document: the version the URL names changes
/// nothing but the spelling.
#[test]
fn an_older_released_stored_document_renders_and_applies() {
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().join("db");
    seed_store(&uri, SnapshotCodecKind::Json);

    let older = common::ontology::older_released(DOC, common::ontology::RETIRED_MAIN_URI);
    plant_ontology_record(&uri, &older);

    let db = common::env_seam::try_open(uri.to_str().unwrap(), common::ontology::options())
        .expect("an older released document opens");
    assert_eq!(
        db.ontology_document().unwrap().as_deref(),
        Some(older.as_str())
    );
    let mut conn = db.connect().unwrap();

    // `get` renders the stored bytes: the older version's URI as stored.
    let rendered = get_doc(
        &mut conn,
        "CALL db.ontology.get('json') YIELD ontology RETURN ontology",
    );
    let rendered = rendered
        .as_string()
        .expect("get answers a string for a stored document");
    assert!(
        rendered.contains(common::ontology::RETIRED_MAIN_URI),
        "{rendered}"
    );

    // `apply` reads it through the same gate: the document applies.
    conn.query("CALL db.ontology.apply()").unwrap();
    assert!(
        common::rows::text(&mut conn, SHOW_SPEC).contains("Person"),
        "the applied graph type is current"
    );
}

/// The facade's direct set accepts the same released range: the
/// document is validated through the same gate and stored verbatim —
/// the facade keeps the submitted spelling; the procedure's canonical
/// form is what re-stamps.
#[test]
fn the_facade_accepts_an_older_released_version() {
    let db = common::env_seam::open(":memory:", common::ontology::options());
    let older = common::ontology::older_released(DOC, common::ontology::RETIRED_MAIN_URI);
    db.commit_ontology_set(older.clone()).unwrap();
    assert_eq!(
        db.ontology_document().unwrap().as_deref(),
        Some(older.as_str())
    );
}

/// ADR-0667: a stored document that parses but fails the core
/// validation fails `apply` with the stored-document envelope naming the
/// issue — while `get`, which runs no structural validation, still
/// renders it. (An integer `version` no longer serves here: the
/// library's decode coerces it, ADR-0744 §4 — the count conflict below
/// is the core validation's own refusal.)
#[test]
fn invalid_stored_document_fails_apply_but_renders_in_get() {
    let invalid = concat!(
        "{\"schema\":\"https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json\",",
        "\"id\":\"invalid\",\"version\":\"1\",",
        "\"nodes\":{\"Person\":{\"label\":\"Person\",\"properties\":",
        "{\"id\":{\"type\":\"STRING\",\"key\":true}}}},",
        "\"relationships\":{\"KNOWS\":{\"type\":\"KNOWS\",",
        "\"from\":{\"node\":\"Person\",\"count\":1,\"min_count\":1},",
        "\"to\":{\"node\":\"Person\"}}}}"
    );
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().join("db");
    seed_store(&uri, SnapshotCodecKind::Json);
    plant_ontology_record(&uri, invalid);

    let db = common::env_seam::try_open(uri.to_str().unwrap(), common::ontology::options())
        .expect("the syntax-screened store opens");
    let mut conn = db.connect().unwrap();

    // `get` runs only the parse and version gate: the document renders.
    let document = get_doc(
        &mut conn,
        "CALL db.ontology.get('json') YIELD ontology RETURN ontology",
    );
    assert_eq!(document, Value::String(invalid.into()));

    // `apply` validates the stored bytes and reports the issue.
    let err = err_text(conn.query("CALL db.ontology.apply()"));
    assert!(err.contains("The stored ontology is invalid:"), "{err}");
    assert!(
        err.contains(
            "relationship_count_conflict: Relationship 'KNOWS' from can't set both count and \
             min/max count (/relationships/KNOWS/from)"
        ),
        "{err}"
    );
    // The failed apply changed nothing.
    assert_graph_type_is_empty(&mut conn, "the failed apply changed nothing");
}
