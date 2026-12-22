//! The bytes clone's URI destination (ADR-0835, ADR-0282): the
//! durable-target grammar over a host path.

use std::fs;

use relate::test_opts::{count, read_only, writable};
use relate::{CloneOptions, Database, Error};
use relate_test_support::uri;

use crate::common;
use common::bundle_bytes::{bundle_bytes_with_wal_tail, checkpointed_bundle_bytes};

#[test]
fn bundle_bytes_clone_creates_a_writable_store() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = bundle_bytes_with_wal_tail(dir.path());

    let dest = dir.path().join("clone");
    Database::clone_from_bytes(&bytes, uri(&dest), CloneOptions::default()).unwrap();
    let clone = Database::open_with(uri(&dest), writable()).unwrap();
    assert_eq!(count(&clone, "Seed"), 1);
    assert_eq!(
        count(&clone, "Tail"),
        1,
        "the replayed tail is published too"
    );
    clone.connect().unwrap().execute("CREATE (:Grown)").unwrap();
    drop(clone);
    let reopened = Database::open_with(uri(&dest), read_only()).unwrap();
    assert_eq!(
        count(&reopened, "Grown"),
        1,
        "the clone is a writable store"
    );
}

#[test]
fn bundle_bytes_clone_keeps_the_source_codec_into_both_destinations() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());

    // The seeded source is JSON; the default-keep clone stays JSON in both
    // destination forms (ADR-0163's kept-codec default over a bytes source).
    let kept_dir = dir.path().join("kept");
    Database::clone_from_bytes(&bytes, uri(&kept_dir), CloneOptions::default()).unwrap();
    assert!(
        kept_dir.join("graph.json").exists(),
        "the directory keeps json"
    );
    let kept_bundle = dir.path().join("kept.rl");
    Database::clone_from_bytes(&bytes, uri(&kept_bundle), CloneOptions::default()).unwrap();
    let reopened = Database::open_with(uri(&kept_bundle), read_only()).unwrap();
    assert_eq!(count(&reopened, "Seed"), 1, "the .rl clone opens");
}

#[test]
fn bundle_bytes_clone_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());

    let existing = dir.path().join("existing");
    fs::write(&existing, b"taken").unwrap();
    let err =
        Database::clone_from_bytes(&bytes, uri(&existing), CloneOptions::default()).unwrap_err();
    assert!(
        matches!(&err, Error::DestinationExists { .. } if err.to_string().contains("destination already exists")),
        "{err}"
    );
    assert_eq!(
        fs::read(&existing).unwrap(),
        b"taken",
        "refused, not adopted"
    );

    let err = Database::clone_from_bytes(&bytes, ":memory:", CloneOptions::default()).unwrap_err();
    assert!(
        matches!(&err, Error::Storage(msg) if msg.contains("clone destination must be")),
        "{err}"
    );

    let err = Database::clone_from_bytes(
        &bytes,
        uri(&dir.path().join("wal-dest")),
        CloneOptions {
            wal_dir: Some(dir.path().join("wal")),
            ..CloneOptions::default()
        },
    )
    .expect_err("a wal_dir refuses");
    assert!(
        matches!(&err, Error::Storage(msg)
            if msg.contains("wal_dir is not supported for .rl single-file databases")),
        "{err}"
    );
    assert!(!dir.path().join("wal-dest").exists());
}

#[test]
fn bundle_bytes_clone_refuses_malformed_bytes_without_creating_a_destination() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("dest");
    let err = Database::clone_from_bytes(b"not a bundle", uri(&dest), CloneOptions::default())
        .expect_err("malformed bytes refuse");
    assert!(
        matches!(&err, Error::Storage(msg) if msg.contains("not a Relate .rl bundle")),
        "{err}"
    );
    assert!(
        !dest.exists(),
        "a refused source never creates the destination"
    );
}
