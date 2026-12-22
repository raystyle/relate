//! The bytes clone's caller-supplied-VFS destination (ADR-0836): the
//! pool spelling of the exclusive create, the failure cleanups, and
//! the uniform empty-namespace contract's native-directory pin.

use std::fs;
use std::sync::Arc;

use relate::test_opts::{count, read_only, writable};
use relate::{CloneOptions, Database, Error, OpenOptions, SnapshotCodecKind};
use relate_storage::{MemoryVfs, Vfs, VfsFile, VfsMeta, VfsOpen};

use crate::common;
use common::bundle_bytes::{bundle_bytes_with_wal_tail, checkpointed_bundle_bytes};

/// A [`Vfs`] whose WAL opens refuse — the native fault injection for the
/// VFS-destination clone: the snapshot publishes, then the fresh WAL the
/// publish starts fails, so the failure cleanup runs with the
/// destination already holding the snapshot's files. Generic over the
/// backing so the same refusal pins a memory pool and a native
/// directory.
struct WalRefusingVfs<V: Vfs> {
    inner: V,
}

impl<V: Vfs> Vfs for WalRefusingVfs<V> {
    fn durable(&self) -> bool {
        self.inner.durable()
    }

    fn create_dir_all(&self, path: &str) -> relate::Result<()> {
        self.inner.create_dir_all(path)
    }

    fn create_dir_all_for_atomic(&self, path: &str) -> relate::Result<()> {
        self.inner.create_dir_all_for_atomic(path)
    }

    fn list_dir(&self, path: &str) -> relate::Result<Vec<String>> {
        self.inner.list_dir(path)
    }

    fn exists(&self, path: &str) -> relate::Result<bool> {
        self.inner.exists(path)
    }

    fn metadata(&self, path: &str) -> relate::Result<VfsMeta> {
        self.inner.metadata(path)
    }

    fn open(&self, path: &str, opts: VfsOpen) -> relate::Result<Box<dyn VfsFile>> {
        if path == "wal" || path.starts_with("wal/") {
            return Err(relate::Error::storage(format!("wal refused: {path}")));
        }
        self.inner.open(path, opts)
    }

    fn remove_file(&self, path: &str) -> relate::Result<()> {
        self.inner.remove_file(path)
    }

    fn remove_dir_all(&self, path: &str) -> relate::Result<()> {
        self.inner.remove_dir_all(path)
    }

    fn rename(&self, from: &str, to: &str) -> relate::Result<()> {
        self.inner.rename(from, to)
    }

    fn sync_dir(&self, path: &str) -> relate::Result<()> {
        self.inner.sync_dir(path)
    }
}

/// The open a VFS destination's store answers after the clone: the
/// requested codec is the proof — a JSON store opens under a requested
/// JSON codec and a Parquet store under a requested Parquet one, where a
/// mismatched pair fails the load.
fn open_vfs_clone(dest: &Arc<MemoryVfs>, requested: SnapshotCodecKind) -> relate::Result<Database> {
    Database::open_vfs(
        Arc::clone(dest) as Arc<dyn Vfs>,
        OpenOptions {
            snapshot_codec: Some(requested),
            ..read_only()
        },
    )
}

#[test]
fn bundle_bytes_clone_into_vfs_creates_a_writable_store() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = bundle_bytes_with_wal_tail(dir.path());

    let dest = Arc::new(MemoryVfs::new());
    let (mut conn, clone) = Database::clone_from_bytes_into_vfs(
        &bytes,
        Arc::clone(&dest) as Arc<dyn Vfs>,
        writable(),
        CloneOptions::default(),
    )
    .unwrap();
    assert_eq!(count(&clone, "Seed"), 1);
    assert_eq!(
        count(&clone, "Tail"),
        1,
        "the replayed tail is published too"
    );
    conn.execute("CREATE (:Grown)").unwrap();
    drop(conn);
    drop(clone);
    let reopened = open_vfs_clone(&dest, SnapshotCodecKind::Json).unwrap();
    assert_eq!(
        count(&reopened, "Grown"),
        1,
        "the returned handle is a writable store, and the store survives it"
    );
}

#[test]
fn bundle_bytes_clone_into_vfs_keeps_the_destination_codec() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());

    // The seeded source is JSON: the default-keep clone stays JSON —
    // proven by the codec its store reopens under (the returned handle
    // already loaded in it).
    let kept = Arc::new(MemoryVfs::new());
    let (_conn, kept_open) = Database::clone_from_bytes_into_vfs(
        &bytes,
        Arc::clone(&kept) as Arc<dyn Vfs>,
        read_only(),
        CloneOptions::default(),
    )
    .unwrap();
    assert_eq!(count(&kept_open, "Seed"), 1, "the kept clone opens");
    drop(_conn);
    drop(kept_open);
    assert_eq!(
        count(
            &open_vfs_clone(&kept, SnapshotCodecKind::Json).unwrap(),
            "Seed"
        ),
        1,
        "the kept codec is json"
    );
}

#[cfg(feature = "parquet")]
#[test]
fn bundle_bytes_clone_into_vfs_transcodes_to_the_requested_codec() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());

    let transcoded = Arc::new(MemoryVfs::new());
    let (_conn, transcoded_open) = Database::clone_from_bytes_into_vfs(
        &bytes,
        Arc::clone(&transcoded) as Arc<dyn Vfs>,
        read_only(),
        CloneOptions {
            to_snapshot_format: Some(SnapshotCodecKind::Parquet),
            ..CloneOptions::default()
        },
    )
    .unwrap();
    assert_eq!(count(&transcoded_open, "Seed"), 1, "the transcode opens");
    drop(_conn);
    drop(transcoded_open);
    assert_eq!(
        count(
            &open_vfs_clone(&transcoded, SnapshotCodecKind::Parquet).unwrap(),
            "Seed"
        ),
        1,
        "the requested codec is the published one"
    );
}

#[cfg(not(feature = "parquet"))]
#[test]
fn bundle_bytes_clone_into_vfs_refuses_a_transcode_this_build_cannot_write() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());

    // A no-parquet build refuses the requested transcode before the
    // destination is created (the clone.rs convention's twin).
    let dest = Arc::new(MemoryVfs::new());
    let err = Database::clone_from_bytes_into_vfs(
        &bytes,
        Arc::clone(&dest) as Arc<dyn Vfs>,
        writable(),
        CloneOptions {
            to_snapshot_format: Some(SnapshotCodecKind::Parquet),
            ..CloneOptions::default()
        },
    )
    .err()
    .expect("the uncompiled codec refuses");
    assert!(
        matches!(&err, Error::Storage(msg)
            if msg.contains("parquet snapshot codec is not compiled into this build")),
        "{err}"
    );
    assert!(
        dest.list_dir("").unwrap().is_empty(),
        "the refused transcode never fills the destination"
    );
}

#[test]
fn bundle_bytes_clone_into_vfs_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());

    // Any entry at all — not just a store's — refuses the exclusive
    // create (ADR-0161's pool spelling) and survives untouched.
    let occupied = Arc::new(MemoryVfs::new());
    {
        let mut stray = occupied.open("stray", VfsOpen::create_new()).unwrap();
        stray.write_all(b"taken").unwrap();
    }
    let err = Database::clone_from_bytes_into_vfs(
        &bytes,
        Arc::clone(&occupied) as Arc<dyn Vfs>,
        writable(),
        CloneOptions::default(),
    )
    .err()
    .expect("an occupied pool refuses");
    assert!(
        matches!(&err, Error::DestinationExists { .. } if err.to_string().contains("clone destination already exists")),
        "{err}"
    );
    assert!(occupied.exists("stray").unwrap(), "refused, not adopted");

    let err = Database::clone_from_bytes_into_vfs(
        &bytes,
        Arc::new(MemoryVfs::new()),
        writable(),
        CloneOptions {
            wal_dir: Some(dir.path().join("wal")),
            ..CloneOptions::default()
        },
    )
    .err()
    .expect("a wal_dir refuses");
    assert!(
        matches!(&err, Error::Storage(msg)
            if msg.contains("wal_dir is not supported for .rl single-file databases")),
        "{err}"
    );

    let fresh = Arc::new(MemoryVfs::new());
    let err = Database::clone_from_bytes_into_vfs(
        b"not a bundle",
        Arc::clone(&fresh) as Arc<dyn Vfs>,
        writable(),
        CloneOptions::default(),
    )
    .err()
    .expect("malformed bytes refuse");
    assert!(
        matches!(&err, Error::Storage(msg) if msg.contains("not a Relate .rl bundle")),
        "{err}"
    );
    assert!(
        fresh.list_dir("").unwrap().is_empty(),
        "a refused source never fills the destination"
    );
}

#[test]
fn bundle_bytes_clone_into_vfs_empties_the_destination_when_the_publish_fails() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());

    // The WAL open refuses after the snapshot published: the failure
    // cleanup empties the destination the publish was filling, so the
    // same VFS is reusable by a later clone.
    let dest = Arc::new(WalRefusingVfs {
        inner: MemoryVfs::new(),
    });
    let err = Database::clone_from_bytes_into_vfs(
        &bytes,
        Arc::clone(&dest) as Arc<dyn Vfs>,
        writable(),
        CloneOptions::default(),
    )
    .err()
    .expect("the failed flush fails the clone");
    assert!(
        matches!(&err, Error::Storage(msg) if msg.contains("wal refused")),
        "{err}"
    );
    assert!(
        dest.list_dir("").unwrap().is_empty(),
        "the failure emptied the destination"
    );
}

/// A [`Vfs`] whose reads of the published snapshot refuse once it is
/// published — the native fault injection for the clone's own open: the
/// publish completes (the snapshot's rename into place arms the
/// refusal), then the open the engine runs fails, so the open-failure
/// cleanup empties a destination the publish filled. The watched
/// artifact is the JSON codec's checkpoint image, named through the
/// codec's own table so the arm point and the refusal cannot disagree.
struct OpenRefusingVfs {
    inner: MemoryVfs,
    published: std::sync::atomic::AtomicBool,
}

impl Vfs for OpenRefusingVfs {
    fn durable(&self) -> bool {
        self.inner.durable()
    }

    fn create_dir_all(&self, path: &str) -> relate::Result<()> {
        self.inner.create_dir_all(path)
    }

    fn create_dir_all_for_atomic(&self, path: &str) -> relate::Result<()> {
        self.inner.create_dir_all_for_atomic(path)
    }

    fn list_dir(&self, path: &str) -> relate::Result<Vec<String>> {
        self.inner.list_dir(path)
    }

    fn exists(&self, path: &str) -> relate::Result<bool> {
        self.inner.exists(path)
    }

    fn metadata(&self, path: &str) -> relate::Result<VfsMeta> {
        self.inner.metadata(path)
    }

    fn open(&self, path: &str, opts: VfsOpen) -> relate::Result<Box<dyn VfsFile>> {
        use std::sync::atomic::Ordering;
        if self.published.load(Ordering::Relaxed)
            && path == SnapshotCodecKind::Json.checkpoint_image()
            && opts.reads_only()
        {
            return Err(relate::Error::storage("open refused"));
        }
        self.inner.open(path, opts)
    }

    fn remove_file(&self, path: &str) -> relate::Result<()> {
        self.inner.remove_file(path)
    }

    fn remove_dir_all(&self, path: &str) -> relate::Result<()> {
        self.inner.remove_dir_all(path)
    }

    fn rename(&self, from: &str, to: &str) -> relate::Result<()> {
        if to == SnapshotCodecKind::Json.checkpoint_image() {
            self.published
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.inner.rename(from, to)
    }

    fn sync_dir(&self, path: &str) -> relate::Result<()> {
        self.inner.sync_dir(path)
    }
}

/// The Vfs trait's uniform empty-path contract, pinned on a native
/// directory destination (ADR-0836): a failed clone empties the
/// directory's **entries** and leaves the directory itself — the
/// engine never removes a caller-supplied root it did not create.
#[test]
fn bundle_bytes_clone_into_vfs_empties_the_entries_and_keeps_a_native_root() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());

    let root = dir.path().join("pool");
    fs::create_dir(&root).unwrap();
    let dest = Arc::new(WalRefusingVfs {
        inner: relate_storage::NativeVfs::new(root.clone()),
    });
    let err = Database::clone_from_bytes_into_vfs(
        &bytes,
        Arc::clone(&dest) as Arc<dyn Vfs>,
        writable(),
        CloneOptions::default(),
    )
    .err()
    .expect("the failed flush fails the clone");
    assert!(
        matches!(&err, Error::Storage(msg) if msg.contains("wal refused")),
        "{err}"
    );
    assert!(root.exists(), "the caller's root directory survives");
    assert_eq!(
        fs::read_dir(&root).unwrap().count(),
        0,
        "the publish's entries are emptied"
    );
}

#[test]
fn bundle_bytes_clone_into_vfs_empties_the_destination_when_its_own_open_fails() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = checkpointed_bundle_bytes(dir.path());

    // The snapshot published; the clone's own open of it refuses: the
    // same emptiness contract covers this exit — the destination is
    // left empty and reusable, never stranded with an unopenable store.
    let dest = Arc::new(OpenRefusingVfs {
        inner: MemoryVfs::new(),
        published: std::sync::atomic::AtomicBool::new(false),
    });
    let err = Database::clone_from_bytes_into_vfs(
        &bytes,
        Arc::clone(&dest) as Arc<dyn Vfs>,
        writable(),
        CloneOptions::default(),
    )
    .err()
    .expect("the refused open fails the clone");
    assert!(
        matches!(&err, Error::Storage(msg) if msg.contains("open refused")),
        "{err}"
    );
    assert!(
        dest.list_dir("").unwrap().is_empty(),
        "the failed open emptied the destination the publish filled"
    );
}
