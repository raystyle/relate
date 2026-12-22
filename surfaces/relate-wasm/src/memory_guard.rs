//! Physical memory backstop for WebAssembly execution (ADR-0975).
//!
//! On `wasm32-unknown-unknown`, linear memory is capped at 4 GiB and `memory.grow`
//! is monotonic. Allocation failure aborts the runtime with
//! `WebAssembly.RuntimeError: unreachable`, permanently poisoning the instance.
//!
//! This module provides a cooperative two-layer physical backstop polled every
//! 1,024 executor ticks via [`relate_core::MemoryGuardHandle`]:
//! 1. Live allocated bytes delta ceiling (default 512 MiB, or configured workspace limit).
//! 2. Linear memory hard ceiling (1.5 GiB) before browser limits or fragmentation trap.

use relate_core::Error;

/// Default per-statement live allocation delta ceiling on `wasm32`: 512 MiB (ADR-0975).
pub(crate) const DEFAULT_LIVE_DELTA_LIMIT_BYTES: u64 = 512 * 1024 * 1024;

/// Default hard linear-memory ceiling on `wasm32`: 1.5 GiB (ADR-0975).
pub(crate) const DEFAULT_LINEAR_MEMORY_LIMIT_BYTES: u64 = 1536 * 1024 * 1024;

#[cfg(target_arch = "wasm32")]
const WASM_PAGE_BYTES: u64 = 65_536;

/// Classification of the live-bytes delta limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LiveLimit {
    Configured(u64),
    Default(u64),
}

impl LiveLimit {
    pub(crate) fn bytes(self) -> u64 {
        match self {
            Self::Configured(bytes) | Self::Default(bytes) => bytes,
        }
    }

    pub(crate) fn error_name(self) -> &'static str {
        match self {
            Self::Configured(_) => Error::CONCURRENT_LOGICAL_WORKSPACE_LIMIT,
            Self::Default(_) => Error::WASM_DEFAULT_MEMORY_LIMIT,
        }
    }
}

/// Resolved memory limits for a statement execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MemoryLimits {
    pub(crate) live_delta_limit: LiveLimit,
    pub(crate) linear_memory_limit: u64,
}

impl MemoryLimits {
    /// Resolve limits from optional handle configuration (`concurrentLogicalWorkspaceLimit`).
    pub(crate) fn for_workspace_limit(configured: Option<u64>) -> Self {
        let live_delta_limit = match configured.filter(|&n| n > 0) {
            Some(bytes) => LiveLimit::Configured(bytes),
            None => LiveLimit::Default(DEFAULT_LIVE_DELTA_LIMIT_BYTES),
        };
        Self {
            live_delta_limit,
            linear_memory_limit: DEFAULT_LINEAR_MEMORY_LIMIT_BYTES,
        }
    }

    /// Check live delta and linear memory bytes against limits.
    pub(crate) fn check(
        self,
        baseline_live: u64,
        current_live: u64,
        baseline_linear: u64,
        current_linear: u64,
    ) -> relate_core::Result<()> {
        if current_live.saturating_sub(baseline_live) > self.live_delta_limit.bytes() {
            return Err(Error::resource_limit(
                self.live_delta_limit.error_name(),
                self.live_delta_limit.bytes(),
                false,
            ));
        }
        if current_linear > self.linear_memory_limit && current_linear > baseline_linear {
            return Err(Error::resource_limit(
                Error::WASM_LINEAR_MEMORY_LIMIT,
                self.linear_memory_limit,
                false,
            ));
        }
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
mod alloc_counter {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingAlloc;

    #[global_allocator]
    static GLOBAL: CountingAlloc = CountingAlloc;

    static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);

    // SAFETY: CountingAlloc wraps std::alloc::System (dlmalloc on wasm32) and maintains
    // an atomic count of live allocated bytes. On single-threaded wasm32-unknown-unknown,
    // relaxed atomic operations compile to direct non-atomic i32 instructions.
    unsafe impl GlobalAlloc for CountingAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            // SAFETY: Forwarded directly to System allocator with the specified layout.
            let ptr = unsafe { System.alloc(layout) };
            if !ptr.is_null() {
                LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
            }
            ptr
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            // SAFETY: Forwarded directly to System allocator with the specified layout.
            let ptr = unsafe { System.alloc_zeroed(layout) };
            if !ptr.is_null() {
                LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
            }
            ptr
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: Caller guarantees ptr was allocated by System and layout matches.
            unsafe { System.dealloc(ptr, layout) };
            LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            // SAFETY: Caller guarantees ptr was allocated by System and layout matches.
            let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
            if !new_ptr.is_null() {
                let old_size = layout.size();
                if new_size > old_size {
                    LIVE_BYTES.fetch_add(new_size - old_size, Ordering::Relaxed);
                } else {
                    LIVE_BYTES.fetch_sub(old_size - new_size, Ordering::Relaxed);
                }
            }
            new_ptr
        }
    }

    pub(crate) fn live_bytes() -> u64 {
        LIVE_BYTES.load(Ordering::Relaxed) as u64
    }

    pub(crate) fn linear_memory_bytes() -> u64 {
        (core::arch::wasm32::memory_size(0) as u64).saturating_mul(super::WASM_PAGE_BYTES)
    }
}

/// Active statement guard state saved in thread-local storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ActiveGuardState {
    pub(crate) baseline_live: u64,
    pub(crate) baseline_linear: u64,
    pub(crate) limits: MemoryLimits,
}

thread_local! {
    static ACTIVE_GUARD: std::cell::Cell<Option<ActiveGuardState>> = const { std::cell::Cell::new(None) };
}

#[cfg(target_arch = "wasm32")]
fn check_wasm_memory_limits() -> relate_core::Result<()> {
    if let Some(state) = ACTIVE_GUARD.with(std::cell::Cell::get) {
        let current_live = alloc_counter::live_bytes();
        let current_linear = alloc_counter::linear_memory_bytes();
        state.limits.check(
            state.baseline_live,
            current_live,
            state.baseline_linear,
            current_linear,
        )?;
    }
    Ok(())
}

/// RAII statement memory guard (ADR-0975).
#[derive(Debug)]
pub(crate) struct StatementMemoryGuard {
    prev_state: Option<ActiveGuardState>,
    _hook: relate_core::MemoryGuardHandle,
}

impl StatementMemoryGuard {
    /// Arm a guard with custom limits, baseline, and check function (used in tests and on wasm32).
    pub(crate) fn arm_with(
        limits: MemoryLimits,
        baseline_live: u64,
        baseline_linear: u64,
        check_fn: relate_core::MemoryGuardFn,
    ) -> Self {
        let state = ActiveGuardState {
            baseline_live,
            baseline_linear,
            limits,
        };
        let prev_state = ACTIVE_GUARD.with(|cell| cell.replace(Some(state)));
        let hook = relate_core::MemoryGuardHandle::install(check_fn);
        Self {
            prev_state,
            _hook: hook,
        }
    }

    /// Arm the physical memory guard on wasm32 for statement execution.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn arm(configured_workspace_limit: Option<u64>) -> Self {
        let limits = MemoryLimits::for_workspace_limit(configured_workspace_limit);
        let baseline_live = alloc_counter::live_bytes();
        let baseline_linear = alloc_counter::linear_memory_bytes();
        Self::arm_with(
            limits,
            baseline_live,
            baseline_linear,
            check_wasm_memory_limits,
        )
    }

    /// Arm a no-op guard when running on non-wasm32 targets.
    #[cfg(not(target_arch = "wasm32"))]
    #[allow(dead_code)]
    pub(crate) fn arm(configured_workspace_limit: Option<u64>) -> Self {
        fn noop_check() -> relate_core::Result<()> {
            Ok(())
        }
        let limits = MemoryLimits::for_workspace_limit(configured_workspace_limit);
        Self::arm_with(limits, 0, 0, noop_check)
    }
}

impl Drop for StatementMemoryGuard {
    fn drop(&mut self) {
        ACTIVE_GUARD.with(|cell| cell.set(self.prev_state));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_for_workspace_limit_resolves_defaults_and_explicit_values() {
        let default_limits = MemoryLimits::for_workspace_limit(None);
        assert_eq!(
            default_limits.live_delta_limit,
            LiveLimit::Default(DEFAULT_LIVE_DELTA_LIMIT_BYTES)
        );
        assert_eq!(
            default_limits.linear_memory_limit,
            DEFAULT_LINEAR_MEMORY_LIMIT_BYTES
        );

        let zero_limits = MemoryLimits::for_workspace_limit(Some(0));
        assert_eq!(
            zero_limits.live_delta_limit,
            LiveLimit::Default(DEFAULT_LIVE_DELTA_LIMIT_BYTES)
        );

        let explicit_limits = MemoryLimits::for_workspace_limit(Some(128 * 1024 * 1024));
        assert_eq!(
            explicit_limits.live_delta_limit,
            LiveLimit::Configured(128 * 1024 * 1024)
        );
        assert_eq!(
            explicit_limits.linear_memory_limit,
            DEFAULT_LINEAR_MEMORY_LIMIT_BYTES
        );
    }

    #[test]
    fn check_trips_on_configured_live_delta_exceeding_limit() {
        let limits = MemoryLimits {
            live_delta_limit: LiveLimit::Configured(1000),
            linear_memory_limit: 10_000,
        };

        let baseline = 500;
        let current = 1501; // delta 1001 > 1000

        let err = limits.check(baseline, current, 1000, 1000).unwrap_err();
        match err {
            Error::ResourceLimit {
                name,
                limit,
                retryable,
                ..
            } => {
                assert_eq!(name, Error::CONCURRENT_LOGICAL_WORKSPACE_LIMIT);
                assert_eq!(limit, 1000);
                assert!(!retryable);
            }
            other => panic!("expected ResourceLimit, got: {other:?}"),
        }
    }

    #[test]
    fn check_trips_on_default_live_delta_exceeding_limit() {
        let limits = MemoryLimits::for_workspace_limit(None);

        let baseline = 100;
        let current = baseline + DEFAULT_LIVE_DELTA_LIMIT_BYTES + 1;

        let err = limits.check(baseline, current, 1000, 1000).unwrap_err();
        match err {
            Error::ResourceLimit {
                name,
                limit,
                retryable,
                ..
            } => {
                assert_eq!(name, Error::WASM_DEFAULT_MEMORY_LIMIT);
                assert_eq!(limit, DEFAULT_LIVE_DELTA_LIMIT_BYTES);
                assert!(!retryable);
            }
            other => panic!("expected ResourceLimit, got: {other:?}"),
        }
    }

    #[test]
    fn check_trips_on_linear_memory_limit_even_when_live_delta_is_zero() {
        let limits = MemoryLimits {
            live_delta_limit: LiveLimit::Configured(10_000),
            linear_memory_limit: 5_000,
        };

        let baseline = 1_000;
        let current = 1_000; // delta 0
        let baseline_linear = 4_000;
        let current_linear = 5_001; // exceeds linear memory limit and grew

        let err = limits
            .check(baseline, current, baseline_linear, current_linear)
            .unwrap_err();
        match err {
            Error::ResourceLimit {
                name,
                limit,
                retryable,
                ..
            } => {
                assert_eq!(name, Error::WASM_LINEAR_MEMORY_LIMIT);
                assert_eq!(limit, 5_000);
                assert!(!retryable);
            }
            other => panic!("expected ResourceLimit, got: {other:?}"),
        }
    }

    #[test]
    fn linear_memory_limit_gates_on_growth_so_subsequent_statement_succeeds() {
        let limits = MemoryLimits {
            live_delta_limit: LiveLimit::Configured(100_000_000),
            linear_memory_limit: 1536 * 1024 * 1024, // 1.5 GiB
        };

        // Statement 1 grows linear memory from 1.4 GiB to 1.6 GiB -> trips WASM_LINEAR_MEMORY_LIMIT
        let stmt1_baseline_linear = 1433 * 1024 * 1024; // ~1.4 GiB
        let stmt1_current_linear = 1638 * 1024 * 1024; // ~1.6 GiB
        let err = limits
            .check(0, 0, stmt1_baseline_linear, stmt1_current_linear)
            .unwrap_err();
        match err {
            Error::ResourceLimit {
                name,
                limit,
                retryable,
                ..
            } => {
                assert_eq!(name, Error::WASM_LINEAR_MEMORY_LIMIT);
                assert_eq!(limit, 1536 * 1024 * 1024);
                assert!(!retryable);
            }
            other => panic!("expected ResourceLimit, got: {other:?}"),
        }

        // Statement 2 starts at 1.6 GiB (reusing freed dlmalloc pages)
        // and stays at 1.6 GiB (no further growth) -> succeeds cleanly!
        let stmt2_baseline_linear = 1638 * 1024 * 1024;
        let stmt2_current_linear = 1638 * 1024 * 1024;
        assert!(limits
            .check(0, 0, stmt2_baseline_linear, stmt2_current_linear)
            .is_ok());
    }

    #[test]
    fn check_passes_at_or_below_both_limits_and_handles_saturating_sub() {
        let limits = MemoryLimits {
            live_delta_limit: LiveLimit::Configured(1_000),
            linear_memory_limit: 5_000,
        };

        // Exactly at limits
        assert!(limits.check(100, 1100, 4000, 5000).is_ok());

        // Well below limits
        assert!(limits.check(100, 500, 1000, 2000).is_ok());

        // Current live less than baseline (e.g. freed memory during statement)
        assert!(limits.check(1000, 500, 1000, 2000).is_ok());
    }

    #[test]
    fn end_to_end_query_aborts_cleanly_on_memory_guard_trip_and_connection_remains_usable() {
        use std::sync::atomic::{AtomicU32, Ordering};

        static POLL_COUNT: AtomicU32 = AtomicU32::new(0);

        POLL_COUNT.store(0, Ordering::SeqCst);

        fn tripping_check() -> relate_core::Result<()> {
            let polls = POLL_COUNT.fetch_add(1, Ordering::SeqCst) + 1;
            // Trip after 3 polls
            if polls >= 3 {
                Err(Error::resource_limit(
                    Error::WASM_LINEAR_MEMORY_LIMIT,
                    DEFAULT_LINEAR_MEMORY_LIMIT_BYTES,
                    false,
                ))
            } else {
                Ok(())
            }
        }

        let db = relate::Database::open(":memory:").expect("open memory database");
        let mut conn = db.connect().expect("connect");

        // Run heavy query under tripping guard
        {
            let limits = MemoryLimits::for_workspace_limit(None);
            let _guard = StatementMemoryGuard::arm_with(limits, 0, 0, tripping_check);

            let query = "UNWIND range(1, 50000) AS i RETURN count(i)";
            let err = conn.execute(query).unwrap_err();
            match err {
                Error::ResourceLimit {
                    name,
                    limit,
                    retryable,
                    ..
                } => {
                    assert_eq!(name, Error::WASM_LINEAR_MEMORY_LIMIT);
                    assert_eq!(limit, DEFAULT_LINEAR_MEMORY_LIMIT_BYTES);
                    assert!(!retryable);
                }
                other => panic!("expected ResourceLimit, got: {other:?}"),
            }
        }

        // Guard is dropped, connection must remain usable for subsequent queries
        let result = conn
            .execute("RETURN 1")
            .expect("connection must remain usable");
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0][0], relate::Value::Int(1));
    }
}
