//! Output-size estimates of the grouping operators: how many rows an
//! aggregation, a `DISTINCT` or a top-k window hands on (ADR-0708, REL8-2250).
//! The one home of both the formulas and the clause-level projection
//! estimator — strategy selection (`order::strategy::advance_est_rows`) and
//! EXPLAIN/PROFILE (`plan_node`) both read this module and keep no second copy.
//!
//! Both curves are the classical uniform-draw forms (PostgreSQL's
//! `estimate_num_groups`, `selfuncs.c`): `N` rows landing in `P` equally
//! likely groups occupy `P * (1 - e^(-N/P))` of them, and `p` of `N` rows
//! passing a filter leave a key of `d` distinct values
//! `d * (1 - ((N - p) / N)^(N / d))` of its values. Neither is a
//! measurement; a caller carries the weaker provenance of its inputs.

use std::collections::{HashMap, HashSet};

use relate_ir::{is_agg_expr, var_prop_named, Clause, Expr, PathPattern, Projection};
use relate_names::{LabelId, NamedToken, SmallName};

use super::PatternStats;

/// Scope-tracked static node labels per variable across clauses in a part:
/// the one variable → label table shared by cross-clause strategy selection
/// (`order::strategy`) and EXPLAIN/PROFILE projection estimation.
#[derive(Clone, Debug, Default)]
pub struct VarLabelScope {
    labels: HashMap<SmallName, Vec<NamedToken<LabelId>>>,
}

impl VarLabelScope {
    /// Advance the scope across one clause: record static labels on `MATCH`
    /// and project/alias/clear them across `WITH`.
    pub fn advance(&mut self, clause: &Clause) {
        match clause {
            Clause::Match { patterns, .. } => self.record_match(patterns),
            Clause::With { items, .. } => self.advance_with(items),
            _ => {}
        }
    }

    fn record_match(&mut self, patterns: &[PathPattern]) {
        for pat in patterns {
            for node in &pat.nodes {
                if let Some(var) = &node.variable {
                    if !node.labels.is_empty() {
                        let entry = self.labels.entry(var.clone()).or_default();
                        for lbl in &node.labels {
                            if !entry.contains(lbl) {
                                entry.push(lbl.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    fn advance_with(&mut self, items: &[Projection]) {
        let has_star = items.iter().any(|it| matches!(it.expr, Expr::Star));
        let mut next: HashMap<SmallName, Vec<NamedToken<LabelId>>> = if has_star {
            self.labels.clone()
        } else {
            HashMap::new()
        };
        for item in items {
            let (out_name, carried) = match &item.expr {
                Expr::Variable(src) => (
                    item.alias.as_ref().unwrap_or(src),
                    self.labels.get(src).cloned(),
                ),
                _ => match item.alias.as_ref() {
                    Some(alias) => (alias, None),
                    None => continue,
                },
            };
            match carried {
                Some(lbls) => {
                    next.insert(out_name.clone(), lbls);
                }
                None => {
                    next.remove(out_name);
                }
            }
        }
        self.labels = next;
    }

    /// Drop variables no longer in `bound`.
    pub(crate) fn retain_bound(&mut self, bound: &HashSet<String>) {
        self.labels
            .retain(|var, _| var.with_str(|s| bound.contains(s)));
    }

    /// All recorded static labels for `var`, if any.
    pub(crate) fn get(&self, var: &SmallName) -> Option<&[NamedToken<LabelId>]> {
        self.labels.get(var).map(Vec::as_slice)
    }

    /// The single static label `var` carries, if unambiguous.
    fn single_label(&self, var: &SmallName) -> Option<&NamedToken<LabelId>> {
        match self.labels.get(var)?.as_slice() {
            [label] => Some(label),
            _ => None,
        }
    }
}

/// Output-row estimate of a `WITH`/`RETURN` projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectionEstimate {
    pub rows: u64,
    /// `true` when grouping or `DISTINCT` occupancy modelling ran; `false`
    /// for a pass-through `LIMIT`/`SKIP` window.
    pub modelled: bool,
}

/// Unified view of the fields shared by `Clause::With` and `Clause::Return`
/// needed for projection output-row estimation.
pub struct ProjectionInputs<'a> {
    pub distinct: bool,
    pub group_by: Option<&'a [Expr]>,
    pub items: &'a [Projection],
    pub skip: Option<&'a Expr>,
    pub limit: Option<&'a Expr>,
    pub filtered: bool,
}

impl<'a> ProjectionInputs<'a> {
    pub fn of_clause(clause: &'a Clause) -> Option<Self> {
        match clause {
            Clause::With {
                distinct,
                group_by,
                items,
                skip,
                limit,
                where_clause,
                ..
            } => Some(Self {
                distinct: *distinct,
                group_by: group_by.as_deref(),
                items,
                skip: skip.as_ref(),
                limit: limit.as_ref(),
                filtered: where_clause.is_some(),
            }),
            Clause::Return {
                distinct,
                group_by,
                items,
                skip,
                limit,
                ..
            } => Some(Self {
                distinct: *distinct,
                group_by: group_by.as_deref(),
                items,
                skip: skip.as_ref(),
                limit: limit.as_ref(),
                filtered: false,
            }),
            _ => None,
        }
    }
}

fn literal_bound(expr: &Expr) -> Option<u64> {
    match expr {
        Expr::Int(value) => u64::try_from(*value).ok(),
        _ => None,
    }
}

fn key_distinct(
    key: &Expr,
    var_labels: &VarLabelScope,
    input_rows: u64,
    stats: &dyn PatternStats,
) -> Option<u64> {
    let (distinct, total) = match key {
        Expr::Variable(var) => {
            let rows = stats.label_rows(var_labels.single_label(var)?)?;
            (rows, rows)
        }
        other => {
            let (var, property) = var_prop_named(other)?;
            let key_stats = stats.key_stats(var_labels.single_label(var)?, &property)?;
            (key_stats.distinct, key_stats.count)
        }
    };
    Some(distinct_after_filter(distinct, total, input_rows))
}

/// Estimate the output rows of a `WITH` or `RETURN` projection over
/// `input_rows` using `var_labels` and `stats`.
///
/// Returns `None` when the projection has a `WITH … WHERE` filter, an
/// unpriced grouping key, a non-literal `SKIP`/`LIMIT`, a global ungrouped
/// aggregate (1 row needs no model), or a plain pass-through projection with
/// no `LIMIT`.
pub fn projection_rows(
    input_rows: u64,
    proj: &ProjectionInputs<'_>,
    var_labels: &VarLabelScope,
    stats: &dyn PatternStats,
) -> Option<ProjectionEstimate> {
    if proj.filtered {
        return None;
    }
    let grouped = proj.group_by.is_some() || proj.items.iter().any(|item| is_agg_expr(&item.expr));
    let (mut rows, modelled) = if grouped || proj.distinct {
        let keys = crate::agg::grouping_keys(proj.items, proj.group_by);
        if keys.is_empty() {
            return None;
        }
        let mut distincts = Vec::with_capacity(keys.len());
        for key in keys {
            distincts.push(key_distinct(key, var_labels, input_rows, stats)?);
        }
        (group_count(input_rows, &distincts), true)
    } else if proj.limit.is_some() {
        (input_rows, false)
    } else {
        return None;
    };

    if let Some(skip) = proj.skip {
        rows = rows.saturating_sub(literal_bound(skip)?);
    }
    if let Some(limit) = proj.limit {
        rows = rows.min(literal_bound(limit)?);
    }
    Some(ProjectionEstimate { rows, modelled })
}

/// The distinct groups `rows` draws occupy among `groups` equally likely
/// ones: `P * (1 - e^(-N/P))`. Zero when either side is zero.
fn occupancy(rows: f64, groups: f64) -> f64 {
    if rows <= 0.0 || groups <= 0.0 {
        return 0.0;
    }
    groups * (1.0 - (-rows / groups).exp())
}

/// The rows a grouped output holds: `input_rows` landing in the product of
/// the keys' distinct counts, clamped to `1..=input_rows` (a group needs a
/// row; a non-empty input has a group). No key — a global aggregate — is
/// one row whatever the input.
pub fn group_count(input_rows: u64, key_distinct: &[u64]) -> u64 {
    if key_distinct.is_empty() {
        return 1;
    }
    if input_rows == 0 {
        return 0;
    }
    let domain = key_distinct
        .iter()
        .fold(1.0_f64, |product, d| product * (*d).max(1) as f64);
    let groups = occupancy(input_rows as f64, domain).round() as u64;
    groups.clamp(1, input_rows)
}

/// The distinct values of a key that survive a filter: a key of `distinct`
/// values over `total` rows, of which `passing` pass, keeps
/// `d * (1 - ((N - p) / N)^(N / d))`, clamped to `0..=min(distinct,
/// passing)` and at least one when any row passes.
pub fn distinct_after_filter(distinct: u64, total: u64, passing: u64) -> u64 {
    if distinct == 0 || total == 0 || passing == 0 {
        return 0;
    }
    if passing >= total {
        return distinct;
    }
    let (d, n, p) = (distinct as f64, total as f64, passing as f64);
    let kept = d * (1.0 - ((n - p) / n).powf(n / d));
    (kept.round() as u64).clamp(1, distinct.min(passing))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_global_aggregate_is_one_row() {
        assert_eq!(group_count(0, &[]), 1);
        assert_eq!(group_count(1_000_000, &[]), 1);
    }

    #[test]
    fn an_empty_input_has_no_groups() {
        assert_eq!(group_count(0, &[10]), 0);
    }

    /// 100 draws into 100 groups: 100 * (1 - e^-1) = 63.2.
    #[test]
    fn occupancy_of_as_many_rows_as_groups() {
        assert_eq!(group_count(100, &[100]), 63);
    }

    /// 1000 draws into 10 groups: 10 * (1 - e^-100) is all ten.
    #[test]
    fn many_rows_fill_few_groups() {
        assert_eq!(group_count(1000, &[10]), 10);
    }

    /// Two keys multiply: 10 * 20 = 200 cells; 200 draws occupy
    /// 200 * (1 - e^-1) = 126.4.
    #[test]
    fn keys_multiply_before_the_occupancy_curve() {
        assert_eq!(group_count(200, &[10, 20]), 126);
    }

    #[test]
    fn groups_never_exceed_the_input() {
        assert_eq!(group_count(5, &[1_000_000]), 5);
        assert_eq!(group_count(1, &[3]), 1);
    }

    #[test]
    fn a_zero_distinct_count_is_read_as_one() {
        assert_eq!(group_count(10, &[0]), 1);
    }

    /// Half of 1000 rows over 100 values: 100 * (1 - 0.5^10) = 99.9.
    #[test]
    fn half_the_rows_keep_nearly_every_value() {
        assert_eq!(distinct_after_filter(100, 1000, 500), 100);
    }

    /// 10 of 1000 rows over 100 values: 100 * (1 - 0.99^10) = 9.56.
    #[test]
    fn a_selective_filter_keeps_about_its_rows() {
        assert_eq!(distinct_after_filter(100, 1000, 10), 10);
    }

    /// A unique key (d = N): the survivors are the passing rows.
    #[test]
    fn a_unique_key_keeps_one_value_per_passing_row() {
        assert_eq!(distinct_after_filter(1000, 1000, 250), 250);
    }

    #[test]
    fn the_edges_of_the_filter() {
        assert_eq!(distinct_after_filter(100, 1000, 0), 0);
        assert_eq!(distinct_after_filter(100, 1000, 1000), 100);
        assert_eq!(distinct_after_filter(100, 1000, 5000), 100);
        assert_eq!(distinct_after_filter(0, 1000, 10), 0);
        assert_eq!(distinct_after_filter(100, 0, 10), 0);
    }
}
