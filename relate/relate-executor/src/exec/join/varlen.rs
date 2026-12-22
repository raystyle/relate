//! Junction-split HashJoin and SemiMask SIP operator over Var-Length / Frontier NFA legs.
//!
//! Splits a single path pattern at junction node `c` separating a fixed leg `L_fixed`
//! and a var-length/QPP leg `L_var`. Depending on which leg is selective, builds a
//! charged [`JunctionBuildTable`] keyed on `c` and streams the probe leg directly into
//! the output sink without uncharged intermediate row buffers (ADR-0555, ADR-0737).

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use relate_core::{NodeId, Result, Value};
use relate_ir::{path_pattern_vars, Expr, MatchMode, PathPattern};
use relate_names::SmallName;
use relate_planner::{
    can_reverse_varlen_leg, detect_junction_split, junction_legs_have_cross_inline_refs,
    reverse_varlen_leg, split_junction_legs,
};

use crate::ctx::ExecCtx;
use crate::exec::expand::match_resolved_path;
use crate::exec::graph_stats::{element_estimate, GraphStats};
use crate::exec::ladder_facts::MatchClauseInputs;
use crate::exec::one_path::{match_one_path, PathFilters};
use crate::exec::pattern_policies::{MatchReduce, MatchTail};
use crate::exec::profiling::count_hash_join;
use crate::exec::pushdown::{flatten_and_owned, match_scope, MatchCap, Residual};
use crate::exec::rider::{BindingSink, Rider};
use crate::exec::sink::SinkProjection;
use crate::overlay::{ExecGraph, RetainedTotal};
use crate::pattern_walk::UsedRels;
use crate::row::Row;
use crate::UsedSet;

use super::build_storage::{merge_missing_columns, BuildStorage, ChargedBuildTable};
use super::semi_mask::SemiMask;
use super::{downstream_projection, internal_vars_unused_downstream, min_side_rows, row_node_id};

/// Check if relationship types between two legs are explicit, non-empty, and disjoint.
fn legs_rel_types_disjoint(fixed: &PathPattern, var: &PathPattern) -> bool {
    let mut fixed_types = HashSet::new();
    for r in &fixed.rels {
        if r.types.is_empty() || r.type_expr.is_some() {
            return false;
        }
        for name in r.type_names() {
            fixed_types.insert(name);
        }
    }
    let mut var_types = HashSet::new();
    for r in &var.rels {
        if r.types.is_empty() || r.type_expr.is_some() {
            return false;
        }
        for name in r.type_names() {
            var_types.insert(name);
        }
    }
    fixed_types.is_disjoint(&var_types)
}

fn expr_references_any(expr: &Expr, vars: &HashSet<String>) -> bool {
    let mut used = HashSet::new();
    crate::eval::expr_vars(expr, &mut used);
    used.iter().any(|v| vars.contains(v))
}

fn is_multiplicity_downstream(
    build_leg: &PathPattern,
    junction_var: &SmallName,
    conjuncts: &[Expr],
    projection: Option<&SinkProjection<'_>>,
    reduce: Option<&MatchReduce<'_>>,
) -> bool {
    if build_leg.has_path_name() {
        return false;
    }
    let internal: HashSet<String> = path_pattern_vars(build_leg)
        .filter(|v| *v != junction_var)
        .map(|v| v.to_string())
        .collect();
    internal_vars_unused_downstream(
        &internal,
        conjuncts,
        downstream_projection(projection, reduce),
    )
}

enum JunctionBuildMode {
    Multiplicity,
    Rows,
}

struct JunctionBuildTable {
    table: ChargedBuildTable<NodeId, (Row, UsedSet)>,
}

impl JunctionBuildTable {
    fn new(graph: &ExecGraph<'_>, mode: JunctionBuildMode) -> Result<Self> {
        let storage = match mode {
            JunctionBuildMode::Multiplicity => BuildStorage::multiplicity(),
            JunctionBuildMode::Rows => BuildStorage::rows(),
        };
        Ok(Self {
            table: ChargedBuildTable::new(graph, storage)?,
        })
    }

    fn insert(
        &mut self,
        graph: &ExecGraph<'_>,
        key: NodeId,
        row: Row,
        used: UsedSet,
    ) -> Result<()> {
        self.table
            .land(graph, key, || (row, used), |(r, _)| r.values())
    }

    fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    fn build_rows(&self) -> u64 {
        self.table.build_rows()
    }

    fn distinct_keys(&self) -> Vec<NodeId> {
        self.table.distinct_keys()
    }

    fn distinct_len(&self) -> u64 {
        self.table.distinct_len()
    }

    fn emit_matches(
        &self,
        graph: &ExecGraph<'_>,
        key: NodeId,
        probe_row: &Row,
        rel_disjoint: impl Fn(&UsedSet) -> bool,
        emit: &mut EmitState<'_, '_, '_>,
    ) -> Result<bool> {
        match self.table.storage() {
            BuildStorage::Multiplicity(counts) => {
                if let Some(&count) = counts.get(&key) {
                    for _ in 0..count {
                        if emit.push(graph, probe_row.clone())? {
                            return Ok(true);
                        }
                    }
                }
            }
            BuildStorage::Rows(by_key) => {
                if let Some(matching_rows) = by_key.get(&key) {
                    for (b_row, b_used) in matching_rows {
                        if !rel_disjoint(b_used) {
                            continue;
                        }
                        let merged = merge_missing_columns(probe_row, b_row);
                        if emit.push(graph, merged)? {
                            return Ok(true);
                        }
                    }
                }
            }
        }
        Ok(false)
    }
}

/// The clause's own filter, the one a row a partial-leg operator joins
/// passes before it leaves the operator: each leg walks a partial match
/// of the clause ([`Residual::partial`]), so a conjunct that raised on a
/// leg deferred ([`Completion`](crate::exec::completion::Completion)) and
/// is decided here, on the row that completes the match — an inline
/// element predicate as much as a `WHERE` conjunct.
#[derive(Clone, Copy)]
enum ClauseFilter<'a> {
    /// The operator decides the clause: the pattern whose inline
    /// predicates re-run, the clause's `WHERE` (absent holds), and the
    /// statement's parameters.
    Here {
        pattern: &'a PathPattern,
        where_clause: Option<&'a Expr>,
        params: &'a BTreeMap<String, Value>,
    },
    /// A `reduce` tail decides the clause on every finished row
    /// (`reduce_row`): every joined row passes here.
    ReduceTail,
}

impl<'a> ClauseFilter<'a> {
    /// The filter over `pattern`'s inline predicates and the clause's
    /// `where_clause`, built whether or not the clause has a `WHERE`: a
    /// leg's deferred inline predicate is decided here too. A `reduce`
    /// tail re-checks the whole clause on every finished row
    /// (`reduce_row`), so with one the filter passes every row — the
    /// clause is decided once, never twice.
    fn new(
        pattern: &'a PathPattern,
        where_clause: Option<&'a Expr>,
        reduce: Option<&MatchReduce<'_>>,
        params: &'a BTreeMap<String, Value>,
    ) -> Self {
        match reduce {
            None => Self::Here {
                pattern,
                where_clause,
                params,
            },
            Some(_) => Self::ReduceTail,
        }
    }

    fn passes(self, graph: &ExecGraph<'_>, row: &Row) -> Result<bool> {
        match self {
            Self::Here {
                pattern,
                where_clause,
                params,
            } => crate::eval::candidate_passes(
                graph,
                std::slice::from_ref(pattern),
                where_clause,
                row,
                params,
            ),
            Self::ReduceTail => Ok(true),
        }
    }
}

/// Output accumulator shared by both probe sinks, charging every emitted row.
struct EmitState<'out, 'cap, 'tail> {
    tail: MatchTail<'tail>,
    cap: Option<&'out mut MatchCap<'cap>>,
    out: &'out mut Vec<Row>,
    out_charge: RetainedTotal,
    /// The clause's completion filter over a joined row ([`ClauseFilter`]).
    filter: ClauseFilter<'tail>,
}

impl<'out, 'cap, 'tail> EmitState<'out, 'cap, 'tail> {
    fn new(
        graph: &ExecGraph<'_>,
        reduce: Option<&'tail MatchReduce<'tail>>,
        filter: ClauseFilter<'tail>,
        cap: Option<&'out mut MatchCap<'cap>>,
        out: &'out mut Vec<Row>,
    ) -> Result<Self> {
        Ok(Self {
            tail: MatchTail::Finish { reduce },
            cap,
            out,
            out_charge: graph.retain_bytes(0)?,
            filter,
        })
    }

    fn push(&mut self, graph: &ExecGraph<'_>, row: Row) -> Result<bool> {
        if !self.filter.passes(graph, &row)? {
            return Ok(false);
        }
        if let Some(finished) = self.tail.finish_row(graph, row, self.cap.as_deref_mut())? {
            self.out_charge.add_row(graph, finished.values())?;
            self.out.push(finished);
        }
        Ok(self.halted())
    }

    fn halted(&self) -> bool {
        self.tail.halted(self.cap.as_deref())
    }
}

struct VarlenProbeSink<'a, 'out, 'cap, 'tail> {
    junction_var: &'a SmallName,
    semi_mask: &'a SemiMask,
    table: &'a JunctionBuildTable,
    disjoint_rels: bool,
    emit: EmitState<'out, 'cap, 'tail>,
}

impl BindingSink for VarlenProbeSink<'_, '_, '_, '_> {
    fn offer(&mut self, graph: &ExecGraph<'_>, fixed_row: Row, used: &UsedRels) -> Result<()> {
        let c_id = row_node_id(&fixed_row, self.junction_var);
        if !self.semi_mask.contains(c_id) {
            return Ok(());
        }
        let disjoint_rels = self.disjoint_rels;
        let _ = self.table.emit_matches(
            graph,
            c_id,
            &fixed_row,
            |b_used| disjoint_rels || used.is_disjoint(b_used),
            &mut self.emit,
        )?;
        Ok(())
    }

    fn halted(&self) -> bool {
        self.emit.halted()
    }
}

/// Bundled state for one validated junction-split execution.
struct JunctionSplitJob<'a, 'cap, 'cap_data, 'proj, 'red> {
    ctx: ExecCtx<'a>,
    fixed_leg: PathPattern,
    var_leg: PathPattern,
    fixed_on_left: bool,
    junction_var: &'a SmallName,
    match_mode: MatchMode,
    disjoint_rels: bool,
    conjuncts: Vec<Expr>,
    fixed_conjuncts: Vec<Expr>,
    var_conjuncts: Vec<Expr>,
    cap: Option<&'cap mut MatchCap<'cap_data>>,
    projection: Option<&'proj SinkProjection<'proj>>,
    reduce: Option<&'red MatchReduce<'red>>,
    /// The whole clause's filter ([`ClauseFilter`]) over a joined row.
    filter: ClauseFilter<'a>,
}

impl JunctionSplitJob<'_, '_, '_, '_, '_> {
    fn build_mode(&self, leg: &PathPattern) -> JunctionBuildMode {
        if self.disjoint_rels
            && is_multiplicity_downstream(
                leg,
                self.junction_var,
                &self.conjuncts,
                self.projection,
                self.reduce,
            )
        {
            JunctionBuildMode::Multiplicity
        } else {
            JunctionBuildMode::Rows
        }
    }

    fn build_table(
        &self,
        leg: &PathPattern,
        conjuncts: &[Expr],
        seed_input: &Row,
    ) -> Result<JunctionBuildTable> {
        let mut table = JunctionBuildTable::new(self.ctx.graph, self.build_mode(leg))?;
        let filters = PathFilters::resolve(self.ctx.graph, leg, self.match_mode);
        let patterns = [leg.clone()];
        let scope = match_scope(self.ctx.graph, seed_input, &patterns);
        let residual = Residual::partial(conjuncts, &scope);
        let junction_var = self.junction_var;
        let graph = self.ctx.graph;
        let mut build_sink = |row: Row, used: UsedSet| -> Result<bool> {
            let key = row_node_id(&row, junction_var);
            table.insert(graph, key, row, used)?;
            Ok(false)
        };
        let mut build_rider = Rider::Stream(&mut build_sink);
        let _ = match_one_path(
            self.ctx,
            leg,
            &filters,
            seed_input.clone(),
            UsedSet::default(),
            self.match_mode,
            &residual,
            Some(&mut build_rider),
            MatchTail::Carry,
        )?;
        Ok(table)
    }

    /// Build the selective `fixed_leg` into a charged [`JunctionBuildTable`],
    /// then stream `var_leg` exclusively from the matched junction nodes.
    fn exec_build_fixed(mut self, seed_input: &Row, out: &mut Vec<Row>) -> Result<bool> {
        let unbound = |_: &str| false;
        if !self.fixed_on_left {
            if !can_reverse_varlen_leg(&self.var_leg, &unbound) {
                return Ok(false);
            }
            reverse_varlen_leg(&mut self.var_leg);
        }

        let stats = GraphStats::new(self.ctx.graph.base(), self.ctx.params);
        let last_fixed = self.fixed_leg.nodes.len() - 1;
        let est0 = element_estimate(
            &stats,
            &self.fixed_leg,
            &unbound,
            self.fixed_conjuncts.iter(),
            0,
        );
        let est1 = element_estimate(
            &stats,
            &self.fixed_leg,
            &unbound,
            self.fixed_conjuncts.iter(),
            last_fixed,
        );
        if est1.rows < est0.rows && relate_planner::can_reverse_path(&self.fixed_leg, &unbound) {
            relate_planner::reverse_path(&mut self.fixed_leg);
        }

        let table = self.build_table(&self.fixed_leg, &self.fixed_conjuncts, seed_input)?;

        #[cfg(test)]
        super::HASH_JOIN_ENGAGED.with(|c| c.set(c.get() + 1));

        if table.is_empty() {
            count_hash_join(crate::metrics::HashJoinCounters {
                build_rows: 0,
                probe_rows: 0,
                semi_mask_rejected: 0,
            });
            return Ok(true);
        }

        let junction_ids = table.distinct_keys();
        let var_filters = PathFilters::resolve(self.ctx.graph, &self.var_leg, self.match_mode);
        let var_patterns = [self.var_leg.clone()];
        let mut emit = EmitState::new(self.ctx.graph, self.reduce, self.filter, self.cap, out)?;
        let mut probe_rows: u64 = 0;
        let graph = self.ctx.graph;

        for junction_id in junction_ids {
            self.ctx.graph.cancel_tick()?;
            if emit.halted() {
                break;
            }
            let mut seed_row = seed_input.clone();
            seed_row.insert(
                self.junction_var.to_string(),
                self.ctx.graph.node_value(junction_id),
            );
            let var_scope = match_scope(self.ctx.graph, &seed_row, &var_patterns);
            let var_residual = Residual::partial(&self.var_conjuncts, &var_scope);
            let disjoint_rels = self.disjoint_rels;
            let mut probe_sink = |v_row: Row, v_used: UsedSet| -> Result<bool> {
                probe_rows += 1;
                table.emit_matches(
                    graph,
                    junction_id,
                    &v_row,
                    |f_used| disjoint_rels || v_used.is_disjoint(f_used),
                    &mut emit,
                )
            };
            let mut probe_rider = Rider::Stream(&mut probe_sink);
            let _ = match_one_path(
                self.ctx,
                &self.var_leg,
                &var_filters,
                seed_row,
                UsedSet::default(),
                self.match_mode,
                &var_residual,
                Some(&mut probe_rider),
                MatchTail::Carry,
            )?;
        }

        count_hash_join(crate::metrics::HashJoinCounters {
            build_rows: table.build_rows(),
            probe_rows,
            semi_mask_rejected: 0,
        });
        Ok(true)
    }

    /// Build `var_leg` into a charged [`JunctionBuildTable`] + [`SemiMask`],
    /// then stream `fixed_leg` over `rows` probing the table.
    fn exec_build_varlen(self, rows: &[Row], out: &mut Vec<Row>) -> Result<bool> {
        if relate_planner::pattern_has_external_inline_refs(&self.var_leg) {
            return Ok(false);
        }
        let fixed_filters = PathFilters::resolve(self.ctx.graph, &self.fixed_leg, self.match_mode);
        let PathFilters::Classic { rels, plans } = &fixed_filters else {
            return Ok(false);
        };

        let table = self.build_table(&self.var_leg, &self.var_conjuncts, &Row::new())?;

        if table.is_empty() {
            count_hash_join(crate::metrics::HashJoinCounters {
                build_rows: 0,
                probe_rows: rows.len() as u64,
                semi_mask_rejected: 0,
            });
            return Ok(true);
        }

        #[cfg(test)]
        super::HASH_JOIN_ENGAGED.with(|c| c.set(c.get() + 1));

        let ids = table.distinct_keys();
        let semi_mask = Rc::new(SemiMask::from_rows(&ids, |id| **id)?);

        let fixed_patterns = [self.fixed_leg.clone()];
        let fixed_scope = match_scope(self.ctx.graph, &Row::new(), &fixed_patterns);
        let fixed_residual = Residual::partial(&self.fixed_conjuncts, &fixed_scope);

        let mut sink = VarlenProbeSink {
            junction_var: self.junction_var,
            semi_mask: &semi_mask,
            table: &table,
            disjoint_rels: self.disjoint_rels,
            emit: EmitState::new(self.ctx.graph, self.reduce, self.filter, self.cap, out)?,
        };

        for row in rows {
            self.ctx.graph.cancel_tick()?;
            if sink.halted() {
                break;
            }
            match_resolved_path(
                self.ctx,
                &self.fixed_leg,
                rels,
                plans,
                &fixed_residual,
                row.clone(),
                UsedSet::default(),
                &mut sink,
            )?;
        }

        count_hash_join(crate::metrics::HashJoinCounters {
            build_rows: table.distinct_len(),
            probe_rows: rows.len() as u64,
            semi_mask_rejected: semi_mask.rejected(),
        });
        Ok(true)
    }
}

/// Attempt to engage junction-split HashJoin + SemiMask over a mixed fixed+varlen pattern.
pub(crate) fn try_junction_split_hash_join(
    ctx: ExecCtx<'_>,
    rows: &[Row],
    clause: MatchClauseInputs<'_>,
    cap: Option<&mut MatchCap<'_>>,
    projection: Option<&SinkProjection<'_>>,
    reduce: Option<&MatchReduce<'_>>,
    planner_selected: bool,
) -> Result<Option<Vec<Row>>> {
    let MatchClauseInputs {
        optional,
        match_mode,
        patterns,
        where_clause,
    } = clause;

    if optional || patterns.len() != 1 || rows.is_empty() {
        return Ok(None);
    }
    if match_mode == MatchMode::RepeatableElements {
        return Ok(None);
    }

    #[cfg(test)]
    if super::HASH_JOIN_DISABLED.with(std::cell::Cell::get) {
        return Ok(None);
    }

    let pattern = &patterns[0];
    if let Some(w) = where_clause {
        let pat_vars: HashSet<String> = path_pattern_vars(pattern).map(|v| v.to_string()).collect();
        if !relate_ir::all_vars_satisfy(w, |v| pat_vars.contains(v)) {
            return Ok(None);
        }
    }

    let Some(split) = detect_junction_split(pattern) else {
        return Ok(None);
    };

    let junction_var = pattern.nodes[split.index]
        .variable
        .as_ref()
        .expect("detect_junction_split guarantees a named junction node");
    let (fixed_leg, var_leg) = split_junction_legs(pattern, split);

    let fixed_vars: HashSet<String> = path_pattern_vars(&fixed_leg)
        .filter(|v| *v != junction_var)
        .map(|v| v.to_string())
        .collect();
    let var_vars: HashSet<String> = path_pattern_vars(&var_leg)
        .filter(|v| *v != junction_var)
        .map(|v| v.to_string())
        .collect();

    if junction_legs_have_cross_inline_refs(&fixed_leg, &var_leg, &fixed_vars, &var_vars) {
        return Ok(None);
    }

    let conjuncts = where_clause.map(flatten_and_owned).unwrap_or_default();
    for c in &conjuncts {
        if expr_references_any(c, &var_vars) && expr_references_any(c, &fixed_vars) {
            return Ok(None);
        }
    }

    for r in rows {
        for v in &var_vars {
            if r.get_name(&SmallName::from(v.as_str())).is_some() {
                return Ok(None);
            }
        }
    }

    let var_conjuncts: Vec<Expr> = conjuncts
        .iter()
        .filter(|c| !expr_references_any(c, &fixed_vars))
        .cloned()
        .collect();
    let fixed_conjuncts: Vec<Expr> = conjuncts
        .iter()
        .filter(|c| !expr_references_any(c, &var_vars))
        .cloned()
        .collect();
    let disjoint_rels = legs_rel_types_disjoint(&fixed_leg, &var_leg);
    let filter = ClauseFilter::new(pattern, where_clause, reduce, ctx.params);

    let job = JunctionSplitJob {
        ctx,
        fixed_leg,
        var_leg,
        fixed_on_left: split.fixed_on_left,
        junction_var,
        match_mode,
        disjoint_rels,
        conjuncts,
        fixed_conjuncts,
        var_conjuncts,
        cap,
        projection,
        reduce,
        filter,
    };

    if planner_selected
        && rows.len() == 1
        && rows[0].get_name(junction_var).is_none()
        && !fixed_vars
            .iter()
            .any(|v| rows[0].get_name(&SmallName::from(v.as_str())).is_some())
    {
        let mut out = Vec::new();
        return Ok(job.exec_build_fixed(&rows[0], &mut out)?.then_some(out));
    }

    #[cfg(test)]
    let forced = super::HASH_JOIN_FORCED.with(std::cell::Cell::get);
    #[cfg(not(test))]
    let forced = false;

    if !forced && rows.len() < min_side_rows() {
        return Ok(None);
    }

    let mut out = Vec::new();
    Ok(job.exec_build_varlen(rows, &mut out)?.then_some(out))
}
