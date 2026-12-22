//! Depth-first existence over planner-ordered MATCH patterns.
//!
//! [`match_paths`](super::match_clause::match_paths) finishes one pattern's
//! `Vec` before starting the next, so a row cap on the last pattern cannot
//! stop the first. This probe offers each complete binding of pattern N to
//! pattern N+1 immediately and returns at the first binding that satisfies
//! the predicate.

use crate::UsedSet;
use std::cell::Cell;
use std::collections::BTreeMap;

use relate_core::{Result, Value};
use relate_ir::{
    classify_aggregate, AggregateKind, BinaryOp, BindingKinds, Clause, Expr, MatchMode, OrderItem,
    PathPattern, PlainMatch, Projection,
};

use crate::ctx::ExecCtx;
use crate::eval::eval;
use crate::overlay::ExecGraph;
use crate::pattern_walk::resolved_endpoints_exist;
use crate::row::Row;

use super::agg_fold::FoldedResult;
use super::match_folds::FoldCtx;
use super::one_path::{match_one_path, PathFilters};
use super::pattern_policies::MatchTail;
use super::pushdown::{flatten_and_owned, match_scope, FoldedReturn, Residual};
use super::rider::{PathProbe, Rider};

/// What the existence probe counts as a hit — the two shapes it serves:
/// every complete binding (a multi-pattern `EXISTS { MATCH … }`), or the
/// boolean-count fold's `count(DISTINCT expr)` being non-null.
#[derive(Clone, Copy)]
pub(crate) enum ExistencePred<'a> {
    /// Every complete binding counts.
    Any,
    /// A complete binding counts when the expression is non-null (the
    /// boolean-count fold's counted expression).
    Counted(&'a Expr),
}

impl ExistencePred<'_> {
    /// Whether one complete binding counts — the row-shaped evaluation
    /// the probe's DFS makes per binding.
    fn satisfied(
        &self,
        graph: &ExecGraph<'_>,
        row: &Row,
        params: &BTreeMap<String, Value>,
    ) -> Result<bool> {
        match self {
            ExistencePred::Any => Ok(true),
            ExistencePred::Counted(expr) => Ok(!eval(graph, row, expr, params)?.is_null()),
        }
    }
}

/// `Ok(None)` when the patterns are not walkable by the probe (empty, or
/// a shortest-path function whose uniqueness semantics are the GPM
/// route's). GPM patterns (every var-length spelling since ADR-0471)
/// walk the GPM engine with a probe rider — restoring the early exit the
/// unification's Consequences record losing; the classic shapes keep the
/// LABS-193/LABS-249 walk below.
pub(crate) fn patterns_exist(
    ctx: ExecCtx<'_>,
    patterns: &[PathPattern],
    wheres: &[Expr],
    row: Row,
    pred: ExistencePred<'_>,
) -> Result<Option<bool>> {
    if patterns.is_empty() || patterns.iter().any(|path| path.is_shortest_path_function) {
        return Ok(None);
    }
    // A clause-bound null on any pattern variable reconciles against nothing.
    // Check ahead of the GPM walk just as `match_clause` does (`gpm/bind.rs::prebound`
    // treats null as an engine-internal placeholder, not a failed OPTIONAL MATCH binding).
    if super::pattern_policies::binds_a_null_in_any(patterns, &row) {
        return Ok(Some(false));
    }
    // ADR-0473: a contracted kernel takes the existence walk when the
    // plan matches a family and the cost gate pays — the hub-driven
    // per-hub combination with its early exit (q30's shape), or the
    // unrolled chain. `None` keeps the probe's depth-first seek. Every
    // caller's patterns came through `plain_match`, which guarantees the
    // `DIFFERENT RELATIONSHIPS` mode the kernel's uniqueness rule needs.
    let counted = match &pred {
        ExistencePred::Counted(expr) => Some(*expr),
        ExistencePred::Any => None,
    };
    if let Some(hit) = super::ladder_facts::declining_to_walker(
        patterns,
        super::kernels::try_exists_kernel(
            ctx,
            patterns,
            wheres,
            &row,
            MatchMode::DifferentRelationships,
            counted,
        ),
    )? {
        // The kernel arm serves the same full-pattern walk the seek below
        // is — the clause-engine pass it replaces — so it ticks the
        // nested-evaluation budget once per evaluation too (ADR-0395 over
        // ADR-0473): no arm of this probe is the evaluation route that
        // escapes the accounting. The tick rides the engaged answer, never
        // the decline — a declined kernel falls through to the seek's own
        // tick below, so one evaluation spends exactly one either way. It
        // lands after the walk (the seek's tick lands before its walk)
        // because the kernel's own cost gate bounds the walk it admits,
        // while the seek's walk is unbounded a priori — that bound is what
        // the pre-walk tick buys there.
        ctx.graph.nested_evals().tick()?;
        return Ok(Some(hit));
    }
    let conjuncts: Vec<Expr> = wheres.iter().flat_map(flatten_and_owned).collect();
    let scope = match_scope(ctx.graph, &row, patterns);
    let residual = Residual::complete(&conjuncts, &scope);
    // Unlike the bounded LABS-193 anchored probe (which answers without
    // ticking, ADR-0395), this depth-first probe is a full pattern walk —
    // the clause-engine pass it replaces — so it ticks the
    // nested-evaluation budget once per evaluation, keeping the security
    // bound on compounding EXISTS chains (the classic and GPM arms alike;
    // the kernel arm ticks at its own return above).
    ctx.graph.nested_evals().tick()?;
    Ok(Some(seek(
        ctx,
        patterns,
        0,
        row,
        UsedSet::default(),
        &residual,
        pred,
    )?))
}

fn seek(
    ctx: ExecCtx<'_>,
    patterns: &[PathPattern],
    idx: usize,
    row: Row,
    used: UsedSet,
    residual: &Residual<'_>,
    pred: ExistencePred<'_>,
) -> Result<bool> {
    if idx >= patterns.len() {
        let graph = ctx.graph;
        // Every pattern in the EXISTS clause is now bound: decide any
        // inline element predicates and clause WHERE conjuncts that an
        // earlier pattern or partial bind deferred (both classic and GPM
        // probe sinks land here).
        if !crate::eval::inline_predicates_ok(graph, patterns, &row, ctx.params)?
            || !super::pushdown::residual_ok(graph, &row, ctx.params, residual)?
        {
            return Ok(false);
        }
        return pred.satisfied(graph, &row, ctx.params);
    }
    let halt = Cell::new(false);
    let graph = ctx.graph;
    let params = ctx.params;
    let accept = |row2: Row, used2: UsedSet| -> Result<bool> {
        seek(
            ExecCtx::new(graph, params),
            patterns,
            idx + 1,
            row2,
            used2,
            residual,
            pred,
        )
    };
    // The one engine fork is `match_one_path`'s — this probe routes
    // through it with a probe as its rider (F-1-3), never a fork of its
    // own. A GPM pattern (a quantified element, a path mode or selector,
    // an element or path predicate — every var-length spelling among
    // them) walks the GPM engine with the early-exit rider: the first
    // complete row the chain accepts halts the enumeration, so the
    // remaining frontier is never evaluated (the ADR-0471 Consequences
    // follow-up; `match_gpm_path` applies the residual's ready conjuncts
    // at the walk's binding points and the rest on each offered row). A
    // classic pattern walks the classic engine, where the same rider
    // becomes the probe sink — the same early exit, one spelling of the
    // engine choice (LABS-161: the first-hop rel seek narrows the
    // probe's walk the same way it narrows every classic match's; a Gone
    // seek probes false).
    let probe = PathProbe::new(&accept, &halt, &patterns[idx]);
    let mut rider = Some(Rider::Probe(&probe));
    // The probe's tail is the carry (`MatchTail::Carry`,
    // pattern_policies): the named fact that a probe route never reduces
    // — a probe answers a verdict through its halt cell, and no probe
    // consumer reads the tail. The filters resolve once per probe
    // (LABS-801), beside the probe's own construction.
    let filters =
        PathFilters::resolve(ctx.graph, &patterns[idx], MatchMode::DifferentRelationships);
    let pattern_residual = residual.for_pattern(idx + 1 == patterns.len());
    match_one_path(
        ctx,
        &patterns[idx],
        &filters,
        row,
        used,
        MatchMode::DifferentRelationships,
        &pattern_residual,
        rider.as_mut(),
        MatchTail::Carry,
    )?;
    Ok(halt.get())
}

/// The clause-list shape the `EXISTS` probe decodes: exactly one plain
/// `MATCH` clause ([`Clause::plain_match_with_where`]), optionally closed by a
/// trailing `RETURN` that is existence-neutral ([`existence_neutral_return`])
/// — one output row per matched row whose projection cannot raise, so the body
/// is non-empty exactly when the `MATCH` is. Relationship uniqueness is scoped
/// to one clause, so the patterns of two clauses cannot be probed as one
/// `DIFFERENT RELATIONSHIPS` list — the general engine answers multi-clause
/// bodies.
fn single_plain_match<'c>(
    clauses: &'c [Clause],
    params: &BTreeMap<String, Value>,
) -> Option<PlainMatch<'c>> {
    match clauses {
        [clause] => clause.plain_match_with_where(),
        [match_clause, ret] => {
            let plain = match_clause.plain_match_with_where()?;
            existence_neutral_return(ret, plain.patterns, params).then_some(plain)
        }
        _ => None,
    }
}

/// Whether a decoded `RETURN` carries a window: a grouping, `ORDER BY`
/// keys, or a `SKIP`/`LIMIT` page — the one spelling of the window
/// fact both `RETURN` decoders in this module consult
/// ([`existence_neutral_return`] and [`boolean_count_span`]), so the
/// two cannot drift on which fields re-shape or page the clause's rows.
fn return_has_window(
    group_by: &Option<Vec<Expr>>,
    order: &[OrderItem],
    skip: &Option<Expr>,
    limit: &Option<Expr>,
) -> bool {
    group_by.is_some() || !order.is_empty() || skip.is_some() || limit.is_some()
}

/// Whether a trailing `RETURN` decides nothing about the body's
/// non-emptiness the `MATCH` itself has not: one row per matched row — no
/// aggregation (an aggregate over an empty input yields its identity row),
/// no window ([`return_has_window`]: no grouping, no `ORDER BY` keys, no
/// `SKIP`/`LIMIT` page — the keys' evaluation is the engine's, and the
/// probe answers without projecting) — and every projection item an
/// evaluation that cannot raise
/// ([`BindingKinds::projection_cannot_raise`], over the body's live element
/// bindings and `params`, the CLI spelling `RETURN 1` as an
/// auto-parameter): the probe skips the projection whole, so it may consume
/// only items whose skipped evaluation cannot hide an error the engine would
/// raise. `DISTINCT` collapses rows but never empties a non-empty set, so it
/// stays neutral.
fn existence_neutral_return(
    clause: &Clause,
    patterns: &[PathPattern],
    params: &BTreeMap<String, Value>,
) -> bool {
    let Clause::Return {
        distinct: _,
        group_by,
        items,
        order,
        skip,
        limit,
    } = clause
    else {
        return false;
    };
    if return_has_window(group_by, order, skip, limit) {
        return false;
    }
    BindingKinds::from_patterns(patterns).projection_cannot_raise(items, params)
}

struct BoolCount<'a> {
    /// The one decoded clause (issue 84) — its patterns and WHERE are
    /// the fold's span, held decoded, not re-spread field by field.
    plain: PlainMatch<'a>,
    output: String,
    counted: &'a Expr,
}

/// One plain `MATCH` clause followed by an ungrouped
/// `RETURN count(DISTINCT expr) > 0` or `>= 1` — the threshold literal or
/// a parameter resolving to it (see [`counted_existence`]). The `MATCH`
/// decodes through [`plain_match`], the module's one plain-MATCH
/// decoder: relationship uniqueness is scoped to a clause, so two
/// clauses' patterns cannot be probed as one list (issue 84). The
/// empty-patterns decline is [`patterns_exist`]'s own gate, not spelled
/// again here.
fn boolean_count_span<'a>(
    clauses: &'a [Clause],
    params: &BTreeMap<String, Value>,
) -> Option<BoolCount<'a>> {
    let [match_clause, ret] = clauses else {
        return None;
    };
    let plain = match_clause.plain_match_with_where()?;
    let Clause::Return {
        distinct,
        group_by,
        items,
        order,
        skip,
        limit,
    } = ret
    else {
        return None;
    };
    if *distinct || return_has_window(group_by, order, skip, limit) || items.len() != 1 {
        return None;
    }
    let Projection { expr, .. } = &items[0];
    let counted = counted_existence(expr, params)?;
    Some(BoolCount {
        plain,
        output: items[0].output_name(0),
        counted,
    })
}

/// `count(DISTINCT expr) > 0` or `count(DISTINCT expr) >= 1` — the
/// threshold as a literal, or as a parameter that resolves to it for this
/// execution (ADR-0503: an auto-parameterized `> $__AUTO_INT_n__` binds 0
/// or 1 here exactly as the spelled literal did, and a caller's own
/// `> $threshold` gains the same recognition; a parameter resolving to
/// anything else, or absent, keeps the full-count path — the safe arm of
/// every decline in this recognizer).
fn counted_existence<'a>(expr: &'a Expr, params: &BTreeMap<String, Value>) -> Option<&'a Expr> {
    let Expr::Binary { op, left, right } = expr else {
        return None;
    };
    let threshold = match op {
        BinaryOp::Gt => 0,
        BinaryOp::Gte => 1,
        _ => return None,
    };
    // The one constant policy (`Expr::seek_value`: literals fold,
    // parameters resolve) — a non-int literal or a non-int/missing
    // parameter declines here exactly as before.
    if right.seek_value(params) != Some(Value::Int(threshold)) {
        return None;
    }
    let Expr::Function {
        name,
        distinct,
        args,
    } = left.as_ref()
    else {
        return None;
    };
    if !*distinct
        || args.len() != 1
        || name.with_str(classify_aggregate) != Some(AggregateKind::Count)
    {
        return None;
    }
    Some(&args[0])
}

/// Whether `clauses` starts with a plain `MATCH` immediately followed by a
/// short-circuiting boolean-count existence `RETURN` (`count(DISTINCT x) > 0`
/// or `>= 1`). Used by fused multi-`MATCH` arms to stand down so the
/// existence probe can stop at the first qualifying binding in `O(1)`.
pub(crate) fn is_boolean_count_span(clauses: &[Clause], params: &BTreeMap<String, Value>) -> bool {
    boolean_count_span(clauses, params).is_some()
}

/// `Ok(None)` keeps the full-match path. The returned fold already includes
/// the consumed `RETURN`.
pub(crate) fn try_fold_boolean_count(ctx: &FoldCtx<'_>) -> Result<Option<FoldedReturn>> {
    let (graph, rows, clauses, params) = (&ctx.graph, ctx.rows, ctx.clauses, ctx.params);
    let Some(span) = boolean_count_span(clauses, params) else {
        return Ok(None);
    };
    // WHERE conjuncts are the residual on the walk. This predicate only
    // decides whether the counted expression is non-null.
    let pred = ExistencePred::Counted(span.counted);
    let mut hit = false;
    let wheres = span.plain.where_slice();
    for row in rows {
        graph.cancel_tick()?;
        match patterns_exist(
            ExecCtx::new(graph, params),
            span.plain.patterns,
            wheres,
            row.clone(),
            pred,
        )? {
            None => return Ok(None),
            Some(true) => {
                hit = true;
                break;
            }
            Some(false) => {}
        }
    }
    let mut out = Row::new();
    out.insert(span.output.clone(), Value::Bool(hit));
    Ok(Some(FoldedReturn {
        result: FoldedResult::Returned(super::QueryResult::intermediate(
            vec![span.output],
            vec![vec![Value::Bool(hit)]],
            graph.stats(),
        )),
        rows: vec![out],
        // The RETURN this fold consumed — the span's one MATCH clause
        // is the clause being dispatched.
        consumed_after: 1,
        // The probe stops at the first match: the matched rows are unknown.
        matched_rows: None,
        operator: None,
    }))
}

/// The LABS-193 endpoint rung, a WHERE-less sole pattern only: the
/// anchored probe's own shape. GPM eligibility is decided where it is
/// owned: needs_gpm in resolved_endpoints_exist (the path-level gates),
/// the walk mode in the plain-MATCH vocabulary plain_match owns.
/// `Ok(None)` keeps the ladder's next rung — the depth-first walk.
fn endpoint_rung(
    graph: &ExecGraph<'_>,
    row: &Row,
    plain: &PlainMatch<'_>,
    params: &BTreeMap<String, Value>,
) -> Result<Option<bool>> {
    if plain.where_clause.is_some() {
        return Ok(None);
    }
    let [pattern] = plain.patterns else {
        return Ok(None);
    };
    resolved_endpoints_exist(graph, row, pattern, params)
}

/// `EXISTS { MATCH ... }` bodies of one plain (non-optional, non-search,
/// DIFFERENT RELATIONSHIPS) MATCH clause, one pattern or many — the one
/// clause-level probe ladder, with or without a `WHERE` and closed or not
/// by an existence-neutral trailing `RETURN` ([`single_plain_match`]).
/// The clause decodes through [`single_plain_match`] exactly once here;
/// a decoded list holding exactly one pattern answers on the LABS-193
/// endpoint probe first (a `WHERE`-less body — the rung's shape), and
/// every decoded body then walks [`patterns_exist`], which tries the
/// contracted kernels (the frontier family's EXISTS arm among them) and
/// on their decline runs the depth-first seek: the walk with the
/// early-exit rider, a streaming first-row consumer that never
/// materializes the body's rows (ADR-0555) — the fail-through a run the
/// frontier served until a run-time decline (the table ceiling) lands in
/// too, never the engine's materializing fold. `Ok(None)` keeps the
/// subquery engine; the empty-patterns decline is [`patterns_exist`]'s
/// own gate, not spelled again here.
pub(crate) fn probe_multi_pattern_exists(
    graph: &ExecGraph<'_>,
    row: &Row,
    clauses: &[Clause],
    params: &BTreeMap<String, Value>,
) -> Result<Option<bool>> {
    let Some(plain) = single_plain_match(clauses, params) else {
        return Ok(None);
    };
    if let Some(hit) = endpoint_rung(graph, row, &plain, params)? {
        return Ok(Some(hit));
    }
    patterns_exist(
        ExecCtx::new(graph, params),
        plain.patterns,
        plain.where_slice(),
        row.clone(),
        ExistencePred::Any,
    )
}

#[cfg(test)]
mod threshold_tests {
    use std::collections::BTreeMap;

    use relate_core::Value;
    use relate_ir::{BinaryOp, Expr};

    use super::counted_existence;

    fn count_cmp(op: BinaryOp, bound: Expr) -> Expr {
        Expr::Binary {
            op,
            left: Box::new(Expr::Function {
                name: "count".into(),
                distinct: true,
                args: vec![Expr::Variable("n".into())],
            }),
            right: Box::new(bound),
        }
    }

    fn count_gt(bound: Expr) -> Expr {
        count_cmp(BinaryOp::Gt, bound)
    }

    fn no_params() -> BTreeMap<String, Value> {
        BTreeMap::new()
    }

    fn params(name: &str, value: Value) -> BTreeMap<String, Value> {
        BTreeMap::from([(name.to_string(), value)])
    }

    /// The literal thresholds keep their recognition: `> 0` and `>= 1`.
    #[test]
    fn literal_thresholds_recognize() {
        assert!(counted_existence(&count_gt(Expr::Int(0)), &no_params()).is_some());
        let gte = count_cmp(BinaryOp::Gte, Expr::Int(1));
        assert!(counted_existence(&gte, &no_params()).is_some());
        // Any other literal declines.
        assert!(counted_existence(&count_gt(Expr::Int(1)), &no_params()).is_none());
    }

    /// ADR-0503: a parameter resolving to the threshold recognizes exactly
    /// as the literal did — the auto-parameterized `> $__AUTO_INT_n__`
    /// binds 0, and a caller's own `> $zero` gains the same early exit.
    /// Any other value, a missing parameter, or a non-integer binding
    /// keeps the full-count path.
    #[test]
    fn parameter_thresholds_resolve_or_decline() {
        let gt_param = count_gt(Expr::Parameter("zero".into()));
        assert!(counted_existence(&gt_param, &params("zero", Value::Int(0))).is_some());
        assert!(counted_existence(&gt_param, &params("zero", Value::Int(1))).is_none());
        assert!(counted_existence(&gt_param, &params("other", Value::Int(0))).is_none());
        assert!(counted_existence(&gt_param, &params("zero", Value::String("0".into()))).is_none());
        assert!(counted_existence(&gt_param, &no_params()).is_none());
    }
}

/// REL8-2951: the existence span's decode — one plain `MATCH` clause,
/// closed or not by an existence-neutral trailing `RETURN` (one row per
/// matched row whose skipped projection cannot raise). Every other
/// clause list keeps the subquery engine.
#[cfg(test)]
mod span_tests {
    use std::collections::BTreeMap;

    use relate_core::Value;
    use relate_front::parse_and_lower;

    use super::single_plain_match;

    fn decodes(cypher: &str) -> bool {
        let query = parse_and_lower(cypher).unwrap();
        single_plain_match(&query.parts[0].clauses, &BTreeMap::new()).is_some()
    }

    /// The neutral closings keep the span: a bare literal, the
    /// front-folded temporal constant (`date('1990-01-01')` lowers to
    /// an `Expr::RuntimeValue` item — a literal leaf whose evaluation
    /// is a plain value clone), variables, `DISTINCT`, and property
    /// reads of the body's own names — with or without a `WHERE`.
    #[test]
    fn neutral_trailing_returns_keep_the_span() {
        assert!(decodes("MATCH (a)-[:R*]->(b) WHERE b.id = 1 RETURN 1"));
        assert!(decodes("MATCH (a)-[:R*]->(b) RETURN 1"));
        assert!(decodes("MATCH (a)-[:R*]->(b) RETURN date('1990-01-01')"));
        assert!(decodes("MATCH (a)-[:R*]->(b) RETURN b"));
        assert!(decodes("MATCH (a)-[:R*]->(b) RETURN DISTINCT b"));
        assert!(decodes("MATCH (a)-[:R*]->(b) RETURN b.id"));
        assert!(decodes("MATCH (a)-[:R*]->(b) RETURN a, b.id"));
    }

    /// Every other trailing shape declines: an aggregation (its identity
    /// row over an empty input is a different existence answer), a
    /// paging window, order keys, an arithmetic or function projection
    /// (its evaluation is the engine's, and skipping it could hide an
    /// error), a property chain whose root is not a bound name (the
    /// root being a seek constant proves constancy, not map-likeness —
    /// the engine raises on `b.id.name` over the store's integer), and
    /// every clause list that is not one plain `MATCH` — the engine
    /// answers those.
    #[test]
    fn every_other_trailing_shape_declines() {
        assert!(!decodes("MATCH (a)-[:R*]->(b) RETURN count(*)"));
        assert!(!decodes(
            "MATCH (a)-[:R*]->(b) RETURN count(DISTINCT b) > 0"
        ));
        assert!(!decodes("MATCH (a)-[:R*]->(b) RETURN b, count(*)"));
        assert!(!decodes("MATCH (a)-[:R*]->(b) RETURN b.id + 1"));
        assert!(!decodes("MATCH (a)-[:R*]->(b) RETURN size(b.tags)"));
        assert!(!decodes("MATCH (a)-[:R*]->(b) RETURN b.id.name"));
        assert!(!decodes("MATCH (a)-[:R*]->(b) RETURN 1 LIMIT 1"));
        assert!(!decodes("MATCH (a)-[:R*]->(b) RETURN 1 SKIP 1"));
        assert!(!decodes("MATCH (a)-[:R*]->(b) RETURN b ORDER BY b.id"));
        assert!(!decodes("MATCH (a)-[:R*]->(b) WITH b RETURN b"));
    }

    /// A chain rooted at a *bound* parameter declines too: the
    /// parameter resolves, but its value is a scalar, so the engine
    /// keeps the projection and raises on `$p.id` there — the round-3
    /// grammar fix's own spelling, with the parameter bound.
    #[test]
    fn a_property_chain_rooted_at_a_bound_parameter_declines() {
        let query = parse_and_lower("MATCH (a)-[:R*]->(b) RETURN $p.id").unwrap();
        let params = BTreeMap::from([("p".to_string(), Value::Int(1))]);
        assert!(single_plain_match(&query.parts[0].clauses, &params).is_none());
    }

    /// The list-bound names decline (REL8-2951's round-6 rust-review
    /// Medium): a var-length relationship's name (`-[r:R*]->` binds
    /// `List<Relationship>`) and a quantified group's inner element
    /// names bind lists, so a property read of them raises in the
    /// engine — the exempt set carries only the map-like bindings (a
    /// top-level node, a single-hop plain relationship), and those keep
    /// the span.
    #[test]
    fn list_bound_names_decline_the_neutral_return() {
        assert!(!decodes("MATCH (a)-[r:R*1..2]->(b) RETURN r.id"));
        assert!(!decodes("MATCH (a)-[r:R*]->(b) RETURN r.id"));
        assert!(!decodes("MATCH ((x)-[:R]->(y)){1,} RETURN x.id"));
        assert!(!decodes("MATCH (a)((x)-[:R]->(y)){1,}(b) RETURN x.id"));
        assert!(decodes("MATCH (a)-[r:R]->(b) RETURN r.id"));
        assert!(decodes("MATCH (a)((x)-[:R]->(y)){1,}(b) RETURN a.id"));
    }
}
