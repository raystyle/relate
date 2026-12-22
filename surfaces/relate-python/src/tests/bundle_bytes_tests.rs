//! The bundle-bytes grammars on the `Database` class (ADR-0835):
//! `open_bytes` (the ephemeral read-only view) and `clone_from_bytes`
//! (the durable-target clone), wrapping the engine primitives. The
//! fixtures build `.rl` bundles with the engine's own `clone`; the
//! assertions run through the class under test.

use std::fs;
use std::path::{Path, PathBuf};

use pyo3::exceptions::PyTypeError;
use pyo3::types::{PyByteArray, PyBytes};
use relate::test_opts::writable;
use relate::{CloneOptions, Database as RelateDatabase};

use super::*;

/// The bundle path fact, one home: the fixtures' `.rl` destination.
fn bundle_at(dir: &Path) -> PathBuf {
    dir.join("backup.rl")
}

/// Seed a directory store with one `:Seed` node and clone it into a
/// checkpointed `.rl` bundle — the builder both bytes fixtures read.
fn checkpointed_bundle(dir: &Path) -> PathBuf {
    let src = dir.join("src");
    let writer = RelateDatabase::open_with(src.to_str().unwrap(), writable()).unwrap();
    writer
        .connect()
        .unwrap()
        .execute("CREATE (:Seed {name: 'ada'})")
        .unwrap();
    drop(writer);
    let bundle = bundle_at(dir);
    RelateDatabase::clone(
        src.to_str().unwrap(),
        bundle.to_str().unwrap(),
        CloneOptions::default(),
    )
    .unwrap();
    bundle
}

/// A checkpointed `.rl` bundle's bytes.
fn checkpointed_bundle_bytes(dir: &Path) -> Vec<u8> {
    fs::read(checkpointed_bundle(dir)).unwrap()
}

/// Bytes of a bundle whose WAL still holds an un-checkpointed commit: the
/// clone publishes a checkpoint, then a writable open appends one more
/// commit and drops without checkpointing (the engine's drop never
/// checkpoints).
fn bundle_bytes_with_wal_tail(dir: &Path) -> Vec<u8> {
    let bundle = checkpointed_bundle(dir);
    let writer = RelateDatabase::open_with(bundle.to_str().unwrap(), writable()).unwrap();
    writer.connect().unwrap().execute("CREATE (:Tail)").unwrap();
    drop(writer);
    fs::read(&bundle).unwrap()
}

/// `Database.open_bytes` over `bytes`, the default namespace and no
/// preview opt-in — the shape every assertion below opens with.
fn try_open_bytes(py: Python<'_>, data: &[u8]) -> PyResult<Database> {
    let cls = py.get_type::<Database>();
    let bytes = PyBytes::new(py, data);
    Database::open_bytes(&cls, py, &bytes, "neo4j".to_string(), None)
}

/// `Database.clone_from_bytes` over `bytes` and an optional codec name.
fn try_clone_from_bytes(
    py: Python<'_>,
    data: &[u8],
    dest: &str,
    to_snapshot_format: Option<&str>,
) -> PyResult<()> {
    let cls = py.get_type::<Database>();
    let bytes = PyBytes::new(py, data);
    Database::clone_from_bytes(
        &cls,
        py,
        &bytes,
        dest.to_string(),
        to_snapshot_format.map(str::to_string),
    )
}

#[test]
fn bundle_bytes_open_queries_and_refuses_writes() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());
    with_py(|py| {
        let mut db = try_open_bytes(py, &bytes).unwrap();
        assert_eq!(db.node_count(py).unwrap(), 1, "the snapshot's rows load");
        let err = db.execute(py, "CREATE (:Nope)", None, false).unwrap_err();
        assert_eq!(
            err_attr(&err, py, "kind"),
            "WriteOnReadOnlyAccessDatabase",
            "writes refuse exactly like a read-only open"
        );
        db.flush(py).unwrap();
        db.close(py).unwrap();
    });
}

#[test]
fn bundle_bytes_open_replays_the_in_bundle_wal() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = bundle_bytes_with_wal_tail(dir.path());
    with_py(|py| {
        let mut db = try_open_bytes(py, &bytes).unwrap();
        assert_eq!(
            db.node_count(py).unwrap(),
            2,
            "the checkpointed row loads and the WAL tail replays"
        );
        db.close(py).unwrap();
    });
}

#[test]
fn bundle_bytes_open_accepts_bytearray() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());
    with_py(|py| {
        let cls = py.get_type::<Database>();
        let data = PyByteArray::new(py, &bytes);
        let mut db = Database::open_bytes(&cls, py, &data, "neo4j".to_string(), None).unwrap();
        assert_eq!(db.node_count(py).unwrap(), 1);
        db.close(py).unwrap();
    });
}

#[test]
fn bundle_bytes_grammars_reject_non_bytes_input() {
    let dir = tempfile::tempdir().unwrap();
    with_py(|py| {
        let cls = py.get_type::<Database>();
        let not_bytes = pyo3::types::PyString::new(py, "a path is not bytes");
        let dest = dir.path().join("dest").to_str().unwrap().to_string();
        for err in [
            Database::open_bytes(&cls, py, &not_bytes, "neo4j".to_string(), None)
                .map(|_| ())
                .expect_err("a non-bytes input is refused by open_bytes"),
            Database::clone_from_bytes(&cls, py, &not_bytes, dest, None)
                .expect_err("a non-bytes input is refused by clone_from_bytes"),
        ] {
            assert!(
                err.is_instance_of::<PyTypeError>(py),
                "a non-bytes input is a TypeError, got {err:?}"
            );
        }
    });
}

#[test]
fn bundle_bytes_open_refuses_malformed_bytes() {
    with_py(|py| {
        for (data, expected) in [
            (&b"not a bundle"[..], "not a Relate .rl bundle"),
            (b"", "read-only open requires an existing database"),
        ] {
            let err = try_open_bytes(py, data)
                .err()
                .expect("malformed bytes refuse the open");
            assert_eq!(err_attr(&err, py, "kind"), "StorageError");
            let message = err.to_string();
            assert!(
                message.contains(expected),
                "expected {expected:?} in {message:?}"
            );
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let truncated = &checkpointed_bundle_bytes(dir.path())[..500];
    with_py(|py| {
        let err = try_open_bytes(py, truncated)
            .err()
            .expect("truncated bytes refuse the open");
        assert_eq!(err_attr(&err, py, "kind"), "StorageError");
        assert!(
            err.to_string().contains("truncated .rl superblock"),
            "{}",
            err
        );
    });
}

#[test]
fn reset_refuses_on_a_bundle_bytes_open() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());
    with_py(|py| {
        let mut db = try_open_bytes(py, &bytes).unwrap();
        assert_eq!(db.node_count(py).unwrap(), 1);
        let err = db.reset(py).unwrap_err();
        assert_eq!(err_attr(&err, py, "kind"), "NotSupported");
        assert!(
            err.to_string().contains("reset"),
            "the refusal names the method: {err}"
        );
        // The view itself stays usable after the refusal.
        assert_eq!(db.node_count(py).unwrap(), 1);
        // The handle guards keep their own taxonomy on a bytes handle: a
        // closed one answers the closed-store refusal, not the shape one.
        db.close(py).unwrap();
        let err = db.reset(py).unwrap_err();
        assert_eq!(err_attr(&err, py, "kind"), "ConnectionClosed");
    });
}

#[test]
fn bundle_bytes_clone_creates_a_writable_store() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = bundle_bytes_with_wal_tail(dir.path());
    let dest = dir.path().join("clone");

    with_py(|py| {
        try_clone_from_bytes(py, &bytes, dest.to_str().unwrap(), None).unwrap();
    });

    let dest_str = dest.to_str().unwrap().to_string();
    with_py(|py| {
        let mut db = new_database(&dest_str);
        assert_eq!(
            db.node_count(py).unwrap(),
            2,
            "the checkpointed row and the replayed tail both publish"
        );
        raw_query(&mut db, "CREATE (:Grown)");
    });
    with_py(|py| {
        let mut db = new_database(&dest_str);
        assert_eq!(db.node_count(py).unwrap(), 3, "the clone is writable");
        db.close(py).unwrap();
    });
}

#[test]
fn bundle_bytes_clone_keeps_the_source_codec_and_honors_a_transcode() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());

    let kept = dir.path().join("kept");
    with_py(|py| {
        try_clone_from_bytes(py, &bytes, kept.to_str().unwrap(), None).unwrap();
    });
    assert!(
        kept.join("manifest.json").exists(),
        "the default keeps the source codec's checkpoint form"
    );

    let transcoded = dir.path().join("json-dest");
    with_py(|py| {
        try_clone_from_bytes(py, &bytes, transcoded.to_str().unwrap(), Some("json")).unwrap();
    });
    assert!(
        transcoded.join("graph.json").exists(),
        "to_snapshot_format='json' transcodes the destination"
    );
}

#[test]
fn bundle_bytes_clone_refuses_memory_and_existing_destinations() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());

    with_py(|py| {
        let err = try_clone_from_bytes(py, &bytes, ":memory:", None).unwrap_err();
        assert_eq!(err_attr(&err, py, "kind"), "StorageError");
        assert!(
            err.to_string().contains("clone destination must be"),
            "{err}"
        );
    });

    let existing = dir.path().join("existing");
    fs::write(&existing, b"taken").unwrap();
    with_py(|py| {
        let err = try_clone_from_bytes(py, &bytes, existing.to_str().unwrap(), None).unwrap_err();
        // ADR-0890 decision 3: the clone refusal keeps its message text
        // and gains the typed kind the bare exclusive create reports.
        assert_eq!(err_attr(&err, py, "kind"), "StoreAlreadyExists");
        assert!(
            err.to_string().contains("destination already exists"),
            "{err}"
        );
    });
    assert_eq!(
        fs::read(&existing).unwrap(),
        b"taken",
        "refused, not adopted"
    );
}

#[test]
fn bundle_bytes_clone_refusals_never_create_the_destination() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());
    for (i, (data, codec, expected)) in [
        (&b"not a bundle"[..], None, "not a Relate .rl bundle"),
        (&bytes[..], Some("nope"), "unknown snapshot codec 'nope'"),
    ]
    .into_iter()
    .enumerate()
    {
        let dest = dir.path().join(format!("dest-{i}"));
        with_py(|py| {
            let err = try_clone_from_bytes(py, data, dest.to_str().unwrap(), codec).unwrap_err();
            assert_eq!(err_attr(&err, py, "kind"), "StorageError");
            assert!(
                err.to_string().contains(expected),
                "expected {expected:?} in {err}"
            );
        });
        assert!(
            !dest.exists(),
            "a refused clone never creates the destination"
        );
    }
}
