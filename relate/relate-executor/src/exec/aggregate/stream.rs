//! Discovery of an aggregating projection's sites, and the single-group
//! test harness over their table.
//!
//! [`discover`] finds every aggregate call an aggregating
//! projection can evaluate (items, `ORDER BY` keys, HAVING) by running the
//! one recursive evaluator in its discovery mode, so the sites are exactly
//! the calls the evaluator reaches; [`AccTable::new`] builds the table
//! over them, routing the shared percentile pools. Each site gets one
//! column of per-group state ([`AccTable`], `columns`): a non-retaining
//! aggregate (`count`, `sum`, `avg`, `min`, `max`, `stDev`, `stDevP`,
//! DISTINCT or not) keeps constant-size state (plus a DISTINCT call's
//! seen-set) and never an operand value; only `collect` and the
//! percentiles retain their operands, charged to the expression budget
//! and, when admission is on, to the workspace ledger as one retaining
//! container. The plain `percentileCont` calls of one group over the same
//! operand share one `f64` buffer (`pool`) rather than each keeping its
//! own `Value`s; `percentileDisc` retains its operands because it answers
//! one of them. [`AccTable::finish_group`] resolves every site of a group
//! once, and the evaluator reads the results back from the `FoldedGroup`
//! it resolves.

use std::cell::RefCell;
use std::collections::BTreeMap;

use relate_core::{Result, Value};
use relate_ir::Expr;

use crate::overlay::ExecGraph;
#[cfg(test)]
use crate::row::Row;

#[cfg(test)]
use super::bill::GroupBill;
use super::columns::AccTable;
#[cfg(test)]
use super::eval::FoldedGroup;
use super::eval::{agg_eval, AggScope};
use super::site::SiteColumn;

/// Discover the sites of an aggregating projection and return their
/// accumulator table with no groups: `items` are the projection items'
/// aggregate expressions, `lenient` the expressions only an `ORDER BY` key
/// or HAVING evaluates. A call an item also reads is strict.
pub(crate) fn discover<'e>(
    graph: &ExecGraph<'_>,
    items: impl IntoIterator<Item = &'e Expr>,
    lenient: impl IntoIterator<Item = &'e Expr>,
    params: &BTreeMap<String, Value>,
) -> Result<AccTable<'e>> {
    let mut sites: Vec<SiteColumn<'e>> = Vec::new();
    // The strict pass first, so a call both an item and an `ORDER BY` key
    // or HAVING operand reads lands as strict — the earlier pass wins it.
    discover_pass(graph, items, false, params, &mut sites)?;
    discover_pass(graph, lenient, true, params, &mut sites)?;
    Ok(AccTable::new(sites))
}

/// One discovery pass: walk `exprs` in the evaluator's discovery mode,
/// then classify every call the walk found that no earlier pass took —
/// two calls are the same expression only by pointer, so a pass never
/// re-classifies what an earlier one landed.
fn discover_pass<'e>(
    graph: &ExecGraph<'_>,
    exprs: impl IntoIterator<Item = &'e Expr>,
    lenient: bool,
    params: &BTreeMap<String, Value>,
    sites: &mut Vec<SiteColumn<'e>>,
) -> Result<()> {
    let found = RefCell::new(Vec::new());
    for expr in exprs {
        agg_eval(graph, AggScope::discovering(&found), expr, params)?;
    }
    for expr in found.into_inner() {
        if sites.iter().all(|site| !std::ptr::eq(site.expr, expr)) {
            sites.push(SiteColumn::classify(expr, lenient, graph, params)?);
        }
    }
    Ok(())
}

/// One group's accumulators on their own: a table holding group 0, with
/// the bill it settles into. The bill owns its own expression total, so a
/// test reads the figure through [`Self::billed`] instead of lending the
/// production bill a total to swap a placeholder into.
#[cfg(test)]
pub(crate) struct GroupAccs<'e> {
    table: AccTable<'e>,
    bill: GroupBill,
}

#[cfg(test)]
impl<'e> GroupAccs<'e> {
    /// The single-group harness over a freshly discovered table: group 0
    /// opened, ready to offer.
    pub(crate) fn open(graph: &ExecGraph<'_>, mut table: AccTable<'e>) -> Result<Self> {
        let bill = GroupBill::open(graph)?;
        table.open_group();
        Ok(Self { table, bill })
    }

    pub(crate) fn offer(
        &mut self,
        graph: &ExecGraph<'_>,
        row: &Row,
        params: &BTreeMap<String, Value>,
    ) -> Result<()> {
        self.table.offer(0, graph, row, params, &mut self.bill)
    }

    pub(crate) fn settle(&mut self, graph: &ExecGraph<'_>) -> Result<()> {
        self.table.settle(0, graph, &mut self.bill)
    }

    /// The bytes the offers and settles billed so far.
    pub(crate) fn billed(&self) -> u64 {
        self.bill.total()
    }

    pub(crate) fn finish(
        mut self,
        graph: &ExecGraph<'_>,
        seed: Option<&Row>,
        params: &BTreeMap<String, Value>,
    ) -> FoldedGroup<'e> {
        self.table.finish_group(0, graph, seed, params)
    }
}
