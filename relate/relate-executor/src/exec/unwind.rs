//! `UNWIND` row carry: the strip decision and the feed wiring. The
//! element sources themselves (the `range()` counter, the walked list,
//! the per-element comprehension pull) live in the eval layer
//! (`crate::eval::items`, REL8-1372).
//!
//! Expanding a list copies the input row once per element. When that row
//! still holds the list (`UNWIND file.symbols AS row` while `file` contains
//! `symbols`), each copy is another full list and a file of N symbols costs
//! N². The list is removed from the carried row when the rest of the clause
//! list does not read it. Sibling fields (`file.path`, `file.language`) stay.
//! A later read of the list keeps the copy, so `RETURN file.symbols` is
//! unchanged.

use std::sync::Arc;

use relate_core::{Result, Value};
use relate_ir::{
    call_scope_imports, var_prop_owned, walk_clauses, Clause, Expr, MapProjectionItem,
};
use relate_names::SmallName;

use crate::ctx::ExecCtx;
use crate::eval::{open_source, Elements};
use crate::metrics::ParkedRecord;
use crate::row::Row;

use super::feed::{FeedSource, StreamedFeed};
use super::stream::RowStream;

pub(super) enum Source {
    /// `UNWIND xs AS x`: drop the `xs` column.
    Column(String),
    /// `UNWIND file.symbols AS row`: drop that key from the map, node, or
    /// relationship bound to `var`.
    Key { var: String, key: String },
}

/// Reads of `source` in one clause suffix. A property base (`file` in
/// `file.path`) is one variable occurrence and one base, so it does not by
/// itself keep the list. A bare `file` is a variable occurrence with no
/// matching base.
struct Hits {
    reads: bool,
    vars: u32,
    bases: u32,
}

impl Source {
    /// Strip decision for this `UNWIND`. `None` means every carried row keeps
    /// the source. The suffix walk runs once; applying it does not.
    pub(super) fn plan(expression: &Expr, suffix: &[Clause]) -> Option<Self> {
        let source = source(expression)?;
        if suffix_keeps(&source, suffix) {
            None
        } else {
            Some(source)
        }
    }

    pub(super) fn strip(&self, row: &mut Row) {
        match self {
            Source::Column(name) => {
                row.shift_remove(name);
            }
            Source::Key { var, key } => {
                if let Some(value) = row.get_mut(var) {
                    clear_key(value, key);
                }
            }
        }
    }

    fn var(&self) -> &str {
        match self {
            Source::Column(name) => name,
            Source::Key { var, .. } => var,
        }
    }

    fn reads_property(&self, key: &str) -> bool {
        match self {
            Source::Column(_) => true,
            Source::Key { key: want, .. } => key == want,
        }
    }

    fn reads_projection(&self, items: &[MapProjectionItem]) -> bool {
        match self {
            Source::Column(_) => true,
            Source::Key { key, .. } => items.iter().any(|item| match item {
                MapProjectionItem::AllProperties => true,
                MapProjectionItem::Property { key: item_key } => item_key == key.as_str(),
                // A variable selector reads a row variable. `note` counts
                // that whether or not this projection's base is the source.
                MapProjectionItem::Variable { .. } | MapProjectionItem::KeyValue { .. } => false,
            }),
        }
    }
}

fn source(expression: &Expr) -> Option<Source> {
    match expression {
        Expr::Variable(name) => Some(Source::Column(name.to_string())),
        other => var_prop_owned(other).map(|(var, key)| Source::Key { var, key }),
    }
}

fn clear_key(value: &mut Value, key: &str) {
    match value {
        Value::Map(map) => {
            // Shared with a parameter or another row (ADR-0170). Copy the
            // map only then, so the removal stays on this row.
            Arc::make_mut(map).remove(key);
        }
        // Shared with another row (the value is an `Arc`). Copy the entity
        // only when this removal is not the sole owner.
        Value::Node(node) => {
            Arc::make_mut(Arc::make_mut(node).properties_arc_mut()).remove(key);
        }
        Value::Relationship(rel) => {
            Arc::make_mut(Arc::make_mut(rel).properties_arc_mut()).remove(key);
        }
        _ => {}
    }
}

fn suffix_keeps(source: &Source, suffix: &[Clause]) -> bool {
    // A `CALL { … }` clause reads the row without any expression naming
    // it — tracked beside the expression accumulator (the two visitors
    // capture different locals, so both are plain `&mut` closures).
    let mut row_read = false;
    let mut hits = Hits {
        reads: false,
        vars: 0,
        bases: 0,
    };
    walk_clauses(
        suffix,
        &mut |clause| row_read |= call_scope_reads_row(clause, source),
        &mut |expr| note(expr, source, &mut hits),
        &mut |_| {},
    );
    row_read || hits.reads || hits.vars > hits.bases
}

/// Whether a clause reads the row without an expression naming it: the
/// naked and `(*)` `CALL { … }` scopes take the whole row, and an import
/// list must find every name it names — the one [`call_scope_imports`]
/// rule [`super::pushdown::live_from`] applies to the same clause.
fn call_scope_reads_row(clause: &Clause, source: &Source) -> bool {
    let Clause::CallSubquery { .. } = clause else {
        return false;
    };
    call_scope_imports(clause).is_none_or(|vars| vars.iter().any(|name| name == source.var()))
}

fn note(expr: &Expr, source: &Source, hits: &mut Hits) {
    let var = source.var();
    match expr {
        Expr::Star => hits.reads = true,
        Expr::Variable(name) if name == var => hits.vars += 1,
        Expr::Property { expr, key, .. } => {
            if note_base(expr, var, hits) && key.with_str(|text| source.reads_property(text)) {
                hits.reads = true;
            }
        }
        Expr::DynamicProperty { expr, .. } => {
            if note_base(expr, var, hits) {
                hits.reads = true;
            }
        }
        Expr::MapProjection { expr, items } => {
            // A variable selector reads that name from the row. It is not a
            // child expression, and the projection base is often a different
            // variable (`mm { file }`).
            if items
                .iter()
                .any(|item| matches!(item, MapProjectionItem::Variable { name } if name == var))
            {
                hits.reads = true;
            }
            if note_base(expr, var, hits) && source.reads_projection(items) {
                hits.reads = true;
            }
        }
        _ => {}
    }
}

/// Count one base when `expr` is exactly the source variable.
fn note_base(expr: &Expr, var: &str, hits: &mut Hits) -> bool {
    match expr {
        Expr::Variable(name) if name == var => {
            hits.bases += 1;
            true
        }
        _ => false,
    }
}

/// The `UNWIND` producer: the [`FeedSource`](super::feed::FeedSource) the
/// shared spine drives — the generator form of the clause, its rows
/// produced one at a time and never retained, so a consumer that folds
/// rows as they arrive (an aggregation) holds constant state however long
/// the source is, and a consumer that stops early never generates the
/// rest. Owns the expanded expression, the alias, the strip decision (the
/// row carry this module's head documents), and the input row being
/// expanded with its remaining elements.
pub(crate) struct UnwindSource<'a> {
    expression: &'a Expr,
    alias: &'a SmallName,
    strip: Option<Source>,
    /// The input row being expanded, with its remaining elements. The
    /// elements borrow the comprehension's fields out of `expression`'s
    /// pointee (`'a`), never out of `self`.
    current: Option<(Row, Elements<'a>)>,
}

impl<'a> UnwindSource<'a> {
    pub(super) fn new(tail: &[Clause], expression: &'a Expr, alias: &'a SmallName) -> Self {
        Self {
            expression,
            alias,
            strip: Source::plan(expression, tail),
            current: None,
        }
    }
}

impl FeedSource for UnwindSource<'_> {
    fn open(&mut self, ctx: ExecCtx<'_>, mut row: Row) -> Result<bool> {
        self.abandon();
        let elements = match open_source(ctx.graph, &row, self.expression, ctx.params)? {
            Elements::Empty => return Ok(false),
            // A scalar keeps its row whole.
            elements @ Elements::One(_) => elements,
            // A list source sheds the source column from the carried row.
            elements @ (Elements::Range(_) | Elements::List(_) | Elements::Comp(_)) => {
                if let Some(source) = &self.strip {
                    source.strip(&mut row);
                }
                elements
            }
        };
        self.current = Some((row, elements));
        Ok(true)
    }

    fn charge_facts(&self) -> Result<(usize, usize)> {
        let (template, elements) = self
            .current
            .as_ref()
            .expect("charge_facts is read on an open source");
        Ok((elements.pending_bound()?, template.len().saturating_add(1)))
    }

    fn pull(&mut self, ctx: ExecCtx<'_>) -> Result<Option<Row>> {
        let Some((template, elements)) = self.current.as_mut() else {
            return Ok(None);
        };
        let value = match elements.next(ctx, template) {
            Ok(Some(value)) => value,
            // Exhausted or failed: the source is spent either way, so a
            // later pull answers `None` rather than re-driving it.
            spent => {
                self.abandon();
                return spent.map(|_| None);
            }
        };
        ctx.graph.cancel_tick()?;
        let mut row = template.clone();
        row.insert(self.alias.to_string(), value);
        Ok(Some(row))
    }

    /// Release the open expansion so an empty open, error, exhaustion or early
    /// stop leaves no prior input row retained.
    fn abandon(&mut self) {
        self.current = None;
    }
}

/// The clause's feed over its source: the constructor both the parked
/// (fused) and the materializing form build (`load_csv_feed`'s shape).
pub(super) fn unwind_feed<'a>(
    ctx: ExecCtx<'a>,
    tail: &'a [Clause],
    inputs: RowStream<'a>,
    expression: &'a Expr,
    alias: &'a SmallName,
    record: Option<ParkedRecord<'a>>,
) -> StreamedFeed<'a> {
    StreamedFeed::over_stream(
        ctx,
        inputs,
        Box::new(UnwindSource::new(tail, expression, alias)),
        record,
    )
}

#[cfg(test)]
mod strip_plan_tests {
    use super::*;
    use relate_ir::{CallScope, Query, SingleQuery};

    fn call(scope: CallScope) -> Clause {
        Clause::CallSubquery {
            query: Box::new(Query {
                value_defs: vec![],
                parts: vec![SingleQuery {
                    value_defs: vec![],
                    clauses: vec![],
                }],
                union_all: vec![],
                next: None,
                authored_alias_calls: Vec::new(),
            }),
            optional: false,
            scope,
            in_transactions: None,
            origin: relate_ir::CallOrigin::Written,
        }
    }

    #[test]
    fn plan_strips_when_nothing_reads_the_source() {
        let plan = Source::plan(&Expr::Variable("xs".into()), &[]);
        assert!(matches!(plan, Some(Source::Column(name)) if name == "xs"));
    }

    #[test]
    fn plan_keeps_for_the_three_call_scope_shapes() {
        // The shapes this module grew to keep: the naked and `(*)` scopes
        // take the whole row, and an import list naming the source reads
        // it without an expression.
        let shapes = [
            CallScope::None,
            CallScope::Wildcard,
            CallScope::Vars(vec!["xs".into()]),
        ];
        for scope in shapes {
            let suffix = [call(scope)];
            assert!(Source::plan(&Expr::Variable("xs".into()), &suffix).is_none());
        }
    }

    #[test]
    fn plan_strips_when_an_import_list_names_another_var() {
        let suffix = [call(CallScope::Vars(vec!["other".into()]))];
        let plan = Source::plan(&Expr::Variable("xs".into()), &suffix);
        assert!(matches!(plan, Some(Source::Column(name)) if name == "xs"));
    }
}

/// REL8-1374: an `UNWIND` over an upstream stream pulls its outer rows as
/// its own rows are pulled — one row out costs one upstream row, never the
/// whole upstream. (The workspace pool does not charge a drained stream of
/// tiny rows, so laziness is pinned by counting the upstream's pulls.)
#[cfg(test)]
mod input_stream_tests {
    use std::cell::Cell;
    use std::collections::BTreeMap;

    use relate_core::Value;
    use relate_ir::Expr;
    use relate_names::SmallName;

    use super::*;
    use crate::{ExecGraph, Graph};

    const UPSTREAM_ROWS: usize = 10_000;

    /// The counting upstream both tests pull from: `UPSTREAM_ROWS` rows
    /// binding `i`, `pulled` bumped as each is produced.
    fn counting_rows(pulled: &Cell<usize>) -> impl Iterator<Item = relate_core::Result<Row>> + '_ {
        (0..).take(UPSTREAM_ROWS).map(move |i: i64| {
            pulled.set(pulled.get() + 1);
            let mut row = Row::new();
            row.insert("i".to_owned(), Value::Int(i));
            Ok(row)
        })
    }

    /// The first output row of an `UNWIND [1, 2]` over `upstream`, and how
    /// many upstream rows had been pulled to produce it.
    fn first_output_over(pulled: &Cell<usize>, upstream: RowStream<'_>) -> (usize, Value) {
        let graph = Graph::default();
        let view = ExecGraph::read(&graph);
        let params = BTreeMap::new();
        let ctx = ExecCtx::new(&view, &params);
        let expression = Expr::List(vec![Expr::Int(1), Expr::Int(2)]);
        let alias = SmallName::from_name("j");
        let mut stream =
            RowStream::profiled(unwind_feed(ctx, &[], upstream, &expression, &alias, None));
        let first = stream
            .next_row()
            .expect("the unwind evaluates")
            .expect("a first row");
        (
            pulled.get(),
            first.get("i").cloned().expect("the outer binding"),
        )
    }

    #[test]
    fn one_unwound_row_costs_one_upstream_row() {
        let pulled = Cell::new(0usize);
        let upstream = RowStream::emitting(counting_rows(&pulled));
        let (pulled, outer) = first_output_over(&pulled, upstream);
        assert_eq!(pulled, 1, "the unwind pulls its input lazily");
        assert_eq!(outer, Value::Int(0));
    }

    /// The A/B control: the same feed over the same upstream drained first
    /// (what the clause arm did before) has already pulled every row.
    #[test]
    fn a_drained_upstream_is_pulled_whole_first() {
        let pulled = Cell::new(0usize);
        let mut upstream = RowStream::emitting(counting_rows(&pulled));
        let held = RowStream::held(
            upstream
                .drain()
                .expect("the counting upstream is infallible"),
        );
        let (pulled, _) = first_output_over(&pulled, held);
        assert_eq!(pulled, UPSTREAM_ROWS);
    }

    /// A consumer's early stop on the expanding stream reaches the upstream:
    /// a completing upstream (a write barrier) runs out its remaining work,
    /// the consumer stops the rows, not the writes.
    #[test]
    fn stopping_the_expanding_stream_completes_a_lazy_upstream() {
        let graph = Graph::default();
        let view = ExecGraph::read(&graph);
        let params = BTreeMap::new();
        let ctx = ExecCtx::new(&view, &params);
        let pulled = Cell::new(0usize);
        let upstream = RowStream::emitting_to_completion(counting_rows(&pulled), None);
        let expression = Expr::List(vec![Expr::Int(1)]);
        let alias = SmallName::from_name("j");
        let mut stream =
            RowStream::profiled(unwind_feed(ctx, &[], upstream, &expression, &alias, None));
        stream.next_row().expect("pulls").expect("a first row");
        assert_eq!(pulled.get(), 1, "only the first outer row is pulled so far");
        stream.stop().expect("the stop completes the upstream");
        assert_eq!(pulled.get(), UPSTREAM_ROWS, "the stop ran out the upstream");
    }
}
