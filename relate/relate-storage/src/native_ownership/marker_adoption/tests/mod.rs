//! ADR-0738's adoption pins: the per-file classification (rename, retype,
//! both-spellings refusal, torn-window resume), the guard (a live
//! pre-rename writer fails `Locked`), the composition into the writable
//! open and the reset, the read-only refusal, and the structural-safety
//! sites' both-spelling sight (the nested-owner scan, the ancestor
//! check).

use super::super::identity::{LEGACY_ROOT_ROLE, LEGACY_WAL_ROLE, ROOT_ROLE, WAL_ROLE};
use super::super::{
    reject_nested, scan_nested_databases, NestedScanOp, WalExemption, LEGACY_LOCK_MARKER,
    LEGACY_WRITER_LEASE, LOCK_MARKER, WRITER_LEASE,
};
use super::*;

mod settlement;
use crate::{adopt_native_default_wal, parse_uri_opening, reset_uri};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Relabel one directory's marker pair to the pre-rename spelling — the
/// loop body every legacy fixture shares, split out so a test can
/// relabel the root alone (a phantom whose WAL directory stays
/// adopted).
fn relabel_dir_to_legacy(dir: &Path, role: &[u8]) {
    std::fs::rename(dir.join(LOCK_MARKER), dir.join(LEGACY_LOCK_MARKER)).unwrap();
    std::fs::write(dir.join(LEGACY_LOCK_MARKER), role).unwrap();
    std::fs::rename(dir.join(WRITER_LEASE), dir.join(LEGACY_WRITER_LEASE)).unwrap();
}

/// The two-leg concurrent pins' one acceptance, over the legs that
/// lost: a losing leg lost loudly — to the typed single-writer lock
/// (the other leg's guard was still held when this one's budget ended)
/// or to the remembered repair refusal (this leg's final probe
/// straddled the other's rename; the next open retries it) — never an
/// error about a lease file or marker that no longer exists.
fn assert_lost_loudly(legs: impl IntoIterator<Item = crate::Error>) {
    for e in legs {
        assert!(
            matches!(e, crate::Error::Locked(_)) || is_marker_refusal(&e),
            "a losing leg names the held lease or a repair, never a vanished file: {e:?}"
        );
    }
}

/// The honest legacy shape — the pattern the sidecar adoption's tests
/// use: build a real store with the current engine, then relabel its
/// marker files to the pre-rename spelling and role bytes. `wal` is the
/// store's WAL directory — the classic direct `wal/` child, or a
/// markdown store's engine WAL before its sidecar tree is renamed.
fn relabel_to_legacy(root: &Path, wal: &Path) {
    relabel_dir_to_legacy(root, LEGACY_ROOT_ROLE);
    relabel_dir_to_legacy(wal, LEGACY_WAL_ROLE);
}

fn open_writable(root: &Path) -> crate::StoreTarget {
    parse_uri_opening(root.to_str().unwrap(), None, None, false).unwrap()
}

fn open_readonly(root: &Path) -> crate::Result<crate::StoreTarget> {
    parse_uri_opening(root.to_str().unwrap(), None, None, true)
}

/// Materialize the pre-ADR-0097 fixture store at `root` — the
/// proven-loadable markerless shape (manifest, snapshot, WAL segment)
/// the empty-marker and offline-adoption pins build on. The third user
/// is `native_ownership::tests`' pre-ADR recovery pin.
pub(crate) fn materialize_pre_adr0084_store(root: &Path) {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pre_adr0084_default_wal");
    std::fs::create_dir_all(root.join("wal")).unwrap();
    for name in ["manifest.json", "graph.json", "wal/00000001.log"] {
        std::fs::copy(fixture.join(name), root.join(name)).unwrap();
    }
}

#[test]
fn writable_open_adopts_legacy_markers_and_retypes_roles() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(open_writable(&root));
    relabel_to_legacy(&root, &root.join("wal"));
    #[cfg(unix)]
    let legacy_inode = std::fs::metadata(root.join(LEGACY_LOCK_MARKER))
        .unwrap()
        .ino();

    let probed = parse_uri_opening(root.to_str().unwrap(), None, None, false);
    drop(probed.unwrap());

    // Both directories: renamed, retyped, single spelling.
    assert_eq!(std::fs::read(root.join(LOCK_MARKER)).unwrap(), ROOT_ROLE);
    assert_eq!(
        std::fs::read(root.join("wal").join(LOCK_MARKER)).unwrap(),
        WAL_ROLE
    );
    assert!(root.join(WRITER_LEASE).is_file());
    assert!(root.join("wal").join(WRITER_LEASE).is_file());
    for legacy in [
        root.join(LEGACY_LOCK_MARKER),
        root.join(LEGACY_WRITER_LEASE),
        root.join("wal").join(LEGACY_LOCK_MARKER),
        root.join("wal").join(LEGACY_WRITER_LEASE),
    ] {
        assert!(!legacy.exists(), "{legacy:?} must be adopted away");
    }
    // A rename, never a replace: the identity inode survives adoption.
    #[cfg(unix)]
    assert_eq!(
        std::fs::metadata(root.join(LOCK_MARKER)).unwrap().ino(),
        legacy_inode
    );
}

#[test]
fn empty_legacy_markers_adopt_without_a_retype() {
    // The pre-ADR-0097 fixture shape (manifest-proved root, real WAL
    // segment) carrying an empty legacy root marker: the pre-rename
    // binary's untyped-marker store. An empty WAL marker is not that
    // store's shape — the wal marker stays typed.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    materialize_pre_adr0084_store(&root);
    std::fs::write(root.join(LEGACY_LOCK_MARKER), b"").unwrap();
    std::fs::write(root.join(LEGACY_WRITER_LEASE), b"").unwrap();
    std::fs::write(root.join("wal").join(LEGACY_LOCK_MARKER), LEGACY_WAL_ROLE).unwrap();
    std::fs::write(root.join("wal").join(LEGACY_WRITER_LEASE), b"").unwrap();

    drop(open_writable(&root));

    // The root's empty marker is renamed and stays empty (the open
    // path never writes a role for an evidenced root); the typed WAL
    // role retypes.
    assert_eq!(std::fs::read(root.join(LOCK_MARKER)).unwrap(), b"");
    assert_eq!(
        std::fs::read(root.join("wal").join(LOCK_MARKER)).unwrap(),
        WAL_ROLE
    );
    assert!(!root.join(LEGACY_LOCK_MARKER).exists());
    assert!(!root.join("wal").join(LEGACY_LOCK_MARKER).exists());
    assert!(root.join(WRITER_LEASE).is_file());
}

#[test]
fn adoption_refuses_foreign_role_bytes_before_any_rename() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(open_writable(&root));
    relabel_to_legacy(&root, &root.join("wal"));
    std::fs::write(root.join(LEGACY_LOCK_MARKER), b"foreign role bytes").unwrap();

    let err = parse_uri_opening(root.to_str().unwrap(), None, None, false)
        .expect_err("foreign bytes must refuse the open");
    assert!(matches!(err, Error::Storage(ref msg) if msg.contains("wrong or malformed lock role")));
    // Fail-before-mutation: the legacy file keeps its bytes, the
    // adopted spelling is not planted.
    assert_eq!(
        std::fs::read(root.join(LEGACY_LOCK_MARKER)).unwrap(),
        b"foreign role bytes"
    );
    assert!(!root.join(LOCK_MARKER).exists());
}

#[test]
fn both_spellings_refuse_with_the_hand_repair() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(open_writable(&root));
    relabel_to_legacy(&root, &root.join("wal"));
    // The mixed shape a hand-interrupted migration leaves: the adopted
    // lock beside the legacy one.
    std::fs::write(root.join(LOCK_MARKER), ROOT_ROLE).unwrap();

    let err = parse_uri_opening(root.to_str().unwrap(), None, None, false)
        .expect_err("both spellings must refuse the open");
    assert!(
        matches!(err, Error::Storage(ref msg) if msg.contains("delete the stale legacy marker")),
        "{err}"
    );
    assert!(
        root.join(LEGACY_LOCK_MARKER).is_file(),
        "refused, not renamed"
    );
}

#[test]
fn a_live_legacy_writer_fails_the_adoption_locked() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(open_writable(&root));
    relabel_to_legacy(&root, &root.join("wal"));

    // A pre-rename writer (another process holding the legacy lease):
    // the adoption's guard must surface its contention as `Locked`,
    // not rename the store underneath it.
    let guard = NativeVfs::lock_existing_writer_lease(&root, LEGACY_WRITER_LEASE).unwrap();
    let err = parse_uri_opening(root.to_str().unwrap(), None, None, false)
        .expect_err("a live legacy writer must fail the open");
    assert!(matches!(err, Error::Locked(_)), "{err}");
    assert!(root.join(LEGACY_LOCK_MARKER).is_file());
    drop(guard);

    drop(open_writable(&root));
    assert_eq!(std::fs::read(root.join(LOCK_MARKER)).unwrap(), ROOT_ROLE);
}

#[test]
fn torn_window_resume_retypes_legacy_bytes_under_the_adopted_name() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(open_writable(&root));
    relabel_to_legacy(&root, &root.join("wal"));
    // The crash shape between the rename and the retype: the adopted
    // name already carries the legacy bytes, nothing legacy remains.
    for (sub, role) in [(None, LEGACY_ROOT_ROLE), (Some("wal"), LEGACY_WAL_ROLE)] {
        let at = |name: &str| sub.map_or_else(|| root.join(name), |s| root.join(s).join(name));
        std::fs::rename(at(LEGACY_LOCK_MARKER), at(LOCK_MARKER)).unwrap();
        assert_eq!(std::fs::read(at(LOCK_MARKER)).unwrap(), role);
        std::fs::rename(at(LEGACY_WRITER_LEASE), at(WRITER_LEASE)).unwrap();
    }

    drop(open_writable(&root));

    assert_eq!(std::fs::read(root.join(LOCK_MARKER)).unwrap(), ROOT_ROLE);
    assert_eq!(
        std::fs::read(root.join("wal").join(LOCK_MARKER)).unwrap(),
        WAL_ROLE
    );
}

#[test]
fn readonly_refuses_unadopted_store_naming_the_writable_repair() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(open_writable(&root));
    relabel_to_legacy(&root, &root.join("wal"));

    let err = open_readonly(&root).expect_err("read-only never adopts an un-adopted store");
    assert!(
        matches!(err, Error::Storage(ref msg)
            if msg.contains("open it writable once to adopt")),
        "{err}"
    );

    // The named repair: one writable open adopts, read-only proceeds.
    drop(open_writable(&root));
    drop(open_readonly(&root).expect("an adopted store opens read-only"));
}

#[test]
fn readonly_refuses_both_spellings_with_the_hand_repair() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(open_writable(&root));
    relabel_to_legacy(&root, &root.join("wal"));
    // Plant the adopted lock beside the legacy one, the mixed shape a
    // hand-interrupted migration leaves.
    std::fs::write(root.join(LOCK_MARKER), ROOT_ROLE).unwrap();

    let err = open_readonly(&root).expect_err("both spellings must refuse read-only too");
    assert!(
        matches!(err, Error::Storage(ref msg) if msg.contains("delete the stale legacy marker")),
        "{err}"
    );
}

#[test]
fn reset_adopts_the_legacy_markers_before_creating_new_ones() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(open_writable(&root));
    relabel_to_legacy(&root, &root.join("wal"));

    reset_uri(root.to_str().unwrap(), None).unwrap();

    // Without the composed adoption, reset's marker creation would
    // plant the adopted spelling beside the legacy one and brick every
    // later open with the both-spellings refusal.
    assert!(!root.join(LEGACY_LOCK_MARKER).exists());
    assert!(!root.join("wal").join(LEGACY_LOCK_MARKER).exists());
    drop(open_writable(&root));
    assert_eq!(std::fs::read(root.join(LOCK_MARKER)).unwrap(), ROOT_ROLE);
}

#[test]
fn offline_default_wal_adoption_adopts_legacy_markers_first() {
    // The pre-ADR-0097 fixture: a markerless store whose direct WAL
    // needs the offline ownership adoption — carrying legacy markers,
    // the shape a store last touched before the rename has.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    materialize_pre_adr0084_store(&root);
    std::fs::write(root.join(LEGACY_LOCK_MARKER), LEGACY_ROOT_ROLE).unwrap();
    std::fs::write(root.join(LEGACY_WRITER_LEASE), b"").unwrap();

    adopt_native_default_wal(&root).unwrap();

    assert_eq!(std::fs::read(root.join(LOCK_MARKER)).unwrap(), ROOT_ROLE);
    assert_eq!(
        std::fs::read(root.join("wal").join(LOCK_MARKER)).unwrap(),
        WAL_ROLE
    );
    assert!(!root.join(LEGACY_LOCK_MARKER).exists());
    assert!(!root.join(LEGACY_WRITER_LEASE).exists());
    assert!(root.join(WRITER_LEASE).is_file());
}

#[test]
fn nested_scan_sees_an_unadopted_child_at_both_spellings() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("parent");
    let upper_legacy = LEGACY_LOCK_MARKER.to_ascii_uppercase();
    for name in [LEGACY_LOCK_MARKER, upper_legacy.as_str()] {
        let child = parent.join("child");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(child.join(name), LEGACY_ROOT_ROLE).unwrap();

        let err = scan_nested_databases(&parent, WalExemption::Unset, NestedScanOp::Open)
            .expect_err("an un-adopted child stays visible to the scan");
        assert!(
            matches!(err, Error::Storage(ref msg) if msg.starts_with("open refuses nested database identity ")),
            "{err}"
        );
        std::fs::remove_dir_all(&parent).unwrap();
    }
}

#[test]
fn one_writable_open_adopts_a_full_legacy_layout() {
    // The combined real legacy shape — the sequencing pin behind
    // `adopt_legacy_layout` (ADR-0738 + ADR-0623): a markdown store
    // whose sidecar tree AND markers all still carry the pre-rename
    // spellings, exactly the bytes a store last touched by a pre-rename
    // binary carries, adopts everything through one writable open. The
    // markers must adopt first: the engine-directory adoption's
    // writer-lease guard would otherwise create `.relate.writer` beside
    // the un-adopted `.cypherlite.writer` — the both-spellings refusal
    // bricking every later open.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vault");
    let target = crate::parse_uri_with_options(
        root.to_str().unwrap(),
        None,
        Some(crate::codec::SnapshotCodecKind::Markdown),
    )
    .unwrap();
    let (graph, wal) = crate::open_store::<relate_executor::Graph>(&target).unwrap();
    crate::checkpoint_with_lsn(&target, &graph, wal.lsn, None).unwrap();
    drop((graph, wal));
    drop(target);
    // Relabel the root pair and the engine-WAL pair to legacy, then
    // the sidecar tree itself: the legacy store's exact shape.
    let engine_wal = root.join(crate::codec::sidecar::WAL_DIR);
    relabel_to_legacy(&root, &engine_wal);
    std::fs::rename(
        root.join(crate::codec::sidecar::ENGINE_DIR),
        root.join(crate::codec::sidecar::LEGACY_ENGINE_DIR),
    )
    .unwrap();

    drop(open_writable(&root));

    // The sidecar tree adopted back to `.relate/`, the root markers
    // renamed and retyped, and the WAL markers inside the moved tree
    // adopted in place — one spelling left anywhere.
    assert!(root.join(crate::codec::sidecar::MANIFEST).is_file());
    assert!(!root.join(crate::codec::sidecar::LEGACY_ENGINE_DIR).exists());
    assert_eq!(std::fs::read(root.join(LOCK_MARKER)).unwrap(), ROOT_ROLE);
    assert_eq!(
        std::fs::read(root.join(crate::codec::sidecar::WAL_DIR).join(LOCK_MARKER)).unwrap(),
        WAL_ROLE
    );
    for legacy in [
        root.join(LEGACY_LOCK_MARKER),
        root.join(crate::codec::sidecar::WAL_DIR)
            .join(LEGACY_LOCK_MARKER),
    ] {
        assert!(!legacy.exists(), "{legacy:?} must be adopted away");
    }
}

#[test]
fn ancestor_check_sees_an_unadopted_store_at_both_spellings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    for name in [LOCK_MARKER, LEGACY_LOCK_MARKER] {
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(name), ROOT_ROLE).unwrap();
        let child = root.join("child");

        let err = reject_nested(&child)
            .expect_err("an ancestor store's marker must refuse the nested path");
        assert!(
            matches!(err, Error::Storage(ref msg)
                if msg.contains("nested under persistent storage identity")),
            "{err}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
