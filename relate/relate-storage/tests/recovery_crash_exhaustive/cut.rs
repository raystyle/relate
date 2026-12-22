//! The power-cut tier (ADR-0985): sequences over [`CUT_ALPHABET`], where a
//! cut continues the store on the pessimistic image as a new epoch, so every
//! later crash point is judged against a model rebased to what the cut image
//! recovers to.

use relate_storage::SnapshotCodecKind;
use relate_test_support::crash_vfs::PersistenceBound;

use crate::driver::{self, crash_depth, explore_all_counted};
use crate::explain;
use crate::oracle::{check_image, Ctx, Depth, Disk, Kind};
use crate::sut::{epoch_steps, ops_for, Run, Shape, Step, Stop, CUT_ALPHABET, CUT_POLICY};

/// The sequence-length bound of the cut sweep: the one-epoch sweep's `N`
/// (the cut alphabet is one step wider, and the sweep still measures a few
/// seconds at N=4).
fn cut_depth() -> usize {
    crash_depth()
}

/// INV-DUR-1 R1, INV-DUR-3(2) and the INV-DUR-3(3) image predicates for every
/// crash image of every sequence up to `N` steps that may power-cut and
/// continue: a commit lost in a cut never reappears (the salted ops make a
/// resurrected frame a state mismatch), and every listed defect is seen only
/// through its own epoch's steps.
#[test]
fn inv_dur_1_every_crash_point_after_a_power_cut_bounded() {
    let n = cut_depth();
    let bound = PersistenceBound::default();
    let (found, stops) =
        explore_all_counted(CUT_ALPHABET, n, Disk::Memory, &bound, Depth::Recovery);
    eprintln!(
        "INV-DUR-1 power cut N={n}: {} retained findings, stopped sequences {stops:?}",
        found.len()
    );
    // A cut image with an unexplained manifest, or that does not open, is a
    // finding of the shorter sequence; one that recovers to other than the
    // model's prefix is H1's hole (the driver checks its sequence says so).
    let cut_stops: Vec<_> = stops
        .keys()
        .filter(|stop| !matches!(stop, Stop::StalePin | Stop::CutRecoveredElsewhere))
        .collect();
    assert!(
        cut_stops.is_empty(),
        "sequences stopped at a cut: {stops:?}"
    );
    driver::assert_only_expected_failures(&found, n, &bound);
}

/// A rotation before a cut does not explain a hole after it: the explainer
/// sees only the steps of the current epoch.
#[test]
fn inv_dur_3_canary_a_rotation_before_a_cut_is_not_the_cause_after_it() {
    use Step::*;
    let steps = [AppendA, RotateRelaxed, AppendA, PowerCut, AppendA, Sync];
    assert!(explain::uses_relaxed_rotation(&steps));
    assert!(!explain::uses_relaxed_rotation(epoch_steps(&steps)));
    assert_eq!(epoch_steps(&steps), &[AppendA, Sync]);
    assert_eq!(epoch_steps(&[AppendA, Sync]), &[AppendA, Sync]);
}

/// A barriered commit survives a cut; an unbarriered one is gone; the store
/// keeps appending at the next LSN.
#[test]
fn inv_dur_1_a_cut_keeps_the_barriered_prefix_and_the_store_continues() {
    let mut run = Run::on_memory(SnapshotCodecKind::Json);
    for step in [Step::AppendA, Step::Sync, Step::AppendB, Step::PowerCut] {
        run.apply(step);
    }
    assert!(run.stopped().is_none());
    let lsns: Vec<u64> = run.model.commits.iter().map(|c| c.lsn).collect();
    assert_eq!(lsns, [1], "the unbarriered commit is lost in the cut");
    run.apply(Step::AppendB);
    run.apply(Step::Sync);
    run.apply(Step::Restart);
    let lsns: Vec<u64> = run.model.commits.iter().map(|c| c.lsn).collect();
    assert_eq!(lsns, [1, 2], "the next commit continues at the next LSN");
}

/// Negative control: a model that carried the lost commit's ops (epoch 0)
/// across the cut is told apart from the store, whose frame holds epoch 1's.
#[test]
fn inv_dur_1_canary_a_resurrected_frame_is_a_state_mismatch() {
    let mut run = Run::on_memory(SnapshotCodecKind::Json);
    for step in [Step::AppendA, Step::PowerCut, Step::AppendA, Step::Sync] {
        run.apply(step);
    }
    assert_ne!(ops_for(Shape::A, 1, 0), ops_for(Shape::A, 1, 1));
    let trace = run.vfs.trace();
    let mut model = run.model.clone();
    model.commits[0].ops = ops_for(Shape::A, 1, 0);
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
        &relate_test_support::crash_vfs::Persistence::Kill,
        &CUT_POLICY,
        &mut crate::oracle::Seen::default(),
    )
    .expect_err("the store holds epoch 1's frame, the edited model epoch 0's");
    assert!(finding.kinds.contains(&Kind::StateMismatch), "{finding:?}");
}

/// A checkpoint after a recovery that brought a recycled segment back never
/// replays a commit its snapshot already holds: with the commit's frame
/// surviving the segment closes at its LSN (the pin is the store's LSN), and
/// with the frame lost (the live restart adopted the segment as synced, H8)
/// the pin is the WAL tip under a snapshot holding the commit but no frame is
/// left to replay. Either way the pin is the store's LSN and the images before
/// and after the recycle open to the one node (applied once).
#[test]
fn inv_dur_1_a_checkpoint_after_a_recovered_recycle_does_not_apply_a_commit_twice() {
    use Step::*;
    for steps in [
        vec![AppendA, Sync, Checkpoint, PowerCut],
        vec![AppendA, Sync, Restart, Checkpoint, PowerCut],
        vec![AppendA, Restart, Checkpoint, PowerCut],
    ] {
        let mut run = Run::on_memory(SnapshotCodecKind::Json);
        for step in &steps {
            run.apply(*step);
        }
        assert!(run.stopped().is_none(), "{steps:?}");
        let published = run.checkpoint_the_live_graph();
        assert_eq!(published.pin, published.head, "{steps:?}");
        let expected = crate::state_support::state_json(&run.model.prefix_graph(published.head));
        for (name, img) in [
            ("before the recycle", published.before_recycle),
            ("after the recycle", published.after_recycle),
        ] {
            let (graph, _) = crate::oracle::open_image(&img, SnapshotCodecKind::Json)
                .unwrap_or_else(|e| panic!("{steps:?} {name}: {e}"));
            assert_eq!(
                crate::state_support::state_json(&graph),
                expected,
                "{steps:?} {name}: one node, applied once"
            );
        }
    }
}

/// A checkpoint after a recovery over a frameless closed tail pins the WAL
/// tip (the checkpoint's LSN), not a frameless row, so the run does not stop.
#[test]
fn inv_dur_1_a_checkpoint_after_a_recovered_recycle_is_not_a_stale_pin() {
    use Step::*;
    let mut run = Run::on_memory(SnapshotCodecKind::Json);
    for step in [AppendA, Restart, Checkpoint, PowerCut] {
        run.apply(step);
    }
    assert_eq!(run.stopped(), None);
    run.apply(Checkpoint);
    assert_eq!(run.stopped(), None);
}
