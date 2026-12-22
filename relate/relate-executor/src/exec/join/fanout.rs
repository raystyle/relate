//! Streaming probe fan-out and candidate expansion for HashJoin.

use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use relate_core::{NodeId, Result};
use relate_ir::PathPattern;
use relate_names::SmallName;

use crate::ctx::ExecCtx;
use crate::overlay::ExecGraph;
use crate::pattern_walk::{RelFilter, UsedRels, WalkLadder};
use crate::row::{Row, RowRung};
use crate::UsedSet;

use crate::exec::expand::{match_node, PathMatch};
use crate::exec::far_probe::FarProbe;
use crate::exec::profiling::count_hash_join;
use crate::exec::pushdown::{residual_ok, Residual};
use crate::exec::rider::BindingSink;
use crate::exec::WalkTallies;

use super::index::{BuildTable, HashIndex, JoinKey};
use super::predicate_spec;
use super::row_join_key;
use super::semi_mask::SemiMask;

pub(super) enum PendingProbe {
    Multiplicity {
        b_row: Row,
        remaining: u64,
    },
    Rows {
        b_row: Row,
        b_used: UsedSet,
        key: JoinKey,
        next_idx: usize,
    },
}

/// Queue of pending probe expansions with automatic workspace memory accounting.
struct PendingQueue {
    entries: VecDeque<PendingProbe>,
    charge: relate_core::tokens::WorkspaceCharge,
}

impl PendingQueue {
    fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            charge: relate_core::tokens::WorkspaceCharge::empty(),
        }
    }

    fn push(&mut self, probe: PendingProbe) -> Result<()> {
        self.entries.push_back(probe);
        self.charge.resize_with(|| {
            crate::workspace::buffer_bytes(
                self.entries.len(),
                std::mem::size_of::<PendingProbe>() as u64,
            )
        })?;
        Ok(())
    }

    fn pop_front(&mut self) -> Option<PendingProbe> {
        let popped = self.entries.pop_front();
        if self.entries.is_empty() {
            self.charge = relate_core::tokens::WorkspaceCharge::empty();
        }
        popped
    }

    fn front_mut(&mut self) -> Option<&mut PendingProbe> {
        self.entries.front_mut()
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.charge = relate_core::tokens::WorkspaceCharge::empty();
    }
}

/// Streaming probe fan-out: streams candidate by candidate, merging matching rows directly
/// into the output batch stream without retaining an unbounded buffer of side B rows.
pub(super) struct HashFanOut<'a, 'r> {
    ctx: ExecCtx<'a>,
    index: HashIndex<'r>,
    semi_mask: Rc<SemiMask>,
    join_vars: Vec<&'r SmallName>,
    merge: HashMerge,
    residual: &'r Residual<'r>,
    base_row: Row,
    candidates: std::vec::IntoIter<NodeId>,
    pending: PendingQueue,
    probe: FarProbe,
    pattern: &'r PathPattern,
    rel_filters: Vec<RelFilter>,
    rel_seek: Option<relate_core::RelId>,
    ladder: WalkLadder,
    start_k: usize,
    spec: predicate_spec::WalkSpec,
    probe_rows: u64,
}

impl<'a, 'r> HashFanOut<'a, 'r> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        ctx: ExecCtx<'a>,
        index: HashIndex<'r>,
        semi_mask: Rc<SemiMask>,
        join_vars: Vec<&'r SmallName>,
        merge: HashMerge,
        residual: &'r Residual<'r>,
        base_row: Row,
        candidates: Vec<NodeId>,
        probe: FarProbe,
        pattern: &'r PathPattern,
        rel_filters: Vec<RelFilter>,
        rel_seek: Option<relate_core::RelId>,
        ladder: WalkLadder,
        start_k: usize,
        spec: predicate_spec::WalkSpec,
    ) -> Self {
        Self {
            ctx,
            index,
            semi_mask,
            join_vars,
            merge,
            residual,
            base_row,
            candidates: candidates.into_iter(),
            pending: PendingQueue::new(),
            probe,
            pattern,
            rel_filters,
            rel_seek,
            ladder,
            start_k,
            spec,
            probe_rows: 0,
        }
    }

    fn exhaust(&mut self) {
        self.candidates = Vec::new().into_iter();
        self.pending.clear();
    }
}

impl Drop for HashFanOut<'_, '_> {
    fn drop(&mut self) {
        count_hash_join(crate::metrics::HashJoinCounters {
            build_rows: self.index.slots as u64,
            probe_rows: self.probe_rows,
            semi_mask_rejected: self.semi_mask.rejected(),
        });
    }
}

impl Iterator for HashFanOut<'_, '_> {
    type Item = Result<Row>;

    fn next(&mut self) -> Option<Result<Row>> {
        loop {
            if let Err(err) = self.ctx.graph.cancel_tick() {
                self.exhaust();
                return Some(Err(err));
            }
            while let Some(front) = self.pending.front_mut() {
                match front {
                    PendingProbe::Multiplicity { b_row, remaining } => {
                        if *remaining > 0 {
                            *remaining -= 1;
                            let row = b_row.clone();
                            if *remaining == 0 {
                                self.pending.pop_front();
                            }
                            return Some(Ok(row));
                        } else {
                            self.pending.pop_front();
                        }
                    }
                    PendingProbe::Rows {
                        b_row,
                        b_used,
                        key,
                        next_idx,
                    } => {
                        let BuildTable::Rows(by_key) = &self.index.table else {
                            unreachable!();
                        };
                        let Some(a_entries) = by_key.get(key) else {
                            self.pending.pop_front();
                            continue;
                        };
                        while *next_idx < a_entries.len() {
                            let (a_row, a_used) = a_entries[*next_idx];
                            *next_idx += 1;
                            if !a_used.is_disjoint(b_used) {
                                continue;
                            }
                            let mut merged = a_row.clone();
                            merged.stamp(
                                &self.merge.rung,
                                self.merge
                                    .fresh_slots
                                    .iter()
                                    .map(|&s| b_row.values()[s].clone()),
                            );
                            for &s in &self.merge.bound_slots {
                                merged.insert(
                                    self.merge.b_names[s].clone(),
                                    b_row.values()[s].clone(),
                                );
                            }
                            match residual_ok(
                                self.ctx.graph,
                                &merged,
                                self.ctx.params,
                                self.residual,
                            ) {
                                Ok(true) => return Some(Ok(merged)),
                                Ok(false) => continue,
                                Err(err) => return Some(Err(err)),
                            }
                        }
                        self.pending.pop_front();
                    }
                }
            }

            let cand = self.candidates.next()?;

            if let Err(err) = self.expand_candidate(cand) {
                self.exhaust();
                return Some(Err(err));
            }
        }
    }
}

impl HashFanOut<'_, '_> {
    fn expand_candidate(&mut self, cand: NodeId) -> Result<()> {
        self.ctx.graph.cancel_tick()?;
        let tallies = WalkTallies::default();
        let pm = PathMatch {
            graph: self.ctx.graph,
            path: self.pattern,
            params: self.ctx.params,
            residual: self.residual,
            probe: &self.probe,
            rel_seek: self.rel_seek,
            spec: &self.spec,
            ladder: &self.ladder,
            tallies: &tallies,
            rel_filters: &self.rel_filters,
        };

        let mut sink = HashProbeSink {
            index: &self.index,
            join_vars: &self.join_vars,
            residual: self.residual,
            params: self.ctx.params,
            pending: &mut self.pending,
            probe_rows: &mut self.probe_rows,
        };

        if self.start_k == 0 {
            match_node(
                &pm,
                0,
                self.base_row.clone(),
                UsedRels::default(),
                Some(cand),
                0,
                &mut sink,
            )
        } else {
            crate::exec::pivot::forced_pivot_expansion(
                &pm,
                self.start_k,
                &self.base_row,
                &UsedRels::default(),
                [cand],
                &mut sink,
            )
        }
    }
}

struct HashProbeSink<'s, 'a, 'r> {
    index: &'s HashIndex<'r>,
    join_vars: &'s [&'r SmallName],
    residual: &'r Residual<'r>,
    params: &'a BTreeMap<String, relate_core::Value>,
    pending: &'s mut PendingQueue,
    probe_rows: &'s mut u64,
}

impl BindingSink for HashProbeSink<'_, '_, '_> {
    fn offer(&mut self, graph: &ExecGraph<'_>, b_row: Row, used: &UsedRels) -> Result<()> {
        *self.probe_rows += 1;
        let key = row_join_key(&b_row, self.join_vars);
        match &self.index.table {
            BuildTable::Rows(by_key) => {
                if by_key.contains_key(&key) {
                    self.pending.push(PendingProbe::Rows {
                        b_row,
                        b_used: used.to_set(),
                        key,
                        next_idx: 0,
                    })?;
                }
            }
            BuildTable::Multiplicity(counts) => {
                if let Some(&count) = counts.get(&key) {
                    if count > 0 && residual_ok(graph, &b_row, self.params, self.residual)? {
                        self.pending.push(PendingProbe::Multiplicity {
                            b_row,
                            remaining: count,
                        })?;
                    }
                }
            }
        }
        Ok(())
    }

    fn halted(&self) -> bool {
        false
    }
}

/// Merged-row schema mapping.
pub(super) struct HashMerge {
    pub(super) rung: RowRung,
    pub(super) fresh_slots: Vec<usize>,
    pub(super) bound_slots: Vec<usize>,
    pub(super) b_names: Vec<String>,
}

pub(super) fn merged_schema(a_names: &[String], b_names: &[String]) -> HashMerge {
    let mut merged_names = a_names.to_vec();
    let mut fresh_slots = Vec::new();
    let mut bound_slots = Vec::new();
    for (slot, name) in b_names.iter().enumerate() {
        if a_names.iter().any(|bound| bound == name) {
            bound_slots.push(slot);
        } else {
            fresh_slots.push(slot);
            merged_names.push(name.clone());
        }
    }
    HashMerge {
        rung: RowRung::from_names(&merged_names),
        fresh_slots,
        bound_slots,
        b_names: b_names.to_vec(),
    }
}
