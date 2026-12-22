//! The guarded-file read pass (ADR-0406 §4): the one place the walk's bytes
//! are fetched. Small vaults and wasm32 read serially on the current
//! thread; large vaults read on a few scoped workers, each owning a
//! contiguous stripe of the sorted paths — each stripe runs the serial
//! pass over its slice, so the fold is exactly the serial pass's:
//! same files, same order, and the first failing path in walk order
//! still fails the pass.

use super::{VaultFile, WalkedPath};
use crate::vfs::{read_to_vec, Vfs};
use relate_core::Result;

/// Read every walked path, in stripes when the vault is large enough.
pub(in crate::codec) fn read_walked(vfs: &dyn Vfs, paths: &[WalkedPath]) -> Result<Vec<VaultFile>> {
    let bytes = read_paths(vfs, paths, |walked| walked.path.as_str())?;
    Ok(paths
        .iter()
        .zip(bytes)
        .map(|(walked, bytes)| VaultFile {
            walked: walked.clone(),
            bytes,
        })
        .collect())
}

pub(in crate::codec) fn read_bytes(vfs: &dyn Vfs, paths: &[&str]) -> Result<Vec<Vec<u8>>> {
    read_paths(vfs, paths, |path| *path)
}

fn read_paths<T: Sync>(
    vfs: &dyn Vfs,
    items: &[T],
    path_of: impl Fn(&T) -> &str + Sync,
) -> Result<Vec<Vec<u8>>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let workers = read_workers(items.len());
        if workers > 1 {
            return read_striped(vfs, items, &path_of, workers);
        }
    }
    read_serial(vfs, items, &path_of)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_workers(paths: usize) -> usize {
    #[cfg(test)]
    if let Some(forced) = forced_read_workers() {
        return forced;
    }
    crate::vfs::io_workers(paths)
}

/// The serial read pass — the one path wasm32 and small vaults take,
/// and the pass every stripe worker runs over its slice: the first
/// failing read fails the run, in path order.
fn read_serial<T>(
    vfs: &dyn Vfs,
    items: &[T],
    path_of: &(impl Fn(&T) -> &str + ?Sized),
) -> Result<Vec<Vec<u8>>> {
    let mut files = Vec::with_capacity(items.len());
    for item in items {
        files.push(read_to_vec(vfs, path_of(item))?);
    }
    Ok(files)
}

/// The striped read pass: `workers` scoped threads, each running the
/// serial pass over one contiguous stripe of the sorted paths.
/// Folding the stripes' `Result`s in order yields exactly the serial
/// pass's files, order and error precedence included — each stripe
/// reports only its own first failure, so the first failure across
/// the fold is the serial pass's first failing path.
#[cfg(not(target_arch = "wasm32"))]
fn read_striped<T: Sync>(
    vfs: &dyn Vfs,
    items: &[T],
    path_of: &(impl Fn(&T) -> &str + Sync),
    workers: usize,
) -> Result<Vec<Vec<u8>>> {
    let stripe = items.len().div_ceil(workers).max(1);
    let outcomes = std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .chunks(stripe)
            .map(|chunk| scope.spawn(move || read_serial(vfs, chunk, path_of)))
            .collect();
        handles
            .into_iter()
            .map(crate::join_or_resume)
            .collect::<Vec<_>>()
    });
    #[cfg(test)]
    READ_WORKERS_RUN.with(|spawned| spawned.set(spawned.get() + outcomes.len()));
    let mut files = Vec::with_capacity(items.len());
    for outcome in outcomes {
        let mut stripe = outcome?;
        files.append(&mut stripe);
    }
    debug_assert_eq!(files.len(), items.len());
    Ok(files)
}

#[cfg(test)]
thread_local! {
    /// The worker count a test pins for the vault read. The only way a
    /// unit test reaches the striped path's count: the natural count is
    /// derived from the vault's size.
    static FORCED_READ_WORKERS: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };

    /// Striped vault reads on this thread — the forced-count seam's
    /// proof the parallel path actually ran.
    static READ_WORKERS_RUN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn forced_read_workers() -> Option<usize> {
    FORCED_READ_WORKERS.with(std::cell::Cell::get)
}

/// Run `f` with the vault read pinned to `workers` stripes, restoring
/// the previous pin afterwards — including on panic, so a failing test
/// never leaves the thread's count forced. The override mechanics are
/// the codec root's one [`crate::codec::with_test_override`].
#[cfg(test)]
pub(in crate::codec) fn with_read_workers<R>(workers: usize, f: impl FnOnce() -> R) -> R {
    crate::codec::with_test_override(&FORCED_READ_WORKERS, workers, f)
}

/// Take this thread's accumulated spawned-worker count, resetting it —
/// the proof a striped read actually ran.
#[cfg(test)]
pub(in crate::codec) fn take_read_workers() -> usize {
    READ_WORKERS_RUN.with(std::cell::Cell::take)
}
