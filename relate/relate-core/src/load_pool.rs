//! The shared lazy load worker pool and the per-open transient memory tracker.
//!
//! One process-wide pool of persistent worker slots serves every open's load
//! phase. A load scope ([`with_load_scope`]) fixes how many slots (`k`) that
//! open may use and which [`OpenTransientTracker`] its transient allocations
//! are charged to; [`run_load_tasks`] then fans tasks out onto slots `0..k`
//! only, so slots are spawned on demand and reused across opens. Opens that
//! share a slot never share a tracker. On wasm32 there are no threads and
//! [`run_load_tasks`] runs its tasks sequentially.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::{Error, Result};

/// The environment variable that sets the load thread count when the
/// `load_threads` option is absent.
const LOAD_THREADS_ENV: &str = "RELATE_LOAD_THREADS";

/// How many load worker slots one open may use (always at least one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadThreads(NonZeroUsize);

impl LoadThreads {
    /// The thread count as a plain number (>= 1).
    pub fn get(self) -> usize {
        self.0.get()
    }
}

/// Resolve the load thread count: an explicit `load_threads` wins, then
/// `RELATE_LOAD_THREADS`, then the machine's available parallelism. Zero,
/// negative, non-integer and non-UTF-8 values are rejected; an unset or
/// blank environment variable counts as absent.
pub fn resolve_load_threads(load_threads: Option<usize>) -> Result<LoadThreads> {
    resolve(load_threads, std::env::var_os(LOAD_THREADS_ENV).as_deref())
}

fn resolve(load_threads: Option<usize>, env: Option<&OsStr>) -> Result<LoadThreads> {
    let requested = match (load_threads, env) {
        (Some(n), _) => NonZeroUsize::new(n)
            .ok_or_else(|| Error::semantic("invalid load_threads: must be positive"))?,
        (None, Some(raw)) => {
            let text = raw.to_str().ok_or_else(|| {
                Error::semantic(format!("invalid {LOAD_THREADS_ENV}: not valid UTF-8"))
            })?;
            match text.trim() {
                "" => available(),
                text => text.parse::<NonZeroUsize>().map_err(|_| {
                    Error::semantic(format!(
                        "invalid {LOAD_THREADS_ENV} '{text}': must be a positive integer"
                    ))
                })?,
            }
        }
        (None, None) => available(),
    };
    Ok(LoadThreads(requested))
}

fn available() -> NonZeroUsize {
    std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN)
}

/// Peak transient memory of one open: bytes currently leased and the
/// high-water mark of that sum.
#[derive(Debug, Default)]
pub struct OpenTransientTracker {
    current: AtomicU64,
    peak: AtomicU64,
}

impl OpenTransientTracker {
    /// A tracker with nothing leased.
    pub fn new() -> Self {
        Self::default()
    }

    /// The most bytes that were ever leased at once.
    pub fn peak_bytes(&self) -> u64 {
        self.peak.load(Ordering::Relaxed)
    }

    fn lease(self: &Arc<Self>, bytes: u64) -> TransientLease {
        let now = self.current.fetch_add(bytes, Ordering::Relaxed) + bytes;
        self.peak.fetch_max(now, Ordering::Relaxed);
        TransientLease {
            tracker: Some(Arc::clone(self)),
            bytes,
        }
    }
}

/// Bytes charged to an open's tracker until this guard drops. Inert when
/// taken outside a load scope.
#[derive(Debug)]
pub struct TransientLease {
    tracker: Option<Arc<OpenTransientTracker>>,
    bytes: u64,
}

impl Drop for TransientLease {
    fn drop(&mut self) {
        if let Some(tracker) = &self.tracker {
            tracker.current.fetch_sub(self.bytes, Ordering::Relaxed);
        }
    }
}

/// Charge `bytes` of transient memory to the tracker of the load scope the
/// calling thread is in (load workers inherit their caller's scope).
pub fn record_transient_lease(bytes: u64) -> TransientLease {
    match SCOPE.with(|scope| scope.borrow().as_ref().map(|s| Arc::clone(&s.tracker))) {
        Some(tracker) => tracker.lease(bytes),
        None => TransientLease {
            tracker: None,
            bytes,
        },
    }
}

#[derive(Clone)]
struct Scope {
    threads: LoadThreads,
    tracker: Arc<OpenTransientTracker>,
}

thread_local! {
    static SCOPE: RefCell<Option<Scope>> = const { RefCell::new(None) };
}

/// Restores the previous scope of the thread on drop.
struct ScopeGuard(Option<Scope>);

fn enter(scope: Scope) -> ScopeGuard {
    ScopeGuard(SCOPE.with(|cell| cell.borrow_mut().replace(scope)))
}

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        SCOPE.with(|cell| *cell.borrow_mut() = self.0.take());
    }
}

/// Run `f` as one open's load phase: tasks it fans out through
/// [`run_load_tasks`] use at most `threads` pool slots and charge their
/// transient leases to `tracker`.
pub fn with_load_scope<R>(
    threads: LoadThreads,
    tracker: Arc<OpenTransientTracker>,
    f: impl FnOnce() -> R,
) -> R {
    let _scope = enter(Scope { threads, tracker });
    f()
}

/// The load thread count of the scope the calling thread is in; one outside
/// any scope.
pub fn current_load_threads() -> LoadThreads {
    SCOPE
        .with(|scope| scope.borrow().as_ref().map(|s| s.threads))
        .unwrap_or(LoadThreads(NonZeroUsize::MIN))
}

/// Run `tasks` and return their results in order. Inside a load scope with
/// more than one thread the tasks run on the pool's slots (task `i` on slot
/// `i % min(k, tasks)`); otherwise, and for calls made from a load worker,
/// they run inline on the calling thread. The tasks may borrow from the
/// caller's stack: this returns only once every task has finished. A task's
/// panic is resumed on the caller after the rest have finished.
pub fn run_load_tasks<T: Send, F: FnOnce() -> T + Send>(tasks: Vec<F>) -> Vec<T> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let scope = SCOPE.with(|scope| scope.borrow().clone());
        if let Some(scope) = scope.filter(|s| s.threads.get() > 1 && tasks.len() > 1) {
            if !native::on_worker() {
                return native::POOL.run(&scope, tasks);
            }
        }
    }
    tasks.into_iter().map(|task| task()).collect()
}

/// The native pool's poisoned-lock policy; wasm32 has no threads, so the
/// helper and its imports exist only where the pool does.
#[cfg(not(target_arch = "wasm32"))]
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::cell::Cell;
    use std::num::NonZeroU32;
    use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
    use std::sync::{mpsc, Condvar};
    use std::thread;

    use super::*;

    type Job = Box<dyn FnOnce() + Send + 'static>;

    thread_local! {
        static ON_WORKER: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) static POOL: LoadPool = LoadPool {
        slots: Mutex::new(Slots::Uninitialized),
    };

    pub(super) fn on_worker() -> bool {
        ON_WORKER.get()
    }

    /// Persistent worker threads, one per slot, spawned on first use.
    pub(super) struct LoadPool {
        pub(super) slots: Mutex<Slots>,
    }

    /// The senders to this process's load workers, and the process that
    /// spawned them. A child created by `fork()` inherits the senders but not
    /// the threads behind them: a job sent there is never run, and the open
    /// that sent it waits forever. A pid that is not ours means the senders
    /// belong to a parent and are forgotten (without touching the parent's
    /// channels) before any slot is used.
    pub(super) enum Slots {
        Uninitialized,
        Owned {
            pid: NonZeroU32,
            senders: Vec<mpsc::Sender<Job>>,
        },
    }

    impl Slots {
        pub(super) fn senders_for_pid(&mut self, pid: NonZeroU32) -> &mut Vec<mpsc::Sender<Job>> {
            if !matches!(self, Self::Owned { pid: owner, .. } if *owner == pid) {
                if let Self::Owned { senders, .. } = std::mem::replace(
                    self,
                    Self::Owned {
                        pid,
                        senders: Vec::new(),
                    },
                ) {
                    std::mem::forget(senders);
                }
            }
            match self {
                Self::Owned { senders, .. } => senders,
                Self::Uninitialized => unreachable!("Slots was initialized for pid"),
            }
        }

        #[cfg(test)]
        pub(super) fn len(&self) -> usize {
            match self {
                Self::Uninitialized => 0,
                Self::Owned { senders, .. } => senders.len(),
            }
        }
    }

    /// The results of one `run`, and how many of its jobs are unfinished.
    struct Batch<T> {
        state: Mutex<BatchState<T>>,
        done: Condvar,
    }

    struct BatchState<T> {
        pending: usize,
        results: Vec<Option<thread::Result<T>>>,
    }

    impl<T> Batch<T> {
        fn finish(&self, index: usize, result: thread::Result<T>) {
            let mut state = lock(&self.state);
            state.results[index] = Some(result);
            state.pending -= 1;
            if state.pending == 0 {
                self.done.notify_all();
            }
        }
    }

    /// Blocks on drop until the batch has no unfinished job, including while
    /// `run` unwinds, so no job outlives the borrows its task captured.
    struct WaitOnDrop<'a, T>(&'a Batch<T>);

    impl<T> Drop for WaitOnDrop<'_, T> {
        fn drop(&mut self) {
            let mut state = lock(&self.0.state);
            while state.pending > 0 {
                state = self
                    .0
                    .done
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
    }

    impl LoadPool {
        /// Senders for slots `0..lanes`, spawning missing workers; one lock
        /// acquisition per `run`, which is also where a fork is detected.
        fn senders(&self, lanes: usize) -> Vec<mpsc::Sender<Job>> {
            let mut guard = lock(&self.slots);
            let pid = NonZeroU32::new(std::process::id()).expect("a process id is never zero");
            let slots = guard.senders_for_pid(pid);
            while slots.len() < lanes {
                let (tx, rx) = mpsc::channel::<Job>();
                thread::Builder::new()
                    .name(format!("relate-load-{}", slots.len()))
                    .spawn(move || {
                        ON_WORKER.set(true);
                        rx.into_iter().for_each(|job| job());
                    })
                    .expect("spawn load worker");
                slots.push(tx);
            }
            slots[..lanes].to_vec()
        }

        pub(super) fn run<'a, T: Send + 'a, F: FnOnce() -> T + Send + 'a>(
            &self,
            scope: &Scope,
            tasks: Vec<F>,
        ) -> Vec<T> {
            let lanes = scope.threads.get().min(tasks.len());
            let batch = Arc::new(Batch {
                state: Mutex::new(BatchState {
                    pending: 0,
                    results: tasks.iter().map(|_| None).collect(),
                }),
                done: Condvar::new(),
            });
            let senders = self.senders(lanes);
            let wait = WaitOnDrop(&batch);
            for (index, task) in tasks.into_iter().enumerate() {
                let sender = &senders[index % lanes];
                let (done, scope) = (Arc::clone(&batch), scope.clone());
                let job: Box<dyn FnOnce() + Send + 'a> = Box::new(move || {
                    let _scope = enter(scope);
                    let result = catch_unwind(AssertUnwindSafe(task));
                    done.finish(index, result);
                });
                // SAFETY: `wait` blocks until every sent job has called
                // `finish`, which happens after the task (and everything it
                // borrowed) is consumed, so no job outlives `'a`.
                let job: Job = unsafe { std::mem::transmute(job) };
                lock(&batch.state).pending += 1;
                if sender.send(job).is_err() {
                    lock(&batch.state).pending -= 1;
                    panic!("load worker pool is unavailable");
                }
            }
            drop(wait);
            let results = std::mem::take(&mut lock(&batch.state).results);
            results
                .into_iter()
                .map(|result| match result.expect("every load task finished") {
                    Ok(value) => value,
                    Err(panic) => resume_unwind(panic),
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::ffi::OsString;
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Barrier, RwLock, RwLockReadGuard};
    use std::thread::{self, ThreadId};

    use super::*;

    /// Pool tests share the process-global pool. They hold the read side;
    /// the fork test holds the write side, so no sibling test can hold the
    /// pool's mutex at the instant of `fork()` and leave the child with a
    /// lock nobody will release.
    static POOL_TESTS: RwLock<()> = RwLock::new(());

    fn pool_tests_shared() -> RwLockReadGuard<'static, ()> {
        POOL_TESTS.read().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(unix)]
    fn pool_tests_exclusive() -> std::sync::RwLockWriteGuard<'static, ()> {
        POOL_TESTS.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn threads(n: usize) -> LoadThreads {
        resolve_load_threads(Some(n)).unwrap()
    }

    fn scope_with<R>(k: usize, tracker: &Arc<OpenTransientTracker>, f: impl FnOnce() -> R) -> R {
        with_load_scope(threads(k), Arc::clone(tracker), f)
    }

    fn thread_ids(count: usize) -> Vec<(ThreadId, String)> {
        run_load_tasks(
            (0..count)
                .map(|_| {
                    || {
                        (
                            thread::current().id(),
                            thread::current().name().unwrap().to_owned(),
                        )
                    }
                })
                .collect(),
        )
    }

    #[test]
    fn load_pool_resolve_rejects_bad_values() {
        let semantic = |r: Result<LoadThreads>| match r.unwrap_err() {
            Error::Semantic(msg) => msg,
            other => panic!("not semantic: {other:?}"),
        };
        assert!(semantic(resolve(Some(0), None)).contains("load_threads"));
        let mut bad = vec![OsString::from("0"), "-1".into(), "two".into(), "1.5".into()];
        #[cfg(unix)]
        bad.push(std::os::unix::ffi::OsStringExt::from_vec(vec![0x66, 0xff]));
        for raw in bad {
            let msg = semantic(resolve(None, Some(&raw)));
            assert!(msg.contains("RELATE_LOAD_THREADS"), "{raw:?}: {msg}");
        }
    }

    #[test]
    fn load_pool_resolve_accepts_values_and_defaults() {
        let parallelism = std::thread::available_parallelism().unwrap().get();
        assert_eq!(resolve(Some(3), None).unwrap().get(), 3);
        assert_eq!(resolve(Some(3), Some(OsStr::new("9"))).unwrap().get(), 3);
        assert_eq!(resolve(None, Some(OsStr::new(" 4 "))).unwrap().get(), 4);
        assert_eq!(resolve(None, None).unwrap().get(), parallelism);
        assert_eq!(
            resolve(None, Some(OsStr::new("  "))).unwrap().get(),
            parallelism
        );
    }

    #[test]
    fn load_pool_slots_are_reused_and_capped_by_scope() {
        let _pool = pool_tests_shared();
        let seen: Mutex<HashSet<(ThreadId, String)>> = Mutex::default();
        thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    let tracker = Arc::default();
                    for _ in 0..5 {
                        let ids = scope_with(2, &tracker, || thread_ids(6));
                        lock(&seen).extend(ids);
                    }
                });
            }
        });
        let seen = lock(&seen);
        assert!(seen.len() <= 2, "{seen:?}");
        assert!(seen
            .iter()
            .all(|(_, name)| name == "relate-load-0" || name == "relate-load-1"));
        assert!(lock(&native::POOL.slots).len() <= 2);
    }

    /// A child made by `fork()` inherits the pool's senders but not its
    /// threads; its first parallel load must run on fresh workers.
    #[cfg(unix)]
    #[test]
    fn load_pool_runs_in_a_forked_child() {
        let _pool = pool_tests_exclusive();
        let tracker = Arc::default();
        let parent = scope_with(2, &tracker, || run_load_tasks(vec![|| 1_u8, || 2]));
        assert_eq!(parent, [1, 2]);

        // SAFETY: the child only runs the load pool and then `_exit`s.
        // SAFETY: `fork` has no memory-safety preconditions; the exclusive
        // pool guard keeps sibling tests off the pool's mutex meanwhile.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0, "fork failed");
        if pid == 0 {
            // The alarm turns a regression's hang into a failed test.
            // SAFETY: `alarm` only arms a timer for this process.
            unsafe { libc::alarm(10) };
            let tracker = Arc::default();
            let child = scope_with(2, &tracker, || run_load_tasks(vec![|| 3_u8, || 4]));
            // SAFETY: `_exit` ends the child without running parent state's
            // destructors, which is the point.
            unsafe { libc::_exit(if child == [3, 4] { 0 } else { 1 }) };
        }
        let mut status = 0;
        // SAFETY: `status` is a live local the call writes through.
        let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
        assert_eq!(waited, pid);
        assert!(
            libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
            "the forked child's load did not finish (status {status})"
        );
    }

    #[test]
    fn load_pool_borrows_stack_and_resumes_panics_after_all_finish() {
        let _pool = pool_tests_shared();
        let finished = AtomicUsize::new(0);
        let data = [1_u64, 2, 3, 4];
        let tracker = Arc::default();
        let sums = scope_with(2, &tracker, || {
            run_load_tasks(data.iter().map(|n| || *n * 10).collect())
        });
        assert_eq!(sums, [10, 20, 30, 40]);

        let outcome = std::panic::catch_unwind(|| {
            scope_with(2, &tracker, || {
                run_load_tasks(
                    (0..4)
                        .map(|i| {
                            let finished = &finished;
                            move || {
                                if i == 0 {
                                    panic!("boom");
                                }
                                thread::sleep(std::time::Duration::from_millis(30));
                                finished.fetch_add(1, Ordering::SeqCst);
                            }
                        })
                        .collect(),
                )
            })
        });
        assert_eq!(*outcome.unwrap_err().downcast::<&str>().unwrap(), "boom");
        assert_eq!(finished.load(Ordering::SeqCst), 3);
        // The pool survives a panicking task.
        assert_eq!(scope_with(2, &tracker, || thread_ids(2)).len(), 2);
    }

    #[test]
    fn load_pool_nested_calls_run_inline_on_the_worker() {
        let _pool = pool_tests_shared();
        let tracker = Arc::default();
        let nested = scope_with(2, &tracker, || {
            run_load_tasks(
                (0..2)
                    .map(|_| {
                        || {
                            let outer = thread::current().id();
                            let inner = run_load_tasks(vec![|| thread::current().id(); 3]);
                            (outer, inner, current_load_threads().get())
                        }
                    })
                    .collect(),
            )
        });
        for (outer, inner, k) in nested {
            assert_eq!(inner, [outer; 3]);
            assert_eq!(k, 2);
        }
        assert_eq!(current_load_threads().get(), 1);
    }

    /// Each scope's two leases are held at once (a `Barrier(2)`), so the
    /// scope's peak is the sum. The scopes run one after the other: the
    /// pool has a fixed set of worker slots shared by every scope, so two
    /// scopes that each rendezvous their tasks at a barrier can deadlock —
    /// scope A's task on worker 0 and scope B's on worker 1 each wait for a
    /// partner queued behind the other's blocked task. Isolation is the
    /// other tracker staying untouched while one scope's leases are live on
    /// the shared workers.
    #[test]
    fn load_pool_tracker_peaks_are_isolated_per_scope() {
        let _pool = pool_tests_shared();
        let trackers: Vec<Arc<OpenTransientTracker>> = (0..2).map(|_| Arc::default()).collect();
        let run_scope = |tracker: &Arc<OpenTransientTracker>, bytes: u64| {
            let barrier = Barrier::new(2);
            scope_with(2, tracker, || {
                run_load_tasks(
                    (0..2)
                        .map(|_| {
                            let barrier = &barrier;
                            move || {
                                let _lease = record_transient_lease(bytes);
                                barrier.wait();
                            }
                        })
                        .collect(),
                )
            });
        };
        run_scope(&trackers[0], 100);
        assert_eq!(trackers[1].peak_bytes(), 0);
        assert_eq!(trackers[1].current.load(Ordering::Relaxed), 0);
        run_scope(&trackers[1], 7);
        assert_eq!(trackers[0].current.load(Ordering::Relaxed), 0);
        assert_eq!(trackers[0].peak_bytes(), 200);
        assert_eq!(trackers[1].peak_bytes(), 14);
        drop(record_transient_lease(5)); // outside a scope: inert
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn slots_state_transitions_preserve_same_pid_and_forget_across_fork() {
        use std::num::NonZeroU32;
        use std::sync::mpsc;

        let pid1 = NonZeroU32::new(100).unwrap();
        let pid2 = NonZeroU32::new(200).unwrap();
        let mut slots = native::Slots::Uninitialized;
        assert_eq!(slots.len(), 0);

        let (tx, rx) = mpsc::channel();
        slots.senders_for_pid(pid1).push(tx);
        assert_eq!(slots.len(), 1);
        assert_eq!(slots.senders_for_pid(pid1).len(), 1);

        assert!(slots.senders_for_pid(pid2).is_empty());
        assert_eq!(slots.len(), 0);
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
    }
}
