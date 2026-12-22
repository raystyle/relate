//! Aggregate folding (ADR-0036): shared scaffolding for aggregate folding —
//! the RETURN gate and [`FoldOutput`], [`Rank`] and the one projection
//! over it, `finish_folded_rows`.

#[cfg(test)]
use std::cell::Cell;
use std::collections::BTreeMap;

use relate_core::{Result, Value};
use relate_ir::{Clause, Expr, OrderItem, Projection};

use crate::eval::{filter_rows_where_clause, is_agg_expr};
use crate::overlay::{ExecGraph, MaterializeCache};
use crate::row::Row;

use super::classification::ProjectionFields;
use super::order::{
    folded_order_names, page, park_values, resolve_page_bounds, sort_rows_by_parked_keys,
    unpark_order_keys, OrderKeys, PageBounds,
};
use super::scope::{has_star_item, projection_collides_with_internal_names, result_column};
use super::QueryResult;

#[cfg(test)]
thread_local! {
    static PATH_FOLD_BINDINGS: Cell<u64> = const { Cell::new(0) };
}

/// Current value of `PATH_FOLD_BINDINGS` on this thread without resetting it.
#[cfg(test)]
pub(crate) fn path_fold_bindings() -> u64 {
    PATH_FOLD_BINDINGS.with(Cell::get)
}

/// Surviving bindings that took the multi-hop aggregate fold since the last take.
#[cfg(test)]
pub(crate) fn take_path_fold_bindings() -> u64 {
    PATH_FOLD_BINDINGS.with(|count| count.replace(0))
}

pub(crate) fn note_path_bindings(count: u64) {
    #[cfg(test)]
    PATH_FOLD_BINDINGS.with(|c| c.set(c.get() + count));
    #[cfg(not(test))]
    let _ = count;
}

/// Which projection clause a fold consumed: a terminal `RETURN` or an
/// intermediate `WITH` (with its optional trailing `WHERE`).
#[derive(Clone, Copy)]
enum FoldKind<'a> {
    Return,
    With { where_clause: Option<&'a Expr> },
}

fn fold_agg_clause<'a>(
    clause: &'a Clause,
    params: &'a BTreeMap<String, Value>,
) -> Option<FoldOutput<'a>> {
    let fields = ProjectionFields::from_clause(clause)?;
    let kind = match clause {
        Clause::Return { .. } => FoldKind::Return,
        Clause::With { .. } => FoldKind::With {
            where_clause: fields.where_clause,
        },
        _ => return None,
    };
    if fields.distinct
        || fields.group_by.is_some()
        || has_star_item(fields.items)
        || projection_collides_with_internal_names(fields.items)
        || !fields.items_aggregate()
        || fields.where_clause.is_some_and(is_agg_expr)
    {
        return None;
    }
    let order = folded_order_names(fields.order, fields.items)?
        .into_iter()
        .map(|(key, source)| FoldOrderKey { key, source })
        .collect();
    Some(FoldOutput {
        items: fields.items,
        order,
        skip: fields.skip,
        limit: fields.limit,
        kind,
        params,
    })
}

/// Shared RETURN gate: no DISTINCT, no GROUP BY, no `RETURN *`,
/// at least one aggregate, no user alias in the internal `__` namespace
/// (the reservation [`super::scope::projection_collides_with_internal_names`]
/// owns — the contract and its rationale live there), and every `ORDER BY`
/// key answerable from the folded row (the fold keeps no input rows; see
/// [`folded_order_names`]). The gate fills the shared [`FoldOutput`]
/// directly — the run's params ride in, so no second
/// struct transcribes the gated fields beside it.
pub(crate) fn fold_return<'a>(
    suffix: &'a [Clause],
    params: &'a BTreeMap<String, Value>,
) -> Option<FoldOutput<'a>> {
    fold_agg_clause(suffix.first()?, params).filter(|out| matches!(out.kind, FoldKind::Return))
}

/// Shared `RETURN` or `WITH` aggregate gate: same contract as [`fold_return`],
/// also admitting `Clause::With` (without aggregating `HAVING` predicates) so
/// multi-part queries like `MATCH ... WITH group, count(other) ORDER BY ...
/// LIMIT k MATCH ...` stay on `MorselAgg` and its `O(1)` degree-count paths.
pub(crate) fn fold_agg_projection<'a>(
    suffix: &'a [Clause],
    params: &'a BTreeMap<String, Value>,
) -> Option<FoldOutput<'a>> {
    fold_agg_clause(suffix.first()?, params)
}

/// Non-aggregate counterpart to [`fold_return`]: no DISTINCT, no GROUP BY,
/// no `RETURN *`, no aggregates, no `__` alias collision, no `ORDER BY ...
/// LIMIT` (which stays on the bounded top-k window sink), and every `ORDER BY`
/// key answerable from the projected row.
pub(crate) fn fold_plain_return<'a>(
    suffix: &'a [Clause],
    params: &'a BTreeMap<String, Value>,
) -> Option<FoldOutput<'a>> {
    let Clause::Return {
        distinct,
        group_by,
        items,
        order,
        skip,
        limit,
    } = suffix.first()?
    else {
        return None;
    };
    if *distinct
        || group_by.is_some()
        || has_star_item(items)
        || projection_collides_with_internal_names(items)
        || items.iter().any(|item| is_agg_expr(&item.expr))
        || (!order.is_empty() && limit.is_some())
    {
        return None;
    }
    let order = folded_order_names(order, items)?
        .into_iter()
        .map(|(key, source)| FoldOrderKey { key, source })
        .collect();
    Some(FoldOutput {
        items,
        order,
        skip: skip.as_ref(),
        limit: limit.as_ref(),
        kind: FoldKind::Return,
        params,
    })
}

/// What the RETURN/WITH gate fills and finishes through: the gated
/// projection shape — items, ORDER BY keys and their sources, SKIP,
/// LIMIT, and clause kind (including optional trailing WITH WHERE) —
/// beside the run's params. One struct, no transcription twin.
pub(crate) struct FoldOutput<'a> {
    pub(crate) items: &'a [Projection],
    /// Per `ORDER BY` key: the key and the output column its folded value
    /// was written to (`folded_order_names`), resolved once here — one entry
    /// per key, owned so the output outlives the [`FoldedReturn`] it was
    /// computed for.
    order: Vec<FoldOrderKey<'a>>,
    skip: Option<&'a Expr>,
    limit: Option<&'a Expr>,
    kind: FoldKind<'a>,
    params: &'a BTreeMap<String, Value>,
}

/// One `ORDER BY` key's folded source: the key and the column its folded
/// value was written to.
struct FoldOrderKey<'a> {
    key: &'a OrderItem,
    source: String,
}

/// Upper bound on `SKIP + LIMIT` for bounded top-k degree-scan shortcuts.
const MAX_TOP_K_WINDOW: usize = 4096;

/// Single-column top-k window request (`ORDER BY <item> ASC|DESC [SKIP s] LIMIT l`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SingleOrderTopK {
    pub(crate) item: usize,
    pub(crate) order: super::top_k::TopKOrder,
    pub(crate) window: std::num::NonZeroUsize,
}

impl FoldOutput<'_> {
    pub(crate) fn has_order(&self) -> bool {
        !self.order.is_empty()
    }

    pub(crate) fn page_bounds(&self, graph: &ExecGraph<'_>) -> Result<super::order::PageBounds> {
        resolve_page_bounds(graph, self.params, self.skip, self.limit)
    }

    /// Single-column top-k window (`ORDER BY <item> ASC|DESC [SKIP s] LIMIT l`)
    /// with no trailing `WITH WHERE` filter and window `<= MAX_TOP_K_WINDOW`.
    pub(crate) fn single_order_item_top_k(
        &self,
        graph: &ExecGraph<'_>,
    ) -> Result<Option<SingleOrderTopK>> {
        if self.order.len() != 1
            || !matches!(
                self.kind,
                FoldKind::Return | FoldKind::With { where_clause: None }
            )
        {
            return Ok(None);
        }
        let bounds = self.page_bounds(graph)?;
        let Some(window) = bounds.window().filter(|w| w.get() <= MAX_TOP_K_WINDOW) else {
            return Ok(None);
        };
        let order_key = &self.order[0];
        let Some(item) = self
            .items
            .iter()
            .enumerate()
            .position(|(i, item)| item.output_name(i) == order_key.source)
        else {
            return Ok(None);
        };
        let order = if order_key.key.ascending {
            super::top_k::TopKOrder::Asc
        } else {
            super::top_k::TopKOrder::Desc
        };
        Ok(Some(SingleOrderTopK {
            item,
            order,
            window,
        }))
    }
}

/// Finish a fold whose `SKIP`/`LIMIT` were already applied during emission
/// (unordered plain fold with early-stop).
pub(crate) fn finish_already_paged(
    graph: &ExecGraph<'_>,
    output: &FoldOutput<'_>,
    out: Vec<Row>,
) -> FoldedReturn {
    debug_assert!(output.order.is_empty());
    folded_return(graph, out, output.items)
}

fn order_folded_rows(
    graph: &ExecGraph<'_>,
    output: &FoldOutput<'_>,
    bounds: PageBounds,
    out: &mut Vec<Row>,
) -> Result<()> {
    if output.order.is_empty() {
        return Ok(());
    }
    // The folded row is the only row the fold kept: each key parks the value
    // of the item `folded_order_names` resolved for it, and the shared sort
    // entry point orders the rows by those parked columns, bounding selection
    // to `bounds.window()` (`skip + limit`) when a `LIMIT` is present.
    let keys = OrderKeys::parked_only(
        graph,
        output.order.iter().map(|folded| folded.key),
        output.items,
    );
    for row in out.iter_mut() {
        let parked: Vec<Value> = output
            .order
            .iter()
            .map(|folded| result_column(row, &folded.source).clone())
            .collect();
        park_values(&keys, row, parked);
    }
    sort_rows_by_parked_keys(&keys, out, bounds.window())?;
    unpark_order_keys(&keys, out);
    Ok(())
}

pub(crate) fn finish_folded_rows(
    graph: &ExecGraph<'_>,
    output: &FoldOutput<'_>,
    mut out: Vec<Row>,
) -> Result<FoldedReturn> {
    let bounds = output.page_bounds(graph)?;
    let paged = if bounds.answers_nothing() {
        Vec::new()
    } else {
        order_folded_rows(graph, output, bounds, &mut out)?;
        page(out, bounds)
    };
    match output.kind {
        FoldKind::Return => Ok(folded_return(graph, paged, output.items)),
        FoldKind::With { where_clause } => {
            let rows = filter_rows_where_clause(graph, output.params, where_clause, paged)?;
            Ok(FoldedReturn {
                matched_rows: None,
                operator: None,
                rows,
                result: FoldedResult::IntermediateWith,
                consumed_after: 1,
            })
        }
    }
}

/// One projection item's rank within its half: `Key(i)` reads the fold's
/// key half at `i`, `Agg(i)` its aggregate half at `i`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Rank {
    Key(usize),
    Agg(usize),
}

/// Project one group into its output row.
pub(crate) fn project_ranked_row<F>(
    items: &[Projection],
    ranks: &[Rank],
    key_vals: &[Value],
    finish: F,
) -> Row
where
    F: Fn(usize) -> Value,
{
    debug_assert_eq!(
        items.len(),
        ranks.len(),
        "ranks is the one-per-item classification of items"
    );
    let mut row = Row::new();
    for (i, (item, rank)) in items.iter().zip(ranks.iter()).enumerate() {
        let name = item.output_name(i);
        match rank {
            Rank::Key(key) => {
                row.insert(
                    name,
                    key_vals
                        .get(*key)
                        .expect("every Key rank indexes key_vals")
                        .clone(),
                );
            }
            Rank::Agg(agg) => {
                row.insert(name, finish(*agg));
            }
        }
    }
    row
}

/// Whether a fold produced a terminal `RETURN` result or an intermediate `WITH`
/// row set (leaving `last_result` untouched and carrying importing-subquery
/// scope bindings in the dispatcher).
pub(crate) enum FoldedResult {
    Returned(QueryResult),
    IntermediateWith,
}

/// A MATCH fold that already built the following RETURN or WITH (ADR-0036).
pub(crate) struct FoldedReturn {
    pub rows: Vec<Row>,
    pub result: FoldedResult,
    /// Clauses after the current MATCH that the fold consumed, including RETURN/WITH.
    pub consumed_after: usize,
    /// The rows the head `MATCH` matched, which the `MATCH` clause's
    /// PROFILE `Rows` reports. A folded row is a group or a count, not a
    /// matched row, so the field starts `None` (unmeasured, ADR-0866) and a
    /// fold that counted them says so with [`FoldedReturn::matched`].
    pub matched_rows: Option<u64>,
    /// Optional operator fact for folds that executed through a specific
    /// ladder operator (e.g. `MatchOperator::BatchChain`), when no kernel
    /// rung already names the operator.
    pub operator: Option<super::ladder_facts::MatchOperator>,
}

impl FoldedReturn {
    /// This fold with the rows its head `MATCH` matched recorded (the one
    /// spelling every fold that counted them uses).
    pub(crate) fn matched(self, rows: u64) -> Self {
        Self {
            matched_rows: Some(rows),
            ..self
        }
    }

    /// Record the ladder operator that executed this fold's head `MATCH`.
    pub(crate) fn operator(self, operator: super::ladder_facts::MatchOperator) -> Self {
        Self {
            operator: Some(operator),
            ..self
        }
    }
}

fn folded_return(graph: &ExecGraph<'_>, rows: Vec<Row>, items: &[Projection]) -> FoldedReturn {
    FoldedReturn {
        result: FoldedResult::Returned(result_from_projected(graph, rows.clone(), items)),
        matched_rows: None,
        operator: None,
        rows,
        consumed_after: 1,
    }
}

pub(crate) fn result_from_projected(
    graph: &ExecGraph<'_>,
    rows: Vec<Row>,
    items: &[Projection],
) -> QueryResult {
    let columns: Vec<String> = items
        .iter()
        .enumerate()
        .map(|(i, p)| p.output_name(i))
        .collect();
    let mut cache = MaterializeCache::default();
    let data: Vec<Vec<Value>> = rows
        .iter()
        .map(|r| {
            columns
                .iter()
                .map(|c| graph.materialize_cached(result_column(r, c).clone(), &mut cache))
                .collect()
        })
        .collect();
    QueryResult::intermediate(columns, data, graph.stats())
}
