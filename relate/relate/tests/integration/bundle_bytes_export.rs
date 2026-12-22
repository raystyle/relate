//! `Database::export_bundle` (ADR-0935): the store's committed state as
//! `.rl` container bytes — every bytes consumer reads the same rows, the
//! committed schema rides the image, and the cut's consistency contract
//! holds for a post-checkpoint commit and an open transaction.

use std::fs;
use std::path::Path;

use crate::common;
use relate::test_opts::{count, read_only, writable};
use relate::{CloneOptions, Database, OpenOptions, SnapshotCodecKind};
use relate_test_support::uri;

const NODE_ROWS: &str = "MATCH (n) RETURN n.name AS name ORDER BY name";
const EDGE_ROWS: &str = "MATCH (a)-[r:KNOWS]->(b) RETURN a.name AS a, b.name AS b ORDER BY a";
const SHOW_INDEXES: &str = "SHOW INDEXES YIELD name, type, labelsOrTypes, properties \
                            RETURN name, type, labelsOrTypes, properties";
const SHOW_CONSTRAINTS: &str = "SHOW CONSTRAINTS YIELD name, type, labelsOrTypes, properties \
                                RETURN name, type, labelsOrTypes, properties";

#[test]
fn bundle_bytes_export_roundtrips_through_every_bytes_consumer() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open_with(uri(&dir.path().join("source")), writable()).unwrap();
    db.connect()
        .unwrap()
        .query("CREATE (:Seed {name: 'ada'})-[:KNOWS]->(:Other {name: 'grace'})")
        .unwrap();
    let mut conn = db.connect().unwrap();
    let nodes = common::rows::rows(&mut conn, NODE_ROWS);
    let edges = common::rows::rows(&mut conn, EDGE_ROWS);
    drop(conn);

    let bytes = db.export_bundle().unwrap();

    let view = Database::open_bundle_bytes(&bytes, OpenOptions::default()).unwrap();
    let mut view_conn = view.connect().unwrap();
    assert_eq!(
        (
            common::rows::rows(&mut view_conn, NODE_ROWS),
            common::rows::rows(&mut view_conn, EDGE_ROWS)
        ),
        (nodes.clone(), edges.clone()),
        "the ephemeral bytes view reads the export"
    );
    drop(view_conn);

    let clone_dir = dir.path().join("clone");
    Database::clone_from_bytes(&bytes, uri(&clone_dir), CloneOptions::default()).unwrap();
    let clone = Database::open_with(uri(&clone_dir), read_only()).unwrap();
    let mut clone_conn = clone.connect().unwrap();
    assert_eq!(
        (
            common::rows::rows(&mut clone_conn, NODE_ROWS),
            common::rows::rows(&mut clone_conn, EDGE_ROWS)
        ),
        (nodes.clone(), edges.clone()),
        "the clone-from-bytes reads the export"
    );
    drop(clone_conn);

    let file = dir.path().join("export.rl");
    fs::write(&file, &bytes).unwrap();
    let path_open = Database::open_with(uri(&file), read_only()).unwrap();
    let mut path_conn = path_open.connect().unwrap();
    assert_eq!(
        (
            common::rows::rows(&mut path_conn, NODE_ROWS),
            common::rows::rows(&mut path_conn, EDGE_ROWS)
        ),
        (nodes, edges),
        "a written .rl file reads the export"
    );
}

#[test]
fn bundle_bytes_export_carries_constraints_and_indexes() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open_with(uri(&dir.path().join("source")), writable()).unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE CONSTRAINT person_email_unique FOR (p:Person) REQUIRE p.email IS UNIQUE")
        .unwrap();
    conn.query("CREATE INDEX person_name FOR (p:Person) ON (p.name)")
        .unwrap();
    conn.query("CREATE (:Person {name: 'ada', email: 'ada@example.com'})")
        .unwrap();
    drop(conn);
    let mut catalog = db.connect().unwrap();
    let indexes = common::rows::rows(&mut catalog, SHOW_INDEXES);
    let constraints = common::rows::rows(&mut catalog, SHOW_CONSTRAINTS);
    assert!(!indexes.is_empty() && !constraints.is_empty());
    drop(catalog);

    let bytes = db.export_bundle().unwrap();

    let view = Database::open_bundle_bytes(&bytes, OpenOptions::default()).unwrap();
    let mut view_catalog = view.connect().unwrap();
    assert_eq!(
        common::rows::rows(&mut view_catalog, SHOW_INDEXES),
        indexes,
        "every index row is in the export"
    );
    assert_eq!(
        common::rows::rows(&mut view_catalog, SHOW_CONSTRAINTS),
        constraints,
        "every constraint row is in the export"
    );
}

#[test]
fn bundle_bytes_export_includes_a_commit_after_the_last_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open_with(uri(&dir.path().join("source")), writable()).unwrap();
    db.connect().unwrap().query("CREATE (:Checked)").unwrap();
    db.checkpoint().unwrap();
    // Committed to the WAL only: the cut must read the live graph, not the
    // last on-disk snapshot.
    db.connect().unwrap().query("CREATE (:Tail)").unwrap();

    let bytes = db.export_bundle().unwrap();

    let view = Database::open_bundle_bytes(&bytes, OpenOptions::default()).unwrap();
    assert_eq!(count(&view, "Checked"), 1, "the checkpointed row");
    assert_eq!(
        count(&view, "Tail"),
        1,
        "the commit after the last checkpoint is in the export"
    );
}

#[test]
fn bundle_bytes_export_excludes_an_open_transaction() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open_with(uri(&dir.path().join("source")), writable()).unwrap();
    db.connect().unwrap().query("CREATE (:Committed)").unwrap();
    let mut conn = db.connect().unwrap();
    conn.begin().unwrap();
    conn.query("CREATE (:Pending)").unwrap();

    // ADR-0935: the open transaction is excluded and the export does not
    // refuse — its writes stay staged.
    let bytes = db.export_bundle().unwrap();
    conn.rollback().unwrap();

    let view = Database::open_bundle_bytes(&bytes, OpenOptions::default()).unwrap();
    assert_eq!(count(&view, "Committed"), 1, "the last committed state");
    assert_eq!(
        count(&view, "Pending"),
        0,
        "the open transaction's writes are excluded"
    );
}

/// ADR-0935: the export is the container `clone` writes, so it keeps the
/// source's codec — a JSON store exports a JSON image (and a native
/// Parquet-default build no longer transcodes it); a markdown vault's
/// committed `relate.yaml` names its codec (ADR-0896), so the export must
/// publish the markdown checkpoint the config declares — a Parquet
/// checkpoint under that config makes the clone's own open refuse with the
/// `mixed snapshot codecs` storage error. Every bytes consumer — the
/// written `.rl` image, the ephemeral bytes view, the clone-from-bytes —
/// opens the export in `codec`.
fn assert_export_preserves_the_codec(
    dir: &Path,
    source: &Path,
    node_label: &str,
    codec: SnapshotCodecKind,
) {
    assert_eq!(
        common::store::store_codec(source),
        codec,
        "the source records its codec"
    );
    let db = Database::open_with(uri(source), common::store::opts(codec)).unwrap();
    let bytes = db.export_bundle().unwrap();
    drop(db);

    let image = dir.join("export.rl");
    fs::write(&image, &bytes).unwrap();
    assert_eq!(
        common::store::store_codec(&image),
        codec,
        "the export keeps the source's codec"
    );
    let view = Database::open_bundle_bytes(&bytes, OpenOptions::default()).unwrap();
    assert_eq!(count(&view, node_label), 1, "the image reopens");
    let clone_dir = dir.join("clone");
    Database::clone_from_bytes(&bytes, uri(&clone_dir), CloneOptions::default()).unwrap();
    let clone = Database::open(uri(&clone_dir)).unwrap();
    assert_eq!(
        count(&clone, node_label),
        1,
        "the clone of the export opens"
    );
    drop(clone);
    assert_eq!(
        common::store::store_codec(&clone_dir),
        codec,
        "the clone keeps the codec"
    );
}

/// ADR-0935: the export is the container `clone` writes, so it keeps the
/// source's codec — a JSON store exports a JSON image (and a native
/// Parquet-default build no longer transcodes it).
#[test]
fn bundle_bytes_export_keeps_a_json_sources_codec() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let db =
        Database::open_with(uri(&source), common::store::opts(SnapshotCodecKind::Json)).unwrap();
    db.connect()
        .unwrap()
        .query("CREATE (:Seed {name: 'ada'})")
        .unwrap();
    db.checkpoint().unwrap();
    drop(db);

    assert_export_preserves_the_codec(dir.path(), &source, "Seed", SnapshotCodecKind::Json);
}

/// ADR-0935: a markdown vault's committed `relate.yaml` names its codec
/// (ADR-0896), so the export must publish the markdown checkpoint the
/// config declares — a Parquet checkpoint under that config makes the
/// clone's own open refuse with the `mixed snapshot codecs` storage error.
#[test]
fn bundle_bytes_export_of_a_markdown_vault_keeps_its_codec() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("vault");
    fs::create_dir_all(&source).unwrap();
    common::store::write_store_config(&source, "version: 1\nfolder:\n  codec: markdown\n");
    let db = Database::open_with(uri(&source), writable()).unwrap();
    db.connect()
        .unwrap()
        .query("CREATE (:Note {name: 'ada'})")
        .unwrap();
    db.checkpoint().unwrap();
    drop(db);

    assert_export_preserves_the_codec(dir.path(), &source, "Note", SnapshotCodecKind::Markdown);
}
