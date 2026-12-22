//! The create-mode open (ADR-0890): whether an open may create the store
//! and whether it may adopt one — the `MustExist` never-create refusal
//! (typed store-not-found, the delete window closed by construction),
//! the `MustNotExist` atomic create (exactly one winner), the
//! `:memory:` and read-only-mode rules, and the VFS pool contract.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Barrier};
use std::thread;

use relate::test_opts::{count, read_only, writable};
use relate::{CreateMode, Database, Error, OpenMode, OpenOptions};
use relate_test_support::uri;

/// Writable options carrying a create mode — the shape every test below
/// opens with.
fn creating(mode: CreateMode) -> OpenOptions {
    OpenOptions {
        create: mode,
        ..writable()
    }
}

/// `Database` carries no `Debug`, so `unwrap_err` cannot extract an
/// open's failure — this is the one spelling every refusal test reads.
fn open_err(uri: &str, opts: OpenOptions) -> Error {
    match Database::open_with(uri, opts) {
        Ok(_) => panic!("expected the open to fail"),
        Err(err) => err,
    }
}

/// A store made the default way, with one labeled node, then closed —
/// the "existing store" every adopting test reopens.
fn make_store(path: &Path) {
    let db = Database::open_with(uri(path), writable()).unwrap();
    db.connect().unwrap().execute("CREATE (:Seed)").unwrap();
}

#[test]
fn a_missing_store_under_must_exist_refuses_without_creating() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("missing.rl");
    let native = dir.path().join("native");

    for path in [&bundle, &native] {
        let err = open_err(uri(path), creating(CreateMode::MustExist));
        assert!(
            matches!(&err, Error::StoreNotFound { detail: Some(_) }),
            "expected the typed store-not-found refusal, got: {err}"
        );
        // The path renders canonically (the parent's `/private`
        // prefix on macOS), so the pin is prefix + file name.
        let text = err.to_string();
        assert!(
            text.starts_with("storage error: store not found: ")
                && text.ends_with(path.file_name().unwrap().to_string_lossy().as_ref()),
            "the refusal names the missing store: {text}"
        );
        assert!(!path.exists(), "the refusal created nothing");
    }
}

#[test]
fn an_empty_directory_is_not_a_store_under_must_exist() {
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty");
    fs::create_dir(&empty).unwrap();

    let err = open_err(uri(&empty), creating(CreateMode::MustExist));
    assert!(
        matches!(&err, Error::StoreNotFound { .. }),
        "a directory that holds no store data yet is not a store, got: {err}"
    );
    assert!(
        fs::read_dir(&empty).unwrap().count() == 0,
        "the refusal adopted or marked nothing"
    );
}

#[test]
fn a_zero_length_rl_file_under_must_exist_is_an_invalid_store_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("torn.rl");
    fs::write(&path, b"").unwrap();

    // The owner's ruling on the ADR's open question: a zero-length host
    // file is "between not found and invalid store file" — it is refused
    // in the invalid-store-file family, never initialized as a fresh
    // store and never reported as a missing one.
    let err = open_err(uri(&path), creating(CreateMode::MustExist));
    assert!(
        matches!(&err, Error::Storage(msg) if msg.contains("not a Relate .rl bundle")),
        "expected the invalid-store-file refusal, got: {err}"
    );
    assert_eq!(
        fs::metadata(&path).unwrap().len(),
        0,
        "the zero-length file was never initialized"
    );
}

#[test]
fn an_existing_store_opens_writable_under_must_exist() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["seed.rl", "seed_dir"] {
        let path = dir.path().join(name);
        make_store(&path);

        let db = Database::open_with(uri(&path), creating(CreateMode::MustExist)).unwrap();
        assert_eq!(count(&db, "Seed"), 1, "the store's rows load");
        db.connect().unwrap().execute("CREATE (:Grown)").unwrap();
        assert_eq!(count(&db, "Grown"), 1, "the handle writes");
    }
}

#[test]
fn must_not_exist_creates_only_and_refuses_an_existing_store() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["fresh.rl", "fresh_dir"] {
        let path = dir.path().join(name);

        let db = Database::open_with(uri(&path), creating(CreateMode::MustNotExist)).unwrap();
        db.connect().unwrap().execute("CREATE (:First)").unwrap();
        drop(db);

        let err = open_err(uri(&path), creating(CreateMode::MustNotExist));
        assert!(
            matches!(
                &err,
                Error::DestinationExists {
                    detail: Some(_),
                    ..
                }
            ),
            "expected the typed destination-exists refusal, got: {err}"
        );
        let text = err.to_string();
        assert!(
            text.starts_with("storage error: destination already exists: ")
                && text.ends_with(path.file_name().unwrap().to_string_lossy().as_ref()),
            "the refusal names the existing destination: {text}"
        );
    }
}

#[test]
fn a_zero_length_entry_counts_as_existing_under_must_not_exist() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("torn.rl");
    fs::write(&path, b"").unwrap();

    // The ADR's table: the exclusive create counts the entry as there,
    // whatever its contents.
    let err = open_err(uri(&path), creating(CreateMode::MustNotExist));
    assert!(
        matches!(&err, Error::DestinationExists { .. }),
        "an entry that is there refuses the create-only open, got: {err}"
    );
    assert_eq!(
        fs::metadata(&path).unwrap().len(),
        0,
        "the file is untouched"
    );
}

#[test]
fn memory_is_never_preexisting() {
    // `MustExist` is refused as not found, whatever the mode.
    for opts in [
        creating(CreateMode::MustExist),
        OpenOptions {
            create: CreateMode::MustExist,
            ..read_only()
        },
    ] {
        let err = match Database::open_with(":memory:", opts) {
            Ok(_) => panic!("expected the open to fail"),
            Err(err) => err,
        };
        assert!(
            matches!(&err, Error::StoreNotFound { detail: None }),
            "expected the not-found refusal, got: {err}"
        );
    }
    // `MustNotExist` succeeds — and `IfMissing` keeps today's behavior.
    Database::open_with(":memory:", creating(CreateMode::MustNotExist)).unwrap();
    Database::open(":memory:").unwrap();
}

#[test]
fn a_read_only_open_refuses_must_not_exist_and_treats_must_exist_as_itself() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.rl");
    let existing = dir.path().join("existing.rl");
    make_store(&existing);

    // The contradiction is visible, not silently read-only.
    for mode in [OpenMode::ReadOnly, OpenMode::Follow, OpenMode::Ephemeral] {
        let err = open_err(
            uri(&existing),
            OpenOptions {
                create: CreateMode::MustNotExist,
                ..OpenOptions::with_mode(mode)
            },
        );
        assert!(
            matches!(&err, Error::Semantic(msg) if msg.contains("must_not_exist")),
            "expected the contradiction refusal, got: {err}"
        );
    }
    // The bytes grammar refuses it the same way (read-only by
    // construction), and `IfMissing`/`MustExist` behave alike on both a
    // present bundle and a missing store.
    let bytes = fs::read(&existing).unwrap();
    let err = match Database::open_bundle_bytes(
        &bytes,
        OpenOptions {
            create: CreateMode::MustNotExist,
            ..Default::default()
        },
    ) {
        Ok(_) => panic!("expected the open to fail"),
        Err(err) => err,
    };
    assert!(
        matches!(&err, Error::Semantic(msg) if msg.contains("must_not_exist")),
        "expected the contradiction refusal, got: {err}"
    );
    for create in [CreateMode::IfMissing, CreateMode::MustExist] {
        Database::open_bundle_bytes(
            &bytes,
            OpenOptions {
                create,
                ..Default::default()
            },
        )
        .unwrap();
    }
    // `MustExist` on a read-only open of a missing store keeps the
    // read-only refusal — it never mints the store.
    let err = open_err(
        uri(&missing),
        OpenOptions {
            create: CreateMode::MustExist,
            ..read_only()
        },
    );
    assert!(
        matches!(&err, Error::Storage(msg) if msg.contains("database not found")),
        "the read-only refusal text is unchanged, got: {err}"
    );
    assert!(!missing.exists(), "nothing was created");
}

#[test]
fn a_store_deleted_before_a_must_exist_open_is_not_recreated() {
    // The reporter's window, closed by construction: no stat/lock/open
    // dance survives the delete, because the open itself never creates.
    let dir = tempfile::tempdir().unwrap();
    for name in ["gone.rl", "gone_dir"] {
        let path = dir.path().join(name);
        make_store(&path);
        // The caller's own check passes…
        assert!(path.exists());
        // …the store is deleted underneath it…
        if name.ends_with(".rl") {
            fs::remove_file(&path).unwrap();
        } else {
            fs::remove_dir_all(&path).unwrap();
        }
        // …and the open refuses instead of recreating empty.
        let err = open_err(uri(&path), creating(CreateMode::MustExist));
        assert!(
            matches!(&err, Error::StoreNotFound { .. }),
            "the deleted store is not found, got: {err}"
        );
        assert!(!path.exists(), "the refusal recreated nothing");
    }
}

#[test]
fn concurrent_must_not_exist_opens_have_exactly_one_winner() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["race.rl", "race_dir"] {
        let path = Arc::new(dir.path().join(name));
        const OPENS: usize = 8;
        let barrier = Arc::new(Barrier::new(OPENS));

        let handles: Vec<_> = (0..OPENS)
            .map(|_| {
                let path = Arc::clone(&path);
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    barrier.wait();
                    Database::open_with(
                        uri(&path),
                        OpenOptions {
                            create: CreateMode::MustNotExist,
                            ..writable()
                        },
                    )
                    .map(|db| {
                        db.connect().unwrap().execute("CREATE (:Racer)").unwrap();
                    })
                })
            })
            .collect();
        let mut winners = 0;
        let mut refused = 0;
        for handle in handles {
            match handle.join().unwrap() {
                Ok(()) => winners += 1,
                Err(err) => {
                    assert!(
                        matches!(&err, Error::DestinationExists { .. }),
                        "the losers see the typed refusal, got: {err}"
                    );
                    refused += 1;
                }
            }
        }
        assert_eq!(winners, 1, "exactly one winner, {refused} losers");

        // The winner's store is there, intact, and reopens under
        // `MustExist`.
        let db = Database::open_with(
            uri(&path),
            OpenOptions {
                create: CreateMode::MustExist,
                ..writable()
            },
        )
        .unwrap();
        assert_eq!(count(&db, "Racer"), 1);
    }
}

/// The `open_vfs` twin of [`open_err`]: `Database` carries no `Debug`,
/// so the failing pool opens read their error through this spelling.
fn open_vfs_err(vfs: std::sync::Arc<dyn relate_storage::Vfs>, opts: OpenOptions) -> Error {
    match Database::open_vfs(vfs, opts) {
        Ok(_) => panic!("expected the open to fail"),
        Err(err) => err,
    }
}

#[test]
fn a_vfs_pool_holds_the_create_mode_contract() {
    use relate_storage::{MemoryVfs, Vfs};

    // An empty pool is a missing store (ADR-0836's no-path spelling of
    // ADR-0890): `MustExist` refuses with the pool's detail-less
    // store-not-found.
    let pool: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    let err = open_vfs_err(
        Arc::clone(&pool),
        OpenOptions {
            create: CreateMode::MustExist,
            ..writable()
        },
    );
    assert!(
        matches!(&err, Error::StoreNotFound { detail: None }),
        "expected the pool's not-found refusal, got: {err}"
    );

    // `MustNotExist` creates on the empty pool, and a pool holding
    // entries refuses it — the pool spelling of the destination-exists
    // contract.
    let db = Database::open_vfs(
        Arc::clone(&pool),
        OpenOptions {
            create: CreateMode::MustNotExist,
            ..writable()
        },
    )
    .unwrap();
    db.connect().unwrap().execute("CREATE (:Pooled)").unwrap();
    drop(db);
    let err = open_vfs_err(
        Arc::clone(&pool),
        OpenOptions {
            create: CreateMode::MustNotExist,
            ..writable()
        },
    );
    assert!(
        matches!(&err, Error::DestinationExists { detail: None, .. }),
        "expected the pool's destination-exists refusal, got: {err}"
    );

    // The populated pool opens under `MustExist`.
    let db = Database::open_vfs(
        Arc::clone(&pool),
        OpenOptions {
            create: CreateMode::MustExist,
            ..writable()
        },
    )
    .unwrap();
    assert_eq!(count(&db, "Pooled"), 1);
}

#[test]
fn default_options_keep_the_adopt_or_create_behavior() {
    assert_eq!(
        OpenOptions::default().create,
        CreateMode::IfMissing,
        "the default is today's behavior"
    );
    let dir = tempfile::tempdir().unwrap();
    for name in ["plain.rl", "plain_dir"] {
        let path = dir.path().join(name);
        make_store(&path);
        assert!(path.exists(), "the default open created the store");
    }
}

/// The create modes compose with the damaged-store rule (the sibling
/// fix that made a directory with parts and no `manifest.json` refuse
/// in every open mode): the parts are store data, so `MustExist` finds
/// a store and reports the damage — not a phantom not-found — and
/// `IfMissing` refuses instead of opening the store as empty (which
/// would let its orphan sweep delete the parts).
// The parts-plus-manifest shape is the Parquet snapshot family's (the
// JSON codec checkpoints one `graph.json`), so this compose pin rides
// the `parquet` feature like its sibling clone tests.
#[cfg(feature = "parquet")]
#[test]
fn a_directory_with_parts_and_no_manifest_refuses_under_every_create_mode() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("damaged");
    {
        let db = Database::open_with(uri(&path), writable()).unwrap();
        db.connect().unwrap().execute("CREATE (:Part)").unwrap();
        db.checkpoint().unwrap();
    }
    fs::remove_file(path.join("manifest.json")).unwrap();

    for create in [CreateMode::IfMissing, CreateMode::MustExist] {
        let err = open_err(
            uri(&path),
            OpenOptions {
                create,
                ..writable()
            },
        );
        assert!(
            matches!(&err, Error::Storage(msg) if msg.contains("manifest.json")),
            "the damaged store refuses under {create:?}, got: {err}"
        );
        assert!(
            path.join("nodes").exists() || path.join("relationships").exists(),
            "no part was swept by the refused open"
        );
    }

    // The entry is there, so the create-only open refuses on existence.
    let err = open_err(
        uri(&path),
        OpenOptions {
            create: CreateMode::MustNotExist,
            ..writable()
        },
    );
    assert!(
        matches!(&err, Error::DestinationExists { .. }),
        "expected the typed destination-exists refusal, got: {err}"
    );
}
