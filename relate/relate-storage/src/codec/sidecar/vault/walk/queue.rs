//! The native concurrent traversal's kit (ADR-0406 §4): the shared
//! work queue and its named state, the per-directory completion
//! guard, the DFS-order error verdict, and the traversal that drives
//! them — one home for the walk's `cfg(not(wasm32))` concurrency,
//! so `walk` reads as the entry, the enumeration, and the serial
//! tails. Its only caller is [`VaultWalk::walked`](super::VaultWalk).

use std::sync::{Condvar, Mutex};

use super::{classify, VaultWalk, Walked};
use relate_core::Result;

impl VaultWalk<'_> {
    /// The concurrent traversal: a shared queue of unvisited
    /// directories, one worker per [`IO_WORKER_CAP`](crate::vfs::IO_WORKER_CAP) slot, each worker
    /// serially classifying what it pops (the walk's own entry
    /// enumeration — sorted names, hidden and excluded paths skipped,
    /// symlinks refused — never a parallel copy) into both halves of
    /// the [`Walked`] answer. Cold opens are
    /// latency-bound — every entry's stat is a disk round trip — so
    /// the win is the queue depth, not the CPU: on a warm cache the
    /// pool merely matches the serial pass.
    ///
    /// Determinism is preserved structurally: the entry globally sorts
    /// each merged half whatever order the workers found it in, and
    /// the error verdict selects the minimum directory under the DFS
    /// visit order — the exact directory the serial depth-first pass
    /// would have stopped at.
    pub(super) fn walked_concurrent(&self, workers: usize) -> Result<Walked> {
        // Only the queue needs sharing: each worker owns what it walked,
        // and its joined handle hands the locals back — no shared output
        // buffers, no per-item locking.
        let queue = WalkQueue::new();

        let WorkerWalk { walked, failed } = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    scope.spawn(|| {
                        let mut walked = Walked {
                            paths: Vec::new(),
                            views: Vec::new(),
                        };
                        // The worker's own first failure under the serial
                        // pass's visit order — one answer, folded at the
                        // join, never a collected Vec of failures the
                        // parent then re-scans.
                        let mut failed: Option<FirstFailure> = None;
                        while let Some(dir) = queue.pop_dir() {
                            // The guard owns this directory's completion —
                            // the one the success path arms with children
                            // and the failure and panic paths drop as-is.
                            let mut popped = PoppedDir {
                                queue: &queue,
                                children: Vec::new(),
                            };
                            match self.entries(&dir) {
                                Ok(entries) => {
                                    popped.children = entries.dirs;
                                    classify(self.class, entries.files, &mut walked);
                                }
                                Err(error) => {
                                    keep_first_failure(&mut failed, FirstFailure { dir, error });
                                }
                            }
                        }
                        WorkerWalk { walked, failed }
                    })
                })
                .collect();
            let mut merged = Walked {
                paths: Vec::new(),
                views: Vec::new(),
            };
            let mut first: Option<FirstFailure> = None;
            // A panicked worker surfaces at its own join — exactly where
            // the scope would have propagated it — never through a
            // poisoned shared buffer. Each worker arrives with its own
            // visit-order-first failure; the fold keeps the least of
            // them under the same comparison.
            for handle in handles {
                let WorkerWalk { walked, failed } = crate::join_or_resume(handle);
                merged.paths.extend(walked.paths);
                merged.views.extend(walked.views);
                if let Some(failure) = failed {
                    keep_first_failure(&mut first, failure);
                }
            }
            // The fold's answer is the same shape as each worker's: the
            // merged walk and the least failure among them.
            WorkerWalk {
                walked: merged,
                failed: first,
            }
        });

        // The serial pass stops at the first failing directory in its
        // depth-first order; the concurrent pass answers with the same
        // one: each worker's first failure under that order, folded at
        // the joins into the least of them.
        if let Some(first) = failed {
            return Err(first.error);
        }
        // Merge order, deliberately unsorted: `VaultWalk::walked` —
        // this method's only caller — owns each half's one global sort.
        Ok(walked)
    }
}

/// One worker's answer — what it walked and its first failure under
/// the DFS visit order — and, folded across the joins, the whole
/// traversal's: a named carrier destructured once per site, never a
/// positional pair the worker's tail and the join must agree on by
/// hand.
struct WorkerWalk {
    walked: Walked,
    failed: Option<FirstFailure>,
}

/// The concurrent traversal's error verdict: the first failing
/// directory under the serial pass's DFS visit order, with its error —
/// a named carrier (the worker's slot, the join's fold, the verdict's
/// answer), never a positional pair destructured at every use.
struct FirstFailure {
    dir: String,
    error: relate_core::Error,
}

/// The one "keep the failure least under the DFS visit order" fold
/// (the concurrent traversal's error verdict): the worker's own slot
/// at the pop and the join's fold over the workers' answers are the
/// same decision, written once — the comparison exists in one place.
fn keep_first_failure(slot: &mut Option<FirstFailure>, failure: FirstFailure) {
    if slot
        .as_ref()
        .is_none_or(|kept| dfs_before(&failure.dir, &kept.dir))
    {
        *slot = Some(failure);
    }
}

/// The concurrent walk's worker count: the vault I/O worker ceiling
/// the parent module owns (both passes consult it — this traversal
/// and the striped read), never more than the available cores.
pub(super) fn walk_workers() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, crate::vfs::IO_WORKER_CAP)
}

/// The serial pass's depth-first preorder over sorted children, as a
/// comparison of failing directory paths: segment-lexicographic
/// (`/`-split), a parent sorting before its descendants — NOT plain
/// path order, which would put the sibling `a-b` before the subtree
/// `a/` the recursion visits first.
fn dfs_before(a: &str, b: &str) -> bool {
    a.split('/').lt(b.split('/'))
}

/// The queue's whole state, named: the unvisited directories and the
/// in-flight count — the two facts the lock guards, never a
/// positional pair read as `slots.0`/`slots.1`.
struct WalkSlots {
    dirs: Vec<String>,
    in_flight: usize,
}

/// The walk's shared work queue: the unvisited directories and the
/// in-flight count, under the one lock and the one condition
/// variable. `in_flight` counts pushes minus completions, so it
/// reaches zero exactly when the traversal is over (the root starts
/// as the one in-flight push). A pusher notifies, and the completion
/// that takes in_flight to zero wakes every waiter — idle workers
/// sleep on the condvar instead of spinning against the mutex the
/// busy workers need, and the whole termination argument lives here,
/// beside the arithmetic that maintains it.
///
/// The lock policy: the queue is held only across a pop or pure
/// arithmetic — never across I/O — so a poisoned lock can only
/// follow a worker panic, which [`PoppedDir`]'s completion guard
/// converts into a drain: the pool empties, the joins return, and
/// the panic propagates at its own join. The `expect`s are that
/// invariant.
struct WalkQueue {
    slots: Mutex<WalkSlots>,
    work: Condvar,
}

impl WalkQueue {
    /// The seeded queue: the vault root, one push in flight.
    fn new() -> Self {
        Self {
            slots: Mutex::new(WalkSlots {
                dirs: vec![String::new()],
                in_flight: 1,
            }),
            work: Condvar::new(),
        }
    }

    /// The next unvisited directory, sleeping while other workers
    /// hold in-flight ones. `None` is the traversal's end: the queue
    /// is empty and nothing is in flight.
    fn pop_dir(&self) -> Option<String> {
        let mut slots = self.slots.lock().expect("the walk queue lock");
        loop {
            if let Some(dir) = slots.dirs.pop() {
                return Some(dir);
            }
            if slots.in_flight == 0 {
                return None;
            }
            // Another worker holds an in-flight directory; its
            // children (or its completion) wake this one.
            slots = self
                .work
                .wait(slots)
                .expect("the walk queue lock survives a wake");
        }
    }

    /// The one completion: account for `children` joining the queue
    /// and the completed directory leaving the flight, waking every
    /// waiter when the traversal ends or new work arrived. Both the
    /// success and failure paths run it — through [`PoppedDir`]'s
    /// drop, with and without children.
    fn complete(&self, children: Vec<String>) {
        let mut slots = self.slots.lock().expect("the walk queue lock");
        let pushed = children.len();
        slots.dirs.extend(children);
        slots.in_flight += pushed;
        slots.in_flight -= 1;
        if slots.in_flight == 0 || pushed > 0 {
            self.work.notify_all();
        }
    }
}

/// One popped directory's completion guard: the popper owes the queue
/// exactly one completion, whether the directory's work succeeds,
/// fails, or panics — the guard holds the children to add at that
/// completion, so a worker that panics mid-directory still completes
/// it (with no children) and the pool drains, the joins return, and
/// the panic propagates at its own join, instead of parking every
/// waiter on a `pending` that never reaches zero: the open fails, it
/// never hangs.
struct PoppedDir<'a> {
    queue: &'a WalkQueue,
    children: Vec<String>,
}

impl Drop for PoppedDir<'_> {
    fn drop(&mut self) {
        self.queue.complete(std::mem::take(&mut self.children));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panicking_popper_still_completes_its_directory() {
        // The rust-review pin: a worker that panics mid-directory owes
        // the queue its completion anyway — PoppedDir pays it on the
        // unwind, so the pool drains and the panic propagates at the
        // join, instead of parking every waiter on a `pending` that
        // never reaches zero (the open hangs, never fails). Without
        // the guard, the pop_dir below parks forever: this test hangs,
        // not fails.
        let queue = WalkQueue::new();
        std::thread::scope(|scope| {
            let panicker = scope.spawn(|| {
                let _dir = queue.pop_dir().expect("the seeded root");
                let _guard = PoppedDir {
                    queue: &queue,
                    children: vec!["child".to_string()],
                };
                panic!("mid-directory");
            });
            assert!(panicker.join().is_err(), "the worker panicked as arranged");
            // The guard completed the panicking popper's directory —
            // child queued, waiters woken — so the traversal continues
            // and ends exactly as the protocol promises.
            assert_eq!(queue.pop_dir().as_deref(), Some("child"));
            queue.complete(Vec::new());
            assert_eq!(queue.pop_dir(), None);
        });
    }
}
