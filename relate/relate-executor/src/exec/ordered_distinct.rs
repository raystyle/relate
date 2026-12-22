//! The facet read of the ordered index arm (ADR-0853, ADR-0956): a terminal
//! `RETURN DISTINCT n.p ORDER BY n.p [SKIP s] LIMIT k` over a labelled scan
//! needs one live node per distinct key of the first `s + k` keys, not the
//! label. The clause's own output is that prefix of representatives; the
//! projection that follows still deduplicates, sorts, skips and limits, so
//! the only way the source can change an answer is by offering the wrong
//! keys.

use std::num::NonZeroUsize;

use relate_core::Result;
use relate_ir::{is_key, is_not_null_guard, Clause};
use relate_names::SmallName;

use super::classification::ProjectionKind;
use super::ladder_facts::{LadderFacts, LadderRun, MatchClauseInputs};
use super::match_consumer::sink_shape;
use super::order::resolve_page_bounds;
use super::order_basis::{order_basis_of, OrderBasis};
use super::ordered_source::ordered_arm;
use super::pushdown::flatten_and_owned;
use super::scope::shadowed_names;
use super::sink::{finish_match_row, SinkProjection};
use crate::ctx::ExecCtx;
use crate::graph::OrderedPostedWalk;
use crate::row::Row;

/// The clause's run when the facet read serves it, `None` when the clause
/// runs exactly as before.
///
/// `bare` is that no cap and no fold rides the clause. Admitted: one input
/// row, a plain `MATCH` of one labelled node whose only filter is
/// `n.p IS NOT NULL`, ahead of a terminal `RETURN DISTINCT` of the bare key
/// alone, ordered by that key either way, with a `LIMIT`. The page is
/// admitted by the sink classifier's own plain-shape, row-invariant-bounds
/// question ([`sink_shape`]). The key's RANGE index must answer in key order
/// ([`ordered_arm`]'s gates: complete, one `Int` or `String` family, exact
/// base view) and no property default may be declared: a default makes a
/// node without the property read non-null, which the index never posts.
/// Any other filter, a second item or key, a `WITH`, or an unbounded page
/// keeps the ordinary path: a residual predicate could reject the
/// representative of a key another member of it satisfies. A sink
/// `projection` the clause carries projects each representative, as the
/// walker's sink does.
pub(super) fn facet_page(
    ctx: ExecCtx<'_>,
    rows: &[Row],
    clause: MatchClauseInputs<'_>,
    bare: bool,
    projection: Option<&SinkProjection<'_>>,
    suffix: &[Clause],
) -> Result<Option<LadderRun>> {
    let ([row], true, false, [path], Some(guard), [terminal]) = (
        rows,
        bare,
        clause.optional,
        clause.patterns,
        clause.where_clause,
        suffix,
    ) else {
        return Ok(None);
    };
    let Some((fields, _)) = sink_shape(terminal) else {
        return Ok(None);
    };
    if !fields.distinct || fields.kind != ProjectionKind::Return {
        return Ok(None);
    }
    let ([item], [_]) = (fields.items, fields.order) else {
        return Ok(None);
    };
    let Some(basis) = order_basis_of(fields.order, fields.items, &shadowed_names(fields.items))
    else {
        return Ok(None);
    };
    let OrderBasis::Property { var, key, .. } = &basis else {
        return Ok(None);
    };
    let Some(node) = super::one_path::single_node_classic_shape(path) else {
        return Ok(None);
    };
    let conjuncts = flatten_and_owned(guard);
    if !is_key(&item.expr, var, key)
        || !conjuncts.iter().all(|c| is_not_null_guard(c, var, key))
        || ctx.graph.has_property_defaults()
    {
        return Ok(None);
    }
    let Ok(bounds) = resolve_page_bounds(ctx.graph, ctx.params, fields.skip, fields.limit) else {
        return Ok(None);
    };
    let Some(want) = bounds.window() else {
        return Ok(None);
    };
    let Some(walk) = ordered_arm(ctx.graph, node, row, &conjuncts, ctx.params, &basis) else {
        return Ok(None);
    };
    let rows = walk_keys(ctx, row, var, walk, want, projection)?;
    Ok(Some(LadderRun {
        rows,
        facts: LadderFacts::walker(),
    }))
}

/// The representative rows of the first `want` live keys of `walk`, each
/// binding `var` to one live member of its key.
fn walk_keys(
    ctx: ExecCtx<'_>,
    row: &Row,
    var: &SmallName,
    mut walk: OrderedPostedWalk,
    want: NonZeroUsize,
    projection: Option<&SinkProjection<'_>>,
) -> Result<Vec<Row>> {
    let name = var.to_string();
    let mut out = Vec::new();
    let mut retained = ctx.graph.retain_bytes(0)?;
    while out.len() < want.get() {
        ctx.graph.cancel_tick()?;
        let Some(id) = ctx.graph.base().next_live_key_at(&mut walk).into_next()? else {
            break;
        };
        let mut bound = row.clone();
        bound.insert(
            name.clone(),
            crate::pattern_walk::bind_node_stub(ctx.graph, id),
        );
        // A sink-projected clause hands its consumer projected rows.
        let row = match projection {
            Some(projection) => finish_match_row(ctx.graph, &bound, projection, ctx.params)?,
            None => bound,
        };
        retained.add_row(ctx.graph, row.values())?;
        out.push(row);
    }
    Row::share_schemas(&mut out);
    Ok(out)
}
