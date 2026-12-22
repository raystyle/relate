//! The projection's post-merge finish tail: DISTINCT first-seen pass,
//! sorting, paging, trailing WHERE/HAVING filter, and output row extraction.

use std::collections::{BTreeMap, HashSet};

use relate_core::{Result, Value};

use crate::csv::carry_position_keys;
use crate::distinct_set::DistinctSet;
use crate::eval::filter_rows_where_clause;
use crate::overlay::ExecGraph;
use crate::row::{Row, RowNames};

use super::super::classification::{ProjectionClass, WhereMode};
use super::super::order::{page, sort_rows_by_parked_keys, unpark_order_keys, PageBounds};
use super::super::scope::{star_distinct_columns, star_keeps_binding};
use super::super::{missing_column_error, read_declared_columns, take_declared_columns, Missing};
use super::LandedTail;

fn distinct_columns<'r>(row: &'r Row, names: &[String]) -> Result<std::borrow::Cow<'r, [Value]>> {
    match names {
        [name] => {
            let value = row.get(name).ok_or_else(|| missing_column_error(name))?;
            Ok(std::borrow::Cow::Borrowed(std::slice::from_ref(value)))
        }
        names => Ok(std::borrow::Cow::Owned(read_declared_columns(
            row,
            names,
            Missing::Error,
        )?)),
    }
}

pub(super) struct DistinctPass<'a> {
    class: &'a ProjectionClass<'a>,
    seen: DistinctSet,
    star_columns: Option<Vec<String>>,
}

impl<'a> DistinctPass<'a> {
    pub(super) fn new(class: &'a ProjectionClass<'a>) -> Self {
        Self {
            class,
            seen: DistinctSet::default(),
            star_columns: None,
        }
    }

    pub(super) fn retained_bytes(&self) -> u64 {
        self.seen.retained_bytes()
    }

    pub(super) fn keep(&mut self, graph: &ExecGraph<'_>, row: &Row) -> Result<bool> {
        let keys = if self.class.shape.star() {
            let columns = self.star_columns.get_or_insert_with(|| {
                star_distinct_columns(graph, row, &self.class.star_excluded, &self.class.out_names)
            });
            distinct_columns(row, columns)?
        } else {
            distinct_columns(row, &self.class.out_names)?
        };
        self.seen.insert_row(&keys)
    }
}

fn retain_distinct(
    graph: &ExecGraph<'_>,
    class: &ProjectionClass<'_>,
    merged: Vec<Row>,
) -> Result<(Vec<Row>, relate_core::tokens::WorkspaceCharge)> {
    let retained_rows = crate::workspace::charge_row_buffer(&merged)?;
    let mut distinct = DistinctPass::new(class);
    let mut kept = Vec::new();
    for row in merged {
        if distinct.keep(graph, &row)? {
            kept.push(row);
        }
    }
    drop(distinct);
    Ok((kept, retained_rows))
}

enum FinishPlan {
    Passthrough,
    Pipeline {
        page_bounds: PageBounds,
        sort: bool,
        distinct: bool,
    },
}

fn resolve_page_bounds(class: &ProjectionClass<'_>, fallback: PageBounds) -> PageBounds {
    if class.eager_paged {
        PageBounds::unpaged()
    } else {
        fallback
    }
}

impl LandedTail {
    fn plan(self, class: &ProjectionClass<'_>, bounds: PageBounds) -> FinishPlan {
        match self {
            LandedTail::Page => FinishPlan::Passthrough,
            LandedTail::Window { remaining_skip } => FinishPlan::Pipeline {
                page_bounds: resolve_page_bounds(
                    class,
                    PageBounds {
                        skip: remaining_skip,
                        limit: bounds.limit,
                    },
                ),
                sort: false,
                distinct: class.fields.distinct,
            },
            LandedTail::Collected { distinct_ran } => FinishPlan::Pipeline {
                page_bounds: resolve_page_bounds(class, bounds),
                sort: true,
                distinct: class.fields.distinct && !distinct_ran,
            },
        }
    }

    pub(super) fn finish(
        self,
        graph: &ExecGraph<'_>,
        params: &BTreeMap<String, Value>,
        class: &ProjectionClass<'_>,
        rows: Vec<Row>,
        bounds: PageBounds,
    ) -> Result<Vec<Row>> {
        let FinishPlan::Pipeline {
            page_bounds,
            sort,
            distinct,
        } = self.plan(class, bounds)
        else {
            return output_rows(class, rows, None);
        };
        let mut merged = rows;
        if sort {
            sort_rows_by_parked_keys(&class.order_keys, &mut merged, class.sort_cut(bounds))?;
        }
        let mut merged = if distinct {
            let (kept, charge) = retain_distinct(graph, class, merged)?;
            TailRows {
                rows: kept,
                charge: Some(charge),
            }
        } else {
            TailRows {
                rows: merged,
                charge: None,
            }
        };
        merged.remeasure()?;
        merged.narrow_with(|rows| Ok(page(rows, page_bounds)))?;
        merged.narrow_with(|rows| match class.where_mode.as_ref() {
            Some(WhereMode::Having(plan)) => filter_parked_having(plan.parked(), rows),
            Some(WhereMode::Plain(predicate)) => {
                filter_rows_where_clause(graph, params, Some(predicate), rows)
            }
            None => Ok(rows),
        })?;
        output_rows(class, merged.rows, merged.charge.as_mut())
    }
}

fn filter_parked_having(parked: &str, rows: Vec<Row>) -> Result<Vec<Row>> {
    let mut out = Vec::with_capacity(rows.len());
    for mut row in rows {
        let keeps = row.shift_remove(parked).ok_or_else(|| {
            relate_core::Error::internal(
                "an aggregated row reached the tail without its parked HAVING value",
            )
        })?;
        if crate::eval::predicate_value_holds(&keeps)? {
            out.push(row);
        }
    }
    Ok(out)
}

struct TailRows {
    rows: Vec<Row>,
    charge: Option<relate_core::tokens::WorkspaceCharge>,
}

impl TailRows {
    fn remeasure(&mut self) -> Result<()> {
        remeasure_rows(self.charge.as_mut(), &self.rows)
    }

    fn narrow_with(&mut self, narrow: impl FnOnce(Vec<Row>) -> Result<Vec<Row>>) -> Result<()> {
        self.rows = narrow(std::mem::take(&mut self.rows))?;
        self.remeasure()
    }
}

fn remeasure_rows(
    charge: Option<&mut relate_core::tokens::WorkspaceCharge>,
    rows: &[Row],
) -> Result<()> {
    if let Some(charge) = charge {
        charge.resize_with(|| crate::workspace::row_buffer_bytes(rows))?;
    }
    Ok(())
}

fn output_rows(
    class: &ProjectionClass<'_>,
    mut merged: Vec<Row>,
    charge: Option<&mut relate_core::tokens::WorkspaceCharge>,
) -> Result<Vec<Row>> {
    if class.shape.star() {
        unpark_order_keys(&class.order_keys, &mut merged);
        if !class.star_excluded.is_empty() {
            let kept: HashSet<String> = class.out_names.iter().cloned().collect();
            for row in &mut merged {
                row.retain(|k, _| star_keeps_binding(k, &class.star_excluded, &kept));
            }
        }
        return Ok(merged);
    }
    let names = RowNames::new(&class.out_names);
    let mut out: Vec<Row> = Vec::with_capacity(merged.len());
    for mut row in merged {
        let values = take_declared_columns(&mut row, &class.out_names, Missing::Error)?;
        let mut built = Row::from_names(&names, values);
        carry_position_keys(&row, &mut built);
        out.push(built);
    }
    remeasure_rows(charge, &out)?;
    Ok(out)
}
