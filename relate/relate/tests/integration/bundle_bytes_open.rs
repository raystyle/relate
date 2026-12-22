//! The ephemeral bytes open (ADR-0835): the read-only view over a `.rl`
//! bundle's bytes — queries, WAL-tail replay, the carried config, the
//! refusals — and the #1382 parity pin against a read-only path open.

use std::fs;

use relate::test_opts::{count, read_only, writable};
use relate::{CloneOptions, Database, Error, OpenMode, OpenOptions};
use relate_test_support::uri;

use crate::common;
use common::bundle_bytes::{bundle_bytes_with_wal_tail, checkpointed_bundle_bytes};
use common::store::{preview_rows, write_store_config};

/// The read-only refusal every mutating engine operation raises on the
/// bytes form — the same message a `OpenMode::ReadOnly` handle raises.
fn assert_read_only_refusal<T>(result: Result<T, relate::Error>) {
    assert!(
        matches!(&result, Err(Error::Semantic(msg))
            if msg.contains("WriteOnReadOnlyAccessDatabase")),
        "expected the read-only refusal, got: {:?}",
        result.err()
    );
}

#[test]
fn bundle_bytes_open_ephemeral_queries_and_refuses_writes() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());

    let db = Database::open_bundle_bytes(&bytes, OpenOptions::default()).unwrap();
    assert!(
        db.is_read_only(),
        "the bytes open is read-only by construction"
    );
    assert_eq!(count(&db, "Seed"), 1, "the snapshot's rows are queryable");
    assert_read_only_refusal(db.connect().unwrap().execute("CREATE (:Nope)"));
    assert_read_only_refusal(db.checkpoint());
}

#[test]
fn bundle_bytes_open_replays_the_in_bundle_wal() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = bundle_bytes_with_wal_tail(dir.path());

    let db = Database::open_bundle_bytes(&bytes, OpenOptions::default()).unwrap();
    assert_eq!(count(&db, "Seed"), 1, "the checkpointed cut loads");
    assert_eq!(count(&db, "Tail"), 1, "the un-checkpointed commit replays");
}

#[test]
fn bundle_bytes_open_ignores_a_requested_writable_mode() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());

    // `opts.mode` is not consulted: even an explicit `Writable` (the
    // default) opens the read-only ephemeral view.
    let db = Database::open_bundle_bytes(
        &bytes,
        OpenOptions {
            mode: OpenMode::Writable,
            ..OpenOptions::default()
        },
    )
    .unwrap();
    assert!(db.is_read_only());
    assert_read_only_refusal(db.connect().unwrap().execute("CREATE (:Nope)"));
}

#[test]
fn bundle_bytes_open_resolves_the_carried_config_in_band() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let writer = Database::open_with(uri(&src), writable()).unwrap();
    writer.connect().unwrap().execute("CREATE ()").unwrap();
    drop(writer);
    write_store_config(&src, "version: 1\npreview:\n  - ontology\n");
    let bundle = dir.path().join("backup.rl");
    Database::clone(uri(&src), uri(&bundle), CloneOptions::default()).unwrap();
    let bytes = fs::read(&bundle).unwrap();

    let db = Database::open_bundle_bytes(&bytes, OpenOptions::default()).unwrap();
    assert_eq!(
        preview_rows(&db),
        ["relate.preview.ontology"],
        "the carried client contract resolves from the bytes alone"
    );
}

#[test]
fn bundle_bytes_open_refuses_malformed_bytes() {
    let err = Database::open_bundle_bytes(b"not a bundle", OpenOptions::default())
        .err()
        .unwrap();
    assert!(
        matches!(&err, Error::Storage(msg) if msg.contains("not a Relate .rl bundle")),
        "{err}"
    );
    let err = Database::open_bundle_bytes(b"", OpenOptions::default())
        .err()
        .unwrap();
    assert!(
        matches!(&err, Error::Storage(msg)
            if msg.contains("read-only open requires an existing database")),
        "{err}"
    );
    let dir = tempfile::tempdir().unwrap();
    let truncated = &checkpointed_bundle_bytes(dir.path())[..500];
    let err = Database::open_bundle_bytes(truncated, OpenOptions::default())
        .err()
        .unwrap();
    assert!(
        matches!(&err, Error::Storage(msg) if msg.contains("truncated .rl superblock")),
        "{err}"
    );
}

#[test]
fn bundle_bytes_open_refuses_a_wal_dir() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());
    let err = Database::open_bundle_bytes(
        &bytes,
        OpenOptions {
            wal_dir: Some(dir.path().join("wal")),
            ..OpenOptions::default()
        },
    )
    .err()
    .unwrap();
    assert!(
        matches!(&err, Error::Storage(msg)
            if msg.contains("wal_dir is not supported for .rl single-file databases")),
        "{err}"
    );
}

/// The #1382 parity pin: the committed fixture bundles the wasm surface
/// opens — the very bytes under `testdata/bundles/` —
/// answer the same rows on the ephemeral bytes open and on a read-only
/// `.rl` path open, the un-checkpointed tail included.
#[test]
fn bundle_bytes_fixture_results_match_a_read_only_path_open() {
    let dir = tempfile::tempdir().unwrap();
    let fixtures = [
        (
            "tracked.rl",
            include_bytes!("../../../../testdata/bundles/tracked.rl") as &[u8],
            (1, 0),
        ),
        (
            "tracked-tail.rl",
            include_bytes!("../../../../testdata/bundles/tracked-tail.rl") as &[u8],
            (1, 1),
        ),
    ];
    for (name, bytes, shape) in fixtures {
        let ephemeral = Database::open_bundle_bytes(bytes, OpenOptions::default()).unwrap();
        let path = dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        let path_open = Database::open_with(uri(&path), read_only()).unwrap();
        let counts = |db: &Database| (count(db, "Tracked"), count(db, "Tail"));
        assert_eq!(
            counts(&ephemeral),
            counts(&path_open),
            "{name}: the bytes open matches the read-only path open"
        );
        assert_eq!(counts(&ephemeral), shape, "{name}: the fixture's shape");
    }
}
