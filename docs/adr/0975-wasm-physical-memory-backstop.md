---
type: adr
area: engine
claim: b6f505ce051f47621b745456f28827df9677405f
date: 2026-12-21
deciders: Relate maintainers
name: 0975-wasm-physical-memory-backstop
status: accepted
tags:
  - wasm
  - memory
  - limits
  - cancellation
title: Physical memory backstop for the wasm32 build
REFERENCES:
  - "[[adr/0452-workspace-limit-enables-admission]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0815-wasm-polled-statement-deadline]]"
  - "[[adr/0870-wasm-shared-array-buffer-cancel]]"
---

# ADR-0975: Physical memory backstop for the wasm32 build

## Context

The WebAssembly (`wasm32`) build runs inside a fixed 4 GiB linear address space
where `memory.grow` is monotonic (freed pages are reused by `dlmalloc` but
linear memory never shrinks) and allocation failure aborts the module with
`WebAssembly.RuntimeError: unreachable`, permanently poisoning the instance.

The engine's logical workspace ledger (`TokenLedger` / `WorkspaceCharge`,
ADR-0452, ADR-0463) meters logical structure sizes and is portable across all
surfaces, including Rust library embedders that own the process's global
allocator. However, real physical heap consumption on `wasm32` can exceed
logical workspace charges by several times due to container growth doubling,
hash-table load factors, allocator slack/fragmentation, and uncharged transient
buffers. Unconfigured `wasm32` handles also have no default physical ceiling,
allowing a runaway expansion to trap the WebAssembly instance.

On native multi-threaded targets, wrapping `GlobalAlloc` with a shared atomic
counter introduces severe cache-line contention across concurrent threads, and
the `relate` library crate cannot install `#[global_allocator]`. On single-threaded
`wasm32`, `relate-wasm` is the `cdylib` that owns its linear memory and can
install a zero-contention counting allocator with negligible overhead.

## Decision

1. **Single cooperative poll hook in `relate-core`.**
   - `relate-core` exposes a safe, thread-local RAII `MemoryGuardHandle` hook
     polled from `CancelToken::check()` alongside `poll_signal()` and
     `poll_deadline()` (ADR-0815, ADR-0870).
   - Because all hot executor loops already funnel into
     `ExecGraph::cancel_ticks_n` (sampled once every 1,024 ticks), no new
     call sites are added to any executor operator.
   - When no guard is armed (all native runs), the hook is a single `None`
     `Cell` read once per 1,024 ticks.

2. **Two-layer physical memory backstop in `surfaces/relate-wasm`.**
   - **Layer 1 — `CountingAlloc` (`live_bytes`, `wasm32` only):**
     `surfaces/relate-wasm` installs a `#[global_allocator]` wrapping
     `std::alloc::System` (`dlmalloc`) that tracks live allocated bytes across
     `alloc`, `alloc_zeroed`, `dealloc`, and `realloc` using relaxed atomic
     operations (which compile to plain non-atomic `i32` instructions on
     single-threaded `wasm32-unknown-unknown`).
     - Per-statement execution (`execute`, `executeScript`) arms a
       `MemoryGuardHandle` recording `baseline = live_bytes()` and
       `baseline_linear = linear_memory_bytes()` at statement entry and
       checking `live_bytes().saturating_sub(baseline) > live_limit`.
     - `live_limit` uses the handle's configured
       `concurrentLogicalWorkspaceLimit` when set, or a default of **512 MiB**
       (`536_870_912` bytes) on unconfigured `wasm32` handles.
     - Because `live_bytes` returns to baseline when a statement's allocations
       drop, freed `dlmalloc` pages remain reusable across subsequent statements.
     - The 512 MiB default counts live allocation delta since statement start
       (writes included), so a single large write/`CREATE` adding > 512 MiB of live
       data in one statement on an unconfigured handle is refused unless raised
       via `options.concurrentLogicalWorkspaceLimit` (e.g.,
       `{ concurrentLogicalWorkspaceLimit: 1024 * 1024 * 1024 }`) or split into
       smaller statements.
   - **Layer 2 — `memory::size(0)` hard linear-memory backstop (`wasm32` only):**
     The same 1,024-tick poll checks
     `core::arch::wasm32::memory_size(0) * 65_536 > linear_ceiling && current_linear > baseline_linear`
     against a default hard ceiling of **1.5 GiB** (`1_610_612_736` bytes), catching
     `dlmalloc` fragmentation and slack well before `memory.grow` fails on
     mobile/Safari or desktop browsers.
     - Gating the linear backstop on growth during the statement ensures that
       after a `wasm-linear-memory-limit` refusal, subsequent statements that reuse
       freed heap pages without growing linear memory further continue to succeed cleanly.
   - **Typed error (never an OOM abort):**
     `CountingAlloc` never returns `null` to enforce the soft ceiling; tripping
     either layer returns `Error::ResourceLimit`:
     - `Error::CONCURRENT_LOGICAL_WORKSPACE_LIMIT` (`concurrent-logical-workspace-limit`)
       when configured via `options.concurrentLogicalWorkspaceLimit`.
     - `Error::WASM_DEFAULT_MEMORY_LIMIT` (`wasm-default-memory-limit`) on unconfigured
       handles under the 512 MiB default.
     - `Error::WASM_LINEAR_MEMORY_LIMIT` (`wasm-linear-memory-limit`) for the linear-memory
       backstop.
     All return as a normal JSON error envelope, leaving the database handle usable.

3. **Complements `WorkspaceCharge` (does not replace it).**
   - `WorkspaceCharge` remains the portable logical workspace ledger across all
     surfaces. The `wasm32` physical backstop enforces real allocated bytes and
     linear-memory headroom in the browser build only.

## Consequences

- Runaway statements on `wasm32` (including unconfigured handles and operators
  whose real heap footprint exceeds logical estimates) return a typed
  `resource limit exceeded` error envelope instead of trapping with
  `WebAssembly.RuntimeError: unreachable`, and the handle stays usable.
- Unconfigured `wasm32` handles now default to a 512 MiB per-statement live
  allocation delta ceiling and a 1.5 GiB linear-memory backstop (public
  behavior change on `wasm32`, documented in `docs/api/wasm/spec.md`).
- Zero native `GlobalAlloc` overhead and zero new executor loop call sites.
- `surfaces/relate-wasm` isolates its single `unsafe impl GlobalAlloc` in
  `memory_guard.rs` while keeping `#![deny(unsafe_code)]` at the crate root.
