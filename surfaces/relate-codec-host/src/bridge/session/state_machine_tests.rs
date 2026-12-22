use std::path::Path;
use std::time::{Duration, Instant};

use relate::folder_codec::CodecError;
use relate_wire::codec::{CodecRequest, SelectResult};

use super::*;
use crate::child;
use crate::testkit::{sh_fixture, wait_until};

const CALL_BUDGET: Duration = Duration::from_secs(10);

fn spawn_test_session(dir: &Path, name: &str, body: &str) -> Session {
    let exe = sh_fixture(dir, name, body);
    Session::spawn(child::isolated_command(&exe, dir), "test-codec".into()).unwrap()
}

#[test]
fn slot_transitions_between_running_stopped_and_latched() {
    let dir = tempfile::tempdir().unwrap();
    let t0 = Instant::now();
    let mut slot = Slot::new(spawn_test_session(dir.path(), "s0.sh", "read -r _\n"));

    let mut run_keep = |outcome: Result<Option<u32>, CallError>| {
        slot.run(
            t0,
            || unreachable!("live session must not respawn"),
            |_| outcome,
        )
    };
    assert!(matches!(run_keep(Ok(Some(1))), Ok(Some(1))));
    assert!(matches!(run_keep(Ok(None)), Ok(None)));
    assert!(matches!(
        run_keep(Err(CallError::Refused(CodecError::unsupported("no")))),
        Err(SlotError::Call(CallError::Refused(_)))
    ));
    assert!(matches!(
        run_keep(Err(CallError::Unsent("too big".into()))),
        Err(SlotError::Call(CallError::Unsent(_)))
    ));
    assert!(matches!(
        run_keep(Err(CallError::CacheMiss("evicted".into()))),
        Err(SlotError::Call(CallError::CacheMiss(_)))
    ));
    assert!(matches!(slot, Slot::Running { ref respawns, .. } if respawns.is_empty()));

    let broken = slot.run::<()>(
        t0,
        || unreachable!("still live before call"),
        |_| Err(CallError::Broken("boom".into())),
    );
    assert!(matches!(
        broken,
        Err(SlotError::Call(CallError::Broken(ref m))) if m == "boom"
    ));
    assert!(matches!(slot, Slot::Stopped { ref respawns } if respawns.is_empty()));

    let failed_respawn = slot.run::<()>(
        t0,
        || Err("digest mismatch".into()),
        |_| unreachable!("spawn failed"),
    );
    assert!(matches!(
        failed_respawn,
        Err(SlotError::Respawn(ref m)) if m == "digest mismatch"
    ));
    assert!(matches!(slot, Slot::Stopped { ref respawns } if respawns.len() == 1));

    for i in 1..RESPAWN_BUDGET {
        let name = format!("s{i}.sh");
        let res = slot.run(
            t0,
            || Ok(spawn_test_session(dir.path(), &name, "read -r _\n")),
            |_| Err::<(), _>(CallError::Broken("crash".into())),
        );
        assert!(matches!(res, Err(SlotError::Call(CallError::Broken(_)))));
    }
    assert!(matches!(slot, Slot::Stopped { ref respawns } if respawns.len() == RESPAWN_BUDGET));

    let latched = slot.run::<()>(
        t0,
        || unreachable!("budget exhausted"),
        |_| unreachable!("budget exhausted"),
    );
    assert!(matches!(latched, Err(SlotError::Latched)));
    assert!(matches!(slot, Slot::Latched));
    assert!(!slot.is_live());

    let still_latched = slot.run::<()>(
        t0 + RESPAWN_WINDOW + Duration::from_secs(1),
        || unreachable!("latched slot stays latched"),
        |_| unreachable!("latched slot stays latched"),
    );
    assert!(matches!(still_latched, Err(SlotError::Latched)));
    assert!(matches!(slot, Slot::Latched));
}

#[test]
fn slot_prunes_expired_respawns_and_latches_when_exited_session_hits_budget() {
    let dir = tempfile::tempdir().unwrap();
    let t0 = Instant::now();
    let mut slot = Slot::Stopped {
        respawns: vec![t0; RESPAWN_BUDGET],
    };

    let after_window = t0 + RESPAWN_WINDOW;
    let recovered = slot.run(
        after_window,
        || Ok(spawn_test_session(dir.path(), "fast_exit.sh", "exit 0\n")),
        |_| Ok(42u32),
    );
    assert!(matches!(recovered, Ok(42)));
    assert!(matches!(slot, Slot::Running { ref respawns, .. } if respawns.len() == 1));

    wait_until(|| !slot.is_live(), "slot child exits");
    assert!(matches!(slot, Slot::Stopped { ref respawns } if respawns.len() == 1));

    let mut running_at_budget = Slot::Running {
        session: spawn_test_session(dir.path(), "exit_now.sh", "exit 0\n"),
        respawns: vec![after_window; RESPAWN_BUDGET],
    };
    wait_until(|| !running_at_budget.is_live(), "budgeted slot child exits");
    let latched = running_at_budget.run::<()>(
        after_window,
        || unreachable!("must latch without spawning"),
        |_| unreachable!("must latch without calling"),
    );
    assert!(matches!(latched, Err(SlotError::Latched)));
    assert!(matches!(running_at_budget, Slot::Latched));
}

#[test]
fn session_transitions_from_live_to_torn_down_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();

    let mut session = spawn_test_session(dir.path(), "idle.sh", "read -r _\n");
    assert!(matches!(session.state, SessionState::Live { .. }));
    assert!(session.with_cache(|_| ()).is_some());
    assert!(session.usable());
    session.shut_down(Shutdown::Kill);
    assert!(matches!(session.state, SessionState::TornDown));
    assert!(session.with_cache(|_| ()).is_none());
    assert!(!session.usable());
    session.shut_down(Shutdown::Close);
    session.shut_down(Shutdown::Kill);
    let err = session.exchange::<SelectResult>(&CodecRequest::select(&[], None), CALL_BUDGET);
    assert!(matches!(
        err,
        Err(CallError::Broken(ref m)) if m == "the codec closed its input before 'select'"
    ));
    assert!(matches!(session.state, SessionState::TornDown));

    let mut exiting = spawn_test_session(dir.path(), "exit_soon.sh", "exit 0\n");
    wait_until(|| !exiting.usable(), "session child exits");
    assert!(matches!(exiting.state, SessionState::TornDown));
    exiting.shut_down(Shutdown::Close);
    assert!(matches!(exiting.state, SessionState::TornDown));
}
