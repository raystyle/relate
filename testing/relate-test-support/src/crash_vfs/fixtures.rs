//! Trace-building helpers shared by the crash VFS test modules.

use std::num::NonZeroUsize;

use super::image::ancestors;
use super::*;

pub(super) const YES: CrashPolicy = CrashPolicy::pessimistic(EntryDurability::FileSyncPersists);
pub(super) const NO: CrashPolicy = CrashPolicy::pessimistic(EntryDurability::DirSyncOnly);

pub(super) fn create(path: &str) -> VfsEvent {
    VfsEvent::Create { path: path.into() }
}
pub(super) fn write(path: &str, off: u64, data: &str) -> VfsEvent {
    VfsEvent::Write {
        path: path.into(),
        off,
        data: data.as_bytes().to_vec(),
    }
}
pub(super) fn sync(path: &str) -> VfsEvent {
    VfsEvent::FileSync { path: path.into() }
}
pub(super) fn dirsync(dir: &str) -> VfsEvent {
    VfsEvent::DirSync { dir: dir.into() }
}
pub(super) fn rename(from: &str, to: &str) -> VfsEvent {
    VfsEvent::Rename {
        from: from.into(),
        to: to.into(),
    }
}
pub(super) fn remove(path: &str) -> VfsEvent {
    VfsEvent::Remove { path: path.into() }
}

/// The image of the whole `trace` under `p`.
pub(super) fn image(trace: &[VfsEvent], p: Persistence, policy: &CrashPolicy) -> CrashImage {
    crash_image(trace, trace.len(), &p, policy).unwrap()
}

pub(super) fn set_len(path: &str, len: u64) -> VfsEvent {
    VfsEvent::SetLen {
        path: path.into(),
        len,
    }
}
pub(super) fn barrier(path: &str) -> VfsEvent {
    VfsEvent::Barrier { path: path.into() }
}
pub(super) fn remove_tree(path: &str) -> VfsEvent {
    VfsEvent::RemoveTree { path: path.into() }
}

/// A synced file `path` holding `data`, its entry made durable by a sync of
/// every directory above it.
pub(super) fn settled(path: &str, data: &str) -> Vec<VfsEvent> {
    let mut trace = vec![create(path), write(path, 0, data), sync(path)];
    trace.extend(ancestors(path).map(|dir| dirsync(&dir)));
    trace
}

/// A synced file `a/tmp` with both directories settled, then renamed to `b/final`.
pub(super) fn cross_dir_rename() -> Vec<VfsEvent> {
    let mut t = settled("a/tmp", "v");
    t.push(dirsync("b"));
    t.push(rename("a/tmp", "b/final")); // 6
    t
}

/// A bound with only directory-order subsets of at most `max`.
pub(super) fn dir_subsets(max: NonZeroUsize) -> PersistenceBound {
    PersistenceBound {
        torn: false,
        dir_order: DirOrderBound::Subsets { max },
        zero_fill: false,
    }
}
