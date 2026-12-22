//! Bounded-exhaustive crash model for the WAL and checkpoint publication
//! (INV-DUR-1, INV-DUR-2, INV-DUR-3; ADR-0966).
//!
//! The driver enumerates every sequence of at most `N` steps over the
//! alphabet in [`sut::ALPHABET`] (two append shapes, a barrier, a barriered
//! and a relaxed rotation, the checkpoint publication, a restart). For each
//! sequence it treats every mutating VFS call of the last step as a crash
//! point and, at each, every crash image inside the stated
//! [`PersistenceBound`] under both values of the one trusted-base knob
//! (`EntryDurability`), for the Parquet and JSON codecs (the sampled tier also
//! covers the markdown vault, see [`sampled`]), on a
//! recorded-trace crash VFS over `MemoryVfs` (and, for a smaller bound, over
//! a real directory through `NativeVfs`).
//!
//! The expected recovered state is the model's own record: the manifest bytes
//! each checkpoint published give the checkpoint LSN `c(I)` of an image, the
//! bytes each commit frame wrote give the frames complete in it, and the
//! prefix of commits above `c(I)` whose frames are all complete is what
//! recovery must reproduce. The WAL scanner is never asked what an image
//! holds.
//!
//! # Bound
//!
//! - Sequences: all of length `0..=N`; `N` is `RELATE_CRASH_DEPTH` (default
//!   [`driver::DEFAULT_DEPTH`]).
//! - Crash points: every mutating VFS call (create, write, resize, sync,
//!   barrier, rename, remove, directory sync) of the sequence's last step,
//!   and of the creating open for the empty sequence.
//! - Images: `Kill`, `PowerLoss`, a tear at `{1, len/2, len-1}` of each
//!   pending write, every subset of at most two pending directory
//!   operations; `ZeroFill` only in the tests that name it.
//! - Gaps: op values (one fixed value per shape), the markdown vault outside
//!   the sampled tier (and there only with named nodes and under a bound
//!   without torn writes), the rkyv, structured folder and bundle codecs, the
//!   path-open store layout, Windows.
//!
//! # Confirmed defects
//!
//! [`explain::EXPECTED_FAILURES`] lists every defect the model confirmed. They
//! are not fixed here. A finding is accepted only when its image shows a
//! listed defect's signature, and a listed defect that stops reproducing
//! fails its test, so the list can only shrink.

#[path = "../state_support/mod.rs"]
mod state_support;

mod cut;
mod driver;
mod explain;
mod facts;
mod oracle;
mod sampled;
mod sut;

use std::sync::Arc;
use std::time::Instant;

use driver::{crash_depth, explore, explore_all, Located};
use explain::{ExpectedFailure, Hyp, EXPECTED_FAILURES};
use oracle::Finding;
use oracle::{check_image, Ctx, Depth, Disk, Invariant, Kind, Seen};
use relate_storage::{open_store, SnapshotCodecKind, StoreTarget};
use relate_test_support::crash_vfs::{
    CrashImage, CrashVfs, DirOrderBound, Persistence, PersistenceBound,
};
use state_support::state_json;
use std::collections::BTreeSet;
use sut::{kill_image, Run, Step, KILL_POLICY};

pub(crate) fn no_tear_no_reorder() -> PersistenceBound {
    PersistenceBound {
        torn: false,
        dir_order: DirOrderBound::RenamesOnly,
        zero_fill: false,
    }
}

/// The native-lane bound plus the opt-in zero-fill crash kind: H3 needs
/// nothing else, and tears and reorderings add images without adding to it.
fn zero_fill_bound() -> PersistenceBound {
    PersistenceBound {
        zero_fill: true,
        ..no_tear_no_reorder()
    }
}

/// A red run says what to do: the stale-entry message and the unexplained
/// finding both end with the remediation block.
#[test]
fn the_stale_message_ends_with_the_remediation() {
    let entry = &EXPECTED_FAILURES[0];
    let text = explain::stale_message(&[(entry, "no longer seen".to_string())]);
    for part in ["Why it is a rule:", "How to fix:", "Escalate when:"] {
        assert!(text.contains(part), "{text}");
    }
}

/// INV-DUR-1 R1, INV-DUR-3(2) and the INV-DUR-3(3) image predicates (and the
/// INV-DUR-3(3) no-hole rule of the barriered rotation) for every
/// crash image of every sequence up to `N` steps, on the memory disk.
#[test]
fn inv_dur_1_every_crash_point_bounded() {
    let n = crash_depth();
    let started = Instant::now();
    let bound = PersistenceBound::default();
    let found = explore_all(n, Disk::Memory, &bound, Depth::Recovery);
    eprintln!(
        "INV-DUR-1 memory N={n}: {} retained findings, all expected, {:?}",
        found.len(),
        started.elapsed()
    );
    driver::assert_only_expected_failures(&found, n, &bound);
    assert_barriered_rotation_leaves_no_hole(&found);
}

/// INV-DUR-3(3): with the barriered rotation only, no complete frame survives
/// above a missing one when syncing a file persists its entry; the hole of the
/// relaxed rotation is H1, the hole after a restart is H8, and under strict
/// POSIX a lost directory entry (H2) makes holes too. It judges the findings
/// of the default-bound sweep above: one enumeration serves both invariants.
fn assert_barriered_rotation_leaves_no_hole(found: &[driver::Located]) {
    let holes: Vec<_> = found
        .iter()
        .filter(|l| l.finding.kinds.contains(&Kind::SuffixHole))
        .filter(|l| oracle::entries_persist(&l.finding.policy))
        .filter(|l| l.hyp != Some(Hyp::H8))
        .filter(|l| !l.steps.contains(&Step::RotateRelaxed))
        .collect();
    assert!(holes.is_empty(), "INV-DUR-3(3): {:?}", holes.first());
}

/// INV-DUR-1 R3: the same enumeration on a real directory through
/// `NativeVfs`, with every clean image also reopened natively.
#[test]
fn inv_dur_1_native_vfs_crash_points_bounded() {
    let n = crash_depth().min(2);
    let started = Instant::now();
    let root = tempfile::tempdir().expect("native root");
    let bound = no_tear_no_reorder();
    let found = explore_all(n, Disk::Native(root.path()), &bound, Depth::Recovery);
    eprintln!(
        "INV-DUR-1 native N={n}: {} findings, {:?}",
        found.len(),
        started.elapsed()
    );
    driver::assert_only_expected_failures(&found, n, &bound);
}

/// INV-DUR-2 I1/I2 (opening a recovered store is a byte fixpoint) and I3 (a
/// crash at every mutating call of the recovery open recovers the same
/// state), for every crash image of every sequence up to `N` steps.
#[test]
fn inv_dur_2_open_is_a_fixpoint_and_a_crash_inside_it_recovers_bounded() {
    let n = crash_depth().min(3);
    let started = Instant::now();
    let bound = PersistenceBound::default();
    let found = explore_all(n, Disk::Memory, &bound, Depth::Fixpoint);
    eprintln!(
        "INV-DUR-2 N={n}: {} findings, {:?}",
        found.len(),
        started.elapsed()
    );
    let fixpoint: Vec<_> = found
        .iter()
        .filter(|l| {
            l.finding
                .kinds
                .iter()
                .any(|kind| kind.invariant() == Invariant::Dur2)
        })
        .filter(|l| l.hyp.is_none())
        .collect();
    assert!(
        fixpoint.is_empty(),
        "INV-DUR-2: {} unexplained findings; first: {:?}",
        fixpoint.len(),
        fixpoint.first()
    );
    driver::assert_only_expected_failures(&found, n, &bound);
}

/// INV-DUR-3(1): a WAL segment is removed only after the manifest covering
/// its commits is durable, at every removal of every sequence up to `N`.
#[test]
fn inv_dur_3_recycle_follows_durable_publication_bounded() {
    let found = explore_all(
        crash_depth(),
        Disk::Memory,
        &no_tear_no_reorder(),
        Depth::Recovery,
    );
    let early: Vec<_> = found
        .iter()
        .filter(|l| l.finding.kinds.contains(&Kind::RecycleBeforePublication))
        .collect();
    assert!(early.is_empty(), "INV-DUR-3(1): {:?}", early.first());
}

/// Whether the shortest trace of a listed defect still shows it. An entry
/// that does not apply (codec not compiled) counts as reproducing.
fn reproduces(entry: &ExpectedFailure) -> bool {
    let bound = if entry.zero_fill {
        zero_fill_bound()
    } else {
        PersistenceBound::default()
    };
    if !entry.applies(entry.minimal.len(), &bound) {
        return true;
    }
    let found = explore(
        entry.minimal,
        entry.codec,
        Disk::Memory,
        &bound,
        Depth::Recovery,
        &mut Seen::default(),
    );
    found.iter().any(|l| {
        l.hyp == Some(entry.hypothesis)
            && (!entry.strict_posix_only || !oracle::entries_persist(&l.finding.policy))
    })
}

/// The shortest trace of a listed defect still shows it. Each entry's test
/// reads only its own entry; when one fails, the message names every entry
/// that no longer reproduces, since one fix can retire several.
fn assert_reproduces(entry: &ExpectedFailure) {
    if reproduces(entry) {
        return;
    }
    let stale: Vec<_> = EXPECTED_FAILURES
        .iter()
        .filter(|candidate| !reproduces(candidate))
        .map(|candidate| {
            (
                candidate,
                format!(
                    "{} (minimal trace {:?})",
                    candidate.summary, candidate.minimal
                ),
            )
        })
        .collect();
    panic!("{}", explain::stale_message(&stale));
}

fn entry(hyp: Hyp) -> &'static ExpectedFailure {
    EXPECTED_FAILURES
        .iter()
        .find(|e| e.hypothesis == hyp)
        .unwrap_or_else(|| panic!("{hyp:?} is not in EXPECTED_FAILURES"))
}

/// H1 (INV-DUR-3): `[AppendA, RotateRelaxed, AppendA, Sync]` loses commit 1
/// and keeps commit 2.
#[test]
fn inv_dur_3_h1_relaxed_rotation_hole_confirmed() {
    assert_reproduces(entry(Hyp::H1));
}

/// H8 (INV-DUR-3): after a live restart the adopted segment is treated as
/// synced, so `[AppendA, Restart, Rotate, AppendA, Sync]` loses commit 1 and
/// keeps commit 2.
#[test]
fn inv_dur_3_h8_reopened_segment_assumed_synced_confirmed() {
    assert_reproduces(entry(Hyp::H8));
}

/// Under strict POSIX the barriered commit of
/// `[AppendA, Sync]` directory-syncs the WAL directory.
#[test]
fn inv_dur_1_new_segment_entry_is_directory_synced() {
    let mut run = Run::on_memory(SnapshotCodecKind::Json);
    run.apply(Step::AppendA);
    run.apply(Step::Sync);
    run.apply(Step::Rotate);
    run.apply(Step::Checkpoint);
    let synced_wal = run.vfs.trace().iter().any(
        |e| matches!(e, relate_test_support::crash_vfs::VfsEvent::DirSync { dir } if dir == SnapshotCodecKind::Json.wal_dir()),
    );
    assert!(
        synced_wal,
        "INV-DUR-1: a directory sync of the WAL directory now exists"
    );
}

/// When syncing a file persists its entry, the trace recovers every barriered commit.
#[test]
fn inv_dur_1_append_sync_recovers_when_entries_persist() {
    let found = explore(
        &[Step::AppendA, Step::Sync],
        SnapshotCodecKind::Json,
        Disk::Memory,
        &PersistenceBound::default(),
        Depth::Recovery,
        &mut Seen::default(),
    );
    let strict_free: Vec<_> = found
        .iter()
        .filter(|l| oracle::entries_persist(&l.finding.policy))
        .filter(|l| l.hyp != Some(Hyp::H8))
        .collect();
    assert!(strict_free.is_empty(), "{:?}", strict_free.first());
}

/// H3 (INV-DUR-1): a zero-filled unsynced tail of the active segment fails
/// the open (opt-in crash kind).
#[test]
fn inv_dur_1_h3_zero_filled_tail_confirmed() {
    assert_reproduces(entry(Hyp::H3));
}

/// INV-DUR-1: every crash image of the creating open — including one cut
/// between creating the first segment and writing its magic — recovers.
#[test]
fn inv_dur_1_a_torn_first_segment_creation_recovers_empty() {
    let found = explore(
        &[],
        SnapshotCodecKind::Json,
        Disk::Memory,
        &PersistenceBound::default(),
        Depth::Recovery,
        &mut Seen::default(),
    );
    assert!(
        found.is_empty(),
        "INV-DUR-1: {} finding(s); first: {:#?}",
        found.len(),
        found.first()
    );
}

/// Two relaxed rotations can leave an empty closed segment below the highest;
/// the open skips it as frameless and recovers the commits before it.
#[test]
fn inv_dur_1_an_empty_closed_segment_recovers() {
    let found = explore(
        &[
            Step::AppendA,
            Step::RotateRelaxed,
            Step::AppendA,
            Step::RotateRelaxed,
        ],
        SnapshotCodecKind::Json,
        Disk::Memory,
        &PersistenceBound::default(),
        Depth::Recovery,
        &mut Seen::default(),
    );
    if let Some(bad) = found
        .iter()
        .find(|l| l.hyp.is_none() || l.finding.kinds.contains(&Kind::OpenFailed))
    {
        panic!("an empty closed segment failed to recover: {bad:#?}");
    }
}

/// Every expected failure names the tracking record it waits on.
#[test]
fn inv_dur_1_expected_failures_name_their_ticket_field() {
    for entry in &EXPECTED_FAILURES {
        assert!(
            entry.ticket.starts_with("REL8-"),
            "{:?} has no tracking record",
            entry.hypothesis
        );
        assert!(!entry.summary.is_empty());
    }
}

/// INV-DUR-1 negative control: the oracle reports a mismatch when the model's
/// record of a commit differs from what the image holds.
#[test]
fn inv_dur_1_oracle_detects_a_wrong_recovered_state() {
    let mut run = Run::on_memory(SnapshotCodecKind::Json);
    run.apply(Step::AppendA);
    run.apply(Step::Sync);
    let trace = run.vfs.trace();
    let mut model = run.model.clone();
    model.commits[0].ops = sut::ops_for(sut::Shape::B, 1, 0);
    let ctx = Ctx {
        model: &model,
        trace: &trace,
        codec: SnapshotCodecKind::Json,
        depth: Depth::Recovery,
        disk: Disk::Memory,
    };
    let finding = check_image(
        &ctx,
        trace.len(),
        &Persistence::Kill,
        &KILL_POLICY,
        &mut Seen::default(),
    )
    .expect_err("a model that disagrees with the image must be reported");
    assert!(finding.kinds.contains(&Kind::StateMismatch), "{finding:?}");
}

/// INV-DUR-1 R2 and INV-DUR-2 I4: a flipped byte in a closed segment fails the
/// open with a typed storage error naming the segment, twice the same, and
/// leaves every byte as it was.
#[test]
fn inv_dur_1_corrupt_images_fail_closed() {
    let mut run = Run::on_memory(SnapshotCodecKind::Json);
    for step in [
        Step::AppendA,
        Step::AppendA,
        Step::Rotate,
        Step::AppendA,
        Step::Sync,
    ] {
        run.apply(step);
    }
    let healthy = kill_image(&run.vfs);
    let mut files = healthy
        .iter()
        .map(|(p, b)| (p.to_string(), b.to_vec()))
        .collect::<std::collections::BTreeMap<_, _>>();
    let (path, off, _) = run.model.commits[0]
        .writes
        .last()
        .expect("payload write")
        .clone();
    files.get_mut(&path).expect("segment")[off as usize + 3] ^= 0xff;
    let corrupt = CrashImage::new(files);
    let mut errors = Vec::new();
    for _ in 0..2 {
        let vfs = CrashVfs::over_image(&corrupt, true).expect("seed");
        let target =
            StoreTarget::from_vfs_with_codec(Arc::clone(&vfs) as _, SnapshotCodecKind::Json)
                .expect("target");
        let err = match open_store::<relate_executor::Graph>(&target) {
            Ok(_) => panic!("INV-DUR-1 R2: a corrupt closed segment opened"),
            Err(err) => err,
        };
        assert!(matches!(err, relate_core::Error::Storage(_)), "{err:?}");
        let after = kill_image(&vfs);
        assert!(
            after.iter().eq(corrupt.iter()),
            "a failed open changed bytes"
        );
        errors.push(err.to_string());
    }
    assert_eq!(errors[0], errors[1], "INV-DUR-2 I4: the two opens differ");
}

/// INV-DUR-1: the recovered state of a clean kill is every commit.
#[test]
fn inv_dur_1_a_killed_store_recovers_every_written_commit() {
    let mut run = Run::on_memory(SnapshotCodecKind::Json);
    for step in [Step::AppendA, Step::AppendB, Step::Rotate, Step::AppendA] {
        run.apply(step);
    }
    let img = kill_image(&run.vfs);
    let (graph, _) = oracle::open_image(&img, SnapshotCodecKind::Json).expect("open");
    assert_eq!(state_json(&graph), state_json(&run.model.prefix_graph(3)));
}

/// A strict-POSIX finding of `kind` on the healthy image of `[AppendA, Sync]`,
/// and the verdict the classifier gives it.
fn classify_synthetic(kind: Kind) -> (Located, Option<Hyp>) {
    let mut run = Run::on_memory(SnapshotCodecKind::Json);
    run.apply(Step::AppendA);
    run.apply(Step::Sync);
    let trace = run.vfs.trace();
    let ctx = Ctx {
        model: &run.model,
        trace: &trace,
        codec: SnapshotCodecKind::Json,
        depth: Depth::Recovery,
        disk: Disk::Memory,
    };
    let finding = Finding {
        kinds: BTreeSet::from([kind]),
        detail: "synthetic".into(),
        codec: SnapshotCodecKind::Json,
        policy: driver::POLICIES[1],
        persistence: Persistence::Kill,
        at: trace.len(),
        inner: None,
    };
    let hyp = explain::explain(&ctx, &[Step::AppendA, Step::Sync], &finding);
    let located = Located {
        steps: vec![Step::AppendA, Step::Sync],
        finding,
        hyp,
    };
    (located, hyp)
}

/// Canary: a strict-POSIX INV-DUR-2 fixpoint finding is not H2's shape and
/// must stay unexplained, not be attributed to the lost directory entry.
#[test]
fn inv_dur_2_canary_strict_posix_fixpoint_finding_is_unexplained() {
    assert_eq!(classify_synthetic(Kind::OpenNotFixpoint).1, None);
    assert_eq!(classify_synthetic(Kind::CrashInsideOpen).1, None);
}

/// Canary: a strict-POSIX recycle-ordering finding (no crash image) is
/// unexplained.
#[test]
fn inv_dur_1_canary_strict_posix_non_image_finding_is_unexplained() {
    assert_eq!(classify_synthetic(Kind::RecycleBeforePublication).1, None);
}

/// Canary: an image verdict that does not reproduce on the recorded trace
/// (what a native-only failure looks like to the in-memory replay) is not H2.
#[test]
fn inv_dur_1_canary_strict_posix_irreproducible_finding_is_unexplained() {
    assert_eq!(classify_synthetic(Kind::StateMismatch).1, None);
}

/// Canary: the sweep fails on an unexplained strict-POSIX finding.
#[test]
#[should_panic(expected = "unexplained findings")]
fn inv_dur_2_canary_sweep_fails_on_an_unexplained_strict_posix_finding() {
    let (located, _) = classify_synthetic(Kind::OpenNotFixpoint);
    driver::assert_only_expected_failures(&[located], 3, &PersistenceBound::default());
}

/// The sequence's run and the first finding `explore` reports for it that
/// the classifier attributes to `hyp`.
fn listed_finding(steps: &[Step], hyp: Hyp, bound: &PersistenceBound) -> (Run, Finding) {
    let found = explore(
        steps,
        SnapshotCodecKind::Json,
        Disk::Memory,
        bound,
        Depth::Recovery,
        &mut Seen::default(),
    );
    let finding = found
        .into_iter()
        .find(|l| l.hyp == Some(hyp))
        .unwrap_or_else(|| panic!("{hyp:?} does not reproduce on {steps:?}"))
        .finding;
    let mut run = Run::on_memory(SnapshotCodecKind::Json);
    for step in steps {
        run.apply(*step);
    }
    (run, finding)
}

fn verdict(run: &Run, steps: &[Step], finding: &Finding) -> Option<Hyp> {
    let trace = run.vfs.trace();
    let ctx = Ctx {
        model: &run.model,
        trace: &trace,
        codec: SnapshotCodecKind::Json,
        depth: Depth::Fixpoint,
        disk: Disk::Memory,
    };
    explain::explain(&ctx, steps, finding)
}

const H1_STEPS: [Step; 4] = [
    Step::AppendA,
    Step::RotateRelaxed,
    Step::AppendA,
    Step::Sync,
];

/// A finding that shows the hole image but carries a kind the hole defects
/// never carry (a recovery that skips the hole *and* changes state again, or
/// a bare state mismatch) is a new failure, not H1/H8.
#[test]
fn inv_dur_3_canary_a_hole_image_with_a_foreign_kind_is_not_h1() {
    let (run, real) = listed_finding(&H1_STEPS, Hyp::H1, &PersistenceBound::default());
    assert_eq!(verdict(&run, &H1_STEPS, &real), Some(Hyp::H1));
    for extra in [
        Kind::OpenNotFixpoint,
        Kind::CrashInsideOpen,
        Kind::OpenFailed,
    ] {
        let mut finding = real.clone();
        finding.kinds.insert(extra);
        assert_eq!(verdict(&run, &H1_STEPS, &finding), None, "{extra:?}");
    }
    let mut no_hole = real.clone();
    no_hole.kinds = BTreeSet::from([Kind::StateMismatch, Kind::BarrieredCommitLost]);
    assert_eq!(verdict(&run, &H1_STEPS, &no_hole), None);
}

/// An INV-DUR-2 finding on the recovery open of a hole image (the open
/// itself misbehaving) is never absorbed as H1 or H8, with or without an
/// inner image.
#[test]
fn inv_dur_2_canary_a_fixpoint_finding_on_a_hole_image_is_not_h1() {
    let (run, real) = listed_finding(&H1_STEPS, Hyp::H1, &PersistenceBound::default());
    for kind in [Kind::OpenNotFixpoint, Kind::CrashInsideOpen] {
        let mut finding = real.clone();
        finding.kinds = BTreeSet::from([Kind::SuffixHole, kind]);
        assert_eq!(verdict(&run, &H1_STEPS, &finding), None, "{kind:?}");
        finding.inner = Some(kill_image(&run.vfs));
        assert_eq!(verdict(&run, &H1_STEPS, &finding), None, "{kind:?} + inner");
    }
}

/// A hole needs the step that causes it: the same image shape from a
/// sequence without a relaxed rotation (H1) or without a rotation after a
/// restart (H8) is a new failure.
#[test]
fn inv_dur_3_canary_a_defect_shape_without_its_enabling_step_is_not_listed() {
    let bound = PersistenceBound::default();
    let (run, real) = listed_finding(&H1_STEPS, Hyp::H1, &bound);
    let plain = [Step::AppendA, Step::Rotate, Step::AppendA, Step::Sync];
    assert_eq!(
        verdict(&run, &plain, &real),
        None,
        "H1 without RotateRelaxed"
    );
    let h8_steps = [
        Step::AppendA,
        Step::Restart,
        Step::Rotate,
        Step::AppendA,
        Step::Sync,
    ];
    let (run8, real8) = listed_finding(&h8_steps, Hyp::H8, &bound);
    assert_eq!(verdict(&run8, &h8_steps, &real8), Some(Hyp::H8));
    let no_rotation = [Step::AppendA, Step::Restart, Step::Sync];
    assert_eq!(
        verdict(&run8, &no_rotation, &real8),
        None,
        "H8 without a rotation"
    );
}

/// Which persistence choices a class covers.
#[derive(Clone, Copy)]
enum Choice {
    Any,
    Torn,
}

/// Every finding of `steps` whose kinds are exactly `kinds` is the H1 hole.
fn assert_class_is_h1(steps: &[Step], kinds: &BTreeSet<Kind>, choice: Choice) {
    let found = explore(
        steps,
        SnapshotCodecKind::Json,
        Disk::Memory,
        &PersistenceBound::default(),
        Depth::Recovery,
        &mut Seen::default(),
    );
    let class: Vec<_> = found
        .iter()
        .filter(|l| &l.finding.kinds == kinds)
        .filter(|l| match choice {
            Choice::Any => true,
            Choice::Torn => matches!(l.finding.persistence, Persistence::Torn { .. }),
        })
        .collect();
    assert!(!class.is_empty(), "{steps:?} shows no {kinds:?} finding");
    for located in class {
        assert_eq!(located.hyp, Some(Hyp::H1), "{:?}", located.finding.detail);
    }
}

/// Class: a relaxed rotation, then a live restart, then the barrier. The
/// first commit sits in the old segment, which the relaxed rotation never
/// barriered; the restart adopts only the new segment, and the barrier covers
/// the second commit alone. The restart sits after the loss, so it is not H8
/// (H8 needs a barriered rotation skipped *because of* the restart).
#[test]
fn inv_dur_3_a_relaxed_rotation_then_restart_hole_is_h1() {
    let steps = [
        Step::AppendA,
        Step::RotateRelaxed,
        Step::AppendA,
        Step::Restart,
        Step::Sync,
    ];
    assert_class_is_h1(
        &steps,
        &BTreeSet::from([
            Kind::StateMismatch,
            Kind::BarrieredCommitLost,
            Kind::SuffixHole,
        ]),
        Choice::Any,
    );
}

/// Class: a relaxed rotation and a torn tail before the barrier. The first
/// commit is unbarriered in the old segment, the second is complete in the
/// new one, the third is torn: recovery replays the second across the hole.
/// No barrier has covered anything yet, so no `BarrieredCommitLost`.
#[test]
fn inv_dur_3_a_relaxed_rotation_hole_beneath_a_torn_tail_is_h1() {
    let steps = [
        Step::AppendA,
        Step::RotateRelaxed,
        Step::AppendA,
        Step::AppendA,
        Step::Sync,
    ];
    assert_class_is_h1(
        &steps,
        &BTreeSet::from([Kind::StateMismatch, Kind::SuffixHole]),
        Choice::Torn,
    );
}

/// Every codec the enumeration covers keeps its WAL where the model's path
/// predicate looks (the vault's is under `.relate/`, the others' at `wal/`).
#[test]
fn inv_dur_1_the_model_finds_each_enumerated_codecs_wal_directory() {
    for codec in driver::sampled_codecs() {
        let model = sut::Model {
            codec,
            ..Default::default()
        };
        assert!(
            model.is_wal_path(&format!("{}/seg.log", codec.wal_dir())),
            "{codec:?}"
        );
        assert!(!model.is_wal_path("seg.log"), "{codec:?}");
    }
}

/// Canary: an image verified clean under one crash policy is checked again
/// under the other, because the open-crash sweep enumerates under the policy.
/// No image today differs by policy alone, so the dedupe set itself is the
/// observable: a key that omitted the policy would hold one entry, not two.
#[test]
fn inv_dur_2_canary_a_clean_image_is_rechecked_under_the_other_policy() {
    let mut run = Run::on_memory(SnapshotCodecKind::Json);
    run.apply(Step::AppendA);
    run.apply(Step::Sync);
    let trace = run.vfs.trace();
    let ctx = Ctx {
        model: &run.model,
        trace: &trace,
        codec: SnapshotCodecKind::Json,
        depth: Depth::Fixpoint,
        disk: Disk::Memory,
    };
    let mut seen = Seen::default();
    for policy in driver::POLICIES {
        // The kill image of a synced store is identical under both policies.
        check_image(&ctx, trace.len(), &Persistence::Kill, &policy, &mut seen)
            .expect("a synced store recovers clean under every policy");
    }
    assert_eq!(
        seen.verified(),
        driver::POLICIES.len(),
        "an image seen under one policy was skipped under another"
    );
    let mut native = Seen::default();
    let root = tempfile::tempdir().expect("native root");
    let native_ctx = Ctx {
        disk: Disk::Native(root.path()),
        ..ctx
    };
    for ctx in [&ctx, &native_ctx] {
        check_image(
            ctx,
            trace.len(),
            &Persistence::Kill,
            &driver::POLICIES[0],
            &mut native,
        )
        .expect("clean");
    }
    assert_eq!(
        native.verified(),
        2,
        "a memory-only check covered a native one"
    );
}

/// The markdown vault's anchor is its sidecar manifest: a fresh store holds
/// the one its creating open published (checkpoint LSN 0), and a checkpoint's
/// publication moves it to the pin.
#[test]
fn inv_dur_3_the_markdown_anchor_names_its_checkpoint() {
    let mut run = Run::on_memory(SnapshotCodecKind::Markdown);
    let fresh = kill_image(&run.vfs);
    assert!(fresh
        .file(SnapshotCodecKind::Markdown.checkpoint_image())
        .is_some());
    assert_eq!(run.model.checkpoint_lsn(&fresh), Ok(0));
    for step in [Step::AppendA, Step::Sync, Step::Checkpoint] {
        run.apply(step);
    }
    assert!(run.stopped().is_none());
    assert_eq!(run.model.checkpoint_lsn(&kill_image(&run.vfs)), Ok(1));
}

/// Negative control: a manifest no checkpoint published is an error, never a
/// guessed LSN, under the vault's anchor too.
#[test]
fn inv_dur_3_canary_a_foreign_markdown_manifest_is_unexplained() {
    let mut run = Run::on_memory(SnapshotCodecKind::Markdown);
    run.apply(Step::AppendA);
    run.apply(Step::Sync);
    let img = kill_image(&run.vfs);
    let foreign = CrashImage::new(img.iter().map(|(path, bytes)| {
        let mut bytes = bytes.to_vec();
        if path == SnapshotCodecKind::Markdown.checkpoint_image() {
            bytes.extend_from_slice(b" ");
        }
        (path.to_string(), bytes)
    }));
    let error = run
        .model
        .checkpoint_lsn(&foreign)
        .expect_err("a foreign manifest");
    assert!(error.contains("no checkpoint published"), "{error}");
}

/// A journal intent naming a checkpoint the run never published is an error;
/// one naming a published checkpoint is the roll-forward the open may take.
#[test]
fn inv_dur_3_a_journal_intent_names_a_published_checkpoint_or_is_unexplained() {
    let mut run = Run::on_memory(SnapshotCodecKind::Markdown);
    for step in [Step::AppendA, Step::Sync, Step::Checkpoint] {
        run.apply(step);
    }
    let intent = |lsn: u64| {
        CrashImage::new([(
            facts::MARKDOWN_JOURNAL_INTENT.to_string(),
            format!("{{\"checkpoint_lsn\":{lsn}}}").into_bytes(),
        )])
    };
    assert_eq!(run.model.roll_forward_lsn(&intent(1)), Ok(Some(1)));
    assert!(run.model.roll_forward_lsn(&intent(7)).is_err());
    assert_eq!(run.model.roll_forward_lsn(&kill_image(&run.vfs)), Ok(None));
    let json = Run::on_memory(SnapshotCodecKind::Json);
    assert_eq!(json.model.roll_forward_lsn(&intent(1)), Ok(None));
}
