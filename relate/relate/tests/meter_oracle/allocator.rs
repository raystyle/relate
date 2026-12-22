//! The scoped measurement window over the workspace's one counting
//! allocator (`relate_test_support::counting_alloc`, installed as this
//! binary's `#[global_allocator]` in `meter_oracle.rs`).
//!
//! The counters are process-global atomics, never thread-local: the worker
//! threads of a parallel morsel execution (`std::thread::scope`,
//! ADR-0791/0796) allocate on threads the test never names, and a
//! thread-local counter would miss them.
//!
//! Tradeoff: a process-global window also counts every other thread that
//! allocates while it is open. This binary therefore runs all its cases in
//! one `#[test]`, serially, so no sibling test thread can pollute a window.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use relate_test_support::counting_alloc;

static OPEN: AtomicBool = AtomicBool::new(false);
static OPENED: AtomicUsize = AtomicUsize::new(0);
static CLOSED: AtomicUsize = AtomicUsize::new(0);

/// One measurement window: opens on construction, closes on drop.
pub struct Window {
    baseline: i64,
    allocs: u64,
    bytes: u64,
}

/// What one window saw: the live-byte high-water above the start, and the
/// allocation count and requested-byte sum since it opened. The count and
/// the sum are tied to the workload (not to when memory is freed), so they
/// repeat exactly on a deterministic run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Footprint {
    pub peak_bytes: u64,
    pub alloc_count: u64,
    pub alloc_bytes: u64,
}

impl Window {
    /// Open the window: remember the live level and restart the high-water
    /// mark there. Panics if one is already open: windows never nest.
    pub fn open() -> Self {
        assert!(
            !OPEN.swap(true, Ordering::SeqCst),
            "a measurement window is already open"
        );
        OPENED.fetch_add(1, Ordering::SeqCst);
        let baseline = counting_alloc::live();
        counting_alloc::reset_peak();
        Self {
            baseline,
            allocs: counting_alloc::allocs(),
            bytes: counting_alloc::alloc_bytes(),
        }
    }

    /// What the window saw so far.
    pub fn footprint(&self) -> Footprint {
        Footprint {
            peak_bytes: u64::try_from(counting_alloc::peak_live() - self.baseline)
                .expect("the high-water mark never falls below the level it restarted at"),
            alloc_count: counting_alloc::allocs() - self.allocs,
            alloc_bytes: counting_alloc::alloc_bytes() - self.bytes,
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        OPEN.store(false, Ordering::SeqCst);
        CLOSED.fetch_add(1, Ordering::SeqCst);
    }
}

/// Whether every opened window has been closed and none is open.
pub fn windows_balanced() -> bool {
    !OPEN.load(Ordering::SeqCst) && OPENED.load(Ordering::SeqCst) == CLOSED.load(Ordering::SeqCst)
}

/// How many windows have been opened.
pub fn windows_opened() -> usize {
    OPENED.load(Ordering::SeqCst)
}
