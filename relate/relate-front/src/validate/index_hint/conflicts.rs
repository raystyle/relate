//! Multi-hint conflict detection for one query graph (`MATCH` or consecutive
//! non-optional `MATCH` clauses).
//!
//! Neo4j's `VerifyBestPlan` groups distinct `LeafPlanHint`s (`UsingIndexHint`
//! and `UsingScanHint`, deduplicated by structural equality) per variable
//! within each `QueryGraph`, rejecting with 42N76 whenever a variable carries
//! more than one distinct leaf-plan hint, at least one of them is an index
//! hint, and the planner cannot fulfil all of them across separate arms of a
//! disjunction (`OrLeafPlanner` over a single-variable `OR` conjunct in
//! `WHERE`, or a node pattern label disjunction `A|B`).
//!
//! Multiple `USING SCAN` hints alone never conflict (intersection and union
//! label scans fulfil them), and `USING JOIN ON` is not a leaf-plan hint so
//! it never conflicts with index or scan hints.

use std::collections::BTreeSet;

use crate::ident_hash::IdentHashMap;
use relate_error::EngineError;
use relate_names::SmallName;
use relate_parser::{Expr, IndexHint, LabelExpr, MatchClause, ScanHint};

use super::{
    arm_serves_index, collect_asserted_labels, collect_servable_labels, collect_where_conjuncts,
    render_index_hint, render_scan_hint, single_var_or_arms, unfulfillable_hints, where_has_label,
    EntityBinding, LabelNames, PatternBindings, VarBinding,
};

/// Distinct leaf-plan hints targeting one variable within one query graph.
struct VarHints<'a> {
    variable: SmallName,
    index: Vec<&'a IndexHint>,
    scan: Vec<&'a ScanHint>,
}

/// Reject conflicting leaf-plan hints on the same variable within one query
/// graph (`matches` is either a single `OPTIONAL MATCH`/`SEARCH MATCH` or a
/// run of consecutive non-optional `MATCH` clauses).
pub(super) fn reject_conflicting_hints<'a>(
    matches: &[&'a MatchClause],
    pattern: &PatternBindings<'a>,
    clause_wheres: &[&'a Expr],
) -> Result<(), EngineError> {
    let total_index: usize = matches.iter().map(|mc| mc.using_index.len()).sum();
    if total_index == 0 {
        return Ok(());
    }
    let total_scan: usize = matches.iter().map(|mc| mc.using_scan.len()).sum();
    if total_index + total_scan <= 1 {
        return Ok(());
    }

    // Populate slots from index hints first so scan-only variables never
    // allocate and every entry in `order` carries at least one index hint.
    let mut order: Vec<VarHints<'_>> = Vec::new();
    let mut positions: IdentHashMap<SmallName, usize> = IdentHashMap::default();
    for mc in matches {
        for hint in &mc.using_index {
            let idx = *positions.entry(hint.variable.clone()).or_insert_with(|| {
                let idx = order.len();
                order.push(VarHints {
                    variable: hint.variable.clone(),
                    index: Vec::new(),
                    scan: Vec::new(),
                });
                idx
            });
            if !order[idx].index.contains(&hint) {
                order[idx].index.push(hint);
            }
        }
    }
    for mc in matches {
        for hint in &mc.using_scan {
            if let Some(&idx) = positions.get(&hint.variable) {
                if !order[idx].scan.contains(&hint) {
                    order[idx].scan.push(hint);
                }
            }
        }
    }

    for vh in &order {
        if vh.index.len() + vh.scan.len() <= 1 {
            continue;
        }
        let var = &pattern.vars[&vh.variable];
        if !disjunction_fulfills_all(vh, var, pattern, clause_wheres) {
            let mut rendered = Vec::with_capacity(vh.index.len() + vh.scan.len());
            for hint in &vh.index {
                rendered.push(render_index_hint(hint));
            }
            for hint in &vh.scan {
                rendered.push(render_scan_hint(hint));
            }
            // Located at the first hint written for the variable.
            let first = vh
                .index
                .iter()
                .map(|hint| hint.span.0)
                .chain(vh.scan.iter().map(|hint| hint.span.0))
                .flatten()
                .min_by_key(|span| span.start());
            return Err(unfulfillable_hints(&rendered).located(first));
        }
    }
    Ok(())
}

/// Whether a top-level single-variable `OR` disjunction in `WHERE` or a node
/// pattern label disjunction (`(n:A|B)`) can distribute all competing hints
/// on `vh.variable` across separate leaf-plan arms.
fn disjunction_fulfills_all<'a>(
    vh: &VarHints<'a>,
    var: &VarBinding<'a>,
    pattern: &PatternBindings<'a>,
    clause_wheres: &[&'a Expr],
) -> bool {
    // Path A: a top-level `OR` conjunct in any in-scope `WHERE` whose arms
    // each target only `vh.variable`.
    let conjuncts = collect_where_conjuncts(var, clause_wheres);
    for (conjunct_idx, conjunct) in conjuncts.iter().enumerate() {
        let Some(arms) = single_var_or_arms(conjunct, &vh.variable, pattern) else {
            continue;
        };
        let others: Vec<&'a Expr> = conjuncts
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != conjunct_idx)
            .map(|(_, &c)| c)
            .collect();
        if where_or_fulfills_all(vh, &var.entity, &others, &arms) {
            return true;
        }
    }

    // Path B: a label disjunction on the node pattern itself (e.g. `(n:A|B)`).
    if let EntityBinding::Node(node) = &var.entity {
        for label_expr in &node.label_exprs {
            let mut groups = Vec::new();
            collect_label_or_groups(label_expr, &mut groups);
            let mut base_labels = LabelNames::default();
            collect_asserted_labels(label_expr, &mut base_labels);
            for label_arms in groups {
                if label_or_fulfills_all(vh, var, &base_labels, &label_arms, clause_wheres) {
                    return true;
                }
            }
        }
    }

    false
}

/// Evaluate whether the arms of one top-level `WHERE` `OR` conjunct can
/// serve every competing index and scan hint on `vh.variable`.
fn where_or_fulfills_all<'a>(
    vh: &VarHints<'a>,
    entity: &EntityBinding<'a>,
    others: &[&'a Expr],
    arms: &[&'a Expr],
) -> bool {
    match entity {
        EntityBinding::Relationship { types } => arms_fulfill_all(
            vh,
            arms.len(),
            |_, label| types.contains(label),
            |arm_idx, hint| arm_serves_index(arms[arm_idx], hint),
        ),
        EntityBinding::Node(node) => {
            let mut hint_labels = LabelNames::default();
            hint_labels.extend(vh.index.iter().map(|h| &h.label));
            hint_labels.extend(vh.scan.iter().map(|h| &h.label));

            let mut base_labels = LabelNames::default();
            for &label in &hint_labels {
                if node.asserted.contains(label)
                    || others
                        .iter()
                        .any(|c| where_has_label(c, &vh.variable, label))
                {
                    base_labels.insert(label);
                }
            }

            let arm_label_sets: Vec<LabelNames<'a>> = arms
                .iter()
                .map(|arm| {
                    let mut labels = base_labels.clone();
                    for &label in &hint_labels {
                        if !labels.contains(label) && where_has_label(arm, &vh.variable, label) {
                            labels.insert(label);
                        }
                    }
                    labels
                })
                .collect();

            arms_fulfill_all(
                vh,
                arms.len(),
                |arm_idx, label| arm_label_sets[arm_idx].contains(label),
                |arm_idx, hint| arm_serves_index(arms[arm_idx], hint),
            )
        }
    }
}

/// Evaluate whether the arms of one node-pattern label disjunction (`(n:A|B)`)
/// can serve every competing index and scan hint on `vh.variable`.
fn label_or_fulfills_all<'a>(
    vh: &VarHints<'a>,
    var: &VarBinding<'a>,
    base_labels: &LabelNames<'a>,
    label_arms: &[&'a LabelExpr],
    clause_wheres: &[&'a Expr],
) -> bool {
    let arm_label_sets: Vec<LabelNames<'a>> = label_arms
        .iter()
        .map(|arm| {
            let mut labels = base_labels.clone();
            collect_servable_labels(arm, &mut labels);
            labels
        })
        .collect();

    // `validate_match_group` already verified every index hint's predicate on
    // the query graph, so every label arm inherits predicate fulfillability.
    arms_fulfill_all(
        vh,
        label_arms.len(),
        |arm_idx, label| {
            arm_label_sets[arm_idx].contains(label)
                || var
                    .where_exprs(clause_wheres)
                    .any(|expr| where_has_label(expr, &vh.variable, label))
        },
        |_, _| true,
    )
}

/// Evaluate whether the `arm_count` arms of one disjunction can serve every
/// competing index and scan hint on `vh.variable`.
fn arms_fulfill_all(
    vh: &VarHints<'_>,
    arm_count: usize,
    arm_serves_label: impl Fn(usize, &SmallName) -> bool,
    arm_serves_predicate: impl Fn(usize, &IndexHint) -> bool,
) -> bool {
    let mut arm_has_index = vec![false; arm_count];
    let index_arms: Vec<BTreeSet<usize>> = vh
        .index
        .iter()
        .map(|hint| {
            (0..arm_count)
                .filter(|&arm_idx| {
                    let ok = arm_serves_label(arm_idx, &hint.label)
                        && arm_serves_predicate(arm_idx, hint);
                    if ok {
                        arm_has_index[arm_idx] = true;
                    }
                    ok
                })
                .collect()
        })
        .collect();

    // On any arm where an index hint applies, the planner chooses the index
    // seek over a label scan; only index-unservable arms can fulfil a scan
    // hint alongside a competing index hint.
    if !vh.scan.iter().all(|hint| {
        (0..arm_count)
            .any(|arm_idx| !arm_has_index[arm_idx] && arm_serves_label(arm_idx, &hint.label))
    }) {
        return false;
    }

    arms_can_assign_all(arm_count, &index_arms)
}

/// Whether every distinct index hint can be fulfilled across the arms of one
/// disjunction:
/// - no two distinct index hints share the exact same eligible arm set
///   (per-arm leaf planning picks the same winner on every shared arm, leaving
///   the other hint unfulfilled);
/// - the index hints can be assigned to pairwise-distinct arms via Kuhn's
///   augmenting-path bipartite matching (`O(H * E)` worst-case, which also
///   rejects any hint with an empty eligible-arm set).
fn arms_can_assign_all(arm_count: usize, index_arms: &[BTreeSet<usize>]) -> bool {
    for (i, left) in index_arms.iter().enumerate() {
        if index_arms[i + 1..].iter().any(|right| right == left) {
            return false;
        }
    }
    let mut matched_hint: Vec<Option<usize>> = vec![None; arm_count];
    let mut visited = vec![false; arm_count];
    for hint_idx in 0..index_arms.len() {
        visited.fill(false);
        if !try_augment(hint_idx, index_arms, &mut matched_hint, &mut visited) {
            return false;
        }
    }
    true
}

fn try_augment(
    hint_idx: usize,
    eligible: &[BTreeSet<usize>],
    matched_hint: &mut [Option<usize>],
    visited: &mut [bool],
) -> bool {
    for &arm in &eligible[hint_idx] {
        if visited[arm] {
            continue;
        }
        visited[arm] = true;
        let can_claim = match matched_hint[arm] {
            None => true,
            Some(other_hint) => try_augment(other_hint, eligible, matched_hint, visited),
        };
        if can_claim {
            matched_hint[arm] = Some(hint_idx);
            return true;
        }
    }
    false
}

fn collect_label_or_groups<'a>(expr: &'a LabelExpr, groups: &mut Vec<Vec<&'a LabelExpr>>) {
    match expr {
        LabelExpr::And(parts) => {
            for part in parts {
                collect_label_or_groups(part, groups);
            }
        }
        LabelExpr::Or(_) => {
            let mut arms = Vec::new();
            flatten_label_or(expr, &mut arms);
            if arms.len() >= 2 {
                groups.push(arms);
            }
        }
        LabelExpr::Label(_) | LabelExpr::Not(_) | LabelExpr::Wildcard | LabelExpr::Dynamic(_) => {}
    }
}

fn flatten_label_or<'a>(expr: &'a LabelExpr, out: &mut Vec<&'a LabelExpr>) {
    match expr {
        LabelExpr::Or(parts) => {
            for part in parts {
                flatten_label_or(part, out);
            }
        }
        other => out.push(other),
    }
}
