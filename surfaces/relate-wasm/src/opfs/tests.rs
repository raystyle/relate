//! Fake-handle persistence tests. The slot pool's catalog and `Vfs`
//! semantics (the prefix-family rename among them) are plain Rust and
//! run natively on every target; the `Database`-level persistence trio
//! runs under Node's wasm runner, and the browser smoke covers the real
//! sync-access handles.

use relate::Error;
#[cfg(target_arch = "wasm32")]
use relate::{Database, OpenOptions, Value};
use relate_storage::{Vfs, VfsOpen};
#[cfg(target_arch = "wasm32")]
use std::sync::Arc;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test;

use super::fake::Pool;
use super::vfs::OpfsVfs;

/// Plant the legacy sidecar tree a pre-rename store carries: the
/// manifest and a WAL segment under `.cypherlite/`, plus a schema-mirror
/// file — no bare `.cypherlite` entry, the implicit-directory shape.
fn legacy_sidecar_tree(vfs: &OpfsVfs) {
    let files = [
        (
            ".cypherlite/manifest.json",
            &b"{\"codec\":\"markdown\"}"[..],
        ),
        (".cypherlite/wal/00000001.log", b"segment"),
        (".cypherlite/schema/schema.cypher", b""),
    ];
    for (path, bytes) in files {
        let mut file = vfs.open(path, VfsOpen::create_new()).unwrap();
        file.write_all(bytes).unwrap();
    }
}

/// A directory rename re-keys the whole prefix family, not one entry:
/// the legacy engine directory (an implicit directory — children only,
/// no bare `.cypherlite` key) moves to `.relate/` with every child and
/// its bytes, so a pre-rename OPFS vault adopts through the engine's
/// `Vfs::rename` (ADR-0623) instead of erroring on the missing bare key
/// or splitting the store.
#[test]
fn a_directory_rename_moves_every_child_of_the_family() {
    let pool = Pool::new(8);
    let vfs = pool.open();
    legacy_sidecar_tree(&vfs);

    vfs.rename(".cypherlite", ".relate").unwrap();

    assert!(vfs.exists(".relate/manifest.json").unwrap());
    assert!(vfs.exists(".relate/wal/00000001.log").unwrap());
    assert!(vfs.exists(".relate/schema/schema.cypher").unwrap());
    assert!(vfs.metadata(".relate").unwrap().is_dir());
    assert!(!vfs.exists(".cypherlite/manifest.json").unwrap());
    assert!(!vfs.exists(".cypherlite").unwrap());

    // The bytes survived the move: the manifest reads back through the
    // new key with its slot's content intact.
    let mut file = vfs
        .open(".relate/manifest.json", VfsOpen::read_only())
        .unwrap();
    let mut buf = vec![0u8; b"{\"codec\":\"markdown\"}".len()];
    file.read_exact(&mut buf).unwrap();
    assert_eq!(buf, b"{\"codec\":\"markdown\"}");
}

/// A rename with a bare entry and prefixed children — the mixed shape —
/// moves both, and an untouched sibling outside the family stays put.
#[test]
fn a_rename_of_a_bare_entry_moves_it_with_its_children() {
    let pool = Pool::new(8);
    let vfs = pool.open();
    let mut marker = vfs.open("dir", VfsOpen::create_new()).unwrap();
    marker.write_all(b"marker").unwrap();
    let mut child = vfs.open("dir/child.txt", VfsOpen::create_new()).unwrap();
    child.write_all(b"child").unwrap();
    let mut other = vfs.open("other/file.txt", VfsOpen::create_new()).unwrap();
    other.write_all(b"other").unwrap();

    vfs.rename("dir", "moved").unwrap();

    assert!(vfs.exists("moved").unwrap());
    assert!(vfs.exists("moved/child.txt").unwrap());
    assert!(!vfs.exists("dir").unwrap());
    assert!(!vfs.exists("dir/child.txt").unwrap());
    assert!(vfs.exists("other/file.txt").unwrap());
}

/// A rename of a name with neither a bare entry nor prefixed children
/// fails closed through the missing-name error, like every backend's
/// `rename` — never a silent no-op.
#[test]
fn a_rename_of_a_missing_name_fails_closed() {
    let pool = Pool::new(4);
    let vfs = pool.open();
    let err = vfs
        .rename(".cypherlite", ".relate")
        .expect_err("nothing to rename");
    assert!(
        matches!(err, Error::Io(ref msg) if msg.contains("missing .cypherlite")),
        "{err}"
    );
}

/// A rename that cannot commit leaves the catalog exactly as it was
/// (the staged-mutation discipline): both spellings keep their keys,
/// nothing half-moves.
#[test]
fn a_failed_rename_leaves_the_catalog_untouched() {
    let pool = Pool::new(8);
    let vfs = pool.open();
    legacy_sidecar_tree(&vfs);
    // The persisted catalog before the refused flush — decoded through
    // the catalog's own reader, so the pin asks about the bytes on the
    // slot, not the live in-memory maps.
    let before = super::catalog::read_catalog(&*pool.catalog).unwrap();
    pool.catalog.fail_flush();

    let err = vfs
        .rename(".cypherlite", ".relate")
        .expect_err("the catalog flush must fail");
    assert!(
        matches!(err, Error::Storage(ref msg) if msg.contains("catalog flush failed")),
        "{err}"
    );
    assert!(vfs.exists(".cypherlite/manifest.json").unwrap());
    assert!(vfs.exists(".cypherlite/wal/00000001.log").unwrap());
    assert!(!vfs.exists(".relate/manifest.json").unwrap());
    assert!(!vfs.exists(".relate").unwrap());
    // The persisted catalog survived: the staged-mutation discipline
    // must hold on the SLOT, not only in the live entries — a decode of
    // the catalog after the refused flush finds the pre-rename
    // generation, never the half-published new one.
    let persisted = super::catalog::read_catalog(&*pool.catalog).unwrap();
    assert_eq!(
        persisted, before,
        "the persisted catalog survived the refused flush"
    );
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen_test]
fn reopen_replays_a_committed_node() {
    let pool = Pool::new(8);
    {
        let vfs = Arc::new(pool.open());
        let db = Database::open_vfs(vfs as Arc<dyn Vfs>, OpenOptions::default()).unwrap();
        let mut conn = db.connect().unwrap();
        conn.execute("CREATE (:Kept {k: 1})").unwrap();
    }
    let vfs = Arc::new(pool.open());
    let db = Database::open_vfs(vfs as Arc<dyn Vfs>, OpenOptions::default()).unwrap();
    let mut conn = db.connect().unwrap();
    let found = conn.execute("MATCH (n:Kept) RETURN count(n) AS c").unwrap();
    assert_eq!(found.rows[0][0], Value::Int(1));
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen_test]
fn pool_exhaustion_is_a_storage_error() {
    let vfs = Pool::new(1).open();
    vfs.open("a", VfsOpen::create_truncate()).unwrap();
    let err = match vfs.open("b", VfsOpen::create_truncate()) {
        Ok(_) => panic!("second file should exhaust the pool"),
        Err(err) => err,
    };
    assert!(
        matches!(err, Error::Storage(ref msg) if msg.contains("slot pool exhausted")),
        "{err}"
    );
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen_test]
fn catalog_flush_failure_is_a_storage_error() {
    let pool = Pool::new(4);
    pool.catalog.fail_flush();
    let vfs = pool.open();
    let err = match vfs.open("a", VfsOpen::create_truncate()) {
        Ok(_) => panic!("catalog flush should fail"),
        Err(err) => err,
    };
    assert!(
        matches!(err, Error::Storage(ref msg) if msg.contains("catalog flush failed")),
        "{err}"
    );
    assert!(!vfs.exists("a").unwrap());
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen_test]
fn a_store_naming_an_extension_codec_refuses_naming_it_and_the_surface() {
    let pool = Pool::new(8);
    let vfs = Arc::new(pool.open());
    let mut file = vfs
        .open("relate.yaml", VfsOpen::create_new())
        .expect("the config file");
    file.write_all(b"version: 1\nfolder:\n  codec: lines\n")
        .unwrap();
    drop(file);
    match Database::open_vfs(vfs as Arc<dyn Vfs>, OpenOptions::default()) {
        Err(Error::CodecUnresolved(err)) => {
            assert_eq!(err.name(), "lines");
            assert!(err.to_string().contains("the wasm surface"), "{err}");
        }
        Err(other) => panic!("another error: {other}"),
        Ok(_) => panic!("a wasm open resolved an extension codec"),
    }
}
