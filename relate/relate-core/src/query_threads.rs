//! Query-execution thread count configuration (`RELATE_QUERY_THREADS`).
//!
//! Controls how many worker threads parallel morsel-driven execution may use
//! over read-only MVCC snapshots. Always resolves to `1` on `wasm32`.

#[cfg(not(target_arch = "wasm32"))]
use std::cell::Cell;
#[cfg(not(target_arch = "wasm32"))]
use std::ffi::OsStr;
#[cfg(not(target_arch = "wasm32"))]
use std::num::NonZeroUsize;

/// Environment variable controlling maximum worker threads for parallel
/// read-only query execution.
pub const QUERY_THREADS_ENV: &str = "RELATE_QUERY_THREADS";

/// Upper bound on resolved query worker threads.
#[cfg(not(target_arch = "wasm32"))]
const MAX_QUERY_THREADS: usize = 64;

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    static OVERRIDE: Cell<Option<usize>> = const { Cell::new(None) };
}

#[cfg(not(target_arch = "wasm32"))]
struct OverrideGuard(Option<usize>);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for OverrideGuard {
    fn drop(&mut self) {
        OVERRIDE.with(|cell| cell.set(self.0));
    }
}

/// Run `f` with a thread-local query thread count override, restored on drop.
///
/// Allows deterministic parity testing (`threads = 1` vs `threads = 4`) across
/// parallel test threads without mutating process environment variables.
/// On `wasm32`, `resolve_query_threads` always returns `1`.
pub fn with_query_threads<R>(threads: usize, f: impl FnOnce() -> R) -> R {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let prev = OVERRIDE.with(|cell| cell.replace(Some(threads)));
        let _guard = OverrideGuard(prev);
        f()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = threads;
        f()
    }
}

/// Resolve the maximum worker thread count for parallel read-only query
/// execution (always `>= 1`, capped at `64`, always `1` on `wasm32`).
///
/// Precedence:
/// 1. Thread-local override set via [`with_query_threads`].
/// 2. `RELATE_QUERY_THREADS` environment variable (`0`, unset, or blank
///    resolves to `available_parallelism()`).
/// 3. `std::thread::available_parallelism()` (fallback `1`).
pub fn resolve_query_threads() -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        1
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(n) = OVERRIDE.with(Cell::get) {
            return if n == 0 {
                available()
            } else {
                n.min(MAX_QUERY_THREADS)
            };
        }
        resolve_env(std::env::var_os(QUERY_THREADS_ENV).as_deref())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_env(raw: Option<&OsStr>) -> usize {
    let Some(raw) = raw else {
        return available();
    };
    let Some(text) = raw.to_str() else {
        return 1;
    };
    match text.trim() {
        "" => available(),
        trimmed => match trimmed.parse::<usize>() {
            Ok(0) => available(),
            Ok(n) => n.min(MAX_QUERY_THREADS),
            Err(_) => 1,
        },
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn available() -> usize {
    std::thread::available_parallelism()
        .map(NonZeroUsize::get)
        .unwrap_or(1)
        .min(MAX_QUERY_THREADS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn resolve_env_parses_defaults_and_caps() {
        let avail = available();
        assert_eq!(resolve_env(None), avail);
        assert_eq!(resolve_env(Some(OsStr::new(""))), avail);
        assert_eq!(resolve_env(Some(OsStr::new("  "))), avail);
        assert_eq!(resolve_env(Some(OsStr::new("0"))), avail);
        assert_eq!(resolve_env(Some(OsStr::new("1"))), 1);
        assert_eq!(resolve_env(Some(OsStr::new(" 4 "))), 4);
        assert_eq!(resolve_env(Some(OsStr::new("999"))), MAX_QUERY_THREADS);
        assert_eq!(resolve_env(Some(OsStr::new("invalid"))), 1);
        assert_eq!(resolve_env(Some(OsStr::new("-2"))), 1);
    }

    #[test]
    fn with_query_threads_overrides_and_restores() {
        let baseline = resolve_query_threads();
        let inner = with_query_threads(4, || {
            assert_eq!(resolve_query_threads(), 4);
            with_query_threads(1, || {
                assert_eq!(resolve_query_threads(), 1);
                42
            })
        });
        assert_eq!(inner, 42);
        assert_eq!(resolve_query_threads(), baseline);
    }
}
