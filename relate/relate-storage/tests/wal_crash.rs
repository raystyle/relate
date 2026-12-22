//! Crash-consistency tests under strict POSIX (REL8-3880).
//!
//! Under strict POSIX (`EntryDurability::DirSyncOnly`), syncing a file does
//! NOT persist its parent directory entry. Every newly created WAL segment
//! must have its parent directory synced before acknowledging a commit or
//! barrier, otherwise acknowledged commits vanish on PowerLoss or produce
//! segment holes under DirOrder.

use std::sync::Arc;

use relate_engine_api::RedoOp;
use relate_storage::{MemoryVfs, Wal};
use relate_test_support::crash_vfs::{
    crash_image, materialize_memory, persistence_choices, CrashPolicy, CrashVfs, EntryDurability,
    Persistence, PersistenceBound,
};

fn node_op(id: i64) -> RedoOp {
    RedoOp::CreateNode {
        id,
        labels: Default::default(),
        properties: Default::default(),
    }
}

fn assert_crash_recovery(vfs: &CrashVfs, prefix: &str, expected_lsns: &[u64]) {
    let trace = vfs.trace();
    for policy in [
        CrashPolicy::pessimistic(EntryDurability::DirSyncOnly),
        CrashPolicy::pessimistic(EntryDurability::FileSyncPersists),
    ] {
        let bound = PersistenceBound::default();
        let choices = persistence_choices(&trace, trace.len(), &bound, &policy)
            .expect("persistence choices must enumerate");
        assert!(
            choices.contains(&Persistence::PowerLoss),
            "choices must include PowerLoss"
        );
        for choice in &choices {
            let img =
                crash_image(&trace, trace.len(), choice, &policy).expect("crash image must build");
            let mem = materialize_memory(&img).expect("materialize memory must succeed");
            let wal =
                Wal::open(mem, prefix, 0).expect("crash image must open cleanly without holes");
            let recs = wal.replay(0).expect("replay must succeed");
            let recovered_lsns: Vec<u64> = recs.iter().map(|r| r.lsn).collect();
            assert_eq!(
                recovered_lsns, expected_lsns,
                "under {choice:?} with policy {policy:?}: acknowledged commits must not vanish"
            );
        }
    }
}

#[test]
fn append_sync_persists_first_segment_under_strict_posix() {
    for prefix in ["wal", ""] {
        let inner = Arc::new(MemoryVfs::new());
        let vfs = CrashVfs::over(inner, true);
        let mut wal = Wal::open(Arc::<CrashVfs>::clone(&vfs), prefix, 0).unwrap();
        wal.append_commit(1, &[node_op(1)]).unwrap();
        assert_crash_recovery(&vfs, prefix, &[1]);
    }
}

#[test]
fn append_rotate_append_sync_persists_rotated_segment_under_strict_posix() {
    for prefix in ["wal", ""] {
        let inner = Arc::new(MemoryVfs::new());
        let vfs = CrashVfs::over(inner, true);
        let mut wal = Wal::open(Arc::<CrashVfs>::clone(&vfs), prefix, 0).unwrap();
        wal.append_commit(1, &[node_op(1)]).unwrap();
        wal.rotate().unwrap();
        wal.append_commit(2, &[node_op(2)]).unwrap();
        assert_crash_recovery(&vfs, prefix, &[1, 2]);
    }
}

#[test]
fn relaxed_rotate_syncs_dir_on_first_barrier_under_strict_posix() {
    for prefix in ["wal", ""] {
        let inner = Arc::new(MemoryVfs::new());
        let vfs = CrashVfs::over(inner, true);
        let mut wal = Wal::open(Arc::<CrashVfs>::clone(&vfs), prefix, 0).unwrap();
        wal.append_commit(1, &[node_op(1)]).unwrap();
        wal.rotate_relaxed().unwrap();
        wal.append_commit(2, &[node_op(2)]).unwrap();
        assert_crash_recovery(&vfs, prefix, &[1, 2]);
    }
}

#[test]
fn relaxed_rotate_followed_by_barrier_rotate_syncs_dir_under_strict_posix() {
    for prefix in ["wal", ""] {
        let inner = Arc::new(MemoryVfs::new());
        let vfs = CrashVfs::over(inner, true);
        let mut wal = Wal::open(Arc::<CrashVfs>::clone(&vfs), prefix, 0).unwrap();
        wal.append_commit(1, &[node_op(1)]).unwrap();
        wal.rotate_relaxed().unwrap();
        wal.append_record(2, &[node_op(2)]).unwrap();
        wal.rotate().unwrap();
        assert_crash_recovery(&vfs, prefix, &[1, 2]);
    }
}

#[test]
fn relaxed_rotate_followed_by_crash_reopen_append_sync_persists_under_strict_posix() {
    for prefix in ["wal", ""] {
        let inner = Arc::new(MemoryVfs::new());
        let vfs = CrashVfs::over(inner, true);
        {
            let mut wal = Wal::open(Arc::<CrashVfs>::clone(&vfs), prefix, 0).unwrap();
            wal.append_commit(1, &[node_op(1)]).unwrap();
            wal.rotate_relaxed().unwrap();
        }
        {
            let mut wal = Wal::open(Arc::<CrashVfs>::clone(&vfs), prefix, 0).unwrap();
            wal.append_commit(2, &[node_op(2)]).unwrap();
        }
        assert_crash_recovery(&vfs, prefix, &[1, 2]);
    }
}
