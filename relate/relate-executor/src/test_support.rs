//! The forest-neutral test helpers: `ints`, `map`, `config_with_floor` and
//! `PeakPoolDouble`, shared across module test trees without importing
//! another forest's harness. The `exec` tests re-export these from
//! `exec::test_support`; the write-composing helpers live there instead, so
//! the dependency stays one-directional.

use std::collections::BTreeMap;
use std::sync::Arc;

use proptest::test_runner::Config as ProptestConfig;
use relate_core::tokens::TokenLedger;
use relate_core::Value;

/// The property counts the restore tests probe: zero, and each side of the
/// power-of-two reservation ladder up to its fifth rung.
pub(crate) const LADDER_PROBE_COUNTS: [usize; 9] = [0, 1, 2, 3, 5, 8, 9, 16, 17];

/// `n` integer properties `k00..`, the one row shape the restore tests
/// build for each of [`LADDER_PROBE_COUNTS`].
pub(crate) fn ladder_probe_props(n: usize) -> BTreeMap<String, Value> {
    (0..n)
        .map(|i| (format!("k{i:02}"), Value::Int(i as i64)))
        .collect()
}

/// A string-keyed map from `&str` pairs — the config/row builder the test
/// modules share (procedure rows, vector index configs), so no test tree
/// re-spells it.
pub(crate) fn map(entries: &[(&str, Value)]) -> BTreeMap<String, Value> {
    entries
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}

/// A `Value::Map` from `&str` pairs — [`map`]'s value form, so no test
/// tree re-spells the wrap.
pub(crate) fn value_map(entries: &[(&str, Value)]) -> Value {
    Value::map(
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect::<relate_core::ValueMap>(),
    )
}

/// A `Value::Int` -- the scalar shorthand the test modules share.
pub(crate) fn int(i: i64) -> Value {
    Value::Int(i)
}

/// A list of integers.
pub(crate) fn ints(xs: &[i64]) -> Value {
    Value::List(xs.iter().map(|&x| Value::Int(x)).collect::<Vec<_>>().into())
}

/// ADR-0268 §3 env scaling with a floor: a proptest's acceptance needs at
/// least `floor` generated cases; `PROPTEST_CASES` can still raise it,
/// never lower it below the contract's floor. The one spelling — every
/// generated-batch contract in the layer (the chunk round-trip, the batch
/// filter's zone differential, the scan-gate differential) and the row
/// stamping differential (eval) read it, never a second copy per module.
/// Forest-neutral like [`map`]/[`ints`]: `exec`'s test harness re-exports
/// it, so a proptest outside `exec` reads it here instead of reaching
/// into another forest's harness.
pub(crate) fn config_with_floor(floor: u32) -> ProptestConfig {
    let base = ProptestConfig::default();
    ProptestConfig::with_cases(base.cases.max(floor))
}

/// The workspace/overlay peak tests' counting pool: the workspace's one
/// shared fake, under this forest's historical name.
pub(crate) use relate_test_support::peak_pool::FixedPool as PeakPoolDouble;

/// A ledger with room for everything: accounting on, nothing refused.
pub(crate) fn roomy_ledger() -> TokenLedger {
    let pool = Arc::new(PeakPoolDouble::new(u64::MAX / 2));
    TokenLedger::new(u64::MAX / 2, 0, pool)
}

/// A ledger whose pool refuses any growth: the next positive delta fails.
pub(crate) fn refusing_ledger() -> TokenLedger {
    let pool = Arc::new(PeakPoolDouble::new(0));
    TokenLedger::new(0, 0, pool)
}

/// A ledger whose pool admits exactly `cap` bytes: the capped-pool pins'
/// one construction, so the pool's size and the ledger's capacity are one
/// fact — a pool wider than its ledger would admit rows the ledger
/// refuses, and vice versa.
pub(crate) fn capped_ledger(cap: u64) -> TokenLedger {
    TokenLedger::new(cap, 0, Arc::new(PeakPoolDouble::new(cap)))
}

/// The one typed refusal assertion the capped-pool pins share: the
/// charge that crossed the pool is the workspace limit, by variant and
/// name, never a message scan. The feed's barrier pins and the eager
/// boundary's drain pins read it alike. Forest-neutral like
/// [`capped_ledger`] — it imports only `relate_core`'s error type — so a
/// test tree outside `exec` reads it here.
pub(crate) fn assert_pool_refusal(error: relate_core::Error) {
    assert!(
        matches!(
            error,
            relate_core::Error::ResourceLimit { name, .. }
                if name == relate_core::Error::CONCURRENT_LOGICAL_WORKSPACE_LIMIT
        ),
        "the answer's charge must be the pool's: {error}"
    );
}

/// The layering guard of the charge-owning set modules: `source` (a module's
/// own text) reaches neither the exec tree nor the pattern walker. Scans the
/// code lines for the module names as path segments, so a grouped import
/// (`use crate::{exec::…}`) cannot evade a qualified-path match, and a
/// `crate::{` group at all is refused: these modules name each import in full.
pub(crate) fn assert_never_imports_exec_tree(file: &str, source: &str) {
    for line in source.lines() {
        // Code only: a trailing comment naming a forbidden path is prose,
        // not an import.
        let line = line.split_once("//").map_or(line, |(code, _)| code);
        for forbidden in ["crate::exec", "exec::", "pattern_walk", "crate::{"] {
            assert!(
                !line.contains(forbidden),
                "{file} must not reference `{forbidden}` (the module stays importable by the path engine): {line}"
            );
        }
    }
}

/// A global allocator that counts only on the thread that switched it on,
/// into that thread's own tally, so the library's other parallel tests can
/// move neither the figures a test reads nor each other's counts.
struct ThreadScoped;

/// What one [`allocations`] call has seen so far on this thread.
#[derive(Clone, Copy)]
struct Tally {
    on: bool,
    allocs: u64,
    bytes: u64,
}

thread_local! {
    static TALLY: std::cell::Cell<Tally> =
        const { std::cell::Cell::new(Tally { on: false, allocs: 0, bytes: 0 }) };
}

/// Charge one allocation of `size` bytes if this thread is counting.
fn charge(size: usize) {
    // `try_with`: an allocation during thread teardown finds the slot gone.
    let _ = TALLY.try_with(|t| {
        let mut tally = t.get();
        if tally.on {
            tally.allocs += 1;
            tally.bytes += size as u64;
            t.set(tally);
        }
    });
}

// SAFETY: every method forwards its caller's pointer and layout
// unchanged to `System`, so `GlobalAlloc`'s contract is `System`'s own;
// the tally is thread-local state no allocation depends on.
unsafe impl std::alloc::GlobalAlloc for ThreadScoped {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        charge(layout.size());
        // SAFETY: the caller's layout, forwarded unchanged.
        unsafe { std::alloc::System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        // SAFETY: `ptr` came from `System` through `alloc` above.
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, size: usize) -> *mut u8 {
        charge(size);
        // SAFETY: `ptr`/`layout` came from `System` through `alloc`.
        unsafe { std::alloc::System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: ThreadScoped = ThreadScoped;

/// Allocation count and bytes of `f` on this thread.
pub(crate) fn allocations<R>(f: impl FnOnce() -> R) -> (R, u64, u64) {
    /// Switches counting off however `f` exits, a panic included.
    struct Off;
    impl Drop for Off {
        fn drop(&mut self) {
            TALLY.with(|t| {
                let mut tally = t.get();
                tally.on = false;
                t.set(tally);
            });
        }
    }
    TALLY.with(|t| {
        t.set(Tally {
            on: true,
            allocs: 0,
            bytes: 0,
        })
    });
    let guard = Off;
    let out = f();
    drop(guard);
    let tally = TALLY.with(|t| t.get());
    (out, tally.allocs, tally.bytes)
}
