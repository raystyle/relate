//! The GPM walk machine (ADR-0758): the one explicit-stack driver that
//! replaced the engine's three recursive walks — the element walk, the
//! var-length relationship DFS, and the quantified repetition DFS. One
//! `Vec<Frame>` holds every activation: a [`Frame::Step`] per element-walk
//! position, a [`Frame::Rel`] per hop level of a var-length relationship
//! (its neighbor cursor and the hop-undo record), a [`Frame::Qpp`] per
//! repetition level of a quantified group (its group accumulators,
//! inlined reduces, and trail truncation marks). The native call stack is
//! O(pattern size) — independent of hops, repetitions and graph size, the
//! stack-safety invariant every walk engine now carries (a per-hop or
//! per-repetition recursion in a walk engine is a defect, ADR-0758 §4).
//!
//! Parity is the machine's contract: it enumerates identically to the
//! recursive walks it replaced — the same sink-call order (row order, cap
//! halts, probe answers), the same admission and predicate call points,
//! the same PROFILE tallies — pinned by the golden order/count tests in
//! `walk_order_tests.rs` and by the GPM and differential suites.
//!
//! The machine's vocabulary splits by home, the family's established
//! shape: this module owns the driver, the frame vocabulary (the
//! [`RelLevel`]/[`QppLevel`] payloads) and the Step and Rel arms; `qpp.rs`
//! owns the quantified arm — the expansion's preparation, the repetition
//! level's entry, the body-end descent, and the finish protocol — as
//! functions over the machine's frame stack, beside the reduce machinery
//! they read. The element slots the machine walks (each pattern element
//! fused with its resolved filter) are `GpmFilters`'s — built in the one
//! resolve walk, borrowed whole. The rebinding and accept policies both
//! arms read (`gpm_bind_node`/`gpm_bind_rel`, `gpm_accept_node` and its
//! target spelling, the clone-free early reject
//! `target_rejects_before_clone`) are `bind.rs`'s — the family's lowest
//! shared tier; the rel arm's hop-undo pairing (`GpmState::push_hop` /
//! `HopFrame::pop`) is the parent module's.

use std::sync::Arc;

use relate_core::tokens::{workspace_accounting, WorkspaceCharge};
use relate_ir::{NodePattern, QuantifiedPathPattern, RelPattern};

use crate::overlay::HopCursor;

use super::rel;
use super::*;

/// Which element sequence a frame walks: the pattern's top level, or the
/// body of the one active quantified group. A body names its table by
/// index into the machine's [`GpmFilters`] body tables (so a frame carries
/// no borrow of them) and its owning repetition level by frame index — a
/// body's frames sit between that level and any deeper repetition level,
/// and the body's end finds its owner by that index.
#[derive(Clone, Copy)]
pub(super) enum Seq {
    /// The pattern's top-level elements.
    Top,
    /// The body of the one active quantified group: its body table's
    /// index in the machine's [`GpmFilters`] body tables, and the frame
    /// index of the [`Frame::Qpp`] level that is enumerating it.
    Body { body: usize, owner: usize },
}

/// Expansion-invariant metadata carried across all hop levels of one
/// var-length relationship expansion.
#[derive(Clone, Copy)]
pub(super) struct RelExpansion<'a> {
    pub(super) seq: Seq,
    pub(super) rel: &'a RelPattern,
    pub(super) filter: &'a RelFilter,
    pub(super) target: Option<&'a NodePattern>,
    pub(super) continue_at: usize,
    pub(super) bounds: (u32, u32),
    pub(super) base: usize,
}

impl<'a> RelExpansion<'a> {
    pub(super) fn stop_completion(self, gctx: &GpmCtx<'_>) -> Completion {
        gctx.completion_at(self.seq, self.continue_at)
    }

    pub(super) fn admission_completion(self, gctx: &GpmCtx<'_>) -> Completion {
        if !defers_inline(self.rel) {
            return Completion::Complete;
        }
        let at = match self.target {
            Some(_) => self
                .continue_at
                .checked_sub(1)
                .expect("an expansion with a target continues past it"),
            None => self.continue_at,
        };
        gctx.completion_at(self.seq, at)
    }
}

pub(super) struct RelPrefix<'a> {
    pub(super) exp: RelExpansion<'a>,
    pub(super) hops: u32,
    pub(super) opened_by: Option<HopFrame>,
}

impl<'a> RelPrefix<'a> {
    pub(super) fn with_phase(self, phase: RelPhase<'a>) -> RelLevel<'a> {
        let charge = phase.state_charge();
        RelLevel {
            prefix: self,
            phase,
            charge,
        }
    }
}

pub(super) struct RelLevel<'a> {
    pub(super) prefix: RelPrefix<'a>,
    pub(super) phase: RelPhase<'a>,
    pub(super) charge: u64,
}

impl<'a> RelLevel<'a> {
    pub(super) fn split(self) -> (RelPrefix<'a>, RelPhase<'a>) {
        (self.prefix, self.phase)
    }

    pub(super) fn descended(
        exp: RelExpansion<'a>,
        hops: u32,
        opened_by: Option<HopFrame>,
        state: GpmState,
    ) -> Self {
        RelPrefix {
            exp,
            hops,
            opened_by,
        }
        .with_phase(RelPhase::Entry(state))
    }

    pub(super) fn seeded(
        seq: Seq,
        rel: &'a RelPattern,
        filter: &'a RelFilter,
        tail: (Option<&'a NodePattern>, usize),
        bounds: (u32, u32),
        base: usize,
        state: GpmState,
    ) -> Self {
        RelPrefix {
            exp: RelExpansion {
                seq,
                rel,
                filter,
                target: tail.0,
                continue_at: tail.1,
                bounds,
                base,
            },
            hops: 0,
            opened_by: None,
        }
        .with_phase(RelPhase::Entry(state))
    }
}

/// The expansion-invariant half of one repetition level — everything a
/// quantified expansion fixes for all its levels: the group's QPP and
/// body table, the stop's continuation and target, the resolved
/// repetition ceiling (the group's written max, or the GPM engine's
/// unbounded ceiling, `GpmCtx::unbounded_dfs_cap`, for an unbounded
/// group — the floor reads `qpp.min` directly, one spelling of the
/// fact), the pre-bound group lists captured once at the expansion's
/// entry (the legacy exact-trail pins), and the group's classified
/// predicates (ADR-0754: the eager gate each hop, the deferred ride
/// every accepted state). Carried whole from parent to child, so no
/// level re-spells it.
#[derive(Clone)]
pub(super) struct QppExpansion<'a> {
    pub(super) qpp: &'a QuantifiedPathPattern,
    /// The group's body table, by the caller's [`GpmFilters`] body index
    /// — the body walk's element sequence.
    pub(super) body: usize,
    pub(super) target: Option<&'a NodePattern>,
    /// Where the walk continues in the top-level sequence on an accepted
    /// stop.
    pub(super) continue_at: usize,
    pub(super) max: u32,
    /// The pins are shared by every level — a derived clone is one Arc
    /// bump, never a copy of the map.
    pub(super) prebound: Arc<BTreeMap<String, Value>>,
    /// The group's classified predicates, shared by every level the same
    /// way — one Arc bump.
    pub(super) predicates: Arc<super::GroupPredicates>,
}

/// One repetition level of a quantified group expansion — the recursive
/// `gpm_qpp_dfs` activation's whole state: the expansion-invariant half
/// ([`QppExpansion`]) plus this level's own count, accumulators, reduce
/// folds and trail. `trail` is the pattern-level walk state this level
/// mutates per iteration, `None` exactly while the child level above
/// holds it; `marks` is where the trail's node and rel slices truncate
/// when that child returns (the lengths the trail had when this level
/// was pushed — every iteration's extend returns to it, the recursive
/// descent's record-and-truncate). `parent` names the frame a descent
/// pushed this level from — `None` for a step-seeded level, whose trail
/// dies with the expansion exactly as the recursion's nested call's
/// state did.
pub(super) struct QppLevel<'a> {
    pub(super) parent: Option<usize>,
    pub(super) expansion: QppExpansion<'a>,
    pub(super) count: u32,
    pub(super) reduces: Vec<qpp::BranchReduce<'a>>,
    pub(super) marks: (usize, usize),
    pub(super) phase: QppPhase,
    pub(super) charge: u64,
}

impl<'a> QppLevel<'a> {
    pub(super) fn with_phase(mut self, phase: QppPhase) -> Self {
        self.charge = phase.state_charge();
        self.phase = phase;
        self
    }

    /// One level descended from `expansion`: the count is advanced by the caller,
    /// and the truncation marks are derived here from `qtrail` — the truncation point
    /// cannot disagree with the trail it is built from.
    pub(super) fn descended(
        expansion: QppExpansion<'a>,
        owner: usize,
        count: u32,
        reduces: Vec<qpp::BranchReduce<'a>>,
        qtrail: QppTrail,
    ) -> Self {
        let marks = (qtrail.trail.nodes.len(), qtrail.trail.rels.len());
        QppLevel {
            parent: Some(owner),
            expansion,
            count,
            reduces,
            marks,
            phase: QppPhase::WaitingChild,
            charge: 0,
        }
        .with_phase(QppPhase::Entry(qtrail))
    }
}

/// One element-walk position: process `seq`'s element at `index` against `state`.
pub(super) struct StepFrame {
    pub(super) seq: Seq,
    pub(super) index: usize,
    pub(super) state: GpmState,
    charge: u64,
}

impl StepFrame {
    pub(super) fn new(seq: Seq, index: usize, state: GpmState) -> Self {
        let charge = gpm_state_bytes(&state);
        StepFrame {
            seq,
            index,
            state,
            charge,
        }
    }

    pub(super) fn charge(&self) -> u64 {
        self.charge
    }

    pub(super) fn refresh_charge(&mut self, meter: &mut WalkMeter) {
        let old = self.charge;
        let new = gpm_state_bytes(&self.state);
        self.charge = new;
        meter.replace(ChargeKind::FrameState, old, new);
    }
}

/// One activation of the walk — the explicit-stack spelling of what the
/// recursive engine held in native frames (ADR-0758 §1). A frame is
/// pushed by the arm that consumes it and popped by the driver when its
/// work is done; only the top frame runs.
#[allow(clippy::large_enum_variant)]
pub(super) enum Frame<'a> {
    Step(StepFrame),
    Rel(RelLevel<'a>),
    Qpp(QppLevel<'a>),
}

pub(super) enum RelPhase<'a> {
    Entry(GpmState),
    Armed(GpmState),
    Loop {
        state: GpmState,
        cursor: HopCursor<'a>,
    },
    WaitingChild {
        cursor: HopCursor<'a>,
    },
}

impl RelPhase<'_> {
    pub(super) fn state(&self) -> Option<&GpmState> {
        match self {
            RelPhase::Entry(state) | RelPhase::Armed(state) | RelPhase::Loop { state, .. } => {
                Some(state)
            }
            RelPhase::WaitingChild { .. } => None,
        }
    }

    pub(super) fn state_charge(&self) -> u64 {
        self.state().map_or(0, gpm_state_bytes)
    }
}

/// Helper returning the exact heap capacity in bytes of a vector.
#[inline]
pub(super) fn vec_cap_bytes<T>(v: &Vec<T>) -> u64 {
    crate::memory::vec_heap_exact(v.capacity(), std::mem::size_of::<T>() as u64)
}

pub(super) fn gpm_state_bytes(state: &GpmState) -> u64 {
    if !workspace_accounting() {
        return 0;
    }
    let mut bytes = vec_cap_bytes(&state.nodes);
    bytes = bytes.saturating_add(vec_cap_bytes(&state.rels));
    bytes = bytes.saturating_add(crate::workspace::buffer_bytes(
        state.used.len(),
        std::mem::size_of::<relate_core::RelId>() as u64,
    ));
    bytes = bytes.saturating_add(crate::workspace::row_landing_bytes(state.row.values()));
    bytes
}

/// A quantified group accumulator list with recorded per-value charges in a single entry buffer.
#[derive(Clone, Default)]
pub(super) struct ChargedList {
    items: Vec<(Value, u64)>,
}

impl ChargedList {
    pub(super) fn values(&self) -> impl Iterator<Item = &Value> {
        self.items.iter().map(|(v, _)| v)
    }

    pub(super) fn equals_pinned(&self, pinned: &Value) -> bool {
        match pinned {
            Value::List(pinned_list) => {
                pinned_list.len() == self.items.len()
                    && pinned_list
                        .iter()
                        .zip(&self.items)
                        .all(|(a, (b, _))| a.eq_non_null(b))
            }
            _ => false,
        }
    }
}

/// The mutable walk state and accumulated group lists passed linearly down
/// and up the repetition levels of a quantified group expansion. Carried
/// inside [`QppPhase::{Entry, Armed, Body}`] so [`QppPhase::WaitingChild`]
/// holds neither, making accumulator desync unrepresentable.
pub(super) struct QppTrail {
    pub(super) trail: GpmState,
    pub(super) lists: Vec<(Arc<str>, ChargedList)>,
    elements_heap: u64,
}

impl QppTrail {
    pub(super) fn new(trail: GpmState, lists: Vec<(Arc<str>, ChargedList)>) -> Self {
        QppTrail {
            trail,
            lists,
            elements_heap: 0,
        }
    }

    pub(super) fn push_value(&mut self, list_idx: usize, val: Value) {
        let charge = if workspace_accounting() {
            crate::workspace::owned_heap(&val)
        } else {
            0
        };
        self.elements_heap = self.elements_heap.saturating_add(charge);
        self.lists[list_idx].1.items.push((val, charge));
    }

    pub(super) fn truncate_lists(&mut self, target_len: usize) {
        for (_, list) in &mut self.lists {
            if list.items.len() > target_len {
                for (_, charge) in &list.items[target_len..] {
                    self.elements_heap = self.elements_heap.saturating_sub(*charge);
                }
                list.items.truncate(target_len);
            }
        }
    }

    pub(super) fn retained_bytes(&self) -> u64 {
        let mut bytes = self.elements_heap;
        bytes = bytes.saturating_add(vec_cap_bytes(&self.lists));
        for (_, list) in &self.lists {
            bytes = bytes.saturating_add(vec_cap_bytes(&list.items));
        }
        bytes
    }
}

pub(super) enum QppPhase {
    Entry(QppTrail),
    Armed(QppTrail),
    Body(QppTrail),
    WaitingChild,
}

impl QppPhase {
    pub(super) fn state_charge(&self) -> u64 {
        match self {
            QppPhase::Entry(t) | QppPhase::Armed(t) | QppPhase::Body(t) => {
                gpm_state_bytes(&t.trail)
            }
            QppPhase::WaitingChild => 0,
        }
    }
}

impl<'a> Frame<'a> {
    pub(super) fn charge(&self) -> u64 {
        match self {
            Frame::Step(step) => step.charge(),
            Frame::Rel(level) => level.charge,
            Frame::Qpp(level) => level.charge,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChargeKind {
    FrameState,
    Neighbors,
    Qpp,
}

/// Running meter tracking dynamic heap allocations retained by the walk machine.
#[derive(Default)]
pub(super) struct WalkMeter {
    frames_state: u64,
    neighbors: u64,
    qpp: u64,
}

impl WalkMeter {
    fn slot(&mut self, kind: ChargeKind) -> &mut u64 {
        match kind {
            ChargeKind::FrameState => &mut self.frames_state,
            ChargeKind::Neighbors => &mut self.neighbors,
            ChargeKind::Qpp => &mut self.qpp,
        }
    }

    pub(super) fn add(&mut self, kind: ChargeKind, bytes: u64) {
        let slot = self.slot(kind);
        *slot = slot.saturating_add(bytes);
    }

    pub(super) fn sub(&mut self, kind: ChargeKind, bytes: u64) {
        let slot = self.slot(kind);
        *slot = slot.saturating_sub(bytes);
    }

    pub(super) fn replace(&mut self, kind: ChargeKind, old: u64, new: u64) {
        let slot = self.slot(kind);
        *slot = slot.saturating_sub(old).saturating_add(new);
    }

    #[cfg(debug_assertions)]
    pub(super) fn get(&self, kind: ChargeKind) -> u64 {
        match kind {
            ChargeKind::FrameState => self.frames_state,
            ChargeKind::Neighbors => self.neighbors,
            ChargeKind::Qpp => self.qpp,
        }
    }

    pub(super) fn total_bytes(&self) -> u64 {
        self.frames_state
            .saturating_add(self.neighbors)
            .saturating_add(self.qpp)
    }

    pub(super) fn reset(&mut self) {
        self.frames_state = 0;
        self.neighbors = 0;
        self.qpp = 0;
    }
}

/// The frame stack tracking active walk frames and their incremental meter state.
pub(super) struct FrameStack<'a> {
    frames: Vec<Frame<'a>>,
    meter: WalkMeter,
}

impl<'a> FrameStack<'a> {
    pub(super) fn new() -> Self {
        FrameStack {
            frames: Vec::new(),
            meter: WalkMeter::default(),
        }
    }

    pub(super) fn push(&mut self, frame: Frame<'a>) {
        self.meter.add(ChargeKind::FrameState, frame.charge());
        self.frames.push(frame);
    }

    pub(super) fn pop(&mut self) -> Option<Frame<'a>> {
        let frame = self.frames.pop()?;
        self.meter.sub(ChargeKind::FrameState, frame.charge());
        Some(frame)
    }

    /// The step frame's pop, whole — the step arm's one consume helper (the
    /// terminal and both expansion seeds).
    pub(super) fn pop_step(&mut self) -> (Seq, usize, GpmState) {
        match self.pop() {
            Some(Frame::Step(step)) => (step.seq, step.index, step.state),
            _ => unreachable!("the step arm pops the step frame it dispatched on"),
        }
    }

    pub(super) fn top(&self) -> Option<&Frame<'a>> {
        self.frames.last()
    }

    pub(super) fn step_head(&self) -> (Seq, usize) {
        match self.frames.last() {
            Some(Frame::Step(step)) => (step.seq, step.index),
            _ => unreachable!("the step arm runs with a step frame on top"),
        }
    }

    pub(super) fn advance_step(
        &mut self,
        gctx: &GpmCtx<'_>,
        node: &'a NodePattern,
    ) -> Result<bool> {
        let step = match self.frames.last_mut() {
            Some(Frame::Step(step)) => step,
            _ => unreachable!("the step arm runs with a step frame on top"),
        };
        let completion = gctx.completion_at(step.seq, step.index + 1);
        if gpm_accept_node(gctx, node, &mut step.state, completion)? {
            step.index += 1;
            step.refresh_charge(&mut self.meter);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub(super) fn qpp_level_mut(&mut self, owner: usize) -> &mut QppLevel<'a> {
        match self.frames.get_mut(owner) {
            Some(Frame::Qpp(l)) => l,
            _ => unreachable!("the level at owner must be a Qpp level"),
        }
    }

    pub(super) fn take_qpp_trail(&mut self, owner: usize) -> (QppExpansion<'a>, u32, QppTrail) {
        let level = match self.frames.get_mut(owner) {
            Some(Frame::Qpp(l)) => l,
            _ => unreachable!("the level at owner must be a Qpp level"),
        };
        let QppPhase::Body(qtrail) = std::mem::replace(&mut level.phase, QppPhase::WaitingChild)
        else {
            unreachable!("the owner level holds its trail in Body while its body walks");
        };
        let old_charge = level.charge;
        level.charge = 0;
        self.meter.sub(ChargeKind::FrameState, old_charge);
        (level.expansion.clone(), level.count, qtrail)
    }

    pub(super) fn restore_qpp_trail(&mut self, owner: usize, mut qtrail: QppTrail) {
        let level = match self.frames.get_mut(owner) {
            Some(Frame::Qpp(l)) => l,
            _ => unreachable!("the level at owner must be a Qpp level"),
        };
        let QppPhase::WaitingChild = level.phase else {
            unreachable!("a descent-pushed level finishes on a WaitingChild parent");
        };
        let old_qpp_bytes = qtrail.retained_bytes();
        qtrail.trail.nodes.truncate(level.marks.0);
        qtrail.trail.rels.truncate(level.marks.1);
        let target_len = level.count as usize;
        qtrail.truncate_lists(target_len);
        let new_qpp_bytes = qtrail.retained_bytes();
        level.phase = QppPhase::Body(qtrail);
        let charge = level.phase.state_charge();
        level.charge = charge;
        self.meter
            .replace(ChargeKind::Qpp, old_qpp_bytes, new_qpp_bytes);
        self.meter.add(ChargeKind::FrameState, charge);
    }

    pub(super) fn len(&self) -> usize {
        self.frames.len()
    }

    pub(super) fn clear(&mut self) {
        self.frames.clear();
        self.meter.reset();
    }

    pub(super) fn add_charge(&mut self, kind: ChargeKind, bytes: u64) {
        self.meter.add(kind, bytes);
    }

    pub(super) fn sub_charge(&mut self, kind: ChargeKind, bytes: u64) {
        self.meter.sub(kind, bytes);
    }

    pub(super) fn replace_charge(&mut self, kind: ChargeKind, old: u64, new: u64) {
        self.meter.replace(kind, old, new);
    }

    pub(super) fn retained_bytes(&self) -> u64 {
        vec_cap_bytes(&self.frames).saturating_add(self.meter.total_bytes())
    }

    #[cfg(debug_assertions)]
    pub(super) fn frame_state_bytes(&self) -> u64 {
        self.meter.get(ChargeKind::FrameState)
    }

    #[cfg(debug_assertions)]
    pub(super) fn scan_frames_state_bytes(&self) -> u64 {
        self.frames.iter().map(Frame::charge).sum()
    }
}

/// The GPM walk machine: the driver loop over the frame stack. Built once
/// per `match_gpm_path` walk and run once per start state — the frame
/// stack drains (or is cleared, on the rider's halt) per run, so a start
/// state's frames never mix with another's.
pub(super) struct WalkMachine<'a, 'sink> {
    gctx: &'a GpmCtx<'a>,
    /// The pattern's resolved tables — the fused element/filter slot
    /// view (built in [`GpmFilters`]'s one resolve walk) and the groups'
    /// body slot tables, borrowed as one value so the machine cannot be
    /// built from two unrelated patterns' halves.
    filters: &'a GpmFilters<'a>,
    stack: FrameStack<'a>,
    /// The pattern's sink: every complete top-level state (the
    /// [`Seq::Top`] end) is delivered here, in enumeration order.
    sink: &'sink mut StateSink<'sink>,
    /// Per-start-state edge-visit budget shared with `pattern_walk::WALK_BUDGET`.
    /// Reset in [`WalkMachine::run`] so each start state gets the full budget
    /// while a cyclic explosion fails promptly with `WalkBudgetExceeded`.
    budget: crate::pattern_walk::TrailWalkBudget,
    charge: WorkspaceCharge,
}

impl<'a> WalkMachine<'a, '_> {
    /// The machine's one construction: the walk's context, the pattern's
    /// resolved tables (one borrowed `GpmFilters`), and the pattern's
    /// sink.
    pub(super) fn new<'sink>(
        gctx: &'a GpmCtx<'a>,
        filters: &'a GpmFilters<'a>,
        sink: &'sink mut StateSink<'sink>,
    ) -> WalkMachine<'a, 'sink> {
        WalkMachine {
            gctx,
            filters,
            stack: FrameStack::new(),
            sink,
            budget: crate::pattern_walk::TrailWalkBudget::default(),
            charge: WorkspaceCharge::empty(),
        }
    }

    fn sync_charge(&mut self) -> Result<()> {
        #[cfg(debug_assertions)]
        debug_assert_eq!(
            self.stack.frame_state_bytes(),
            self.stack.scan_frames_state_bytes(),
            "incremental frames_state_bytes drifted from full scan"
        );
        let stack = &self.stack;
        self.charge.resize_with(|| stack.retained_bytes())
    }

    /// Run one start state's whole walk: the element walk from `index`
    /// over `state`, driving the frame stack to exhaustion (or the
    /// rider's halt — a global fact the driver reads between frames). The
    /// stack is empty when the call returns, either way: a drain finished
    /// every frame, and the halt exit clears the rest — a halted run's
    /// dead frames never leak into the next start state's walk.
    pub(super) fn run(&mut self, index: usize, state: GpmState) -> Result<()> {
        self.budget.reset();
        self.stack
            .push(Frame::Step(StepFrame::new(Seq::Top, index, state)));
        let walked = self.sync_charge().and_then(|()| self.drive());
        self.stack.clear();
        self.charge
            .resize(0)
            .expect("releasing a workspace charge never refuses");
        walked
    }

    /// The driver: dispatch the top frame until the stack drains or the
    /// rider halts. Every halt is global (`GpmCtx::halted`), so a halt
    /// anywhere ends the whole walk — the recursive engine's unwind
    /// through every enclosing activation, spelled as one return; the
    /// phase the driver's peek already matched rides into the arm, so
    /// the arms never re-read the top frame to recover it.
    fn drive(&mut self) -> Result<()> {
        while !self.gctx.halted() {
            let Some(frame) = self.stack.top() else {
                return Ok(());
            };
            // The driver's invariant: only the top frame runs.
            match frame {
                Frame::Step(_) => self.step()?,
                Frame::Rel(_) => rel::rel_entry(self.gctx, &mut self.stack, &mut self.budget)?,
                Frame::Qpp(_) => {
                    qpp::qpp_entry(self.gctx, &mut self.stack)?;
                }
            }
            self.sync_charge()?;
        }
        Ok(())
    }

    /// The Step arm — the recursive `gpm_walk_elements` activation: the
    /// element at `index` against the frame's state. A node element
    /// accepts and advances in place; a relationship or quantified
    /// element pops this frame and pushes its expansion seeded with the
    /// state; the sequence's end is its terminal.
    fn step(&mut self) -> Result<()> {
        let (seq, index) = self.stack.step_head();
        // `Seq` resolved once into the two facts it stands for: the
        // element table the position indexes, and the terminal the
        // sequence's end takes (the pattern's sink at the top level; the
        // body-end descent for a group body, by its owner's frame index).
        let (slots, terminal): (&[Slot<'a>], Option<usize>) = match seq {
            Seq::Top => (&self.filters.slots, None),
            Seq::Body { body, owner } => (&self.filters.bodies[body], Some(owner)),
        };
        let Some(slot) = slots.get(index) else {
            // The sequence's end: the terminal.
            let (_, _, state) = self.stack.pop_step();
            return match terminal {
                None => (*self.sink)(state),
                Some(owner) => qpp::qpp_descend(self.gctx, &mut self.stack, owner, state),
            };
        };
        match slot {
            Slot::Node(node) => {
                if !self.stack.advance_step(self.gctx, node)? {
                    let (_, _, _) = self.stack.pop_step();
                }
                Ok(())
            }
            // The expansion's seed (the recursive `gpm_expand_relationship`'s
            // whole body): the hop bounds and the segment base, read before
            // the state moves into the level.
            Slot::Rel(rel, filter) => {
                let tail = expansion_tail(slots, index);
                let (seq, _, state) = self.stack.pop_step();
                let bounds =
                    crate::pattern_walk::hop_bounds_with(rel, || self.gctx.unbounded_dfs_cap());
                let base = state.rels.len();
                self.stack.push(Frame::Rel(RelLevel::seeded(
                    seq, rel, filter, tail, bounds, base, state,
                )));
                Ok(())
            }
            Slot::Group(qpp, predicates, body) => {
                let tail = expansion_tail(slots, index);
                let (_, _, state) = self.stack.pop_step();
                let qpp_bytes = qpp::qpp_seed(
                    self.gctx,
                    &mut self.stack,
                    qpp,
                    predicates,
                    *body,
                    tail,
                    state,
                )?;
                self.stack.add_charge(ChargeKind::Qpp, qpp_bytes);
                Ok(())
            }
        }
    }
}

/// The expansion's target: the node element that follows the expansion
/// at `index`, when one does — the walk then advances past the pair; an
/// expansion with no node element behind it advances one element and
/// hands the expansion no target. The one spelling of the lookahead both
/// expansion arms read.
fn expansion_tail<'a>(slots: &[Slot<'a>], index: usize) -> (Option<&'a NodePattern>, usize) {
    match slots.get(index + 1) {
        Some(Slot::Node(node)) => (Some(node), index + 2),
        _ => (None, index + 1),
    }
}

#[cfg(test)]
#[path = "walk_tests.rs"]
mod tests;
