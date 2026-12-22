//! Shared `.rl` bundle-bytes fixtures (ADR-0835): the bytes the open,
//! URI-clone and VFS-clone test surfaces all build on.

use std::fs;
use std::path::Path;

use relate::test_opts::writable;
use relate::{CloneOptions, Database, OpenOptions};
use relate_test_support::uri;

/// Seed a directory store with one `:Seed` node, clone it into a
/// checkpointed `.rl` bundle, and return the bundle's bytes.
pub(crate) fn checkpointed_bundle_bytes(dir: &Path) -> Vec<u8> {
    let src = dir.join("src");
    let writer = Database::open_with(
        uri(&src),
        OpenOptions {
            snapshot_codec: Some(relate::SnapshotCodecKind::Json),
            ..writable()
        },
    )
    .unwrap();
    writer
        .connect()
        .unwrap()
        .execute("CREATE (:Seed {name: 'ada'})")
        .unwrap();
    drop(writer);
    let bundle = dir.join("backup.rl");
    Database::clone(uri(&src), uri(&bundle), CloneOptions::default()).unwrap();
    fs::read(&bundle).unwrap()
}

/// Bytes of a bundle whose WAL still holds an un-checkpointed commit: the
/// clone publishes a checkpoint, then a writable open appends one more
/// commit and drops without checkpointing (drop never checkpoints).
pub(crate) fn bundle_bytes_with_wal_tail(dir: &Path) -> Vec<u8> {
    checkpointed_bundle_bytes(dir);
    let bundle = dir.join("backup.rl");
    let writer = Database::open_with(uri(&bundle), writable()).unwrap();
    writer.connect().unwrap().execute("CREATE (:Tail)").unwrap();
    drop(writer);
    fs::read(&bundle).unwrap()
}
