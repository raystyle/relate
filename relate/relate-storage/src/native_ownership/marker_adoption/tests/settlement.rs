//! The settlement driver's own pins: the racing concurrent first
//! opens, the deterministic between-probes resolution twins, and the
//! one acceptance every racing leg is held to (ADR-0738's
//! concurrent-first-open handling). The deterministic classification,
//! guard and composition pins live in the parent module, beside the
//! fixtures both share.

use super::*;
use super::{
    assert_lost_loudly, materialize_pre_adr0084_store, open_writable, relabel_dir_to_legacy,
    relabel_to_legacy,
};

#[test]
fn a_racing_adoption_that_renames_the_guard_away_reprobes_instead_of_failing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(open_writable(&root));
    relabel_to_legacy(&root, &root.join("wal"));

    // This open's probe sees the legacy shape: a writer to guard.
    let AdoptionPolicy::Owed(before) = adoption_policy(&root).unwrap() else {
        panic!("the legacy shape owes adoption work");
    };
    assert!(matches!(before.writer.adoption(), MarkerVerdict::Proceed));

    // The racing first open finishes the whole adoption, renaming the
    // legacy writer lease this open's guard derived from away.
    adopt_legacy_markers(&root).unwrap();

    // The guard verdict for the shape the probe saw is raced — not the
    // raw missing-file error the leg used to fail the open with.
    assert!(matches!(
        writer_guard(&root, MarkerVerdict::Proceed).unwrap(),
        GuardOutcome::Raced
    ));

    // The loser's own leg completes against the finished store.
    adopt_legacy_markers(&root).unwrap();
    assert_eq!(std::fs::read(root.join(LOCK_MARKER)).unwrap(), ROOT_ROLE);
    assert!(!root.join(LEGACY_WRITER_LEASE).exists());
}

/// A refusal that resolves during the re-probe budget — the straddle
/// phantom: a probe whose two lstats straddled a racing adoption's
/// rename reports both spellings of a family the disk never carried
/// together. The remembered refusal never speaks; the driver re-probes,
/// finds the racing work finished, and completes. The between-probes
/// hook of the production leg's own entry resolves the phantom after
/// the first refused probe — the deterministic handshake for what a
/// racing rename does mid-budget, through the wiring the open path
/// runs.
#[test]
fn a_refusal_that_resolves_during_the_reprobe_never_speaks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(open_writable(&root));
    relabel_to_legacy(&root, &root.join("wal"));
    // The phantom: the adopted lock planted beside the legacy one, the
    // shape a straddled probe manufactured.
    std::fs::write(root.join(LOCK_MARKER), ROOT_ROLE).unwrap();
    let mut resolved = false;

    adopt_legacy_markers_between_probes(&root, || {
        assert!(!resolved, "the hook runs once, after the refused probe");
        resolved = true;
        std::fs::remove_file(root.join(LEGACY_LOCK_MARKER)).unwrap();
    })
    .unwrap();

    // The hook ran, so the first probe refused the phantom — and the
    // leg completed anyway: the resolved refusal never spoke.
    assert!(resolved, "the phantom was present when the leg started");
    assert_eq!(std::fs::read(root.join(LOCK_MARKER)).unwrap(), ROOT_ROLE);
    assert!(root.join(WRITER_LEASE).is_file());
    assert!(!root.join(LEGACY_LOCK_MARKER).exists());
    assert!(!root.join(LEGACY_WRITER_LEASE).exists());
}

/// The read-only twin of the resolution pin: the same straddled
/// phantom, resolved by the racing writable adoption mid-budget, on the
/// read-only leg's own settlement — through the leg's own per-directory
/// wiring, never a re-spelled closure — the remembered hand repair
/// never speaks, and the resolved store then passes the leg end to end.
#[test]
fn a_readonly_refusal_that_resolves_during_the_reprobe_never_speaks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(open_writable(&root));
    // Relabel only the root pair — the WAL directory stays adopted, so
    // the read-only leg's second probe is clean and the phantom is the
    // root's alone.
    relabel_dir_to_legacy(&root, LEGACY_ROOT_ROLE);
    // The phantom: the adopted lock planted beside the legacy one.
    std::fs::write(root.join(LOCK_MARKER), ROOT_ROLE).unwrap();
    let mut resolved = false;

    refuse_unadopted_dir_between_probes(&root, || {
        assert!(!resolved, "the hook runs once, after the refused probe");
        resolved = true;
        // The racing writable adoption finishing the store: the
        // writer first, the phantom's lock last, so every probeable
        // intermediate stays refused or finishes.
        std::fs::rename(root.join(LEGACY_WRITER_LEASE), root.join(WRITER_LEASE)).unwrap();
        std::fs::remove_file(root.join(LEGACY_LOCK_MARKER)).unwrap();
    })
    .unwrap();

    assert!(resolved, "the phantom was present when the leg started");
    // The resolved store passes the leg itself, end to end.
    super::refuse_unadopted_legacy_markers(&root, &root.join("wal")).unwrap();
}

/// Concurrent first opens on one legacy store: both legs race to adopt,
/// the guard serializes them, and the loser re-probes the raced guard —
/// finding the winner's finished work — instead of failing on a lease
/// file the winner renamed away. Both legs finish; the store lands
/// fully adopted with one spelling.
#[test]
fn concurrent_first_opens_both_adopt_or_find_the_adoption_finished() {
    for _ in 0..8 {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        drop(open_writable(&root));
        relabel_to_legacy(&root, &root.join("wal"));

        let raced = std::thread::scope(|scope| {
            let first = scope.spawn(|| adopt_legacy_markers(&root));
            let second = scope.spawn(|| adopt_legacy_markers(&root));
            (first.join().unwrap(), second.join().unwrap())
        });
        // Both legs complete, or a leg whose final probe straddled the
        // other's rename loses to the remembered repair refusal (the
        // retry the next open runs) — never an error about a vanished
        // file. The end state is adopted either way.
        assert_lost_loudly([raced.0, raced.1].into_iter().filter_map(|leg| leg.err()));

        assert_eq!(std::fs::read(root.join(LOCK_MARKER)).unwrap(), ROOT_ROLE);
        assert!(root.join(WRITER_LEASE).is_file());
        assert!(!root.join(LEGACY_LOCK_MARKER).exists());
        assert!(!root.join(LEGACY_WRITER_LEASE).exists());
    }
}

/// The pre-ADR-0136 shape's concurrent first opens — a legacy lock
/// marker with no lease file at either spelling, so no guard exists:
/// the reconciliation inside the unguarded attempt turns the loser's
/// mid-adoption rename failure into a re-probe (the racing open
/// finished the work) instead of an open error, so both opens complete
/// and the store adopts once.
#[test]
fn concurrent_first_opens_of_a_pre_marker_store_serialize_through_the_reprobe() {
    for _ in 0..8 {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        materialize_pre_adr0084_store(&root);
        std::fs::write(root.join(LEGACY_LOCK_MARKER), b"").unwrap();
        std::fs::write(root.join("wal").join(LEGACY_LOCK_MARKER), LEGACY_WAL_ROLE).unwrap();

        let raced = std::thread::scope(|scope| {
            let first = scope.spawn(|| adopt_legacy_markers(&root));
            let second = scope.spawn(|| adopt_legacy_markers(&root));
            (first.join().unwrap(), second.join().unwrap())
        });
        assert_lost_loudly([raced.0, raced.1].into_iter().filter_map(|leg| leg.err()));

        assert!(!root.join(LEGACY_LOCK_MARKER).exists(), "adopted once");
        assert!(root.join(LOCK_MARKER).is_file());
    }
}

/// The reporter's shape: two concurrent writable first opens of one
/// legacy store. One adopts and holds the writer lease for its life;
/// the other must refuse with the typed single-writer `Locked` — never
/// an error about a legacy lease file the winner renamed away — and
/// both the store's adoption and the loser's retry after the winner
/// closes come out clean.
#[test]
fn concurrent_writable_first_opens_refuse_the_loser_locked_not_broken() {
    for _ in 0..8 {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        drop(open_writable(&root));
        relabel_to_legacy(&root, &root.join("wal"));

        let (first, second) = std::thread::scope(|scope| {
            let first =
                scope.spawn(|| parse_uri_opening(root.to_str().unwrap(), None, None, false));
            let second =
                scope.spawn(|| parse_uri_opening(root.to_str().unwrap(), None, None, false));
            (first.join().unwrap(), second.join().unwrap())
        });
        let (winner, loser) = match (first, second) {
            (Ok(target), Err(err)) | (Err(err), Ok(target)) => (target, err),
            (first, second) => {
                panic!("exactly one concurrent open must win: {first:?} {second:?}")
            }
        };
        // The loser's refusal is one of the two legitimate losses — the
        // shared acceptance's classes (a leg lost loudly, never to a
        // vanished file) — and the retry below clears it.
        assert_lost_loudly([loser]);
        drop(winner);

        // The loser retries cleanly once the winner has closed, and the
        // store the winner adopted is spelled once.
        drop(open_writable(&root));
        assert_eq!(std::fs::read(root.join(LOCK_MARKER)).unwrap(), ROOT_ROLE);
        assert!(!root.join(LEGACY_WRITER_LEASE).exists());
    }
}
