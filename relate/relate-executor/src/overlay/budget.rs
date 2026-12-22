//! The per-statement budget mechanisms (ADR-0395 nested evaluation,
//! ADR-0463 expression allocation and the ADR-0657 shared memo budget),
//! extracted from the overlay hub: the constants, their counters
//! ([`MemoLive`] for the memo budget, with the one table-ceiling rule,
//! [`memo_table_ceiling`]), and the [`ExecGraph`] charge/limit seam.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use relate_core::{Error, Result, Value};

use super::ExecGraph;

/// The per-statement nested-evaluation budget (ADR-0395, 1 000 000
/// since ADR-0670) — the published re-export of the one constant at
/// [`crate::memory::NESTED_EVAL_BUDGET`], which the store layer reads
/// without reaching up into this view. The full decision record
/// (counting rule, no-knob rule, the compile-twin split) lives with the
/// constant and in ADR-0395/ADR-0669/ADR-0670.
pub use crate::memory::NESTED_EVAL_BUDGET;

/// The nested-evaluation counter (ADR-0395): one shared cell per budget
/// window — a top-level statement, or one `IN TRANSACTIONS` batch
/// (ADR-0845) — owned by the execution view beside
/// `cancel_ticks` — the one per-statement state container both the
/// statement engine and the expression layer reach — so no nested
/// context resets it: every nested entry ticks [`ExecGraph::nested_evals`], never
/// a context-local cell. A `Cell` suffices for the same reason the
/// cancellation window's does: a statement's executor access is
/// single-threaded.
/// The budget this counter enforces: [`NESTED_EVAL_BUDGET`] unless a
/// test store lowered it — carried as data from the store's services
/// (the `expression_limit` pattern), never an ambient channel. The one
/// value the tick guard and the authored error message read.
pub(crate) struct NestedEvalCounter {
    passes: Cell<u64>,
    budget: u64,
}

impl Default for NestedEvalCounter {
    fn default() -> Self {
        Self::new(NESTED_EVAL_BUDGET)
    }
}

impl NestedEvalCounter {
    /// A counter enforcing `budget` passes per statement (the store's
    /// configured value; `Default` is the published constant).
    pub(crate) fn new(budget: u64) -> Self {
        Self {
            passes: Cell::new(0),
            budget,
        }
    }

    /// Restart the counter at `floor` passes: zero at statement entry
    /// (freshly constructed views start there already), or the enclosing
    /// count a batch window opens on (ADR-0845).
    pub(crate) fn restart_at(&self, floor: u64) {
        self.passes.set(floor);
    }

    /// The passes counted so far — a batch window's floor, and the
    /// test-side read for asserting the counting rule's tick counts.
    pub(crate) fn count(&self) -> u64 {
        self.passes.get()
    }

    /// Count one nested statement-engine pass; the authored typed error
    /// when the pass would exceed the counter's carried budget (the
    /// store's configured value; [`NESTED_EVAL_BUDGET`] only as
    /// `Default`). The message's
    /// `Kind:` prefix is the token the error channel classifies
    /// (`ErrorKind::NestedEvaluationBudgetExceeded`, ADR-0395).
    pub(crate) fn tick(&self) -> Result<()> {
        let passes = self.passes.get() + 1;
        // One read above the guard: the number the comparison enforces
        // and the number the refusal names are visibly one value.
        let budget = self.budget;
        if passes > budget {
            return Err(Error::execution(format!(
                "NestedEvaluationBudgetExceeded: nested evaluation exceeds \
                 {budget} passes per statement; nested subqueries \
                 compound per level (security budget)."
            )));
        }
        self.passes.set(passes);
        Ok(())
    }
}

/// The per-top-level-statement expression allocation counter (ADR-0463):
/// the ADR-0395 twin, owning its cell and the statement-entry reset. The
/// constant lives at module level and the typed refusal on [`ExecGraph`]
/// (`check_expression_allocation`), which this counter backs with the
/// construction-work telemetry.
#[derive(Debug, Default)]
pub(crate) struct ExpressionBudgetCounter(Cell<u64>);

impl ExpressionBudgetCounter {
    /// Zero the counter: the per-statement reset a reused view runs at
    /// statement entry (freshly constructed views start at zero already).
    pub(crate) fn reset(&self) {
        self.0.set(0);
    }

    /// The bytes charged so far this statement.
    pub(crate) fn bytes(&self) -> u64 {
        self.0.get()
    }

    /// Record `bytes` of construction work. Telemetry only: enforcement is
    /// per allocation at the check sites, never a cumulative total, because
    /// a running sum ignores values the statement dropped (ADR-0463).
    pub(crate) fn record(&self, bytes: u64) {
        self.0.set(self.0.get().saturating_add(bytes));
    }
}

/// The per-table byte ceiling derived from a shared `budget` in bytes
/// (ADR-0657 §2): half of it, so one table cannot starve the others. The
/// one derivation both memo policies read.
pub(crate) const fn memo_table_ceiling(budget: u64) -> usize {
    // Saturating: a budget past the address space (32-bit targets) caps
    // at `usize::MAX` instead of wrapping to a tiny ceiling.
    let half = budget / 2;
    if half > usize::MAX as u64 {
        usize::MAX
    } else {
        half as usize
    }
}

/// The per-statement memo budget (ADR-0657): the shared live-bytes
/// counter every memo of a query charges (a refusal freezes the asking
/// memo, never fails the query; LABS-1478) beside the budget it is
/// charged against, owned by the execution view with the other statement
/// budgets. Cloning shares the counter.
#[derive(Clone, Debug)]
pub(crate) struct MemoLive {
    bytes: Arc<AtomicU64>,
    budget: u64,
}

impl MemoLive {
    /// A fresh counter charged against `budget` bytes (`0` = no budgeted
    /// memo table is ever allocated).
    pub(crate) fn new(budget: u64) -> Self {
        Self {
            bytes: Arc::default(),
            budget,
        }
    }

    /// The shared budget in bytes. Test-only: production sites read the
    /// derived [`Self::table_ceiling`].
    #[cfg(test)]
    pub(crate) fn budget(&self) -> u64 {
        self.budget
    }

    /// The per-table ceiling this budget derives.
    pub(crate) fn table_ceiling(&self) -> usize {
        memo_table_ceiling(self.budget)
    }

    /// Charge `grew` live bytes; whether the shared total now exceeds the
    /// budget.
    pub(crate) fn charge(&self, grew: u64) -> bool {
        self.bytes.fetch_add(grew, Ordering::Relaxed) + grew > self.budget
    }

    /// Return `bytes` to the shared total.
    pub(crate) fn release(&self, bytes: u64) {
        self.bytes.fetch_sub(bytes, Ordering::Relaxed);
    }

    /// The live bytes held now.
    #[cfg(test)]
    pub(crate) fn live_bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }
}

/// A test-only default budget: production views always take their budget
/// from the store's configured setting ([`ExecGraph::memo_live`]), never a
/// fabricated one.
#[cfg(test)]
impl Default for MemoLive {
    fn default() -> Self {
        Self::new(crate::memory::memo_budget_bytes(
            crate::memory::DEFAULT_MEMO_BUDGET_MIB,
        ))
    }
}

impl<'a> ExecGraph<'a> {
    /// Refuse one expression-built allocation larger than the view's cap
    /// (ADR-0463). The size is the allocation about to be made, so the
    /// check is exact and stateless: no running total, no refunds, and a
    /// long streaming statement with many small allocations never trips it.
    /// `None` is the explicit opt-out.
    #[inline]
    pub(crate) fn check_expression_allocation(&self, bytes: u64) -> Result<()> {
        if let Some(limit) = self.expression_limit {
            if bytes > limit {
                return Err(Error::capacity_expression(bytes, limit));
            }
        }
        Ok(())
    }

    /// Grow `vec` to hold at least `added` more items using amortized doubling,
    /// checking the grown exact capacity against the expression allocation cap
    /// (ADR-0463) before reserving. `per_elem_bytes` may include paired
    /// per-entry auxiliary state (such as a heap slot beside each iterator).
    pub(crate) fn reserve_expression_vec<T>(
        &self,
        vec: &mut Vec<T>,
        added: usize,
        per_elem_bytes: u64,
    ) -> Result<()> {
        let needed = vec.len().saturating_add(added);
        if needed > vec.capacity() {
            let grown = needed.max(vec.capacity().saturating_mul(2).max(4));
            self.check_expression_allocation(crate::memory::vec_heap_exact(grown, per_elem_bytes))?;
            vec.reserve_exact(grown - vec.len());
        }
        Ok(())
    }

    /// Refuse a result cell whose *expanded* size is over the view's cap
    /// (ADR-0691, beside ADR-0463's per-allocation check). Shared payloads
    /// (ADR-0170) make a value tiny in memory yet exponential once a surface
    /// walks it (`reduce(acc = [1], x IN range(1, 60) | [acc, acc])`), and
    /// no per-allocation charge sees that: every step allocates two slots.
    /// The walk counts each reference and stops at the cap, and remembers
    /// each payload it measured ([`relate_core::ExpansionMemo`]), so the
    /// work is linear in the distinct payloads whatever wraps them and the
    /// check costs at most the cap per distinct cell. The memo lives for
    /// this call over rows the caller holds, so its address keys cannot
    /// outlive their payloads. `None` is the explicit opt-out.
    pub(crate) fn check_result_expansion(&self, rows: &[Vec<Value>]) -> Result<()> {
        let Some(limit) = self.expression_limit else {
            return Ok(());
        };
        let mut memo = relate_core::ExpansionMemo::new();
        for cell in rows.iter().flatten() {
            if relate_core::logical_bytes_within_memo(std::iter::once(cell), limit, &mut memo)
                .is_none()
            {
                // The walk stops once the total passes the cap, so the cap
                // plus one is the lower bound it proved.
                return Err(Error::capacity_expression(limit.saturating_add(1), limit));
            }
        }
        Ok(())
    }

    /// Refuse the allocation, then record it as construction-work telemetry
    /// (the PROFILE `Expression Built (Bytes)` figure, never enforcement).
    #[inline]
    pub(crate) fn charge_expression(&self, bytes: u64) -> Result<()> {
        self.check_expression_allocation(bytes)?;
        self.expression_budget.record(bytes);
        Ok(())
    }

    /// Enforce the cap against a **retaining container's running total**
    /// (ADR-0463). A retaining container (`collect`, a comprehension output,
    /// UNWIND's materialized rows) is one logical allocation that grows:
    /// nothing in it is dropped before the container drops, so its running
    /// retained size is exact and cannot over-count. `total` is the
    /// construction's running size, reset when the construction completes;
    /// `added` is the buffer slot/header or pushed payload just appended.
    /// Transient per-allocation charges keep using
    /// [`Self::charge_expression`]; this is not a statement-wide meter.
    #[inline]
    pub(crate) fn charge_retained(&self, total: &mut u64, added: u64) -> Result<()> {
        *total = total.saturating_add(added);
        self.check_expression_allocation(*total)
    }

    /// The statement's shared live-memo-bytes counter (LABS-1478).
    pub(crate) fn memo_live(&self) -> MemoLive {
        self.memo_live.clone()
    }

    /// `name(vals…)` through the statement's temporal-constructor memo
    /// (ADR-0640): the one entry the evaluator uses, so the memo's
    /// interior mutability stays behind the graph.
    pub(crate) fn construct_temporal(&self, name: &str, vals: &[Value]) -> Result<Value> {
        self.construct_memos.construct(self, name, vals)
    }

    /// The constructor memos' statement-level facts (ADR-0654 §3), for the
    /// PROFILE sink at the statement's end.
    pub(crate) fn construct_memo_record(&self) -> crate::metrics::StatementMemoRecord {
        self.construct_memos.statement_record()
    }

    /// The configured per-allocation cap (`None` = no cap).
    #[cfg(test)]
    pub(crate) fn expression_limit(&self) -> Option<u64> {
        self.expression_limit
    }

    /// The expression bytes charged so far this statement — the cumulative
    /// fact PROFILE snapshots at clause boundaries (ADR-0463). The counter
    /// resets at [`Self::begin_statement`].
    pub(crate) fn expression_built_bytes(&self) -> u64 {
        self.expression_budget.bytes()
    }

    /// Charge one `Vec<Value>` of `len` elements through the workspace's
    /// one value-buffer figure ([`crate::workspace::value_buffer_bytes`],
    /// built on the saturating `buffer_bytes_saturating`). An extreme `len`
    /// (e.g. `range(1, 10^18)`) saturates to `u64::MAX`, which the
    /// per-allocation check refuses as a typed `Error::Capacity` instead of
    /// wrapping to a small charge and letting `Vec::with_capacity` abort.
    #[inline]
    pub(crate) fn charge_value_buffer(&self, len: usize) -> Result<()> {
        self.charge_expression(crate::workspace::value_buffer_bytes(len))
    }

    /// Charge one `Vec<Value>` allocated with exactly `len` slots and
    /// never grown ([`crate::workspace::exact_value_buffer_bytes`]): the
    /// twin of [`Self::charge_value_buffer`] for `Vec::with_capacity(len)`
    /// callers, so the charge equals the allocation.
    #[inline]
    pub(crate) fn charge_exact_value_buffer(&self, len: usize) -> Result<()> {
        self.charge_expression(crate::workspace::exact_value_buffer_bytes(len))
    }

    /// Start a retaining container of `slots` value slots: charge the slot
    /// buffer (derived once) and hold its running retained total.
    pub(crate) fn retain_slots(&self, slots: usize) -> Result<RetainedTotal> {
        self.retain_bytes(crate::workspace::value_buffer_bytes(slots))
    }

    /// Start a retaining map container of `len` entries: charge the map
    /// entry-storage figure (derived once) and hold its running retained
    /// total — the map twin of [`Self::retain_slots`].
    pub(crate) fn retain_map_entries(&self, len: usize) -> Result<RetainedTotal> {
        self.retain_bytes(crate::workspace::map_entries_bytes(len))
    }

    /// Start a retaining string/byte container from `bytes` already built
    /// (0 for an empty accumulator).
    pub(crate) fn retain_bytes(&self, bytes: u64) -> Result<RetainedTotal> {
        self.charge_expression(bytes)?;
        Ok(RetainedTotal { total: bytes })
    }
}

/// One retaining container's running retained total (ADR-0463). A
/// `collect`/comprehension/UNWIND container holds every element until it
/// drops, so its total is exact and is the enforced quantity; the guard owns
/// the running sum and the check, so no site hand-spells the protocol.
#[derive(Clone)]
pub(crate) struct RetainedTotal {
    total: u64,
}

/// The per-group seats vector a streaming fold's group landing builds: how
/// many seats and the size of one. Named by the seat type, so no caller
/// writes the stride arithmetic.
#[derive(Clone, Copy)]
pub(crate) struct SeatShape {
    count: usize,
    stride: u64,
}

impl SeatShape {
    /// `count` seats of type `T`.
    pub(crate) fn of<T>(count: usize) -> Self {
        Self {
            count,
            stride: size_of::<T>() as u64,
        }
    }

    /// A table with no per-group aggregate state (a bare count fold): the
    /// seats charge nothing.
    pub(crate) const ZERO_SEATS: SeatShape = SeatShape {
        count: 0,
        stride: 0,
    };
}

impl RetainedTotal {
    /// Grow by a payload already charged where it was built (a shared clone
    /// or a value whose own construction was charged). Shared/borrowed
    /// payloads contribute nothing via [`crate::workspace::owned_heap`].
    #[inline]
    pub(crate) fn add_owned(&mut self, graph: &ExecGraph<'_>, value: &Value) -> Result<()> {
        self.add_bytes(graph, crate::workspace::owned_heap(value))
    }

    /// Land one map entry: the key's string bytes plus the value's owned
    /// payload — the one spelling of the map-entry figure the map literal
    /// and the map comprehension's projections both bill.
    #[inline]
    pub(crate) fn add_map_entry(
        &mut self,
        graph: &ExecGraph<'_>,
        key: &str,
        value: &Value,
    ) -> Result<()> {
        self.add_bytes(
            graph,
            relate_core::str_logical_bytes(key).saturating_add(crate::workspace::owned_heap(value)),
        )
    }

    /// The retained total so far — the enforced figure a PROFILE terminal
    /// record reports (the aggregate bills' read and the test-side one).
    pub(crate) fn total(&self) -> u64 {
        self.total
    }

    /// Grow by raw retained bytes (a key, an entry, a batch figure).
    #[inline]
    pub(crate) fn add_bytes(&mut self, graph: &ExecGraph<'_>, bytes: u64) -> Result<()> {
        graph.charge_retained(&mut self.total, bytes)
    }

    /// One materialized row landing in the container: the row's
    /// retained payload — a flat payload duplicated across the row's
    /// slots counts once when the row solely holds it, and a payload
    /// held beyond the row (the store, a parameter list, the group
    /// container a seed was cloned from) is borrowed and adds nothing —
    /// then the row's value buffer and its slot in the container's row
    /// vector. The one spelling of the row-landing charge — the
    /// aggregate group map's population and the projection output
    /// containers call it, charged ahead of the landing so a refusal
    /// never leaves the row retained.
    pub(crate) fn add_row(&mut self, graph: &ExecGraph<'_>, values: &[Value]) -> Result<()> {
        self.add_bytes(graph, crate::workspace::row_entry_bytes(values))
    }

    /// A bulk row landing — `count` rows of `slots_per_row` slots each —
    /// the one spelling of the count x width charge a retaining container
    /// bills before its rows land: the feed spine's held form and the
    /// conditional's buckets both call it, charged ahead of the landing
    /// so a refusal never leaves the rows retained. Both meters, exactly
    /// the charge a just-built allocation pays: PROFILE's construction
    /// telemetry records it and the running total enforces it.
    pub(crate) fn add_rows(
        &mut self,
        graph: &ExecGraph<'_>,
        count: usize,
        slots_per_row: usize,
    ) -> Result<()> {
        self.add_allocation(
            graph,
            crate::workspace::retained_rows_bytes(count, slots_per_row),
        )
    }

    /// One group-table landing in a streaming fold: the map entry's
    /// slot growth plus the key's slots and owned payload (the workspace
    /// group-entry delta — the meter's own figures, which count each key
    /// payload exactly once), then the key-half values' slot buffer. The
    /// values' own payloads add nothing by construction: the key shares
    /// every payload's `Arc` from `CachedKey::from_vals`, so `owned_heap`
    /// sees a share and the entry delta's `key_account` is the one count
    /// each payload gets. The one spelling of the group-landing charge —
    /// both folds' vacant arms and the keyless seeds call it, charged
    /// ahead of the insert so a refusal never leaves the group landed.
    ///
    /// The landing also builds the group's seats vector (its aggregate
    /// state is inline counters, so the slot buffer is the whole figure):
    /// [`SeatShape`]: the seat count and the seat type's size.
    pub(crate) fn add_group_landing(
        &mut self,
        graph: &ExecGraph<'_>,
        map_slots: usize,
        key: &[crate::group_key::GroupKey],
        vals_len: usize,
        seats: SeatShape,
    ) -> Result<()> {
        self.add_bytes(
            graph,
            crate::workspace::group_entry_insert_delta(map_slots, key),
        )?;
        self.add_bytes(graph, crate::workspace::value_buffer_bytes(vals_len))?;
        self.add_bytes(
            graph,
            crate::workspace::buffer_bytes(seats.count, seats.stride),
        )
    }

    /// Retained footprint of one `SinkStorage::SingleNode` group landing:
    /// an `IdMap<NodeId, Vec<_>>` entry plus one `node_order: Vec<NodeId>`
    /// slot, the group's inline seats buffer, and any boxed distinct-set
    /// allocations created alongside those seats.
    pub(crate) fn add_single_node_landing(
        &mut self,
        graph: &ExecGraph<'_>,
        seats: SeatShape,
        extra_seat_bytes: u64,
    ) -> Result<()> {
        /// Hashbrown control/load-factor slack per `IdMap` entry.
        const ID_MAP_SLOT_OVERHEAD: usize = 8;
        let entry_bytes = (std::mem::size_of::<relate_core::NodeId>() * 2
            + std::mem::size_of::<Vec<u8>>()
            + ID_MAP_SLOT_OVERHEAD) as u64;
        self.add_bytes(
            graph,
            entry_bytes
                + crate::workspace::buffer_bytes(seats.count, seats.stride)
                + extra_seat_bytes,
        )
    }

    /// One just-built allocation that is also retained: record it as
    /// construction-work telemetry, check it per allocation, and grow the
    /// container total.
    #[inline]
    pub(crate) fn add_allocation(&mut self, graph: &ExecGraph<'_>, bytes: u64) -> Result<()> {
        graph.charge_expression(bytes)?;
        graph.charge_retained(&mut self.total, bytes)
    }
}
