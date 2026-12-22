//! Aggregation checks: the grouping-key discipline for projection items
//! and the ORDER BY / WHERE aggregation restrictions. The subclause
//! family — which leaves a projection's ORDER BY/WHERE subclauses may
//! read once it aggregates (an aggregate item, an explicit `GROUP BY`,
//! or `DISTINCT`) — lives in [`subclause`]; scoped expression-leaf and
//! subquery-body collection lives in [`leaves`]; this module keeps the
//! grouping-key core.

use relate_core::{Error, Result};
use relate_ir::{is_agg_expr, Expr, Projection};
use relate_names::SmallName;

use crate::validate::ValueFacts;

mod leaves;
mod subclause;

use leaves::{collect_scoped_leaves, leaf_root_name, LeafWalkPolicy, SubqueryScopeMode};
pub(crate) use subclause::{
    check_where_subclause, reject_agg_in_pred, reject_order_by_agg, SubclauseScope,
};

/// ADR-0453: the names a CALL subquery imports (`CALL (tax) { ... }`), for
/// which the grouping-key discipline is relaxed — an import is a per-row
/// constant in the subquery's scope, so an aggregation expression may
/// reference it without it being a grouping key ("should not group by a
/// value imported into a CALL subquery"). Empty at every other scope.
pub(crate) type Imports = std::collections::HashSet<String>;

/// ADR-0453's per-row-constant leaf set, formed once at the aggregation
/// boundary: the declared imports plus the names of the scope's VALUE
/// constants (their binding kinds live in the scope's `env`, the one
/// carrier) — a VALUE constant is a per-row constant exactly the way a
/// CALL-subquery import is, but it never rides the scope's import set
/// (the chain's declared set is fixed at its seed, while constants
/// accumulate as VALUE clauses validate), so the union is stated here,
/// once, and a scope's import set never carries a constant's name.
pub(crate) fn relaxed_imports(
    imports: &Imports,
    consts: &std::collections::HashSet<String>,
) -> Imports {
    imports.iter().chain(consts.iter()).cloned().collect()
}

/// The one aggregation-position refusal a binding site spells through:
/// the expression a binding clause binds may not aggregate — `position`
/// names the site in the refusal's text (VALUE, LET, CALL arguments).
/// The subclause family's pre-existing WHERE spelling
/// ([`subclause::reject_agg_in_pred`]) is the same policy at the
/// predicate sites; it folds into this gate when that module next
/// opens — until then this is the one gate every binding site calls,
/// never a fresh inline text.
pub(crate) fn refuse_aggregation(expr: &Expr, position: &str) -> Result<()> {
    if is_agg_expr(expr) {
        return Err(Error::syntax(format!(
            "InvalidAggregation: aggregations are not allowed in {position}"
        )));
    }
    Ok(())
}

fn is_star_item(item: &Projection) -> bool {
    matches!(item.expr, Expr::Star)
}

/// Whether an explicit `GROUP BY` key list covers every variable a `*`
/// item expands to (ADR-0198): non-empty, `outer_names` has at least one
/// star-visible variable (checked through
/// [`crate::names::star_expands_nothing`]), and every incoming variable
/// that survives `*` expansion (neither a star-excluded VALUE binding nor
/// shadowed by an explicit projection item via
/// [`Projection::shadowed_name`]) appears as a bare-variable key in
/// `keys`. Explicit items beside `*` (including any that shadow an
/// incoming name, e.g. `RETURN *, 10 AS x, count(*) AS cnt GROUP BY x, y`)
/// are validated individually by the item-grouping loop that follows.
fn explicit_keys_cover_star_scope(
    items: &[Projection],
    keys: &[Expr],
    outer_names: &crate::binding::Env,
    value: &ValueFacts,
) -> bool {
    if keys.is_empty()
        || crate::names::star_expands_nothing(outer_names.keys(), value.star_excluded())
    {
        return false;
    }
    let shadowed: std::collections::HashSet<String> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| item.shadowed_name(i))
        .collect();
    let key_vars: std::collections::HashSet<String> = keys
        .iter()
        .filter_map(|k| match k {
            Expr::Variable(v) => Some(v.to_string()),
            _ => None,
        })
        .collect();
    outer_names
        .keys()
        .filter(|name| !value.star_excluded().contains(*name) && !shadowed.contains(*name))
        .all(|name| key_vars.contains(name))
}

// `outer_names` (every aggregation-check fn below) is the incoming
// scope's binding environment: the checks read its keys as the scope's
// name set (membership, length, iteration), never a materialized
// per-clause clone of them.
//
// `value` is the scope's VALUE facts as one value — the star exclusion
// the `*` rules read and the constants the relaxed leaf set
// ([`relaxed_imports`]) admits — so the VALUE side of the boundary
// travels as its own typed fact, never as a second bare name set a
// caller could swap for the imports.
pub(crate) fn check_agg_projections_scoped(
    items: &[Projection],
    group_by: Option<&[Expr]>,
    imports: &Imports,
    outer_names: &crate::binding::Env,
    value: &ValueFacts,
) -> Result<()> {
    reject_star_with_uncovered_explicit_keys(items, group_by, outer_names, value)?;
    // A projection is an aggregating context when it carries an aggregate
    // item or an explicit `GROUP BY` (which aggregates even with no
    // aggregate items: it acts as DISTINCT). A plain projection carries no
    // grouping discipline.
    if !items.iter().any(|i| is_agg_expr(&i.expr)) && group_by.is_none() {
        return Ok(());
    }
    let relaxed = relaxed_imports(imports, value.consts());
    let group_keys = grouping_keys(items, group_by);
    let mode = if group_by.is_some() {
        SubqueryScopeMode::Explicit
    } else {
        SubqueryScopeMode::Implicit
    };
    for item in items {
        // Aggregating items carry the discipline everywhere; a
        // non-aggregating item only needs it when an explicit key list
        // governs the clause. Under implicit grouping and `GROUP BY ALL`
        // the non-aggregating items *are* the keys, and an item that is
        // verbatim one of the keys is that key, however complex.
        if !is_agg_expr(&item.expr)
            && (matches!(mode, SubqueryScopeMode::Implicit)
                || group_keys
                    .iter()
                    .any(|key| **key == item.expr || key_is_property_of(key, &item.expr)))
        {
            continue;
        }
        check_item_grouping(&item.expr, &group_keys, &relaxed, outer_names, mode)?;
    }
    Ok(())
}

/// ADR-0198's `*`-with-explicit-`GROUP BY` rule, one named gate at the
/// head of the projection checker: a `*` item is only legal under
/// implicit grouping or a key list that covers the surviving scope —
/// `GROUP BY ALL` lowers the star into the key list, where the executor
/// expands it to the carried variables, while with an explicit key list
/// (`GROUP BY k, ...`) or the empty grouping set (`GROUP BY ()`) the
/// star is not among the keys and its carried non-key variables would
/// silently project first-row-of-group values. The gate runs before the
/// no-aggregates early return: an explicit GROUP BY without aggregate
/// items still takes the aggregation path (it acts as DISTINCT), so any
/// uncovered variable carried by `*` is rejected there too. When the
/// explicit key list covers every surviving variable `*` expands to, the
/// star stays legal for an aggregating projection (allowing explicit
/// aliases beside `*` to shadow incoming names) and for a pure `*`
/// projection (`RETURN * GROUP BY a, b`). A zero-aggregate projection
/// mixing `*` with other items stays rejected (CollectListConcat s23
/// `WITH *, n GROUP BY n`).
fn reject_star_with_uncovered_explicit_keys(
    items: &[Projection],
    group_by: Option<&[Expr]>,
    outer_names: &crate::binding::Env,
    value: &ValueFacts,
) -> Result<()> {
    let Some(keys) = group_by else {
        return Ok(());
    };
    if !items.iter().any(is_star_item) {
        return Ok(());
    }
    if keys.iter().any(|k| matches!(k, Expr::Star)) {
        return Ok(());
    }
    let allows_star_coverage =
        items.iter().any(|i| is_agg_expr(&i.expr)) || items.iter().all(is_star_item);
    if !allows_star_coverage || !explicit_keys_cover_star_scope(items, keys, outer_names, value) {
        return Err(Error::syntax(
            "AmbiguousAggregationExpression: `*` projection is not allowed with an explicit GROUP BY",
        ));
    }
    Ok(())
}

/// GBN1.5 alias resolution: the aliased projection item becomes the base of
/// the resolved grouping key (`a.p AS a` with `GROUP BY a.p` lowers to the
/// key `(a.p).p`), so the item is that key's own sub-expression and stays
/// projectable, letting key evaluation report the type error rather than a
/// grouping-key rejection.
fn key_is_property_of(key: &Expr, item: &Expr) -> bool {
    // A static property key's base: under implicit grouping, projecting
    // the base beside its property key rides the key. The dynamic
    // spelling is deliberately absent — a dynamic key (`a[$k]`) exempts
    // nothing: its value is the keyed property, and the base variable
    // beside it is a fresh grouping decision the walk must actually
    // make, not one the key's shape answers.
    matches!(key, Expr::Property { expr, .. } if **expr == *item)
}

/// The grouping-key expressions of a projection clause: the explicit key
/// list when the clause has one (`GROUP BY ALL` lowers its non-aggregating
/// items into that list; `GROUP BY ()` is an empty list), else the inferred
/// non-aggregating items.
pub(crate) fn grouping_keys<'a>(
    items: &'a [Projection],
    group_by: Option<&'a [Expr]>,
) -> Vec<&'a Expr> {
    match group_by {
        Some(keys) => keys.iter().collect(),
        None => items
            .iter()
            .filter(|i| !is_agg_expr(&i.expr))
            .map(|i| &i.expr)
            .collect(),
    }
}

/// One projection item's grouping discipline: every variable/property leaf
/// it reads outside its aggregate calls must be a grouping key (or an
/// allowed property of one), including leaves read inside a nested
/// per-element, pattern-predicate, or subquery body.
fn check_item_grouping(
    expr: &Expr,
    group_keys: &[&Expr],
    imports: &Imports,
    outer_names: &crate::binding::Env,
    mode: SubqueryScopeMode,
) -> Result<()> {
    let leaves = collect_scoped_leaves(expr, outer_names, LeafWalkPolicy::ProjectionItem(mode))?;
    let offending: Vec<&Expr> = leaves
        .iter()
        .filter(|leaf| !leaf_allowed_as_group(leaf, group_keys, imports))
        .collect();
    if !offending.is_empty() {
        return Err(non_grouping_ref(&offending));
    }
    Ok(())
}

/// The non-grouping-reference rejection the grouping walk raises. One
/// construction, so direct and nested-scope rejections spell the same
/// policy; the offending variables are derived from the rejected leaves
/// when the walk knows them, mirroring Neo4j's 42I18 text. A rejected leaf
/// whose shape names no variable (a chained property `a.p.q`, a property
/// of a row-reading container `{a: n}.a`, map-projection shorthand on a
/// non-variable target) still raises with no name suffix when no rejected
/// leaf names a variable.
fn non_grouping_ref(offending: &[&Expr]) -> Error {
    let mut names: Vec<&SmallName> = Vec::new();
    for leaf in offending {
        if let Some(name) = leaf_root_name(leaf) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    let named = match names.as_slice() {
        [] => String::new(),
        [one] => format!(": the expression contains a non-grouping sub-expression `{one}`"),
        [rest @ .., last] => format!(
            ": the expression contains non-grouping sub-expressions {} and `{last}`",
            rest.iter()
                .map(|name| format!("`{name}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    Error::syntax(format!(
        "AmbiguousAggregationExpression: non-aggregated expression must be a grouping key{named}"
    ))
}

fn leaf_allowed_as_group(leaf: &Expr, group_keys: &[&Expr], imports: &Imports) -> bool {
    // Only a simple nameable leaf — a bare variable (`a`) or a single-hop
    // property of one (`a.p`, `a[$k]`) — can resolve as a grouping
    // sub-expression inside a compound expression. Multi-hop chains
    // (`map.b.c` in `RETURN map.b.c, map.b.c + count(*)`) are compound
    // grouping expressions that are only valid verbatim as whole
    // non-aggregating projection items (already handled above).
    if leaf_root_name(leaf).is_some() && group_keys.contains(&leaf) {
        return true;
    }
    // ADR-0198 ruling 1: a `*` projection item carries every in-scope
    // variable as a grouping key, so any variable leaf resolves against it.
    // Property leaves are NOT covered: `*` projects the variables, not
    // their property expressions, so the unprojected-property-leaf
    // rejection (battery i03) stands under `*` too.
    if matches!(leaf, Expr::Variable(_)) && group_keys.iter().any(|g| matches!(g, Expr::Star)) {
        return true;
    }
    // ADR-0453: a CALL-subquery import is a per-row constant, not a
    // grouping-key candidate — a variable leaf naming one (or a property
    // leaf on one) resolves without grouping.
    if let Expr::Variable(v) = leaf {
        if v.with_str(|text| imports.contains(text)) {
            return true;
        }
    }
    // A property — static or dynamic — of a bare-variable grouping key
    // or import resolves like the key itself (`a.p` under `GROUP BY a`,
    // `a[$k]` under `GROUP BY a`).
    if matches!(leaf, Expr::Property { .. } | Expr::DynamicProperty { .. }) {
        if let Some(v) = leaf_root_name(leaf) {
            if v.with_str(|text| imports.contains(text)) {
                return true;
            }
            return group_keys
                .iter()
                .any(|g| matches!(g, Expr::Variable(k) if k == v));
        }
    }
    false
}

/// ADR-0453: whether a projection clause establishes the aggregating
/// context its subclauses (ORDER BY, a following WHERE) may aggregate in —
/// an aggregate item, an explicit `GROUP BY` (which aggregates even with
/// no aggregate items), or `DISTINCT` (whose items are the grouping keys).
pub(crate) fn projection_aggregates(
    items: &[Projection],
    group_by: Option<&[Expr]>,
    distinct: bool,
) -> bool {
    items.iter().any(|i| is_agg_expr(&i.expr)) || group_by.is_some() || distinct
}

#[cfg(test)]
mod tests;
