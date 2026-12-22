//! WAL state-machine property suite (ADR-0268).
//!
//! Drives `proptest-state-machine`'s [`prop_state_machine!`] macro over the
//! reference model in [`proptest_support::wal_model`]: every case is a random
//! interleaving of the WAL transitions — [`AppendCommit`], [`Rotate`],
//! [`Sync`], [`Checkpoint`] (a real publication), [`Reload`], a power cut and a
//! kill inside a step — applied both to a real `Wal` on a
//! `MemoryVfs` and to the pure [`WalReferenceModel`]. After every transition
//! the harness asserts the real WAL's canonical state (LSN, resident-record
//! digest, live segment count) equals the model's prediction, so any divergence
//! is reported with the transition sequence that produced it.
//!
//! The macro expands to a `proptest!` case whose input is the model's
//! `sequential_strategy`, and `StateMachineTest::test_sequential` calls
//! `check_invariants` after each transition — that is what makes the model/real
//! agreement a per-transition assertion rather than an end-of-run check.
//!
//! Case count comes from [`proptest_support::config`] (256, the pinned
//! default); the length range `1..=MAX_TRANSITIONS` allows up to 64 sequential
//! transitions per case. The lower bound is 1 because `proptest-state-machine`
//! 0.8 panics with a `max_size - 1` underflow when the sequential size range
//! can sample 0, so a 0 lower bound would panic; see the note in
//! [`proptest_support::wal_model`].
//!
//! [`AppendCommit`]: proptest_support::wal_model::WalTransition::AppendCommit
//! [`Rotate`]: proptest_support::wal_model::WalTransition::Rotate
//! [`Sync`]: proptest_support::wal_model::WalTransition::Sync
//! [`Checkpoint`]: proptest_support::wal_model::WalTransition::Checkpoint
//! [`Reload`]: proptest_support::wal_model::WalTransition::Reload
//! [`WalReferenceModel`]: proptest_support::wal_model::WalReferenceModel

mod proptest_support;

use proptest_support::wal_model::WalStateMachineTest;

/// Upper bound on the number of transitions in a single case. Long enough to
/// hit multi-rotation, checkpoint, and reload sequences; short enough to keep
/// a case cheap under the 256-case budget.
const MAX_TRANSITIONS: usize = 64;

proptest_state_machine::prop_state_machine! {
    #![proptest_config(proptest_support::config())]

    #[test]
    fn wal_state_machine(sequential 1..=MAX_TRANSITIONS => WalStateMachineTest);
}

/// After a power cut the digest is cut at the checkpoint LSN, but every commit
/// above the pin is still compared: with one commit below the pin and one
/// above it, the model's digest holds exactly the one above, and the real WAL
/// on the cut image agrees (the harness asserts the equality at each step).
#[test]
fn a_power_cut_compares_every_commit_above_the_pin() {
    use proptest_state_machine::{ReferenceStateMachine, StateMachineTest};
    use proptest_support::wal_model::{op_digest, WalModelState, WalReferenceModel, WalTransition};
    use relate_executor::RedoOp;

    let node = |id| {
        vec![RedoOp::CreateNode {
            id,
            labels: Default::default(),
            properties: Default::default(),
        }]
    };
    let steps = [
        WalTransition::AppendCommit(node(0)),
        WalTransition::Rotate,
        WalTransition::Checkpoint,
        WalTransition::AppendCommit(node(1)),
        WalTransition::PowerCut,
    ];
    let mut model = WalModelState::empty();
    let mut sut = WalStateMachineTest::init_test(&model);
    for step in steps {
        model = WalReferenceModel::apply(model, &step);
        sut = WalStateMachineTest::apply(sut, &model, step);
        WalStateMachineTest::check_invariants(&sut, &model);
    }
    assert!(!model.layout_known(), "the cut made the layout unknown");
    assert_eq!(
        model.canonical().op_digest,
        op_digest(&node(1)),
        "only the commit above the pin is compared after the cut"
    );
    assert_eq!(model.canonical().lsn, 2);
}

/// Every budget a `Killed` step draws is below the mutating calls the step
/// makes, so the process always dies inside it: the constants are the fewest
/// calls a step was measured making (a fresh WAL, a later commit, a commit in
/// a rotated segment, a barrier, a rotation of a segment holding records).
#[test]
fn a_kill_budget_is_always_spent_inside_its_step() {
    use proptest_support::wal_model::{APPEND_CALLS, ROTATE_CALLS, SYNC_CALLS};
    use relate_executor::RedoOp;
    use relate_storage::{MemoryVfs, Vfs, Wal};
    use relate_test_support::crash_vfs::CrashVfs;
    use std::sync::Arc;

    let crash = CrashVfs::over(Arc::new(MemoryVfs::new()), true);
    let vfs: Arc<dyn Vfs> = Arc::clone(&crash) as _;
    let mut wal = Wal::open(vfs, "wal", 0).expect("open");
    let node = |id| {
        vec![RedoOp::CreateNode {
            id,
            labels: Default::default(),
            properties: Default::default(),
        }]
    };
    let mut seen = crash.trace().len();
    let mut calls = || {
        let now = crash.trace().len();
        let made = now - seen;
        seen = now;
        made
    };
    let mut appends = Vec::new();
    wal.append_commit(1, &node(1)).expect("append");
    appends.push(calls());
    wal.append_commit(2, &node(2)).expect("append");
    appends.push(calls());
    wal.sync().expect("sync");
    let sync = calls();
    wal.rotate().expect("rotate");
    let rotate = calls();
    wal.append_commit(3, &node(3)).expect("append");
    appends.push(calls());
    wal.rotate().expect("rotate");
    let rotate_again = calls();
    assert!(
        appends.iter().all(|made| *made >= APPEND_CALLS),
        "{appends:?}"
    );
    assert!(sync >= SYNC_CALLS, "{sync}");
    assert!(
        rotate.min(rotate_again) >= ROTATE_CALLS,
        "{rotate} {rotate_again}"
    );
}
