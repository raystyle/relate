//! A writable open that commits nothing leaves a store written by an older
//! release byte-identical (ADR-0854): the committed `v1.5.0-checkpoint-only`
//! fixtures are what that release left behind — manifest `format_version`
//! 5, an `MDBWAL01` segment with no commits — in a Native directory and a
//! single-file bundle. The first commit moves the WAL off the older magic;
//! the checkpoint that publishes writes the current format.
//!
//! Every fixture's snapshot is Parquet, so the file compiles only with the
//! codec.

#![cfg(feature = "parquet")]

use std::fs;
use std::path::Path;

use relate::test_opts::{count, following, writable};
use relate::{Database, SnapshotCodecKind};
use relate_storage::MAGIC;
use relate_test_support::fs_snapshot::snapshot_tree;
use relate_test_support::{copy_dir_all, golden_store, uri};

use crate::common;
use common::store::{manifest_format_version, segment_magics};

/// The committed store the 1.5.0 release left behind (`name` below the
/// set).
fn fixture(name: &str) -> std::path::PathBuf {
    golden_store("v1.5.0-checkpoint-only", name)
}

/// The magics heading the directory store's WAL segments, by segment name.
fn wal_magics(root: &Path) -> Vec<(String, [u8; 8])> {
    segment_magics(root, SnapshotCodecKind::Parquet)
}

#[test]
fn a_directory_store_from_the_older_release_survives_an_open_that_commits_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("directory");
    copy_dir_all(&fixture("directory"), &store);
    assert_eq!(
        manifest_format_version(&store),
        5,
        "the fixture is a v5 store"
    );
    let before = snapshot_tree(&store);

    let db = Database::open_with(uri(&store), writable()).unwrap();
    assert_eq!(count(&db, "Item"), 2);
    drop(db);
    assert_eq!(
        snapshot_tree(&store),
        before,
        "a writable open that commits nothing wrote to the store"
    );

    // The first commit lands under a magic the older release refuses and
    // leaves its own segment untouched.
    let db = Database::open_with(uri(&store), writable()).unwrap();
    db.connect()
        .unwrap()
        .execute("CREATE (:Item {i: 3})")
        .unwrap();
    let magics = wal_magics(&store);
    assert!(
        magics.iter().any(|(_, magic)| magic == MAGIC),
        "the commit moved the WAL off the older magic: {magics:?}"
    );
    db.checkpoint().unwrap();
    drop(db);
    assert_eq!(
        manifest_format_version(&store),
        9,
        "the publishing checkpoint upgrades"
    );

    let db = Database::open_with(uri(&store), writable()).unwrap();
    assert_eq!(count(&db, "Item"), 3);
}

#[test]
fn a_bundle_from_the_older_release_survives_an_open_that_commits_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("store.rl");
    fs::copy(fixture("store.rl"), &store).unwrap();
    let before = fs::read(&store).unwrap();

    let db = Database::open_with(uri(&store), writable()).unwrap();
    assert_eq!(count(&db, "Item"), 2);
    drop(db);
    assert_eq!(
        fs::read(&store).unwrap(),
        before,
        "a writable open that commits nothing wrote to the bundle"
    );

    let db = Database::open_with(uri(&store), writable()).unwrap();
    db.connect()
        .unwrap()
        .execute("CREATE (:Item {i: 3})")
        .unwrap();
    db.checkpoint().unwrap();
    drop(db);
    assert_ne!(fs::read(&store).unwrap(), before, "a commit publishes");

    let db = Database::open_with(uri(&store), writable()).unwrap();
    assert_eq!(count(&db, "Item"), 3);
}

/// A follower promoted to the writer never appends under the older magic
/// either (ADR-0854 §2): the rule lives in the append handle, not at one
/// open site, so `promote` inherits it. The fixture's `MDBWAL01` segment
/// keeps its bytes and the first commit lands in a fresh `MDBWAL03` one.
#[test]
fn a_promoted_follower_keeps_its_first_commit_out_of_the_older_segment() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("directory");
    copy_dir_all(&fixture("directory"), &store);
    let before = snapshot_tree(&store);

    let db = Database::open_with(uri(&store), following()).unwrap();
    db.promote().unwrap();
    db.connect()
        .unwrap()
        .execute("CREATE (:Item {i: 3})")
        .unwrap();
    let magics = wal_magics(&store);
    assert!(
        magics.iter().any(|(_, magic)| magic == MAGIC),
        "the promoted writer's first commit moved off the older magic: {magics:?}"
    );
    let after = snapshot_tree(&store);
    for (name, bytes) in before
        .iter()
        .filter(|(name, _)| name.starts_with("wal/") && name.ends_with(".log"))
    {
        assert_eq!(
            after.get(name),
            Some(bytes),
            "the older release's segment {name} changed"
        );
    }
    drop(db);
}
